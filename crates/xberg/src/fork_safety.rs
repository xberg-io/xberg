//! Process-ownership helpers for resources that cannot safely be destroyed in a forked child.
//!
//! `fork(2)` leaves only the forking thread in the child. An ONNX Runtime session (or a value
//! owning one) built before the fork still holds the parent's worker-thread state, and destroying
//! it in the child can wait forever on threads that no longer exist there. Caches and pools tag
//! their entries with the pid that built them; an inherited entry is leaked instead of dropped
//! when the child removes it, so its destructor never runs there.

#![allow(
    dead_code,
    reason = "feature-gated caches call these helpers only in builds that include them"
)]

use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// The current process id, or 0 on wasm32 where there is no `fork`.
pub(crate) fn current_pid() -> u32 {
    #[cfg(target_arch = "wasm32")]
    {
        0
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::process::id()
    }
}

#[cfg(test)]
thread_local! {
    /// Synthetic-pid tests observe the leak branch on the dropping thread.
    static LEAKED_DROPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Drop `value` when it belongs to this process, otherwise leak it.
///
/// Used when a cache removes an entry another process built. Leaking an `Arc` keeps its strong
/// count above zero forever, so a caller in the child that still holds a clone cannot drop the
/// last reference either. `current_pid` is a parameter so tests can stand in for a fork.
pub(crate) fn drop_or_leak_for_pid<T>(current_pid: u32, owner_pid: u32, value: T) {
    if owner_pid == current_pid {
        drop(value);
    } else {
        leak_value();
        std::mem::forget(value);
    }
}

#[cfg(test)]
fn leak_value() {
    LEAKED_DROPS.with(|count| count.set(count.get() + 1));
}

#[cfg(not(test))]
const fn leak_value() {}

/// A value bound to the process that created it.
///
/// Dereferences to the value for normal use. Dropping it in another process forgets the value
/// instead of running its destructor, which keeps an inherited ONNX Runtime session from waiting
/// on the parent's dead threads. The owner pid is stamped when this guard is constructed, so a
/// lazily built session gets the pid of the process that actually built it.
pub(crate) struct PidOwned<T> {
    owner_pid: u32,
    value: Option<T>,
}

impl<T> PidOwned<T> {
    pub(crate) fn new(value: T) -> Self {
        Self::with_pid(current_pid(), value)
    }

    pub(crate) fn with_pid(owner_pid: u32, value: T) -> Self {
        Self {
            owner_pid,
            value: Some(value),
        }
    }

    pub(crate) fn owner_pid(&self) -> u32 {
        self.owner_pid
    }

    pub(crate) fn is_owned(&self) -> bool {
        self.owner_pid == current_pid()
    }
}

impl<T> Deref for PidOwned<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        self.value.as_ref().expect("a PidOwned holds its value until drop")
    }
}

impl<T> DerefMut for PidOwned<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.value.as_mut().expect("a PidOwned holds its value until drop")
    }
}

impl<T> Drop for PidOwned<T> {
    fn drop(&mut self) {
        if self.owner_pid != current_pid()
            && let Some(value) = self.value.take()
        {
            leak_value();
            std::mem::forget(value);
        }
    }
}

#[cfg(any(
    feature = "onnx-runtime",
    feature = "layout-detection",
    feature = "auto-rotate",
    feature = "paddle-ocr-ort",
    feature = "sceptre-ocr-ort",
    feature = "ner-onnx",
    feature = "transcription"
))]
pub(crate) type PidSession = PidOwned<ort::session::Session>;

/// Per-process build gate. A forked child replaces an inherited gate without locking it, so a
/// parent fork during a build cannot strand the child on the parent's dead thread.
struct BuildGate {
    owner_pid: u32,
    gate: Arc<Mutex<()>>,
}

impl BuildGate {
    fn new(owner_pid: u32) -> Self {
        Self {
            owner_pid,
            gate: Arc::new(Mutex::new(())),
        }
    }

    fn reset_for(&mut self, pid: u32) -> Arc<Mutex<()>> {
        if self.owner_pid != pid {
            *self = Self::new(pid);
        }
        Arc::clone(&self.gate)
    }
}

/// A lazily initialized value whose initialization mutex is not held across fork indefinitely and
/// whose initialized value carries the pid that actually initialized it.
pub(crate) struct PidLazy<T> {
    value: OnceLock<PidOwned<T>>,
    build: Mutex<BuildGate>,
}

impl<T> Default for PidLazy<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> PidLazy<T> {
    pub(crate) fn new() -> Self {
        Self {
            value: OnceLock::new(),
            build: Mutex::new(BuildGate::new(current_pid())),
        }
    }

    pub(crate) fn get(&self) -> Option<&T> {
        self.value.get().map(Deref::deref)
    }

    pub(crate) fn get_or_try_init<E>(&self, init: impl FnOnce() -> Result<T, E>) -> Result<&T, E> {
        self.get_or_try_init_for_pid(current_pid(), init)
    }

    fn get_or_try_init_for_pid<E>(&self, pid: u32, init: impl FnOnce() -> Result<T, E>) -> Result<&T, E> {
        if let Some(value) = self.value.get() {
            return Ok(value);
        }
        let gate = {
            let mut state = self.build.lock().unwrap_or_else(PoisonError::into_inner);
            state.reset_for(pid)
        };
        let _building = gate.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(value) = self.value.get() {
            return Ok(value);
        }
        let built = PidOwned::with_pid(pid, init()?);
        let _ = self.value.set(built);
        Ok(self.value.get().expect("the value was just stored"))
    }

    #[cfg(test)]
    pub(crate) fn with_value_for_test(owner_pid: u32, value: T) -> Self {
        let lazy = Self::new();
        let _ = lazy.value.set(PidOwned::with_pid(owner_pid, value));
        lazy
    }
}

#[cfg(all(
    test,
    any(
        feature = "onnx-runtime",
        feature = "layout-detection",
        feature = "auto-rotate",
        feature = "paddle-ocr-ort",
        feature = "sceptre-ocr-ort",
        feature = "ner-onnx",
        feature = "transcription"
    )
))]
pub(crate) fn tiny_ort_session_for_test() -> Option<ort::session::Session> {
    fn varint(mut value: u64, out: &mut Vec<u8>) {
        loop {
            let byte = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                out.push(byte);
                break;
            }
            out.push(byte | 0x80);
        }
    }
    fn pb_bytes(tag: u64, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        varint((tag << 3) | 2, &mut out);
        varint(payload.len() as u64, &mut out);
        out.extend_from_slice(payload);
        out
    }
    fn pb_varint(tag: u64, value: u64) -> Vec<u8> {
        let mut out = Vec::new();
        varint(tag << 3, &mut out);
        varint(value, &mut out);
        out
    }
    fn value_info(name: &str, width: u64) -> Vec<u8> {
        let dim_n = pb_bytes(1, &pb_bytes(2, b"N"));
        let dim_w = pb_bytes(1, &pb_varint(1, width));
        let shape = [dim_n, dim_w].concat();
        let tensor = [pb_varint(1, 1), pb_bytes(2, &shape)].concat();
        let type_proto = pb_bytes(1, &tensor);
        [pb_bytes(1, name.as_bytes()), pb_bytes(2, &type_proto)].concat()
    }
    fn node(op: &str, inputs: &[&str], output: &str, name: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for input in inputs {
            out.extend(pb_bytes(1, input.as_bytes()));
        }
        out.extend(pb_bytes(2, output.as_bytes()));
        out.extend(pb_bytes(3, name.as_bytes()));
        out.extend(pb_bytes(4, op.as_bytes()));
        out
    }
    let graph = [
        pb_bytes(1, &node("Add", &["X", "X"], "A", "add0")),
        pb_bytes(1, &node("Mul", &["A", "A"], "B", "mul0")),
        pb_bytes(1, &node("Add", &["B", "X"], "Y", "add1")),
        pb_bytes(2, b"tiny"),
        pb_bytes(11, &value_info("X", 4)),
        pb_bytes(12, &value_info("Y", 4)),
    ]
    .concat();
    let bytes = [pb_varint(1, 8), pb_bytes(8, &pb_varint(2, 13)), pb_bytes(7, &graph)].concat();
    let environment = crate::ort_discovery::ort_environment().ok()?;
    let mut builder = ort::session::Session::builder(environment).ok()?;
    builder.commit_from_memory(&bytes).ok()
}

#[cfg(all(test, unix, not(target_arch = "wasm32")))]
#[allow(unsafe_code)]
pub(crate) fn run_forked(child: impl FnOnce() -> i32) -> i32 {
    const CHILD_DEADLINE_SECONDS: libc::c_uint = 60;
    // SAFETY: `child` runs in the forked child and exits through `_exit`; `alarm` bounds a hang.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0, "fork failed");
    if pid == 0 {
        // SAFETY: arms the watchdog alarm for the child.
        unsafe { libc::alarm(CHILD_DEADLINE_SECONDS) };
        let code = std::panic::catch_unwind(std::panic::AssertUnwindSafe(child)).unwrap_or(99);
        // SAFETY: skip the parent test harness's atexit handlers.
        unsafe { libc::_exit(code) };
    }
    let mut status = 0;
    // SAFETY: `pid` is the child above and `status` is a valid out pointer.
    let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
    assert_eq!(waited, pid, "waitpid failed");
    assert!(
        libc::WIFEXITED(status),
        "child hung or crashed (signal {})",
        libc::WTERMSIG(status)
    );
    libc::WEXITSTATUS(status)
}

#[cfg(test)]
pub(crate) fn leaked_drop_count() -> usize {
    LEAKED_DROPS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn reset_leaked_drop_count() {
    LEAKED_DROPS.with(|count| count.set(0));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct DropCounter(Arc<AtomicUsize>);

    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn an_owned_value_is_dropped_normally() {
        let drops = Arc::new(AtomicUsize::new(0));
        drop_or_leak_for_pid(100, 100, DropCounter(Arc::clone(&drops)));
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn an_inherited_value_is_leaked_instead_of_dropped() {
        let drops = Arc::new(AtomicUsize::new(0));
        let value = Arc::new(DropCounter(Arc::clone(&drops)));
        let before = leaked_drop_count();
        drop_or_leak_for_pid(200, 100, Arc::clone(&value));
        assert_eq!(
            drops.load(Ordering::SeqCst),
            0,
            "an inherited drop would hang on ORT threads"
        );
        assert_eq!(
            Arc::strong_count(&value),
            2,
            "the leaked Arc stays alive for inherited clones"
        );
        assert_eq!(leaked_drop_count(), before + 1);
    }

    #[test]
    fn the_current_pid_is_the_operating_system_process_id() {
        #[cfg(not(target_arch = "wasm32"))]
        assert_eq!(current_pid(), std::process::id());
        #[cfg(target_arch = "wasm32")]
        assert_eq!(current_pid(), 0);
    }

    #[test]
    fn a_pid_owned_value_drops_only_in_its_owner_process() {
        let drops = Arc::new(AtomicUsize::new(0));
        drop(PidOwned::new(DropCounter(Arc::clone(&drops))));
        assert_eq!(drops.load(Ordering::SeqCst), 1);

        let foreign = current_pid().wrapping_add(1);
        let before = leaked_drop_count();
        drop(PidOwned::with_pid(foreign, DropCounter(Arc::clone(&drops))));
        assert_eq!(drops.load(Ordering::SeqCst), 1, "foreign-owned value must be leaked");
        assert_eq!(leaked_drop_count(), before + 1);
    }

    #[test]
    fn a_lazy_value_is_stamped_by_the_initializing_pid_not_the_container() {
        let lazy = PidLazy::new();
        let foreign = current_pid().wrapping_add(1);
        // Simulate a child arriving after a parent started a build: the inherited gate is replaced,
        // and the value built here is owned by the pid that built it and drops normally here.
        assert!(
            lazy.get_or_try_init_for_pid(foreign, || Err::<DropCounter, _>("interrupted"))
                .is_err()
        );
        let drops = Arc::new(AtomicUsize::new(0));
        let value = lazy
            .get_or_try_init(|| Ok::<_, ()>(DropCounter(Arc::clone(&drops))))
            .expect("init");
        assert_eq!(value.0.load(Ordering::SeqCst), 0);
        drop(lazy);
        assert_eq!(drops.load(Ordering::SeqCst), 1, "child-built value must drop normally");
    }

    #[test]
    fn a_lazy_build_replaces_an_inherited_gate_even_while_a_parent_holds_it() {
        let lazy: PidLazy<DropCounter> = PidLazy::new();
        let parent_gate = {
            let state = lazy.build.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(&state.gate)
        };
        let _parent_building = parent_gate.lock().unwrap_or_else(PoisonError::into_inner);
        let child_pid = current_pid().wrapping_add(1);
        let drops = Arc::new(AtomicUsize::new(0));
        lazy.get_or_try_init_for_pid(child_pid, || Ok::<_, ()>(DropCounter(Arc::clone(&drops))))
            .expect("the child must not lock the inherited gate");
        assert!(lazy.get().is_some());
    }

    #[test]
    fn dropping_a_lazy_container_in_a_child_leaks_its_inherited_value() {
        let drops = Arc::new(AtomicUsize::new(0));
        let foreign = current_pid().wrapping_add(1);
        let lazy = PidLazy::with_value_for_test(foreign, DropCounter(Arc::clone(&drops)));
        let before = leaked_drop_count();
        drop(lazy);
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        assert_eq!(leaked_drop_count(), before + 1);
    }
}

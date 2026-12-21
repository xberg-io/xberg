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

/// Drop `value` when it belongs to this process, otherwise leak it.
///
/// Used when a cache removes an entry another process built. Leaking an `Arc` keeps its strong
/// count above zero forever, so a caller in the child that still holds a clone cannot drop the
/// last reference either. `current_pid` is a parameter so tests can stand in for a fork.
pub(crate) fn drop_or_leak_for_pid<T>(current_pid: u32, owner_pid: u32, value: T) {
    if owner_pid == current_pid {
        drop(value);
    } else {
        std::mem::forget(value);
    }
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
    }

    #[test]
    fn the_current_pid_is_the_operating_system_process_id() {
        #[cfg(not(target_arch = "wasm32"))]
        assert_eq!(current_pid(), std::process::id());
        #[cfg(target_arch = "wasm32")]
        assert_eq!(current_pid(), 0);
    }
}

//! Pid-aware ownership guard for inherited ONNX Runtime sessions (GH#3849).
//!
//! `fork(2)` leaves only the forking thread in the child; destroying an inherited session there
//! can wait on the parent's dead threads. Dropping a guard created by another process leaks its
//! session instead of destroying it.

#![allow(dead_code, reason = "the guard is shared by session owners and synthetic-pid tests")]

use std::ops::{Deref, DerefMut};

fn current_pid() -> u32 {
    #[cfg(target_arch = "wasm32")]
    {
        0
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::process::id()
    }
}

pub(crate) struct PidOwned<T> {
    owner_pid: u32,
    value: Option<T>,
}

impl<T> PidOwned<T> {
    pub(crate) fn new(value: T) -> Self {
        Self {
            owner_pid: current_pid(),
            value: Some(value),
        }
    }

    pub(crate) fn with_pid(owner_pid: u32, value: T) -> Self {
        Self {
            owner_pid,
            value: Some(value),
        }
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
            std::mem::forget(value);
        }
    }
}

pub(crate) type PidSession = PidOwned<ort::session::Session>;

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
    fn owned_values_drop_and_foreign_pid_values_leak() {
        let drops = Arc::new(AtomicUsize::new(0));
        drop(PidOwned::new(DropCounter(Arc::clone(&drops))));
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        let foreign = current_pid().wrapping_add(1);
        drop(PidOwned::with_pid(foreign, DropCounter(Arc::clone(&drops))));
        assert_eq!(drops.load(Ordering::SeqCst), 1, "foreign-owned session must be leaked");
    }
}

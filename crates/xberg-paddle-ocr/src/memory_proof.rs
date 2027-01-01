//! Linux-only process memory receipts for the pinned CPU replay.

use std::{
    cell::Cell,
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT_READ: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static READ: Cell<usize> = const { Cell::new(0) };
    static IN_DETECTOR: Cell<bool> = const { Cell::new(false) };
}

pub(crate) struct ReadScope(usize);

impl ReadScope {
    pub(crate) fn begin() -> Option<Self> {
        if !matches!(
            std::env::var("XBERG_PROOF_PADDLE_DETECTOR_MEMORY_PATTERN").as_deref(),
            Ok("stock" | "off")
        ) {
            return None;
        }
        let read = NEXT_READ.fetch_add(1, Ordering::Relaxed);
        Some(Self(READ.with(|active| active.replace(read))))
    }
}

impl Drop for ReadScope {
    fn drop(&mut self) {
        READ.with(|active| active.set(self.0));
    }
}

pub(crate) struct DetectorScope(bool);

impl DetectorScope {
    pub(crate) fn begin() -> Self {
        Self(IN_DETECTOR.with(|active| active.replace(READ.with(Cell::get) != 0)))
    }
}

impl Drop for DetectorScope {
    fn drop(&mut self) {
        IN_DETECTOR.with(|active| active.set(self.0));
    }
}

pub(crate) fn detector_session(phase: &'static str) {
    if IN_DETECTOR.with(Cell::get) {
        sample(phase);
    }
}

pub(crate) fn geometry(width: u32, height: u32) {
    let read = READ.with(Cell::get);
    if read != 0 {
        tracing::debug!(read, width, height, "proof6090 phase geometry");
    }
}

pub(crate) fn sample(phase: &'static str) {
    let read = READ.with(Cell::get);
    if read == 0 {
        return;
    }
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return;
    };
    let kib = |key| -> Option<u64> {
        status.lines().find_map(|line| {
            let mut fields = line.strip_prefix(key)?.split_whitespace();
            let value = fields.next()?.parse().ok()?;
            (fields.next()? == "kB").then_some(value)
        })
    };
    if let (Some(rss_kib), Some(hwm_kib)) = (kib("VmRSS:"), kib("VmHWM:")) {
        tracing::debug!(read, phase, rss_kib, hwm_kib, "proof6090 phase memory");
    }
}

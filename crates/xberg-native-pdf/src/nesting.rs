//! A bound on following objects that may contain themselves.

thread_local! {
    /// (current depth, steps taken since the outermost one began).
    static NESTING: std::cell::Cell<(u32, u32)> = const { std::cell::Cell::new((0, 0)) };
}

/// Real functions, colour spaces and destinations nest two or three deep.
const MAX_DEPTH: u32 = 32;

/// Nested steps one outermost object may take in all: a function that lists itself twice doubles
/// its steps at every level, which the depth bound alone would let run to 2^32.
const MAX_STEPS: u32 = 4096;

/// One level of nesting, released on drop.
pub(crate) struct NestingGuard(());

impl NestingGuard {
    /// `None` past [`MAX_DEPTH`] or [`MAX_STEPS`]; the caller then falls back.
    pub(crate) fn enter() -> Option<Self> {
        let (depth, steps) = NESTING.get();
        let steps = if depth == 0 { 0 } else { steps };
        if depth >= MAX_DEPTH || steps >= MAX_STEPS {
            tracing::debug!(target: crate::LOG_TARGET_ROOT, "an object that contains itself is not followed further");
            return None;
        }
        NESTING.set((depth + 1, steps + 1));
        Some(Self(()))
    }
}

impl Drop for NestingGuard {
    fn drop(&mut self) {
        let (depth, steps) = NESTING.get();
        NESTING.set((depth.saturating_sub(1), steps));
    }
}

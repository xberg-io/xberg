//! Typed diagnostics for work that completed with something missing or degraded.
//!
//! Every warning and error event the engine emits is also handed to the [`collect`] call that is
//! active on the emitting thread, so a caller reads them from the return value without installing
//! a `tracing` subscriber. The `tracing` events are emitted either way.

use std::cell::RefCell;

// The parsers record into these; `extractors` re-exports both. ~keep
#[doc(hidden)]
pub mod recovery_tally;
#[doc(hidden)]
pub mod warnings;

/// Past this many entries a collection counts further diagnostics instead of keeping them, except
/// the first of each kind that reports lost output.
const MAX_DIAGNOSTICS: usize = 1000;
/// How far back an identical diagnostic is collapsed into the earlier one. One malformed font can
/// warn once per glyph run. ~keep
const REPEAT_WINDOW: usize = 16;

/// What a diagnostic means for the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RenderDiagnosticKind {
    /// Glyph ink is missing: a glyph was dropped, or its font could not be found or loaded.
    GlyphLoss,
    /// An image or image mask, XObject or inline, could not be drawn, so its region is blank.
    ImageSkipped,
    /// Any other warning or error.
    Other,
}

/// One warning or error raised while [`collect`] was running.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RenderDiagnostic {
    /// What the diagnostic means for the output.
    pub kind: RenderDiagnosticKind,
    /// The engine operation that raised it, where the event names one.
    pub operation: Option<&'static str>,
    /// The event's message.
    pub message: String,
}

impl RenderDiagnostic {
    fn new(operation: Option<&'static str>, message: String) -> Self {
        let kind = match operation {
            Some("render_glyph" | "resolve_font" | "load_render_font" | "load_cjk_fallback") => {
                RenderDiagnosticKind::GlyphLoss
            }
            Some("render_image" | "decode_separation_image_mask") => RenderDiagnosticKind::ImageSkipped,
            _ => RenderDiagnosticKind::Other,
        };
        Self {
            kind,
            operation,
            message,
        }
    }
}

#[derive(Default)]
struct Frame {
    diagnostics: Vec<RenderDiagnostic>,
    dropped: usize,
}

impl Frame {
    fn push(&mut self, diagnostic: RenderDiagnostic) {
        if self
            .diagnostics
            .iter()
            .rev()
            .take(REPEAT_WINDOW)
            .any(|seen| *seen == diagnostic)
        {
            return;
        }
        // A caller reads losses from `kind`, so a full collection still takes the first of each. ~keep
        let first_of_its_loss = || {
            diagnostic.kind != RenderDiagnosticKind::Other
                && !self.diagnostics.iter().rev().any(|seen| seen.kind == diagnostic.kind)
        };
        if self.diagnostics.len() < MAX_DIAGNOSTICS || first_of_its_loss() {
            self.diagnostics.push(diagnostic);
        } else {
            self.dropped += 1;
        }
    }

    fn into_diagnostics(mut self) -> Vec<RenderDiagnostic> {
        if self.dropped > 0 {
            self.diagnostics.push(RenderDiagnostic::new(
                None,
                format!(
                    "diagnostics_truncated: {} further diagnostics were dropped after the {MAX_DIAGNOSTICS}-entry cap",
                    self.dropped
                ),
            ));
        }
        self.diagnostics
    }
}

thread_local! {
    /// Open [`collect`] frames of this thread, innermost last.
    static FRAMES: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
}

/// The innermost open frame. Dropping it, as a panic in the collected closure does, closes the
/// frame into its parent.
struct FrameGuard;

impl FrameGuard {
    /// Close the frame without handing it to the parent.
    fn close(self) -> Frame {
        std::mem::forget(self);
        pop_frame()
    }
}

impl Drop for FrameGuard {
    fn drop(&mut self) {
        merge_into_current(&pop_frame());
    }
}

fn open_frame() -> FrameGuard {
    FRAMES.with(|frames| frames.borrow_mut().push(Frame::default()));
    FrameGuard
}

fn pop_frame() -> Frame {
    FRAMES.with(|frames| frames.borrow_mut().pop().unwrap_or_default())
}

fn merge_into_current(frame: &Frame) {
    FRAMES.with(|frames| {
        if let Some(current) = frames.borrow_mut().last_mut() {
            for diagnostic in &frame.diagnostics {
                current.push(diagnostic.clone());
            }
            current.dropped += frame.dropped;
        }
    });
}

/// Run `f` and also return the diagnostics the engine raised on this thread meanwhile.
///
/// Calls nest: an outer collection also receives what an inner one collected. Work that `f` hands
/// to another thread is not observed.
pub fn collect<T>(f: impl FnOnce() -> T) -> (T, Vec<RenderDiagnostic>) {
    let guard = open_frame();
    let value = f();
    let frame = guard.close();
    merge_into_current(&frame);
    (value, frame.into_diagnostics())
}

/// The diagnostics of one attempt at a piece of work, held back from the enclosing collection until
/// the attempt's result is used. Dropping it discards them; their `tracing` events have been
/// emitted already.
#[must_use]
pub(crate) struct Attempt(Frame);

impl Attempt {
    /// Hand the diagnostics to the enclosing collection.
    pub(crate) fn keep(self) {
        merge_into_current(&self.0);
    }
}

/// Run `f`, holding its diagnostics apart from the enclosing collection.
pub(crate) fn attempt<T>(f: impl FnOnce() -> T) -> (T, Attempt) {
    let guard = open_frame();
    let value = f();
    (value, Attempt(guard.close()))
}

/// Add a diagnostic to the active collection. Without one, `message` is not evaluated.
pub(crate) fn record(operation: Option<&'static str>, message: impl FnOnce() -> String) {
    if FRAMES.with(|frames| frames.borrow().is_empty()) {
        return;
    }
    // Formatted outside the borrow: a `Display` impl may itself raise a diagnostic. ~keep
    let diagnostic = RenderDiagnostic::new(operation, message());
    FRAMES.with(|frames| {
        if let Some(frame) = frames.borrow_mut().last_mut() {
            frame.push(diagnostic);
        }
    });
}

/// Reads the `operation` and message out of `tracing` event syntax and records them.
///
/// The state in front of the input is `[operation] [message field]`. A `message` field replaces the
/// literal, as it does for a subscriber that reads the event's `message`.
macro_rules! record_event {
    (@named operation $value:ident [$operation:expr] $($rest:tt)*) => {
        $crate::diagnostics::record_event!([::core::option::Option::Some($value)] $($rest)*)
    };
    (@named $other:ident $value:ident [$operation:expr] $($rest:tt)*) => {
        $crate::diagnostics::record_event!([$operation] $($rest)*)
    };
    ([$operation:expr] [$($field:expr)?] $format:literal $(, $($argument:tt)*)?) => {
        $crate::diagnostics::record($operation, || {
            $crate::diagnostics::message_or!([$($field)?] $format $(, $($argument)*)?)
        })
    };
    ([$operation:expr] $field:tt target: $target:expr, $($rest:tt)*) => {
        $crate::diagnostics::record_event!([$operation] $field $($rest)*)
    };
    ([$operation:expr] $field:tt operation = $value:expr, $($rest:tt)*) => {
        $crate::diagnostics::record_event!([::core::option::Option::Some($value)] $field $($rest)*)
    };
    ([$operation:expr] $field:tt message = $value:expr, $($rest:tt)*) => {
        $crate::diagnostics::record_event!([$operation] [$value] $($rest)*)
    };
    // The `?` and `%` arms come first: an `expr` matcher that meets either sigil is a hard error. ~keep
    ([$operation:expr] $field:tt $name:ident = ?$value:expr, $($rest:tt)*) => {
        $crate::diagnostics::record_event!([$operation] $field $($rest)*)
    };
    ([$operation:expr] $field:tt $name:ident = %$value:expr, $($rest:tt)*) => {
        $crate::diagnostics::record_event!([$operation] $field $($rest)*)
    };
    ([$operation:expr] $field:tt $name:ident = $value:expr, $($rest:tt)*) => {
        $crate::diagnostics::record_event!([$operation] $field $($rest)*)
    };
    ([$operation:expr] $field:tt ?$name:ident, $($rest:tt)*) => {
        $crate::diagnostics::record_event!([$operation] $field $($rest)*)
    };
    ([$operation:expr] $field:tt %$name:ident, $($rest:tt)*) => {
        $crate::diagnostics::record_event!([$operation] $field $($rest)*)
    };
    ([$operation:expr] $field:tt $name:ident, $($rest:tt)*) => {
        $crate::diagnostics::record_event!(@named $name $name [$operation] $field $($rest)*)
    };
}

macro_rules! message_or {
    ([$field:expr] $($format:tt)*) => {
        ::std::string::ToString::to_string(&$field)
    };
    ([] $($format:tt)*) => {
        ::std::fmt::format(::std::format_args!($($format)*))
    };
}

/// `tracing::warn!` that also records a [`RenderDiagnostic`]. Every warning of this crate goes
/// through it.
macro_rules! diag_warn {
    ($($event:tt)*) => {{
        $crate::diagnostics::record_event!([::core::option::Option::None] [] $($event)*);
        ::tracing::warn!($($event)*);
    }};
}

/// [`diag_warn!`] at ERROR level.
macro_rules! diag_error {
    ($($event:tt)*) => {{
        $crate::diagnostics::record_event!([::core::option::Option::None] [] $($event)*);
        ::tracing::error!($($event)*);
    }};
}

pub(crate) use {diag_error, diag_warn, message_or, record_event};

#[cfg(test)]
mod tests {
    use super::*;

    fn warn_named(operation: &'static str, detail: u32) {
        diag_warn!(
            target: crate::LOG_TARGET_ROOT,
            operation,
            error_code = %"code",
            error_offset = ?Some(detail),
            "shorthand {detail}"
        );
    }

    #[test]
    fn every_event_syntax_is_recorded_with_its_operation_and_message() {
        let overriding = String::from("from the field");
        let ((), diagnostics) = collect(|| {
            warn_named("render_glyph", 7);
            diag_warn!(operation = "render_image", count = 2_usize, "literal operation");
            diag_error!("positional {} {}", 1, "two",);
            diag_warn!(operation = "load_render_font", message = overriding, "replaced");
        });
        let seen: Vec<_> = diagnostics
            .iter()
            .map(|diagnostic| (diagnostic.kind, diagnostic.operation, diagnostic.message.as_str()))
            .collect();
        assert_eq!(
            seen,
            [
                (RenderDiagnosticKind::GlyphLoss, Some("render_glyph"), "shorthand 7"),
                (
                    RenderDiagnosticKind::ImageSkipped,
                    Some("render_image"),
                    "literal operation"
                ),
                (RenderDiagnosticKind::Other, None, "positional 1 two"),
                (
                    RenderDiagnosticKind::GlyphLoss,
                    Some("load_render_font"),
                    "from the field"
                ),
            ]
        );
    }

    #[test]
    fn a_message_is_not_formatted_without_a_collection() {
        record(None, || panic!("formatted with no active collection"));
    }

    #[test]
    fn an_outer_collection_receives_what_an_inner_one_collected() {
        let (inner, outer) = collect(|| {
            record(None, || "before".to_string());
            collect(|| record(None, || "inside".to_string())).1
        });
        let messages = |list: &[RenderDiagnostic]| list.iter().map(|d| d.message.clone()).collect::<Vec<_>>();
        assert_eq!(messages(&inner), ["inside"]);
        assert_eq!(messages(&outer), ["before", "inside"]);
    }

    #[test]
    fn a_panic_closes_its_frame() {
        let ((), outer) = collect(|| {
            let panicked = std::panic::catch_unwind(|| {
                collect(|| {
                    record(None, || "raised before the panic".to_string());
                    panic!("stop");
                })
            });
            assert!(panicked.is_err());
            record(None, || "after".to_string());
        });
        assert_eq!(outer.len(), 2, "{outer:?}");
        assert_eq!(FRAMES.with(|frames| frames.borrow().len()), 0);
    }

    #[test]
    fn repeats_collapse_and_the_overflow_is_counted() {
        let ((), diagnostics) = collect(|| {
            for _ in 0..3 {
                record(None, || "same".to_string());
            }
            for index in 0..MAX_DIAGNOSTICS + 4 {
                record(None, || index.to_string());
            }
        });
        assert_eq!(diagnostics.len(), MAX_DIAGNOSTICS + 1);
        assert_eq!(diagnostics[0].message, "same");
        assert_eq!(diagnostics[1].message, "0");
        assert_eq!(
            diagnostics[MAX_DIAGNOSTICS].message,
            "diagnostics_truncated: 5 further diagnostics were dropped after the 1000-entry cap"
        );
    }

    #[test]
    fn a_full_collection_still_keeps_the_first_of_each_loss_kind() {
        let ((), diagnostics) = collect(|| {
            for index in 0..MAX_DIAGNOSTICS + 2 {
                record(None, || index.to_string());
            }
            let ((), _) = collect(|| {
                record(Some("render_glyph"), || "first glyph".to_string());
                record(Some("render_glyph"), || "second glyph".to_string());
                record(Some("render_image"), || "first image".to_string());
            });
        });
        let losses: Vec<_> = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.kind != RenderDiagnosticKind::Other)
            .map(|diagnostic| (diagnostic.kind, diagnostic.message.as_str()))
            .collect();
        assert_eq!(
            losses,
            [
                (RenderDiagnosticKind::GlyphLoss, "first glyph"),
                (RenderDiagnosticKind::ImageSkipped, "first image"),
            ]
        );
        assert_eq!(diagnostics.len(), MAX_DIAGNOSTICS + 3);
        assert_eq!(
            diagnostics[MAX_DIAGNOSTICS + 2].message,
            "diagnostics_truncated: 3 further diagnostics were dropped after the 1000-entry cap"
        );
    }

    #[test]
    fn an_attempt_reaches_the_enclosing_collection_only_when_kept() {
        let ((), outer) = collect(|| {
            let ((), discarded) = attempt(|| {
                collect(|| record(None, || "discarded".to_string()));
            });
            drop(discarded);
            let ((), kept) = attempt(|| record(None, || "kept".to_string()));
            kept.keep();
        });
        let messages: Vec<_> = outer.iter().map(|diagnostic| diagnostic.message.as_str()).collect();
        assert_eq!(messages, ["kept"]);
    }

    #[test]
    fn every_warning_and_error_site_records_a_diagnostic() {
        // `logging.rs` holds exported macros that emit under the caller's own target. ~keep
        const EXEMPT: [&str; 2] = ["diagnostics.rs", "pipeline/logging.rs"];
        const DIRECT: [&str; 5] = [
            "tracing::warn!(",
            "tracing::error!(",
            "tracing::event!(",
            "extract_log_warn!(",
            "extract_log_error!(",
        ];
        fn visit(directory: &std::path::Path, root: &std::path::Path, scanned: &mut usize, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(directory).expect("source directory") {
                let path = entry.expect("source entry").path();
                let relative = path
                    .strip_prefix(root)
                    .expect("under src")
                    .to_string_lossy()
                    .replace('\\', "/");
                let is_test = relative.split('/').any(|part| part == "tests" || part == "tests.rs")
                    || relative.ends_with("_tests.rs");
                if path.is_dir() {
                    visit(&path, root, scanned, found);
                } else if relative.ends_with(".rs") && !is_test && !EXEMPT.contains(&relative.as_str()) {
                    *scanned += 1;
                    let source = std::fs::read_to_string(&path).expect("source file");
                    for (number, line) in source.lines().enumerate() {
                        let line = line.trim_start();
                        if !line.starts_with("//") && DIRECT.iter().any(|needle| line.contains(needle)) {
                            found.push(format!("{relative}:{}", number + 1));
                        }
                    }
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let (mut scanned, mut found) = (0, Vec::new());
        visit(&root, &root, &mut scanned, &mut found);
        assert!(scanned > 100, "only {scanned} source files scanned");
        assert!(found.is_empty(), "use diag_warn!/diag_error! at: {found:?}");
    }
}

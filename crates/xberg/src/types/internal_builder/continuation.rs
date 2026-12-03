//! Join policy for a wrapped remainder appended to an already-pushed element.

/// How a continuation joins to the text before it.
pub(super) struct ContinuationJoin {
    pub(super) separator: &'static str,
    pub(super) welded: bool,
}

/// Join a wrapped continuation the way the PDF line-wrap policy classifies the break: a genuine
/// word wrap drops the hyphen, a lexical or suspended hyphen stays, and any other boundary keeps
/// one space.
#[cfg(feature = "pdf")]
pub(super) fn continuation_join(left: &str, right: &str) -> ContinuationJoin {
    use crate::pdf::structure::pipeline::{HyphenWitnesses, WrapHyphen, classify_wrap};

    match classify_wrap(left.trim_end(), right, &HyphenWitnesses::default()) {
        WrapHyphen::Weld => ContinuationJoin {
            separator: "",
            welded: true,
        },
        WrapHyphen::KeepHyphen => ContinuationJoin {
            separator: "",
            welded: false,
        },
        WrapHyphen::NotApplicable => ContinuationJoin {
            separator: boundary_separator(left),
            welded: false,
        },
    }
}

/// Without the PDF line-wrap policy, the historical rule applies: a trailing hyphen before a
/// lowercase letter joins the halves.
#[cfg(not(feature = "pdf"))]
pub(super) fn continuation_join(left: &str, right: &str) -> ContinuationJoin {
    let welded = left.trim_end().ends_with('-') && right.starts_with(char::is_lowercase);
    ContinuationJoin {
        separator: if welded { "" } else { boundary_separator(left) },
        welded,
    }
}

fn boundary_separator(left: &str) -> &'static str {
    if left.is_empty() || left.ends_with(char::is_whitespace) {
        ""
    } else {
        " "
    }
}

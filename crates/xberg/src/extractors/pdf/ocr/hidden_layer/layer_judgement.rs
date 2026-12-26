//! Judge an invisible text layer against the page picture's OCR read.

use crate::core::config::OcrQualityThresholds;

/// Largest percentage of an invisible layer's words that a confident OCR read may repeat while the
/// read still replaces the layer. Measured on NACA 1135 p25, whose junk layer shared 9% of its
/// words with its OCR read while its strings ran together; the other audited NACA 1135 layers share 47% or
/// more (57% to 70% for all but p53).
const MAX_REPLACEABLE_LAYER_OVERLAP_PERCENT: usize = 15;
/// A layer shorter than this many words is too small to call a different text rather than a
/// spelling variant: a stamp or a page number.
const MIN_JUDGED_LAYER_WORDS: usize = 20;

/// Largest percentages of the read's words, and of a long invisible layer's own words, that the two may
/// share while a confident read still replaces the layer. Such a layer lacks most of its page and has much
/// of the rest wrong. Of the audited NACA 1135 pages, p25 shares 22% of the read and 51% of its own words
/// (#4816); every other page shares 29% or more of the read. The read must print each cell once: repeated
/// cells (#5153) make it longer and the share smaller. ~keep
const MAX_REPLACEABLE_SHARE_OF_READ_PERCENT: usize = 25;
const MAX_REPLACEABLE_LONG_LAYER_OVERLAP_PERCENT: usize = 60;
/// A layer shorter than this many words says too little about the page for those shares. ~keep
const MIN_LONG_LAYER_WORDS: usize = 200;

/// The share of an invisible layer's words that must lie on a word of the read for the layer to be a
/// transcript of the picture and not a text of its own. ~keep
const MIN_TRANSCRIPT_ALIGNMENT: f64 = 0.4;

/// The share of the read's words, or of its letters and digits, that a displaced or re-set invisible layer must hold for it to
/// be a transcript of the picture rather than a short label laid over it. ~keep
const MIN_PAGE_SIZED_LAYER_SHARE_PERCENT: usize = 50;

/// Under this share of the read's words, an invisible layer leaves its page nearly empty. The pages that a
/// table read repairs held 2 to 9 words in 100. ~keep
const SHORT_LAYER_SHARE_PERCENT: usize = 10;

/// A word lowercased with its leading and trailing punctuation removed. Digits stay.
fn normalized(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()
}

/// The words of a text that hold a letter or a digit, or `None` for more than [`super::MAX_OPERATORS`] of
/// them. The marks of a Markdown table are no words, so they do not count.
fn normalized_words(text: &str) -> Option<Vec<String>> {
    let words: Vec<_> = text
        .split_whitespace()
        .map(normalized)
        .filter(|word| !word.is_empty())
        .take(super::MAX_OPERATORS + 1)
        .collect();
    (words.len() <= super::MAX_OPERATORS).then_some(words)
}

fn letters_and_digits(words: &[String]) -> usize {
    words
        .iter()
        .map(|word| word.chars().filter(|c| c.is_alphanumeric()).count())
        .sum()
}

/// Whether an OCR read and an invisible layer share so few words that the read may replace the layer:
/// they are nearly disjoint, or a long layer lacks most of the read. The layer must already be proven
/// invisible and the read confident; this judges only the overlap, on normalized words, and only for a
/// layer of at least [`MIN_JUDGED_LAYER_WORDS`] of them.
///
/// The audit that precedes this accepts only unembedded simple Type1 fonts without a ToUnicode
/// map, so the layer is Latin text and whitespace tokenization is sound; CJK text cannot reach it.
pub(in crate::extractors::pdf::ocr) fn ocr_supersedes_disjoint_layer(native: &str, candidate: &str) -> bool {
    let (Some(native), Some(candidate)) = (normalized_words(native), normalized_words(candidate)) else {
        return false;
    };
    if native.len() < MIN_JUDGED_LAYER_WORDS || candidate.is_empty() {
        return false;
    }
    let mut available: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for word in &candidate {
        *available.entry(word).or_default() += 1;
    }
    let shared = native
        .iter()
        .filter(|word| {
            available.get_mut(word.as_str()).is_some_and(|count| {
                let present = *count > 0;
                *count = count.saturating_sub(1);
                present
            })
        })
        .count();
    shared * 100 <= native.len() * MAX_REPLACEABLE_LAYER_OVERLAP_PERCENT
        || (native.len() >= MIN_LONG_LAYER_WORDS
            && shared * 100 <= candidate.len() * MAX_REPLACEABLE_SHARE_OF_READ_PERCENT
            && shared * 100 <= native.len() * MAX_REPLACEABLE_LONG_LAYER_OVERLAP_PERCENT)
}

/// Whether the words of an invisible layer lie on the words of the read as a transcript of the picture
/// does. An unknown share (the read has no placed words) is no proof, so the layer stays.
pub(in crate::extractors::pdf::ocr) fn layer_is_transcript_of_picture(aligned_share: Option<f64>) -> bool {
    aligned_share.is_some_and(|share| share >= MIN_TRANSCRIPT_ALIGNMENT)
}

/// Whether an invisible layer holds at least half as many words, or letters and digits, as the picture's read. A junk
/// layer that stands in for the page's text is comparable in length to the read even when its lines are
/// displaced or its numbers run into one word, while a short label laid over a picture holds far fewer.
/// Unknown word counts and an empty read are no proof, so the layer stays.
pub(in crate::extractors::pdf::ocr) fn layer_is_page_sized(native: &str, read: &str) -> bool {
    let (Some(native), Some(read)) = (normalized_words(native), normalized_words(read)) else {
        return false;
    };
    let holds_half = |native: usize, read: usize| native * 100 >= read * MIN_PAGE_SIZED_LAYER_SHARE_PERCENT;
    !read.is_empty()
        && (holds_half(native.len(), read.len()) || holds_half(letters_and_digits(&native), letters_and_digits(&read)))
}

/// Whether an invisible layer holds so few of the read's words that the page prints nearly empty from it.
pub(in crate::extractors::pdf::ocr) fn layer_is_short(native: &str, read: &str) -> bool {
    let (Some(native), Some(read)) = (normalized_words(native), normalized_words(read)) else {
        return false;
    };
    native.len() * 100 < read.len() * SHORT_LAYER_SHARE_PERCENT
}

/// Whether a page's calibrated OCR score alone clears the default `min_ocr_mean_confidence`.
/// Replacing an invisible layer needs this even when the caller lowered or disabled the gate,
/// because the replaced text is discarded.
pub(in crate::extractors::pdf::ocr) fn confidence_clears_replacement_floor(score: Option<f64>) -> bool {
    score.is_some_and(|score| score >= OcrQualityThresholds::default().min_ocr_mean_confidence / 100.0)
}

/// Fragmentation is deliberately not a veto: a table of numbers is mostly short tokens.
pub(in crate::extractors::pdf::ocr) fn confident_read_replaces_layer(
    low_confidence: bool,
    dictionary_noise: bool,
    score: Option<f64>,
    native: &str,
    read: &str,
) -> bool {
    !low_confidence
        && !dictionary_noise
        && confidence_clears_replacement_floor(score)
        && ocr_supersedes_disjoint_layer(native, read)
}

/// Whether the language check judges the covering layer of a probed page plausible prose. Only a
/// covered page (`needed == Some(false)`) with layer text can be.
pub(in crate::extractors::pdf::ocr) fn layer_judged_plausible(
    needed: Option<bool>,
    layer_text: Option<&str>,
    thresholds: &OcrQualityThresholds,
) -> bool {
    needed == Some(false)
        && layer_text.is_some_and(|text| {
            let boundary = crate::types::PageBoundary {
                byte_start: 0,
                byte_end: text.len(),
                page_number: 1,
            };
            !crate::extractors::pdf::ocr::plausibility::scan_text_plausibility(
                text,
                Some(&[boundary]),
                None,
                thresholds,
            )
            .plausible
            .is_empty()
        })
}

/// The pages the OCR probe reads, from `(page index, coverage verdict, layer judged plausible)`.
pub(in crate::extractors::pdf::ocr) fn pages_to_probe(decisions: Vec<(usize, Option<bool>, bool)>) -> Vec<usize> {
    decisions
        .into_iter()
        .filter_map(|(index, needed, plausible)| {
            let probed = super::probes_page(needed, plausible);
            tracing::debug!(
                page = index + 1,
                ?needed,
                plausible,
                probed,
                "Hidden PDF text probe decision"
            );
            probed.then_some(index)
        })
        .collect()
}

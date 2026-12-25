//! Source-offset reconciliation for NER backends.
//!
//! Two problems live here, both of which caused PII to survive redaction:
//!
//! - **Windowing.** Every bundled NER model has a bounded input length. The
//!   GLiNER preprocessor silently truncates its input at
//!   `Parameters::max_length` words, so on a long document every entity past
//!   that point was never detected and the PII it covered was never redacted
//!   (xberg-io/xberg#262). [`split_into_windows`] cuts the source into
//!   overlapping windows that each fit the budget, and
//!   [`merge_windowed_entities`] folds the per-window detections back into
//!   source coordinates.
//! - **Occurrences.** A backend that reports a mention string without offsets
//!   (the LLM backend) must be resolved against the source. Resolving only the
//!   first hit leaves every later copy of the same mention in the output
//!   (xberg-io/xberg#200); [`entities_for_every_occurrence`] resolves all of
//!   them.
//!
//! Nothing here logs or formats the mention text itself — this module handles
//! PII and must not leak it into diagnostics.

use std::cmp::Ordering;
use std::collections::HashMap;
#[cfg(any(feature = "ner-onnx", feature = "ner-candle-backend"))]
use std::collections::HashSet;

use crate::types::entity::{Entity, EntityCategory};

/// Word-token budget for one GLiNER inference window.
///
/// Mirrors `xberg_gliner::Parameters::max_length`'s default. Callers should
/// pass the value their `Parameters` actually carry and fall back to this.
pub const GLINER_WINDOW_TOKENS: usize = 512;

/// Token overlap between adjacent windows.
///
/// A mention straddling a window edge is only detectable if some window
/// contains it whole; the overlap must therefore be comfortably wider than the
/// longest span the model can emit (`Parameters::max_width`, 12 words by
/// default).
pub const GLINER_WINDOW_OVERLAP_TOKENS: usize = 64;

/// One inference window and where it starts in the source text.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(alef, alef(skip))]
pub struct TextWindow {
    /// Byte offset of `text` within the source string.
    pub byte_offset: usize,
    /// The window's own text.
    pub text: String,
}

/// True for characters the GLiNER word splitter folds into a single token.
fn is_word_char(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// Byte spans of the word tokens in `text`.
///
/// Approximates the GLiNER splitter regex (`\w+(?:[-_]\w+)*|\S`): a run of word
/// characters is one token and any other non-whitespace character is a token on
/// its own. Hyphen-joined words count as three tokens here where GLiNER counts
/// one, which makes the window budget conservative — windows come out slightly
/// shorter than the model limit, never longer.
fn token_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut characters = text.char_indices().peekable();

    while let Some((index, character)) = characters.next() {
        if character.is_whitespace() {
            continue;
        }
        if !is_word_char(character) {
            spans.push((index, index + character.len_utf8()));
            continue;
        }
        let mut end = index + character.len_utf8();
        while let Some(&(next_index, next_character)) = characters.peek() {
            if !is_word_char(next_character) {
                break;
            }
            end = next_index + next_character.len_utf8();
            characters.next();
        }
        spans.push((index, end));
    }

    spans
}

/// Number of word tokens [`split_into_windows`] counts in `text`.
#[cfg(any(feature = "ner-onnx", feature = "ner-candle-backend"))]
pub(crate) fn token_count(text: &str) -> usize {
    token_spans(text).len()
}

/// Narrow a GLiNER byte offset to the `u32` the entity type carries.
///
/// `text` is only used for its length: the matched span is the PII this
/// pipeline exists to hide, so it must never reach an error message, a log
/// line, or telemetry.
#[cfg(any(feature = "ner-onnx", feature = "ner-candle-backend", test))]
pub(crate) fn checked_offset_to_u32(offset: usize, field: &str, text: &str, class: &str) -> crate::Result<u32> {
    u32::try_from(offset).map_err(|error| {
        let span_len = text.len();
        crate::XbergError::validation_with_source(
            format!(
                "GLiNER returned {field} offset {offset} for class '{class}' in a {span_len}-byte span, \
                 which exceeds the u32 entity offset limit"
            ),
            error,
        )
    })
}

/// Split `text` into overlapping windows of at most `window_tokens` word tokens.
///
/// Returns an empty vector when `text` holds no word tokens at all. Every
/// window starts and ends on a token boundary, so no mention is ever cut in
/// half by the split itself; `overlap_tokens` then guarantees that a mention
/// near a boundary is still contained whole in one of the two windows.
#[cfg_attr(alef, alef(skip))]
pub fn split_into_windows(text: &str, window_tokens: usize, overlap_tokens: usize) -> Vec<TextWindow> {
    let tokens = token_spans(text);
    if tokens.is_empty() {
        return Vec::new();
    }

    let window_tokens = window_tokens.max(1);
    let overlap_tokens = overlap_tokens.min(window_tokens - 1);
    let step = window_tokens - overlap_tokens;

    let mut windows = Vec::new();
    let mut first_token = 0usize;
    loop {
        let last_token = (first_token + window_tokens).min(tokens.len());
        let start_byte = tokens[first_token].0;
        let end_byte = tokens[last_token - 1].1;
        windows.push(TextWindow {
            byte_offset: start_byte,
            text: text[start_byte..end_byte].to_string(),
        });
        if last_token >= tokens.len() {
            break;
        }
        first_token += step;
    }

    windows
}

/// Most characters shared by the two pieces of a word token that is cut because it does not fit.
#[cfg(any(feature = "ner-onnx", feature = "ner-candle-backend"))]
const SPLIT_TOKEN_OVERLAP_CHARS: usize = 32;

/// Run `infer` over overlapping windows of `text` and merge the results into `text` coordinates.
///
/// A window for which `infer` fails with an error `too_long` accepts is split in half and retried,
/// down to pieces of one word token. A single character that still does not fit returns that error,
/// which happens when the label prompt alone is over the limit.
#[cfg(any(feature = "ner-onnx", feature = "ner-candle-backend"))]
pub(crate) fn detect_windowed<E>(
    text: &str,
    window_tokens: usize,
    infer: &mut dyn FnMut(&str) -> std::result::Result<Vec<Entity>, E>,
    too_long: fn(&E) -> bool,
) -> std::result::Result<Vec<Entity>, E> {
    let mut window_offsets = Vec::new();
    let mut per_window = Vec::new();
    let mut pending = vec![(0usize, text.to_string(), window_tokens)];
    let mut tried = HashSet::new();

    while let Some((base, piece, budget)) = pending.pop() {
        // A retried window is small, so it shares half of itself to keep a mention of several words whole. ~keep
        let shared = if budget < window_tokens { budget / 2 } else { budget / 4 };
        let overlap = GLINER_WINDOW_OVERLAP_TOKENS.min(shared);
        for window in split_into_windows(&piece, budget, overlap) {
            let offset = base + window.byte_offset;
            // Overlapping pieces produce the same window again; retrying it at every level grows without bound. ~keep
            if !tried.insert((offset, window.text.len())) {
                continue;
            }
            match infer(&window.text) {
                Ok(entities) => {
                    window_offsets.push(offset);
                    per_window.push(entities);
                }
                Err(error) if too_long(&error) => {
                    // Halve what the window holds, not the budget, so a retry is always shorter. ~keep
                    let half = budget.min(token_count(&window.text)) / 2;
                    if half > 0 {
                        pending.push((offset, window.text, half));
                        continue;
                    }
                    // One word token, such as an encoded blob or unspaced script: cut it by characters. ~keep
                    let Some(pieces) = split_token(&window.text) else {
                        return Err(error);
                    };
                    pending.extend(pieces.map(|(start, piece)| (offset + start, piece.to_string(), 1)));
                }
                Err(error) => return Err(error),
            }
        }
    }

    Ok(merge_windowed_entities(&window_offsets, per_window))
}

/// Two overlapping pieces of `token`, each shorter than it, with their byte offsets in it.
/// `None` when `token` is a single character.
#[cfg(any(feature = "ner-onnx", feature = "ner-candle-backend"))]
fn split_token(token: &str) -> Option<[(usize, &str); 2]> {
    let boundaries: Vec<usize> = token
        .char_indices()
        .map(|(index, _)| index)
        .chain([token.len()])
        .collect();
    let characters = boundaries.len() - 1;
    if characters < 2 {
        return None;
    }
    let middle = characters / 2;
    let overlap = (characters / 8).min(SPLIT_TOKEN_OVERLAP_CHARS);
    let second = boundaries[middle - overlap];
    Some([(0, &token[..boundaries[middle + overlap]]), (second, &token[second..])])
}

/// Fold per-window detections back into a single source-coordinate stream.
///
/// `window_offsets` and `per_window` are parallel: `per_window[i]` holds the
/// entities detected in the window starting at `window_offsets[i]`. Entities
/// are shifted into source coordinates, sorted, and deduplicated — the overlap
/// region between adjacent windows otherwise reports the same mention twice.
///
/// Within one category, a span is reported when it ends after every earlier one,
/// or starts at or after the end of the last span that stood apart this way; any
/// other span lies inside an earlier one and is dropped. Where reported spans
/// partly overlap, one more span covering the whole chain is added, with the
/// earliest span's confidence: redaction searches for each reported text, so both
/// the whole mention and its parts stay searchable. The result can therefore hold
/// overlapping spans, the covering span first. Spans that cannot be expressed as
/// `u32` source offsets are dropped rather than reported wrong.
#[cfg_attr(alef, alef(skip))]
pub fn merge_windowed_entities(window_offsets: &[usize], per_window: Vec<Vec<Entity>>) -> Vec<Entity> {
    let mut all: Vec<Entity> = Vec::new();

    for (offset, entities) in window_offsets.iter().zip(per_window) {
        for mut entity in entities {
            let start = offset.saturating_add(entity.start as usize);
            let end = offset.saturating_add(entity.end as usize);
            let (Ok(start), Ok(end)) = (u32::try_from(start), u32::try_from(end)) else {
                continue;
            };
            entity.start = start;
            entity.end = end;
            all.push(entity);
        }
    }

    all.sort_by(source_order);

    let mut runs: HashMap<EntityCategory, Run> = HashMap::new();
    let mut kept: Vec<Entity> = Vec::with_capacity(all.len());
    for entity in all {
        let Some(run) = runs.get_mut(&entity.category) else {
            runs.insert(entity.category.clone(), Run::starting_with(&entity));
            kept.push(entity);
            continue;
        };
        let distinct = entity.start >= run.distinct_end;
        let reaches_further = entity.end > run.cover.end;
        if !(distinct || reaches_further) {
            continue;
        }
        if distinct {
            run.distinct_end = entity.end;
        }
        if reaches_further {
            if entity.start < run.cover.end && extend_over(&mut run.cover, &entity) {
                match run.cover_index {
                    Some(index) => kept[index] = run.cover.clone(),
                    None => {
                        run.cover_index = Some(kept.len());
                        kept.push(run.cover.clone());
                    }
                }
            } else {
                run.cover = entity.clone();
                run.cover_index = None;
            }
        }
        kept.push(entity);
    }

    kept.sort_by(source_order);
    kept
}

/// Ascending start, then the longer span first.
fn source_order(a: &Entity, b: &Entity) -> Ordering {
    a.start
        .cmp(&b.start)
        .then((b.end.saturating_sub(b.start)).cmp(&(a.end.saturating_sub(a.start))))
}

/// The latest chain of overlapping spans of one category.
struct Run {
    /// One span over the whole chain.
    cover: Entity,
    /// Where `cover` sits in the output once it is longer than any single reported span.
    cover_index: Option<usize>,
    /// End of the latest span that started at or after the previous value of this field.
    distinct_end: u32,
}

impl Run {
    fn starting_with(entity: &Entity) -> Self {
        Self {
            cover: entity.clone(),
            cover_index: None,
            distinct_end: entity.end,
        }
    }
}

/// Extend `kept` to the end of `next`, which starts inside it and ends after it.
///
/// Returns `false`, leaving `kept` unchanged, when either text is not as long as
/// its span, since the joined text could then not be assembled.
fn extend_over(kept: &mut Entity, next: &Entity) -> bool {
    let described =
        |entity: &Entity| entity.end.checked_sub(entity.start).map(|len| len as usize) == Some(entity.text.len());
    if !(described(kept) && described(next)) {
        return false;
    }
    let Some(tail) = next.text.get((kept.end - next.start) as usize..) else {
        return false;
    };
    kept.text.push_str(tail);
    kept.end = next.end;
    true
}

/// Resolve `mention` into one [`Entity`] per occurrence in `text`.
///
/// Backends that report a mention without offsets must not stop at the first
/// hit: redacting only the first occurrence leaves every later copy of the same
/// PII in the output (xberg-io/xberg#200). Occurrences are non-overlapping and
/// returned in ascending byte order; an empty mention yields nothing.
#[cfg_attr(alef, alef(skip))]
pub fn entities_for_every_occurrence(
    text: &str,
    mention: &str,
    category: EntityCategory,
    confidence: Option<f32>,
) -> Vec<Entity> {
    if mention.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    for (start, matched) in text.match_indices(mention) {
        let (Ok(start), Ok(end)) = (u32::try_from(start), u32::try_from(start + matched.len())) else {
            continue;
        };
        out.push(Entity {
            category: category.clone(),
            text: mention.to_string(),
            start,
            end,
            confidence,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(start: u32, end: u32, text: &str) -> Entity {
        Entity {
            category: EntityCategory::Person,
            text: text.to_string(),
            start,
            end,
            confidence: None,
        }
    }

    #[test]
    fn checked_offset_conversion_rejects_u32_overflow() {
        let offset = u32::MAX as usize + 1;
        let err = checked_offset_to_u32(offset, "start", "Alice", "person").expect_err("overflow must fail");

        match err {
            crate::XbergError::Validation { message, source } => {
                assert!(message.contains("GLiNER returned start offset"));
                assert!(message.contains("exceeds the u32 entity offset limit"));
                assert!(source.is_some());
            }
            other => panic!("expected validation error, got {other:?}"),
        }
    }

    #[test]
    fn token_spans_splits_words_and_punctuation() {
        assert_eq!(token_spans("Ada, Bob"), vec![(0, 3), (3, 4), (5, 8)]);
    }

    #[test]
    fn token_spans_is_empty_for_whitespace_only_text() {
        assert!(token_spans("  \n\t ").is_empty());
    }

    #[test]
    fn split_into_windows_returns_single_window_when_text_fits() {
        let windows = split_into_windows("Ada Lovelace works here", 512, 64);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].byte_offset, 0);
        assert_eq!(windows[0].text, "Ada Lovelace works here");
    }

    #[test]
    fn split_into_windows_covers_every_token_past_the_budget() {
        let text = (0..50).map(|index| format!("w{index}")).collect::<Vec<_>>().join(" ");
        let windows = split_into_windows(&text, 10, 2);

        assert!(windows.len() > 1, "long text must be windowed");
        assert_eq!(windows[0].byte_offset, 0);
        let last = windows.last().expect("at least one window");
        assert!(
            last.text.ends_with("w49"),
            "final window must reach the end of the source: {}",
            last.text
        );
        for window in &windows {
            assert_eq!(
                &text[window.byte_offset..window.byte_offset + window.text.len()],
                window.text,
                "window byte_offset must locate its own text in the source"
            );
        }
    }

    #[test]
    fn split_into_windows_overlaps_adjacent_windows() {
        let text = (0..30).map(|index| format!("w{index}")).collect::<Vec<_>>().join(" ");
        let windows = split_into_windows(&text, 10, 3);
        assert!(windows.len() >= 3);
        assert!(
            windows[1].byte_offset < windows[0].byte_offset + windows[0].text.len(),
            "window 1 must start before window 0 ends"
        );
    }

    #[test]
    fn merge_windowed_entities_shifts_into_source_coordinates() {
        let merged = merge_windowed_entities(&[0, 100], vec![vec![person(0, 3, "Ada")], vec![person(4, 7, "Bob")]]);
        assert_eq!(merged.len(), 2);
        assert_eq!((merged[0].start, merged[0].end), (0, 3));
        assert_eq!((merged[1].start, merged[1].end), (104, 107));
    }

    #[test]
    fn merge_windowed_entities_collapses_overlap_duplicates() {
        let merged = merge_windowed_entities(
            &[0, 90],
            vec![vec![person(100, 103, "Ada")], vec![person(10, 13, "Ada")]],
        );
        assert_eq!(merged.len(), 1, "same span from two windows must collapse: {merged:?}");
        assert_eq!((merged[0].start, merged[0].end), (100, 103));
    }

    /// The entity a backend reports for `source[start..end]` in a window that starts at `offset`.
    fn windowed(source: &str, offset: usize, start: usize, end: usize, category: EntityCategory) -> Entity {
        Entity {
            category,
            text: source[start..end].to_string(),
            start: (start - offset) as u32,
            end: (end - offset) as u32,
            confidence: None,
        }
    }

    fn spans(entities: &[Entity]) -> Vec<(&str, u32, u32)> {
        entities
            .iter()
            .map(|entity| (entity.text.as_str(), entity.start, entity.end))
            .collect()
    }

    #[test]
    fn merge_windowed_entities_joins_partly_overlapping_spans_across_window_edges() {
        let source = "Dr Mary Jane Watson Smith";
        let person = EntityCategory::Person;

        let merged = merge_windowed_entities(
            &[0, 8, 13],
            vec![
                vec![windowed(source, 0, 3, 12, person.clone())],
                vec![windowed(source, 8, 8, 19, person.clone())],
                vec![windowed(source, 13, 13, 25, person)],
            ],
        );

        assert_eq!(
            spans(&merged),
            vec![
                ("Mary Jane Watson Smith", 3, 25),
                ("Mary Jane", 3, 12),
                ("Jane Watson", 8, 19),
                ("Watson Smith", 13, 25),
            ]
        );
    }

    #[test]
    fn merge_windowed_entities_keeps_a_later_mention_inside_a_joined_span() {
        let source = "Mary Jane Watson";
        let person = EntityCategory::Person;

        let merged = merge_windowed_entities(
            &[0, 5, 10],
            vec![
                vec![windowed(source, 0, 0, 9, person.clone())],
                vec![windowed(source, 5, 5, 16, person.clone())],
                vec![windowed(source, 10, 10, 16, person)],
            ],
        );

        assert_eq!(
            spans(&merged),
            vec![
                ("Mary Jane Watson", 0, 16),
                ("Mary Jane", 0, 9),
                ("Jane Watson", 5, 16),
                ("Watson", 10, 16),
            ]
        );
    }

    #[cfg(feature = "redaction")]
    #[test]
    fn redaction_covers_a_joined_mention_and_each_reported_part() {
        let source = "Dr Mary Jane Watson";
        let person = EntityCategory::Person;
        let merged = merge_windowed_entities(
            &[0, 8],
            vec![
                vec![windowed(source, 0, 3, 12, person.clone())],
                vec![windowed(source, 8, 8, 19, person)],
            ],
        );
        let mut document = crate::types::ExtractedDocument {
            content: format!("{source}. Later Mary Jane met Jane Watson."),
            ..Default::default()
        };

        crate::text::redaction::redact_with_entities(&mut document, &Default::default(), &merged)
            .expect("redaction must succeed");

        assert_eq!(document.content, "Dr [REDACTED]. Later [REDACTED] met [REDACTED].");
    }

    #[test]
    fn merge_windowed_entities_keeps_touching_spans_apart() {
        let source = "MaryJane";
        let person = EntityCategory::Person;

        let merged = merge_windowed_entities(
            &[0, 4],
            vec![
                vec![windowed(source, 0, 0, 4, person.clone())],
                vec![windowed(source, 4, 4, 8, person)],
            ],
        );

        assert_eq!(spans(&merged), vec![("Mary", 0, 4), ("Jane", 4, 8)]);
    }

    #[test]
    fn merge_windowed_entities_does_not_join_different_categories() {
        let source = "Mary Jane Watson";

        let merged = merge_windowed_entities(
            &[0, 5],
            vec![
                vec![windowed(source, 0, 0, 9, EntityCategory::Person)],
                vec![windowed(source, 5, 5, 16, EntityCategory::Organization)],
            ],
        );

        assert_eq!(spans(&merged), vec![("Mary Jane", 0, 9), ("Jane Watson", 5, 16)]);
    }

    #[test]
    fn merge_windowed_entities_keeps_both_spans_when_a_text_does_not_match_its_span() {
        let merged = merge_windowed_entities(&[0], vec![vec![person(0, 9, "Mary"), person(5, 16, "Jane Watson")]]);

        assert_eq!(spans(&merged), vec![("Mary", 0, 9), ("Jane Watson", 5, 16)]);
    }

    #[test]
    fn entities_for_every_occurrence_finds_all_three_occurrences() {
        let text = "Ada paid Ada then Ada left";
        let found = entities_for_every_occurrence(text, "Ada", EntityCategory::Person, Some(0.9));
        assert_eq!(found.len(), 3);
        assert_eq!(
            found.iter().map(|e| (e.start, e.end)).collect::<Vec<_>>(),
            vec![(0, 3), (9, 12), (18, 21)]
        );
        for entity in &found {
            assert_eq!(&text[entity.start as usize..entity.end as usize], "Ada");
        }
    }

    #[test]
    fn entities_for_every_occurrence_returns_nothing_for_empty_mention() {
        assert!(entities_for_every_occurrence("Ada", "", EntityCategory::Person, None).is_empty());
    }
}

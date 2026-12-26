---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Report detected languages as ISO 639-3

## Context and Problem Statement

Language detection emits ISO 639-3, the result field was documented as ISO 639-1, OCR backends echoed whatever code
the caller passed and stopword lookups cut a code to two characters. Which codes does a result carry?

## Considered Options

* ISO 639-1
* ISO 639-3 from every source, mapped by one table

## Decision Outcome

Chosen option: "ISO 639-3 from every source, mapped by one table", because it has a code for every language
detection reports.

* `detected_languages` carries ISO 639-3 from detection and from OCR backends, which map their configured codes with
  `to_iso639_3`.
* A value that names no language, such as a script group or `osd`, is passed through unchanged.
* Lookups keyed by ISO 639-1, such as stopword lists, go through one normaliser, `stopwords::normalize_language`.

### Consequences

* Good, because a code with no stopword list resolves to none instead of a different language.
* Bad, because consumers that match two-letter codes have to change.

### Confirmation

* `should_map_language_codes_to_the_stopword_key` in `crates/xberg/src/stopwords/mod.rs` and the tests in
  `crates/xberg/src/text/language_codes.rs`, and the
  `should_report_detected_languages_as_iso_639_3` tests of the OCR backends.

---
status: accepted
date: 2026-12-26
decision-makers: []
consulted: []
informed: []
amends: ["0028"]
---

# Segment handwritten pages into horizontal ink bands before TrOCR

## Context and Problem Statement

ADR-0028 chooses to cut a handwritten page into lines and read each line with a TrOCR-architecture model, and names the
shipped PP-OCR DBNet detector as the line finder. The code that shipped does not use DBNet. `candle-trocr` with
`backend_options.full_page` cuts the page with a horizontal projection profile (`candle_ocr/trocr_segmentation.rs`), and
the German variant `large-handwritten-german` is available. Which segmenter does the `full_page` route use?

## Decision Drivers

* The `candle-trocr` backend must not depend on the PaddleOCR detector and its model download.
* Handwriting accuracy has not been measured with either segmenter.
* The record should describe the route a caller gets.

## Considered Options

* Keep the horizontal projection segmenter and measure it
* Replace it with the DBNet detector before measuring

## Decision Outcome

Chosen option: "Keep the horizontal projection segmenter and measure it", because it is what ships, needs no second model
and is opt-in.

* `full_page` is off by default. Without it, an image taller than one line crop is rejected.
* The segmenter assumes dark ink on a light background and one column in reading order. It does not deskew or separate
  overlapping lines.
* `large-handwritten-german` (`fhswf/TrOCR_german_handwritten`, AFL-3.0, pinned revision and checksums) is opt-in and is
  never a default.
* DBNet stays the candidate replacement if the baseline shows that segmentation costs too much accuracy.

The route choice of ADR-0028 and its thresholds are unchanged.

### Consequences

* Good, because full pages can be read with the recognizer's own model and no detector.
* Bad, because multi-column, skewed and touching handwritten lines are read wrongly.
* Bad, because no accuracy figure exists for this route yet.

### Confirmation

The tests of `candle_ocr::trocr_segmentation` cover the segmenter. The `*-full-page` engines of
`tools/ocr-measure/handwriting_baseline.py` measure detector-fed page CER against the oracle-line figure. No baseline
with real weights is recorded in `tools/ocr-measure/handwriting-baseline.md`.

## More Information

* ADR-0028 for the route, the datasets and the open questions.

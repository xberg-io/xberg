# `handwriting-page-v1` cohort

Handwriting evaluation set for #3722: full-page recognition scored by page CER and WER, and line
recognition scored on gold line polygons without segmentation. Seeded with one fixture,
`pinkas_page_132_1.json` (a Pinkas Dataset manuscript page, mixed Hebrew and Yiddish, with
line-level PAGE XML ground truth at `test_documents/ground_truth/pagexml/pinkas_page_132_1.xml`).
The manifest has no field for thresholds, so they live here; add fixtures only by bumping the
cohort version.

```bash
cargo run -p benchmark-harness -- run \
  --fixtures tools/benchmark-harness/fixtures \
  --cohort tools/benchmark-harness/cohorts/handwriting-page-v1.json \
  --frameworks xberg --mode batch --measure-quality
```

## Metrics

- `quality.cer`, `quality.wer`: page-level error rates against the fixture ground truth, after NFC
  and whitespace collapsing (`quality::char_error_rate`, `quality::word_error_rate`). Per page
  only: NaN, reported as absent, past 16384 characters or 4096 words. Report-only; they do not
  enter `quality_score`.
- Line mode (`quality::pagexml`): per-line CER over the gold `TextLine` texts, summarized as the
  median and the micro CER. The extraction and normalization rules are frozen in that module's docs.
- Output length ratio: extracted characters over ground-truth characters.

## Provisional thresholds

Provisional until the first baseline run; they are not gates yet.

| Metric | Threshold |
| --- | --- |
| English line median CER | <= 8% |
| Page CER | <= 15% |
| Page WER | <= 30% |
| Output length / ground truth length | <= 1.5x |

The English line threshold has no member here: the seed fixture is Hebrew and Yiddish, so it
applies once an English fixture joins.

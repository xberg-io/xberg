# Handwriting baseline

The measurement ADR 0028 depends on (xberg-io/xberg#3722): handwriting recognition accuracy of
every OCR engine xberg ships, on English and German pages, before any full-page handwriting
path is built. `handwriting_baseline.py` runs it; `handwriting_datasets.json` lists the dataset
candidates and their licences. Nothing here downloads or commits data.

## What it measures

| Mode | Input to the engine                   | Metric                             | Answers                                                    |
| ---- | ------------------------------------- | ---------------------------------- | ---------------------------------------------------------- |
| page | the whole page image                  | page CER, WER, output length ratio | how well each engine reads a page today                    |
| line | one crop per gold PAGE XML `TextLine` | median and micro line CER          | how well a line recognizer reads with perfect segmentation |

The difference between a line engine's oracle-line CER and the page CER of the same recognizer
behind a real line detector is the cost of segmentation. `candle-trocr` now has an opt-in
`full_page` path that segments a page into horizontal ink bands and feeds TrOCR each line crop;
the `*-full-page` engines below measure that detector-fed page CER against the oracle-line leg,
which bounds recognition accuracy from below. No real-weight baseline has been recorded here yet.

Engines (`--engines`, default all local ones):

| Engine                                            | Mode | Backend                                                                                                                                                                       |
| ------------------------------------------------- | ---- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `tesseract`                                       | page | Tesseract, the control                                                                                                                                                        |
| `paddle-ocr`                                      | page | PP-OCR; PP-OCRv5 claims handwriting gains for Chinese and English                                                                                                             |
| `candle-trocr-page`                               | page | TrOCR `large-handwritten` on a whole page with `full_page` off. Expected to fail: the backend rejects inputs taller than 300 px. It stays in the matrix to show that failure. |
| `candle-trocr-large-handwritten-full-page`        | page | TrOCR `large-handwritten` with `full_page: true` (horizontal projection line crops)                                                                                           |
| `candle-trocr-large-handwritten-german-full-page` | page | TrOCR `large-handwritten-german` with `full_page: true`                                                                                                                       |
| `candle-paddleocr-vl`                             | page | PaddleOCR-VL 1.6                                                                                                                                                              |
| `candle-glm-ocr`                                  | page | GLM-OCR                                                                                                                                                                       |
| `candle-deepseek-ocr`                             | page | DeepSeek-OCR                                                                                                                                                                  |
| `vlm`                                             | page | a remote vision model through liter-llm; opt-in, see below                                                                                                                    |
| `candle-trocr-base-handwritten-lines`             | line | TrOCR `base-handwritten` per gold line                                                                                                                                        |
| `candle-trocr-large-handwritten-lines`            | line | TrOCR `large-handwritten` per gold line                                                                                                                                       |
| `candle-trocr-large-handwritten-german-lines`     | line | TrOCR `large-handwritten-german` per gold line                                                                                                                                |

## Datasets

`handwriting_datasets.json` is the registry. A manifest item must name a dataset in it, and the
run refuses anything else.

| Dataset                      | Languages         | Gold                    | Licence                                    | Use here                                                              |
| ---------------------------- | ----------------- | ----------------------- | ------------------------------------------ | --------------------------------------------------------------------- |
| Pinkas (in `test_documents`) | he, yi            | PAGE XML lines          | CC-BY-4.0                                  | seed; RTL control                                                     |
| IAM                          | en                | IAM XML lines and words | non-commercial research only, registration | English in-domain ceiling for TrOCR (its fine-tuning set)             |
| READ 2016 (ICFHR 2016)       | de (Early Modern) | PAGE XML lines          | CC-BY-4.0                                  | German, page and line mode                                            |
| CVL                          | de, en            | page text, word boxes   | CC-BY-NC-3.0, non-commercial research only | modern German and English, page mode                                  |
| fhswf/german_handwriting     | de                | line text               | AFL-3.0                                    | modern German lines; not for fhswf's TrOCR model, which trained on it |
| ORAND-CAR-2014               | digits            | field strings           | none published, research on request        | numeric form fields                                                   |
| xberg-authored               | de, en            | PAGE XML lines          | to be decided                              | the only committable English and German forms and letters             |

IAM, CVL and ORAND-CAR are research-only or have no licence. Whether an internal evaluation by
xberg counts as permitted research is an open question in ADR 0028; until it is answered, use
Pinkas, READ 2016 and fhswf, and keep any other dataset's files and outputs on the machine that
downloaded them.

## Running it

Place datasets under a git-ignored directory, such as `tools/benchmark-harness/datasets/`. Write
outputs under another git-ignored directory, such as `reports/`. The manifest names each page
relative to `--data-root`:

```json
{
  "schema_version": 1,
  "items": [
    {
      "id": "read2016-0001",
      "dataset": "read2016",
      "image": "read2016/images/0001.jpg",
      "page_xml": "read2016/page/0001.xml",
      "ocr_languages": ["deu"]
    }
  ]
}
```

An item gives `page_xml` (line and page mode) or `text` (page mode only), and `ocr_languages` as
ISO 639-3 codes.

```bash
# Build the CLI once; its default features include every candle backend and liter-llm.
cargo build --release -p xberg-cli

python3 tools/ocr-measure/handwriting_baseline.py plan \
  --manifest reports/handwriting/manifest.json --data-root tools/benchmark-harness/datasets

python3 tools/ocr-measure/handwriting_baseline.py run \
  --manifest reports/handwriting/manifest.json --data-root tools/benchmark-harness/datasets \
  --xberg target/release/xberg --out reports/handwriting/run-1

python3 tools/ocr-measure/handwriting_baseline.py score \
  --manifest reports/handwriting/manifest.json --data-root tools/benchmark-harness/datasets \
  --out reports/handwriting/run-1
```

Line mode crops images with Pillow, which the repository's benchmark dependency groups already
carry: run it through one of them, for example `uv run --group bench-rapidocr python3 ...`.

`plan` prints the job count per engine. `run` records that count, and `score` fails when the
manifest yields a different count or a job record is missing. `run` refuses an existing `--out` directory, records the binary's SHA-256 and version in
`provenance.json`, and keeps one raw record per job. A failed, timed-out or unparsable job keeps
its status and gets no metric. A line job with any failed line is `incomplete` and gets no page
summary.

Keep the OCR caches out of comparisons between builds: clear them, or use a fresh cache
directory, before each run (the `ocr-pipeline-and-quality` skill explains the cache key).

### Remote VLM engine

`vlm` sends page images to a third-party model. It runs only with `--vlm-model` and only on
items whose dataset sets `remote_processing` to `allowed` in the registry. Every dataset is
`unknown` until the maintainers check its terms. The provider's API key comes from the
environment liter-llm reads; this script never takes or stores it.

## Scoring rules

The scorer mirrors the benchmark harness so results are comparable: NFC and whitespace
normalisation, CER and WER from `tools/benchmark-harness/src/quality/mod.rs` (absent past 16384
characters or 4096 words), and the frozen PAGE XML rules in `quality/pagexml.rs`. Page mode
compares against the gold lines joined by single spaces. A line crop is the bounding box of its
polygon, clipped to the image, without padding, and at least one pixel on each side. These rules
are frozen once the first baseline is recorded.

## Decision thresholds

The provisional thresholds in `tools/benchmark-harness/cohorts/handwriting-page-v1.md` apply:
English line median CER at most 8%, page CER at most 15%, page WER at most 30%, output length at
most 1.5x the ground truth. ADR 0028 states which result confirms or overturns its
recommendation.

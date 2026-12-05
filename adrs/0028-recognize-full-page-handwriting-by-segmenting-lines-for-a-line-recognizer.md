---
status: proposed
date: 2026-12-05
decision-makers: ["Na'aman Hirschfeld"]
consulted: []
informed: []
---

# Recognize full-page handwriting by segmenting lines for a line recognizer

## Context and Problem Statement

xberg reads handwriting only through TrOCR (`crates/xberg/src/candle_ocr/trocr_backend.rs`), with
Microsoft's `base-handwritten` and `large-handwritten` checkpoints
(`crates/xberg-candle-ocr/src/models/trocr.rs`). TrOCR reads one text line per image. The backend
rejects any input taller than 300 px, because the model squashes a whole page to 384x384 and
returns invented text (`reject_whole_page_input`). Nothing in xberg cuts a page into lines for
it, so a handwritten page cannot be read through this path. Both checkpoints are fine-tuned on
IAM, which is English only. The three local vision-language backends (PaddleOCR-VL, GLM-OCR,
DeepSeek-OCR) read whole pages, but only PaddleOCR-VL's model card mentions handwriting, and it
gives no handwriting figures. None of the three has been measured on handwriting here.

How should xberg read full handwritten pages, in English and German, forms and letters
(xberg-io/xberg#3722)? The issue asks to measure first. #3750 added CER, WER and a PAGE XML line
scorer to the benchmark harness, plus the `handwriting-page-v1` cohort. This record chooses the
route to build and names the measurement that confirms or overturns the choice.

## Decision Drivers

* Accuracy on modern English and German handwriting, measured as CER and WER against gold
  transcriptions on data the model was not trained on.
* Models we can ship or download by default: permissive licence, pinned revision and SHA-256,
  like the existing Hugging Face models.
* Model size and latency on CPU. TrOCR is 334M parameters (base) or 558M (large). PaddleOCR-VL
  and GLM-OCR are 0.9B, and DeepSeek-OCR is 3B (6.67 GB of BF16 weights).
* Output geometry: per-line boxes and reading order, which downstream chunking and citations use.
* Reuse of shipped inference code. A new model architecture is new Candle or ONNX code to
  maintain in every binding build.
* Determinism, and no network dependency unless the caller opts in.

## Considered Options

* Segment lines with a shipped text detector and recognize each line with a TrOCR-architecture
  handwriting model.
* Route handwritten pages or regions to a vision-language model.
* Adopt a dedicated multi-language handwriting recognition model with its own architecture.
* Keep handwriting line-only and document full pages as unsupported.

## Decision Outcome

Chosen option: "Segment lines with a shipped text detector and recognize each line with a
TrOCR-architecture handwriting model", because it reuses inference code xberg already ships at
both stages. The shipped PP-OCR DBNet detector (`crates/xberg-paddle-ocr/src/db_net.rs`) finds
the lines, and PaddleOCR says PP-OCRv5 detection improved on handwriting. TrOCR reads each line.
This route keeps line geometry and uses the smallest models of any option. A German or
multilingual model can then be a weight swap on the same architecture instead of new inference
code. The VLM route stays the escalation for pages the line path reads poorly. It needs no new
mechanism, because `ocr.vlm_fallback` and `vlm_escalation_max_pages` already route low-quality
pages to a VLM.

This choice is a recommendation until the baseline in `tools/ocr-measure/handwriting-baseline.md`
has run. The record stays `proposed` until then, and Confirmation states the result that would
overturn it.

### Consequences

* Good, because both stages already run in xberg, on the same Hugging Face download path, model
  pinning and device selection.
* Good, because each recognized line keeps its detector box, so output keeps the geometry and
  reading order that VLM text loses.
* Good, because a German model with TrOCR's architecture needs a new pinned variant, not new
  inference code. `fhswf/TrOCR_german_handwritten` (AFL-3.0) is fine-tuned from
  `trocr-large-handwritten`. `Kansallisarkisto/multicentury-htr-model` (Apache-2.0) is too, for
  Finnish and Swedish. This works only for checkpoints that keep the base vocabulary: every
  variant loads one pinned tokenizer from `ToluClassics/candle-trocr-tokenizer`.
* Bad, because DBNet is trained for printed text and Chinese and English handwriting. Slanted,
  touching or overlapping handwritten lines may be split or merged, and the oracle-line
  measurement cannot show this; only a detector-fed run can.
* Bad, because TrOCR decodes autoregressively, once per line. A dense letter has dozens of lines,
  so page latency grows with line count.
* Bad, because no German handwriting model is in xberg yet, and the only permissive candidate
  found, fhswf's, was trained on the one permissive modern German line set. Measuring it needs
  other German data.
* Bad, because routing needs to know which pages or regions are handwritten. That is a public
  configuration change, which this record does not decide.

### Confirmation

`tools/ocr-measure/handwriting_baseline.py` runs every engine in page mode and the TrOCR
handwriting checkpoints in oracle-line mode, on the datasets in
`tools/ocr-measure/handwriting_datasets.json`. Its scorer mirrors the harness's CER, WER and PAGE
XML rules, and `tools/ocr-measure/test_handwriting_baseline.py` holds the harness's test vectors.
The thresholds are the provisional ones in
`tools/benchmark-harness/cohorts/handwriting-page-v1.md`.

The recommendation holds if both of the following hold:

* `trocr-large-handwritten` reaches an English line median CER of at most 8% in oracle-line mode
  on English pages it was not trained on.
* Its oracle-line micro CER is below the page CER of the best local VLM on the same pages.
  Oracle lines are the best case for segmentation, because a real detector only adds missed,
  merged or misordered lines. If the best VLM's page CER is already at or below the oracle-line
  figure, the segmentation route cannot win. Option 2 is then chosen, and this record is
  superseded.

For German, the same comparison runs on READ 2016, and on CVL if Open Question 1 allows it. If no
TrOCR-architecture German model meets the page thresholds, but a VLM does, German pages take the
VLM route and English keeps the line route. If neither meets them, German handwriting is
documented as unsupported.

Once the route is built, a detector-fed run of the same harness measures segmentation's actual
cost: detector-fed page CER minus oracle-line CER.

## Pros and Cons of the Options

### Segment lines with a shipped text detector and recognize each line with a TrOCR-architecture handwriting model

* Good, because detector and recognizer both ship today, MIT (TrOCR) and Apache-2.0 (PP-OCR).
* Good, because it has the smallest models (334M or 558M recognizer) and keeps line boxes.
* Good, because language coverage grows by adding pinned checkpoints of one architecture.
* Neutral, because TrOCR's byte-level BPE tokenizer can emit any Unicode, but the IAM checkpoints
  have only seen English, so German umlauts and ß depend on a fine-tune.
* Bad, because segmentation errors on handwriting are unmeasured, and the detector was not
  trained for European cursive.
* Bad, because inference costs one decode per line.

### Route handwritten pages or regions to a vision-language model

* Good, because it reads the whole page, so no segmentation stage is needed. Its language
  coverage is broad: PaddleOCR-VL claims 109 languages, and GLM-OCR lists German.
* Good, because it already exists: three local backends, the liter-llm `vlm` backend for remote
  models, and `ocr.vlm_fallback` and `vlm_escalation_max_pages` for routing.
* Bad, because the models are 0.9B to 3B parameters. DeepSeek-OCR needs 16.5 GB of GPU memory
  on an L4 (#1674), and CPU decoding of the larger models is impractically slow.
* Bad, because none of the three publishes a handwriting accuracy figure. Free-form generation
  can hallucinate or reorder text, and the output carries no per-line geometry.
* Bad, because the remote variant sends page images to a third party. That is opt-in only and
  never a default.

### Adopt a dedicated multi-language handwriting recognition model with its own architecture

* Good, because CTC line models such as PyLaia are small and fast. Teklia publishes MIT-licensed
  checkpoints, for example English (IAM), Norwegian and medieval French and Latin.
* Bad, because each is still a line recognizer, so it needs the same segmentation as option 1.
  It only changes the recognizer.
* Bad, because it is a new architecture to implement, pin and maintain in Candle or ONNX, with
  per-language checkpoints. No modern German checkpoint with a permissive licence was found.
  Kraken's tooling brings its own segmentation and recognition stack and model format.
* Bad, because the widely used platform for historical German handwriting, Transkribus, is a
  hosted service, not a model xberg can ship.

### Keep handwriting line-only and document full pages as unsupported

* Good, because it costs nothing and is honest about the current state.
* Bad, because it does not meet #3722, and users with handwritten forms and letters get rejected
  input (TrOCR) or unmeasured output (VLMs).

## Open Questions

1. IAM and CVL allow non-commercial research use only, and ORAND-CAR publishes no licence. Do
   the maintainers accept xberg evaluating on them internally, results only and never committing
   data? Or must English evaluation wait for an xberg-authored set?
2. Should xberg commission English and German handwritten forms and letters from consenting
   writers, transcribed into PAGE XML, under a licence that lets them live in `test_documents`?
3. Is AFL-3.0 (`fhswf/TrOCR_german_handwritten`) acceptable for a model xberg downloads by
   default? Does the unilm repository's MIT licence cover `trocr-large-handwritten`, whose Hugging
   Face card names no licence (`trocr-base-handwritten`'s card says MIT)? The same question
   applies to the tokenizer xberg pins from `ToluClassics/candle-trocr-tokenizer`, whose card
   names no licence either.
4. Which detector feeds the recognizer: PP-OCR DBNet (and which version and tier), layout-model
   text regions, or a baseline detector that would be a new dependency? This is the next record
   after the baseline.
5. How does a caller or xberg mark a page or region as handwritten: an explicit option, a
   classifier, or a quality-score escalation like `vlm_fallback`? Any of these changes the public
   configuration and needs its own record.
6. May pages of any public dataset be sent to remote VLM providers? Each dataset's
   `remote_processing` stays `unknown` until someone checks its terms.
7. What model size and per-page latency budget may a default handwriting path use, and may it
   assume a GPU?
8. Is historical handwriting (READ 2016's Early Modern German, Kurrent) in scope, or only modern
   handwriting, with READ 2016 used just as a German proxy?

## More Information

* Minghao Li et al., *TrOCR: Transformer-based Optical Character Recognition with Pre-trained
  Models*, arXiv:2109.10282; model cards <https://huggingface.co/microsoft/trocr-base-handwritten>
  (MIT) and <https://huggingface.co/microsoft/trocr-large-handwritten>; code licence
  <https://github.com/microsoft/unilm/blob/master/LICENSE> (MIT).
* <https://huggingface.co/PaddlePaddle/PaddleOCR-VL> (Apache-2.0, 0.9B, 109 languages,
  handwriting named without figures). xberg pins the mirror `xberg-io/paddleocr-vl-1.6`
  (Apache-2.0).
* <https://huggingface.co/zai-org/GLM-OCR> (MIT, 0.9B; its pipeline uses PP-DocLayoutV3,
  Apache-2.0).
* <https://huggingface.co/deepseek-ai/DeepSeek-OCR> (MIT).
* PaddleOCR 3.0 Technical Report, arXiv:2507.05595 (PP-OCRv5 handwriting detection and
  recognition gains, on internal sets).
* <https://huggingface.co/fhswf/TrOCR_german_handwritten> and the dataset
  <https://huggingface.co/datasets/fhswf/german_handwriting> (both AFL-3.0).
* <https://huggingface.co/Kansallisarkisto/multicentury-htr-model> (Apache-2.0, Finnish and
  Swedish, fine-tuned from `trocr-large-handwritten`).
* <https://huggingface.co/Teklia/pylaia-iam> (MIT, PyLaia CTC model).
* Dataset licences are recorded with their sources in `tools/ocr-measure/handwriting_datasets.json`.
* xberg-io/xberg#3722 (request) and #3750 (evaluation harness).

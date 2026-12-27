# xberg-candle-ocr

Candle-based VLM OCR engines for Xberg. Pure-Rust transformer OCR via [candle](https://github.com/huggingface/candle).

Implementation detail of `xberg`: no stability guarantee outside the items `xberg` uses.

Supported models (per-model sub-features):

- **trocr** — Microsoft TrOCR (printed/handwritten, ~330M, MIT). Line-level
  only: TrOCR expects a single text line per image and produces poor output on
  full-page documents. Pair with a text-detection stage that crops text
  regions before recognition.
- **paddleocr-vl** — PaddleOCR-VL (0.9B, Apache-2.0, multi-task:
  OCR/tables/formulas/charts). Full-page vision-language model, emits markdown
  directly.
- **glm-ocr** — Z.ai GLM-OCR (0.9B, multi-task:
  OCR/tables/formulas/charts/key-information extraction). Full-page
  vision-language model, emits markdown directly.
- **deepseek-ocr** — DeepSeek-OCR. Full-page vision-language model loaded from a
  local model directory.

Device pass-through features mirror candle's own: `cuda`, `metal`, `mkl`, `accelerate`.

When depending on `xberg`, the equivalent aggregate features are
`candle-cuda`, `candle-metal`, `candle-mkl`, `candle-accelerate`. Enable
alongside any candle-* backend — without one of them the candle build
remains CPU-only, and PaddleOCR-VL CPU decode is impractically slow.

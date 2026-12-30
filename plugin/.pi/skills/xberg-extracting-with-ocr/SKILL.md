---
description: Use when extracting text from scanned PDFs, photographed pages, or images that have no embedded text layer. Covers OCR backends, language packs, force-OCR, and performance tuning.
name: xberg-extracting-with-ocr
---

<!--
AI-RULEZ :: GENERATED FILE — DO NOT EDIT
Content-Hash: blake3:0318dd4a9cd94b9951db667643af987ea8ab4cc2c697ded106caa7225ce925ef
Source-Hash: blake3:ef685743703e75c956503f20625b5bb6f00f255ac4702450a2a7bd790208dcd0
Schema-Version: v1
-->

# Extracting with OCR

Use this when a document is image-based: scanned PDFs, photographed pages,
screenshots, JPEG/PNG/TIFF with text. Xberg auto-OCRs raster images and
auto-detects PDFs that lack a text layer. Force it on when extraction
returned empty/garbled text from a PDF that "looks" textual.

## When to force OCR

- Extraction returned an empty `content` field, but the file opens visually.
- The PDF text layer is junk (copy-paste from a viewer produces gibberish).
- You want consistent output across mixed scanned + digital PDFs.

```bash
xberg extract scan.pdf --force-ocr
xberg extract scan.pdf --ocr --ocr-language eng
```

If a page has an unreliable text layer, `--force-ocr` re-rasterizes
and runs OCR on every page.

## Backends

Tesseract is the default and ships with the CLI — no extra install. Other
backends are opt-in:

| Backend      | Flag                                                | Install                               | Notes                                                                                                     |
| ------------ | --------------------------------------------------- | ------------------------------------- | --------------------------------------------------------------------------------------------------------- |
| Tesseract    | `--ocr-backend tesseract` (default)                 | bundled                               | Best general-purpose, 100+ languages via tessdata.                                                        |
| PaddleOCR    | `--ocr-backend paddle-ocr`                          | bundled (ONNX Runtime)                | Strong on Asian scripts. Not available in WASM builds or the Ruby Windows gem.                            |
| Candle VLM   | `--ocr-backend candle-trocr` (and other `candle-*`) | bundled (Candle)                      | Local vision OCR models (`candle-trocr`, `candle-paddleocr-vl`, `candle-glm-ocr`, `candle-deepseek-ocr`). |
| VLM (hosted) | `--ocr-backend vlm` + `--vlm-model`                 | liter-llm provider (`--api-key-file`) | Multimodal LLM via liter-llm. Use when OCR fails on dense or handwritten layouts.                         |

Pick Tesseract first. Switch only when accuracy is unacceptable.

## Language packs

Tesseract uses ISO 639-2 codes. Default is `eng`. Combine with `+`:

```bash
xberg extract menu.jpg --ocr --ocr-language "eng+deu"
xberg extract bilingual.pdf --ocr-language "eng+jpn"
xberg extract any.pdf --ocr-language all   # all installed packs
```

Install missing packs at the OS level:

```bash
# macOS
brew install tesseract-lang

# Debian/Ubuntu
sudo apt install tesseract-ocr-deu tesseract-ocr-jpn tesseract-ocr-fra

# Specific lang only
sudo apt install tesseract-ocr-<iso639-2>
```

Xberg fails fast with a helpful error if you request a language pack
that is not installed. Read the error — it names the missing file.

## Useful flags

- `--ocr` — enable OCR (auto-enabled for images and scanned PDFs).
- `--ocr-mode <auto|scanned-pages|force|disabled>` — when OCR runs, as one choice. It cannot be combined with
  `--force-ocr`, `--disable-ocr`, their `--no-` forms or `--ocr-scanned-pages`.
- `--force-ocr` — OCR every page even if a text layer exists.
- `--disable-ocr` — never OCR; use embedded text where available. Images and image-only pages can return metadata with no recognized text.
- `--ocr-scanned-pages` — also OCR pages that look like scans; tune with `--scanned-min-confidence`.
- `--ocr-language <lang>` — single code or `+`-joined list, or `all`.
- `--ocr-backend <tesseract|paddle-ocr|sceptre|vlm|candle-trocr|candle-paddleocr-vl|candle-glm-ocr|candle-deepseek-ocr>` — pick backend.
- `--ocr-auto-rotate`, `--no-ocr-auto-rotate` — pre-rotate via the auto-rotate model, or do not.
- `--acceleration <cpu|coreml|cuda|tensorrt|auto>` — ONNX accelerator for
  paddle-ocr / auto-rotate / layout models.

## Performance tips

- Cache is on by default. Repeated extraction of the same file + config is
  instant. Do not pass `--no-cache` unless you have a reason.
- For batch OCR, use `xberg batch *.pdf --ocr` — internal worker
  pool parallelizes across CPU cores. Cap with `--max-concurrent N` if
  memory is tight.
- Raise `--target-dpi` (default 300) only for low-resolution scans. Higher
  DPI is slower; 200 is usually enough for printed text.
- Enable `--ocr-auto-rotate` only when pages may be rotated; the
  classifier adds latency.
- On Apple Silicon, `--acceleration coreml` typically beats CPU for
  paddle-ocr and layout detection.

## Config file alternative

Long flag chains belong in `xberg.toml` — auto-discovered from cwd
upward.

```toml
ocr_mode = { mode = "force" }

[ocr]
backend = "tesseract"
language = "eng+deu"
auto_rotate = true
```

Then just run:

```bash
xberg extract document.pdf
```

## Common failure modes

- **"missing tessdata"** — install the language pack at OS level (see above).
- **Empty content on a scanned PDF without `--force-ocr`** — the file has a
  bogus zero-width text layer. Re-run with `--force-ocr`.
- **OCR on a rotated page** — add `--ocr-auto-rotate` or pre-rotate.
- **Garbled CJK output** — ensure the right language pack is installed and
  passed via `--ocr-language`; consider `paddle-ocr` for Chinese/Japanese.

See `references/cli-reference.md` and `references/configuration.md` for the full flag and config schema.

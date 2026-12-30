---
title: "Changelog: 1.3"
slug: changelog-1.3
---

[Current releases](/changelog/).

## [1.3.10] - 2026-10-13

### Fixed

- **pdf:** A margin-note column beside a justified main column is read as its own block. (GH#2109)
- **pdf:** Prose running across a table's inner gutter is no longer split between columns. (GH#2110)
- **deps:** YAML parsing moved from `serde_yaml_ng` to `yaml_serde` 0.10.7, removing the unmaintained `unsafe-libyaml` (RUSTSEC-2024-0449). (GH#2108)
- **deps:** `ort` is pinned to `=2.0.0-rc.13`; rc.14 broke downstream builds.
- **swift:** iOS libraries build again.
- **elixir:** NIF release builds no longer fail on BEAM-provided `enif_*` symbols.
- **php:** The Linux extension links ONNX Runtime dynamically and ships `libonnxruntime` beside `xberg.so`, so it loads on Debian 12.
- **zig:** Trait-bridge callbacks returning a string no longer crash (registering a post-processor segfaulted).

## [1.3.9] - 2026-10-12

### Added

- **config:** `strict_parse` (CLI `--strict-parse`, env `XBERG_STRICT_PARSE`). By default, unparseable YAML, JSON, TOML or XML, XML/SVG over `security_limits.max_entity_length` and CSV/TSV over `security_limits.max_table_cells` are extracted as plain text with a `parse-fallback` warning; `true` keeps the error.

### Changed

- Updated dependencies, including `tree-sitter-language-pack` 1.22.1 (25 refreshed grammars), `zip` 9.0.2, `biblib` 0.10, `html-escape` 0.3 and `unhwp` 0.19.

### Fixed

- **extraction:** Helm templates and other unparseable YAML, JSON, TOML or XML files no longer fail extraction. (GH#2100)
- **extraction:** CSV files over `max_table_cells` and XML/SVG files over `max_entity_length` are extracted as plain text with a warning. (GH#2101)
- **release:** The Helm chart is published again; it was missing for 1.3.6 to 1.3.8. (GH#2106)
- **pdf:** `ExtractedImage.bounding_box` is correct for images in a Form XObject with a `/Matrix` (regression since 1.2.7). (GH#2103)
- **pdf:** A narrow margin-note column is read before the main text again. (GH#2102)
- **rendering:** Blocks with many inline annotations render in linear time. (GH#2099)
- **pdf:** Two-column pages whose column baselines differ by up to 1 pt are read in column order; label/value rows still read row by row. (GH#2097)
- **pptx, ocr:** Plain output of a PPTX includes the OCR text of slide pictures, also when `images.inject_placeholders` is `false`. (GH#2086)
- **ocr:** Text shaped like a Markdown image reference no longer duplicates a picture's OCR text. (GH#2093)
- **ppt, ocr:** Slide content in `pages` includes the OCR text of pictures in plain output. (GH#2088)
- **pdf, ocr:** A failed whole-PDF OCR fallback reports pages without native text in `ocr_page_failures`. (GH#2083)

## [1.3.8] - 2026-10-11

### Added

- **pdf, ocr:** `PageConfig.keep_native_content` (off by default, requires `extract_pages = true`) keeps the original text layer of OCR-replaced pages in the new `native_content` page field. (GH#2069)
- **ocr:** `XBERG_OCR_MODEL_CACHE_DIR` sets the default cache for PaddleOCR and Sceptre models; `xberg cache seed-classic-ocr` provisions the verified catalog and writes a manifest for offline builds. (GH#2072)
- **go:** Native setup supports static linking and musl assets, auto-detecting musl Linux hosts.

### Changed

- **ocr:** `images.append_ocr_text` defaults to `true`: Markdown and HTML output show a picture's OCR text after its placeholder. (GH#2068)
- **ocr:** When an image file's OCR read yields text or a table, its returned image has no `images[].ocr_result`; the text is in `content`, `tables` and `ocr_elements` only. (GH#2068)

### Fixed

- **extraction, packaging:** Xberg builds with and depends on zip 9.
- **chunking:** Markdown and text splitting, and bounding-box and node-id attachment, scale linearly on multi-megabyte, unbroken or node-dense inputs; chunks are unchanged. (GH#2085)
- **chunking:** Semantic chunks report the exact byte range of their text.
- **chunking:** A chunk is no longer just a stray closing mark, bullet, heading marker or opening quote.
- **chunking:** YAML and JSON section chunks report their source byte range and pages.
- **structured extraction:** Anthropic JSON Schema requests keep `additionalProperties: false`.
- **pdf:** Native table cells keep thousands and decimal separators attached to their digits, including Arabic separators. (GH#2092)
- **hwpx:** Pictures resolve when resource filenames include extensions; ambiguous matches are skipped with a warning. (GH#2091)
- **rtf:** Pictures with nested property groups and `\binN` payloads are extracted correctly, and `\nonshppict` copies are not returned twice. (GH#2090)
- **jupyter:** Notebook pictures contribute their OCR text once to every output format. (GH#2089)
- **html, epub, fictionbook:** Markdown and Djot output keep embedded-image OCR text. (GH#2087)
- **pdf:** A title across a two-column page's gutter no longer moves the column split.
- **api, pdf:** Extraction timeouts stop the underlying PDF work. (GH#2080)
- **pdf:** Borderless key-value headers keep labels before wrapped values; `document::reorder_ltr_key_value_rows` applies the same repair to pre-extracted spans. (GH#2079)
- **doc:** Chinese and Japanese text in Word 97-2003 documents is no longer garbled. (GH#2073)
- **pdf:** Text recognized in a picture on a page with a text layer is kept in `content` and page content; DOCX page content gains picture text likewise. (GH#2068)
- **ocr:** A picture with both an inline placeholder and an image entry gives its OCR text once. (GH#2068)
- **ocr:** An image file is OCR'd once and its text appears once in `content`. (GH#2068)

## [1.3.7] - 2026-10-09

### Added

- **pdf:** `order_page_spans` applies tagged-structure, article-thread and geometric reading order to pre-extracted spans.
- **ocr:** `ExtractedDocument.ocr_page_failures` lists failed PDF OCR pages (`page`, `error`, `recovered`) in every binding; `metadata.additional["ocr_page_failures"]` is no longer set. (GH#2064)

### Changed

- **batch:** In-memory extraction without a cache backend no longer hashes inputs or serializes results for a discarded cache.

### Fixed

- **node:** Extraction works with `AsyncLocalStorage` and async hooks enabled (stack overflow on Node 22 and later).
- **pdf, ocr:** Arabic and Hebrew extraction preserves logical reading order in tagged PDFs and Tesseract output.
- **cli:** Machine-readable `xberg version` output includes the build identifier.
- **doc:** Legacy Word headers, footers, footnotes, comments and text boxes are preserved and respect the layer filters. (GH#2054)
- **php:** Linux packages run on Debian 12 and other glibc 2.36 systems. (GH#2060)
- **ocr:** Columned prose and punctuation fragments are no longer reported as tables.
- **ocr:** Layout extraction keeps scanned-PDF segmentation and preprocessing settings.
- **typst:** Tables wrapped in figures are preserved.
- **latex:** Multiline section titles remain headings.
- **python, pdf:** Python post-processors returning an `ExtractedDocument` keep rendered headings and chunks; internal PDF font-size annotations no longer reach plain text or keywords. (GH#2050)
- **pdf:** JPEG 2000 palettes conflicting with an explicit `/ColorSpace` are rejected consistently on every architecture.
- **zig:** Generated bindings compile with Zig 0.17.

## [1.3.6] - 2026-10-07

### Changed

- **zig:** The Zig binding requires Zig 0.17.0.
- **pdf:** Lossy JPEG 2000 images decode to the same pixels as OpenJPEG (earlier releases decoded slightly darker); rendered pages and OCR input change accordingly.

### Fixed

- **docx:** A footnote and an endnote with the same number are kept apart.
- **pdf:** Mixed-rotation pages keep word boundaries in upright text. (GH#2049)

## [1.3.5] - 2026-10-06

### Added

- **code:** `.baml` files are extracted as source code.

### Changed

- **config:** URL crawling and HTML conversion add options: full-URL crawl patterns, Chromium executable and trusted flags, custom SSRF CIDR deny-lists that take precedence, and an HTML input byte limit.

### Fixed

- **security:** REST and MCP requests can no longer override crawl SSRF limits, proxy and browser launch settings, or document and WARC output paths.
- **api:** The OpenAPI schema describes `KeywordConfig.yake_params`, `KeywordConfig.rake_params` and `TesseractConfig.preprocessing` as a direct `$ref`; wire payloads are unchanged. (GH#2041)
- **excel:** Date, time and duration cells read as the sheet shows them.
- **docx:** The first footnote and endnote of a Word document are kept.
- **pdf:** Malformed classic xref tables no longer resolve the wrong indirect object. (GH#2044)

## [1.3.4] - 2026-10-04

### Fixed

- **ocr:** Spaced scanned invoice rows stay in one table, and a missing quantity is recovered from the original pixels. (GH#2043)

## [1.3.3] - 2026-10-02

### Added

- **cli:** `extract --output <FILE>` and `batch --output <DIRECTORY>` write converted content to files, refusing to overwrite. (GH#2040)
- **html:** `ConversionOptions.inline_data_media` (`InlineDataMedia` enum) keeps, replaces with alt text, or drops inline `data:` media.
- **onnx:** Rust `set_ort_session_options` (`OrtSessionOptions { memory_pattern, cpu_arena, max_threads }`) bounds ONNX Runtime memory and threads for embedding, reranking, sparse-embedding and late-interaction sessions.
- **wasm:** Arrays of generated class values expose `copyForTransfer()`.

### Fixed

- **markdown:** DOCX and ODT tabs render as spaces instead of `&#9;`. (GH#2039)
- **Breaking (csharp, java):** `EntityCategory`, `OutputFormat` and `PiiCategory` are sealed record hierarchies so `Custom(String)` payloads survive JSON; callers construct and match variant records instead of enum constants.
- **docx:** A table, text box or image after a nested list no longer ends up inside the list. (GH#2035)

## [1.3.2] - 2026-10-01

### Added

- **redaction:** External content-inspection findings drive redaction via `RedactionConfig.findings` / `findings_path` and the `extract_with_external_redaction` and `redact_external` operations; `redaction.min_score` filters scored findings, and Presidio, AWS Comprehend, Azure Language and GCP DLP field names are accepted. (GH#1941)
- **cli:** `--redaction-findings <PATH|->` passes external findings to `extract` and `batch`. (GH#1941)
- **captioning:** `captioning.alt_text` (`preserve` default, `combine`, `replace`) controls how generated captions interact with existing alt text. (GH#1998)
- **rendering:** `output_format = "docx"` returns a Word file (base64 in `content`; CLI `--content-format docx`); requires the `office` feature. (GH#1942)
- **rendering:** `output_format = "pdf"` returns a PDF file (base64 in `content`; CLI `--content-format pdf`); requires the `pdf` feature. (GH#1943)
- **tesseract:** `ResultIterator::extract_all_words_with_line_starts` reports which words begin a text line. (GH#1978)
- **ocr:** Typed `paddle_ocr_settings` (`PaddleOcrConfig`) on `OcrConfig` and `OcrPipelineStage` in every binding; it takes precedence over raw `paddle_ocr_config`. (GH#2010)

### Changed

- **Breaking (Rust and generated bindings):** Configuration constructors gain `CaptioningConfig.alt_text`, `paddle_ocr_settings` and the `RedactionConfig` finding fields; Rust exhaustive literals, Java canonical constructors and positional PHP calls must be updated. (GH#1941, GH#1998, GH#2010)
- **ocr:** Tesseract returns line elements before word elements; element positions and `build_hierarchy` ids shift, and layout image OCR text follows source word order. (GH#1978)

### Deprecated

- **ocr:** Raw `paddle_ocr_config` fields and the `paddle-ocr-types` Cargo feature, in favour of `paddle_ocr_settings`; removal planned for 2.0. (GH#2010)

### Fixed

- **python:** Nested configuration fields accept public `xberg.*Config` dataclasses, dicts and JSON strings. (GH#2015)
- **redaction:** Structured table column labels (`tables[].columns`, `pages[].tables[].columns`) are redacted. (GH#1991)
- **cli:** A `redaction` block in a CLI config is applied; the `redaction` feature is in the default and `binstall` builds. (GH#1941)
- **redaction:** A validation error during redaction fails the extraction instead of returning unredacted text. (GH#1941)
- **ocr:** PaddleOCR's selected-page PDF route keeps embedded-image prose beside recovered tables in Markdown. (GH#2021)
- **plugins:** Cached extractions are invalidated when post-processors or validators change. (GH#2032)
- **ocr:** The `aarch64-apple-darwin` CLI release accelerates Candle OCR backends with Metal. (GH#2033)
- **config:** `ExtractionConfig::discover()` also finds `xberg.yaml`, `xberg.yml` and `xberg.json`. (GH#2017)
- **excel:** XLSX sheets with row-only dimensions and ODS indentation whitespace extract correctly; legacy XLS/XLA stream lengths are checked against the container size and `max_archive_size`. (GH#2002, GH#2003, GH#2005)
- **odt:** Text boxes in page-anchored frames are extracted, and encrypted documents return an encryption error. (GH#2006, GH#2004)
- **ocr:** Automatic PaddleOCR fallback no longer enables table detection unless requested. (GH#2018, GH#2030, GH#2031)
- **ocr:** Scanned tables with amount columns split by digit width, junk cells, rule marks, multi-row header bands or wide header labels are kept and their columns rejoined. (GH#1832, GH#2028, GH#2029, GH#2019, GH#2001, GH#1952, GH#1949)
- **ocr:** Folding the first table column no longer panics or drops its header. (GH#2026)
- **ocr:** A blank-rendering PDF page keeps OCR text recovered from embedded images that also hold a table, without repeating the table. (GH#2008, GH#2014)
- **cache:** Structured extraction results produce cache hits; unreadable legacy entries are replaced. (GH#1990)
- **mime:** Large CSS and TOML files with array-like prefixes are no longer detected as JSON. (GH#1982)
- **ocr:** Label-and-value tables no longer disappear; PaddleOCR reports rejected table candidates in `processing_warnings`. (GH#1970)
- **wasm:** Tesseract OCR returns word elements when `element_config.include_elements` is enabled. (GH#1974)
- **ocr:** A tall word box no longer splits a scanned-table row. (GH#1977)
- **transcription:** A Whisper window that cannot be decoded is skipped with a warning instead of aborting the recording. (GH#1944)
- **pdf:** Numeric footnotes stay separate in `document.nodes` and Markdown.
- **ocr:** Numbered list items in standalone images keep their numbers. (GH#1979)
- **pdf:** Alignment instructions beside split description cells are retained. (GH#1958)
- **pdf:** Table-cell text keeps the same word spacing as the page text. (GH#1948)
- **dbf:** dBASE rows keep their values under the right headers. (GH#1968)
- **pdf:** Grouped table header spans are preserved in structured output. (GH#1959)
- **ocr:** Tesseract returns elements when `include_elements` is set without `min_level`. (GH#1978)
- **heuristics:** OCR confidence and quality-score evidence count each word once. (GH#1978)
- **ocr:** A PaddleOCR-detected table no longer repeats its text in the content. (GH#1973)
- **ocr:** Widely spaced table rows no longer lose trailing line items. (GH#1957)
- **ocr:** A scanned page with an unmapped text layer keeps scan segmentation instead of block mode. (GH#1946)

## [1.3.0] - 2026-09-28

### Added

- **ocr:** During automatic OCR fallback, PDF pages with an unusable text-layer character map use Tesseract block segmentation (PSM 6); effective modes are recorded in `metadata.additional.ocr_page_segmentation_modes`. (GH#1896)
- **python:** `extract` and `extract_batch` accept an `on_progress` callback receiving per-page OCR `ProgressEvent`s. (GH#1887)
- **bindings:** `pdf_page_count` is available again in every language binding. (GH#1869)
- **bindings:** The Python, Node, PHP, Ruby and Elixir packages for Linux and macOS Apple Silicon compile in the `pdfium` backend; `libpdfium` is not bundled and is loaded from `PDFIUM_DYNAMIC_LIB_PATH`. (GH#1863)
- **tesseract:** `ResultIterator::extract_word_symbols` returns the text and box of each symbol in accepted words. (GH#1833)
- **ocr:** Config-aware `OcrBackend::supported_languages_for`, `supports_language_for`, `list_ocr_backend_capabilities_for` and `ocr_backend_supports_language_for` honour `OcrConfig.tessdata_path`. (GH#1857)

### Changed

- **Breaking (wasm):** Assigning a class-typed property no longer invalidates the assigned handle; optional class-typed fields are cleared with `clearX()`, and `opts.x = null` now throws. The generated `.d.ts` requires TypeScript 5.1 or newer. Trait-bridge options fields assigned as properties now take effect. (alef #470)
- **Breaking (ocr):** `TesseractConfig::thresholding_method` is an integer (0 Otsu default, 1 LeptonicaOtsu, 2 Sauvola) instead of a `bool`, and now takes effect; config files with `false`/`true` still parse as 0/1. (GH#1784)
- **pdf:** `metadata.pages` is populated when `ocr_near_empty_fallback` or `ocr_scanned_page_quality_gate` is set without an `ocr` block. (GH#1752)

### Fixed

- **pdf:** A borderless table beside a prose column is no longer reconstructed across the page gutter. (GH#1769)
- **ocr:** Multi-word table headers stay in the column they label. (GH#1934)
- **ocr:** Shaded-row normalization no longer loses dark and mid-grey rows or strikes through rows split by a baseline gap. (GH#1837, GH#1918)
- **excel:** Legacy XLS and XLA files are no longer rejected by ZIP-bomb validation. (GH#1938)
- **doc:** Word 6/95 binary documents are extracted; fast-saved Word 6/95 files return an explicit unsupported error. (GH#1939)
- **ocr:** The automatic Tesseract-to-Paddle fallback is decided per PDF page, including on the selected-page route. (GH#1908)
- **ocr:** Automatic OCR fallback keeps valid native pages when other pages are scans. (GH#1927)
- **ocr:** Scanned-page DPI, preprocessing and segmentation settings survive layout detection, `vlm_fallback` and explicit pipelines; standalone image pipelines use the image's DPI. (GH#1926)
- **ocr:** An inset scanned page with many unmapped Type 3 glyphs is still recognised as a scan. (GH#1921)
- **ocr:** One selected PDF page's OCR failure no longer discards the other pages' OCR, with a page-numbered warning. (GH#1925)
- **ocr:** PDF pages rendered for OCR lower their DPI to stay within the content-size limit. (GH#1924)
- **ocr:** `images.include_page_rasters` no longer duplicates the page's OCR text. (GH#1929)
- **ocr:** Right-aligned amount columns of mixed width keep their values apart. (GH#1909)
- **tables:** Comma-grouped amounts are treated as numeric during table cleanup. (GH#1914)
- **ocr:** Numbered row labels no longer cause the whole table to be discarded. (GH#1928)
- **ocr:** A dark scanned PDF page gets the same default preprocessing as lighter scan pages. (GH#1894)
- **ocr:** The embedded-image OCR retry on a scan page uses the page's segmentation mode and preprocessing. (GH#1907)
- **ocr:** OCR of selected pages retries a blank or failed page on its embedded images. (GH#1912)
- **pdf:** Colour-key `/Mask` on `/Indexed` images is applied. (GH#1899)
- **pdf:** `/Indexed` images render on separation plates, including JPEG 2000 coded ones and spot inks used only through a palette. (GH#1898, GH#1916, GH#1915)
- **pdf:** `counts.pages` reports the PDF's real page count. (GH#1888)
- **pdf:** JPEG 2000 images whose `/Width`/`/Height` disagree with the codestream extract at the codestream size, with a warning. (GH#1900)
- **ocr:** Tables on resampled scanned pages, and backend-reported tables, are placed inside the page at the correct position. (GH#1895, GH#1813)
- **ocr:** `layout.table_model = "disabled"` also applies on the force-OCR PDF route. (GH#1813)
- **ocr:** A page whose OCR word boxes cannot be mapped yields its text as prose with a warning instead of an empty table. (GH#1813)
- **ocr:** `numeric_repair` applies to whole-document OCR and to scanned pages' structured output. (GH#1892, GH#1840)
- **ocr:** The Tesseract language probe honours `tessdata_path` and checks the configured languages. (GH#1891, GH#1857)
- **pdf:** An implausible text page that automatic OCR fallback does not route always reports a warning. (GH#1890)
- **ocr:** Right-aligned amount columns are no longer split by digit count. (GH#1886)
- **ocr:** A reconstructed table no longer removes region lines whose words it dropped. (GH#1884)
- **pdf:** JPEG 2000 fixes: bare CMYK codestreams keep their black plane and use `/OutputIntents`; `/Indexed` and lossy palette images decode; alpha channels, `/SMaskInData` and missing `/ColorSpace` are handled. (GH#1883, GH#1885, GH#1903, GH#1922, GH#1902, GH#1839, GH#1850, GH#1781)
- **pdf:** Expanded `/Indexed` images report 8 bits per component. (GH#1901)
- **pdf:** Transparent image pixels show the page beneath, and stencil image masks no longer paint their whole rectangle on separation plates. (GH#1905, GH#1906)
- **pdf:** Colour-key masks apply to 1, 2 and 4-bit images and images with a `/Decode` array. (GH#1904)
- **pdf:** `/Indexed` palettes over DeviceN are read one byte per colorant. (GH#1913)
- **docker:** Images no longer share OCR cache entries across builds of the same version. (GH#1845)
- **ocr:** `ocr_near_empty_fallback` and `ocr_scanned_page_quality_gate` work without an `ocr` block. (GH#1752)
- **pdf:** `PageContent.hierarchy.blocks[].font_size` reports the measured font size instead of 12. (GH#1844)
- **pdf:** Image handles for an `/ImageMask` without `/ColorSpace` report `DeviceGray`. (GH#1825)
- **pdf:** Page-count and page-render entry points reject a wrong PDF password. (GH#1879)
- **api:** The OpenAPI document describes omitted optional references as a direct `$ref` instead of `oneOf[$ref, null]`. (GH#1841)
- **ocr:** A table region whose OCR text was all filtered out no longer publishes an empty table. (GH#1813)
- **pdf:** Multi-page forced-OCR extraction keeps render warnings. (GH#1847, GH#1851)
- **ocr:** An invalid candle `backend_options` or `paddle_ocr_config` fails the extraction up front. (GH#1829)
- **ocr:** Shaded-row edges read as underscores or stray marks no longer glue values into one cell or split row labels. (GH#1833, GH#1858, GH#1834)
- **ocr:** Phantom or label-fragment columns no longer cause a scanned table to be discarded. (GH#1797)
- **ocr:** The embedded-image OCR retry reports the actual cause and no longer overwrites better text. (GH#1826)
- **ocr:** A two-word column header split across two columns no longer shifts every value. (GH#1832)
- **ocr:** PDF table-structure recognition no longer blocks async runtime worker threads. (GH#1812)
- **ocr:** `numeric_repair` no longer rewrites coordinates in hOCR and TSV output. (GH#1836)
- **ocr:** `normalize_shaded_rows` warns when it cannot take effect. (GH#1837)
- **pdf:** Two-column page fixes: full-width tables, multi-run figure legends, sparse tables beside prose, lines before a short band and short second columns no longer break column order. (GH#1801, GH#1808, GH#1800, GH#1806, GH#1809)
- **ocr:** Scanned PDF pages are OCR'd at their own raster density and sparse-text mode, as the same image would be, also with layout detection on. (GH#1786, GH#1828)
- **pdf:** Unmapped Type 3 text keeps one placeholder per painted glyph and can route the page to OCR. (GH#1782)
- **pdf:** Horizontal-rule tables are detected on pages that also have a gridded table. (GH#1799)
- **pdf:** Headings spanning several shaded table columns are kept. (GH#1803)
- **pdf:** Arrow-bullet (`➢`) lists are emitted as lists. (GH#1790)
- **pdf:** Valid multi-page PDFs no longer log a warning per page-tree branch. (GH#1798)
- **pdf:** Fonts with a `/Differences` encoding dictionary no longer log a spurious error on load. (GH#1795)
- **pdf:** `scanned_confidence` scores native text by page coverage. (GH#1779, GH#1793, GH#1752)
- **pdf:** Numeric footnotes stay separate in CLI and binding output. (GH#1771)
- **ocr:** Opt-in `ImagePreprocessingConfig::normalize_shaded_rows` recovers table rows on shaded backgrounds. (GH#1785)
- **ocr:** Opt-in `OcrConfig::numeric_repair` fixes mis-punctuated numeric OCR tokens. (GH#1789)
- **ocr:** `ocr-wasm`-only builds compile with warnings denied. (GH#1830)
- **pdf:** Text in table cells spanning several rows or columns is no longer dropped. (GH#1802)
- **pdf:** Documents with a truncated cross-reference stream no longer return mostly empty pages. (GH#1774)
- **pdf:** Word gaps from fixed-pitch producers are preserved. (GH#1770)
- **pdf:** Page attributes inherit past dangling references. (GH#1775)
- **pdf:** Render warnings report missing glyph ink only when a glyph was not painted. (GH#1794)
- **pdf:** Type 3 glyph advances follow `/FontMatrix`. (GH#1780)
- **ocr:** The OCR result cache honours `use_cache: false` and keys on the recognition model used. (GH#1787)
- **ocr:** PNGs without a resolution tag are no longer assumed to be 72 dpi and resampled. (GH#1788)
- **ocr:** `force_ocr` renders page batches in parallel within `max_threads`. (GH#1796)
- **pdf:** `RunLengthDecode` and `LZWDecode` stop at the output limit instead of allocating past it. (GH#1764)

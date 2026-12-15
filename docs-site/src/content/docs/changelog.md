---
title: "Changelog"
---

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

---

## Archived releases

[Versions 1.0-1.2](/changelog-1.0-1.2/).

<details>
<summary>Links to archived releases</summary>

### [1.2.9](/changelog-1.0-1.2/#129---2026-09-24) - 2026-09-24

### [1.2.8](/changelog-1.0-1.2/#128---2026-09-23) - 2026-09-23

### [1.2.7](/changelog-1.0-1.2/#127---2026-09-22) - 2026-09-22

### [1.2.6](/changelog-1.0-1.2/#126---2026-09-20) - 2026-09-20

### [1.2.5](/changelog-1.0-1.2/#125---2026-09-18) - 2026-09-18

### [1.2.4](/changelog-1.0-1.2/#124---2026-09-18) - 2026-09-18

### [1.2.3](/changelog-1.0-1.2/#123---2026-09-16) - 2026-09-16

### [1.2.2](/changelog-1.0-1.2/#122---2026-09-15) - 2026-09-15

### [1.2.1](/changelog-1.0-1.2/#121---2026-09-14) - 2026-09-14

### [1.2.0](/changelog-1.0-1.2/#120---2026-09-13) - 2026-09-13

### [1.1.5](/changelog-1.0-1.2/#115---2026-09-10) - 2026-09-10

### [1.1.4](/changelog-1.0-1.2/#114---2026-09-09) - 2026-09-09

### [1.1.3](/changelog-1.0-1.2/#113---2026-09-08) - 2026-09-08

### [1.1.2](/changelog-1.0-1.2/#112---2026-09-07) - 2026-09-07

### [1.1.1](/changelog-1.0-1.2/#111---2026-09-07) - 2026-09-07

### [1.1.0](/changelog-1.0-1.2/#110---2026-09-06) - 2026-09-06

### [1.0.14](/changelog-1.0-1.2/#1014---2026-08-04) - 2026-08-04

### [1.0.13](/changelog-1.0-1.2/#1013---2026-08-04) - 2026-08-04

### [1.0.12](/changelog-1.0-1.2/#1012---2026-08-03) - 2026-08-03

### [1.0.11](/changelog-1.0-1.2/#1011---2026-08-03) - 2026-08-03

### [1.0.10](/changelog-1.0-1.2/#1010---2026-08-02) - 2026-08-02

### [1.0.9](/changelog-1.0-1.2/#109---2026-08-02) - 2026-08-02

### [1.0.7](/changelog-1.0-1.2/#107---2026-07-31) - 2026-07-31

### [1.0.6](/changelog-1.0-1.2/#106---2026-07-31) - 2026-07-31

### [1.0.5](/changelog-1.0-1.2/#105---2026-07-30) - 2026-07-30

### [1.0.4](/changelog-1.0-1.2/#104---2026-07-30) - 2026-07-30

### [1.0.3](/changelog-1.0-1.2/#103---2026-07-29) - 2026-07-29

### [1.0.2](/changelog-1.0-1.2/#102---2026-07-28) - 2026-07-28

### [1.0.1](/changelog-1.0-1.2/#101---2026-07-28) - 2026-07-28

### [1.0.0](/changelog-1.0-1.2/#100---2026-07-27) - 2026-07-27

</details>

## [2.0.0] - Unreleased

### Added

- **models:** `XBERG_MODEL_PATH` lists read-only Hugging Face cache roots that are searched before the writable cache, so replicas can share one root-owned model directory (page cache) instead of copying it per pod. Pinned SHA-256 digests are still checked, a corrupt store file is never rewritten, and with the variable unset nothing changes (#3847).
- **models:** `xberg cache seal-model-store <root>` records each store file's identity and digest in a root-owned `.xberg-store-manifest`; a process that is not root skips re-hashing a file whose identity still matches, while the file, its directories and the manifest are root-owned and unwritable. Any other case hashes as before (#3848, ADR-0029).
- **api:** `XBERG_WARM=layout,embeddings` builds those model sessions at `serve` startup, and the new `GET /ready` answers 503 until that finishes and 200 after; `/health` is unchanged. `embeddings` needs `chunking.embedding` in the config, and a failed warm-up leaves `/ready` at 503. The chart sets it with `xberg.warm` and its readiness probe now hits `/ready` (#3846).
- **wasm:** `LayoutModel` and `OrientationModel` keep an RT-DETR or PP-LCNet model in WebAssembly memory across calls: construct one from the `.onnx` bytes and call `detect(imageBytes)`, which returns what `detectLayout` / `detectOrientation` return. Those functions build the model on every call and are unchanged. `LayoutModel` builds the graph in its constructor; `OrientationModel` builds it on the first `detect`. Call `free()` when done (#3871).
- **docker:** The full Docker images include the Fraktur model (`deu_latf`, also reached as `frk`) (#3723).
- **docker:** `Dockerfile.full` sets `MALLOC_ARENA_MAX=2`, bounding glibc's per-core allocator arenas so resident memory of a long-running `serve` container stops ratcheting up to its peak concurrent load (#3870).
- **docker:** The glibc Docker images use jemalloc with background purging instead of `MALLOC_ARENA_MAX=2`, which cost 2-3x throughput under concurrent requests; clear `LD_PRELOAD` to return to glibc malloc (#3870).
- **concurrency:** `XBERG_WORKER_PROCESSES=N` divides the automatic thread budget (the cgroup quota or default cap, not an explicit `max_threads`) by `N`, rounded down to at least one, so `N` sibling worker processes in one container no longer run about `N` times the CPU quota in Rayon, Tokio and ONNX Runtime threads. Unset, `0` or non-numeric leaves the budget unchanged (#3850).
- **chart:** `podSecurityContext.fsGroupChangePolicy` defaults to `OnRootMismatch`, so a pod restart no longer recursively re-chowns the cache volume. The recursive `g+rw` change made the saved ONNX graph cache be refused and rebuilt on every restart after the first (#3845).
- **pdf:** `layout.vlm_regions` sends native-page table regions to `ocr.vlm_config` with PaddleOCR-VL's `Table Recognition:` task prompt (`table_prompt`) at temperature 0 (and, with `figures: true`, picture regions with xberg's figure prompt), whatever `ocr.vlm_fallback` says and in place of its region selection. On either route, a table region's OTSL answer is written as a Markdown table and a table answer cut off at `max_tokens` is refused. These are primary reads, so they take no `vlm_escalation_max_pages` slot.
- **pdf:** `layout.formula_model = "vlm"` reads layout-detected formula regions with `ocr.vlm_config`, using PaddleOCR-VL's `Formula Recognition:` task prompt (`layout.vlm_regions.formula_prompt`) at temperature 0 and at most 1024 tokens. A document's formula crops go as one batch with at most `ocr.vlm_config.max_concurrency` in flight, logged as a `VLM batch kind="formula"` line. An answer cut off at its token limit, or one with fewer than 30% of its letters and digits found in the region's text layer, is refused (a text layer with no letters or digits is not checked), and the formula element keeps its text layer as a paragraph; one the native math rebuild wrote as TeX stays a formula. `vlm` needs the `liter-llm` and `formula-recognition` features, and the image route keeps the OCR text. `layout.vlm_regions` defaults `tables` to `true`, so to read formulas only with a custom `formula_prompt`, also set `tables: false` and leave `figures` off.
- **classification:** Rust callers can opt in to single-label abstention with `prepare_text_classification_with_abstention`. `PreparedTextClassification::parse_response` validates the reply and returns no labels for an explicit null label (#3957).
- **classification:** `prepare_text_classification` returns the rendered prompt, schema name and JSON response schema of a whole-document classification without creating an LLM client, so a Rust caller that owns provider dispatch can send the request and validate the reply itself. `classify_text` uses the same preparation and behaves as before (#3939).
- **ocr:** `ocr.vlm_escalation_max_pages` caps the distinct PDF source pages admitted to automatic VLM escalation. The same allowance applies to page OCR, whole-document OCR, retries and enabled layout-region reads. Additional reads of an admitted page reuse its slot. A call covering multiple pages proceeds only if all of them fit. When the allowance prevents escalation, the result keeps available local OCR or native text and includes an `ocr_pipeline` warning. `0` disables escalation and an unset allowance leaves it unlimited. With an explicit pipeline, the first requested stage determines whether VLM is primary, ordered by priority and then declaration order. Otherwise, a directly selected `vlm` backend or `vlm_fallback = always` makes VLM primary, while `on_low_quality` after a local backend is escalation. Primary VLM reads are unlimited (#3761, #3778).
- **pdf:** `xberg extract --pdf-page-limit N` and the per-input batch option `pdf_page_limit` extract the first N physical pages, including blank pages. Results retain the original page count and report skipped pages in a processing warning. The security page limit still applies to the whole document. Rust also exposes `extract_with_input_options` for one input. Use the `pdfPageLimit` constructor argument in PHP, the `pdf_page_limit` keyword in Python and Ruby, `ExtractInputWithPageLimit` and `ExtractBatchWithPageLimits` in Go, or the BigInt `pdfPageLimit` in WASM. Java and Kotlin `ExtractInputWithOptions` keep their two-argument constructors and expose no limit: set `pdf_page_limit` in the JSON passed to `extractBatchWithInputOptionsJson` instead (#3675).
- **formats:** GPX (`.gpx`, `application/gpx+xml`) and KMZ (`.kmz`, `application/vnd.google-earth.kmz`) are supported. A GPX 1.0 or 1.1 file is read into a waypoint table and per-route and per-track summaries (point count, endpoints, length, elevation range, time span), with `metadata.additional.gpx_summary` carrying counts and bounds; points with a missing or out-of-range `lat`/`lon` are skipped with a warning, and listings are capped at 1000 waypoints, routes and tracks. A KMZ is a ZIP archive checked against `security_limits`; its root `doc.kml` (or first root `.kml`) is extracted exactly like a standalone KML. GPX needs the `xml` feature and KMZ needs `xml` and `archives`. GeoTIFF georeferencing and CAD formats are not part of this change (#3721).
- **formats:** ESRI Shapefile is supported as `.shp` (`application/vnd.shp`) and as a zipped bundle (`.shz`, `application/vnd.shp+zip`; a ZIP is also typed as a bundle by content when it holds a root-level `.shp` and a same-named `.dbf`). A `.shp` is summarised as geometry type, feature count, bounding box (with Z and M ranges where the type has them) and a feature table (record number, type, parts, points, bounds); `metadata.additional.shapefile_summary` carries the same values. A bundle reads every root-level `.shp` as its own layer, each with the same-named `.dbf` attribute table: field names, types, lengths and decimals plus the live rows, with non-UTF-8 text decoded as ISO-8859-1 and flagged by a warning; `shapefile_summary.layers` lists each layer. The bundle's other members are extracted as a ZIP archive's are, under the same shared archive budget: text members (a metadata `.xml`, a readme) after the layers, every member as an archive child, and an unreadable member named in a warning. Index files (`.shx`, `.sbn`, `.qix` and the like) are skipped. Without the `archives` feature the other members are named in a `shapefile` warning. Feature and attribute rows are listed until `security_limits.max_table_cells` is reached; past it the counts, bounds and metadata still cover every record and a `shapefile` warning says how many rows were listed. A layer whose `.shp` cannot be read is skipped with a warning, and an unreadable `.dbf` drops only that layer's attribute table, with a warning (#3964). Both files are parsed directly and every read is checked against the bytes present, not the sizes the headers declare; a bundle is checked against `security_limits` like a ZIP archive. A standalone `.dbf` keeps its existing extractor, and `.shx` is not a supported type. Both extractors need the `office` feature (#3721).
- **formats:** ASCII DXF (`.dxf`, `image/vnd.dxf`) is supported, and a file that starts with the pair `0` / `SECTION` is typed as DXF by content. The extractor reads the text of `TEXT`, `MTEXT` (inline formatting removed), `ATTRIB`, `ATTDEF` and `DIMENSION` override text, with each entity's layer, attribute tag and block, plus the layer table, entity-type counts, `INSERT` block references (counted, never expanded) and the `$ACADVER`, `$INSUNITS`, `$EXTMIN` and `$EXTMAX` header variables in `metadata.additional.dxf_summary`. Files before AutoCAD 2007 are decoded with `$DWGCODEPAGE`. Input above `max_content_size` is rejected; at most 5,000,000 entity records are read (the rest are counted and reported in a warning), 1,000 text entities of up to 1,024 bytes are listed, and a malformed group code stops the read with a `dxf` processing warning that keeps what was read. Binary DXF, DWG, STEP, IFC and IGES are not supported. Needs the `office` feature (#3721).
- **tiff:** a GeoTIFF's georeferencing is recorded in `metadata.additional.geotiff_summary`: model and raster type, the EPSG codes of its projected, geographic and vertical CRS (`crs_epsg` is the projected code, else the geographic one; undefined and user-defined codes are left out), the `GTCitationGeoKey` text, `ModelPixelScaleTag`, `ModelTiepointTag` (count plus the first 16) and `ModelTransformationTag`, and a model-space `bounds` from the image size and either a single tiepoint with a pixel scale or the transformation, offset half a pixel for `PixelIsPoint`. Only the first image directory is read, every count and offset is checked against the bytes present, and a malformed or oversized tag is skipped, so a damaged GeoTIFF yields less or no georeferencing, never an error. Needs the image extractor (`ocr`, `ocr-wasm` or `ocr-pipeline`) (#3721).
- **ocr:** a page recovered from its embedded images on the batched page route and the multi-page pipeline recovery keeps the headings, lists and paragraphs of VLM or candle backend reads parsed from Markdown, alongside its tables, instead of flattening them. Multi-page recovery switches to the structured document only when every page with text kept a parsed document and every recovered table sits on such a page; otherwise the whole result keeps the flat output, as does a plain-text backend (#3579).
- **xlsx:** `spreadsheet_options.final_view` (default `false`) renders `.xlsx` and `.xls` spreadsheets as a reader sees them: hidden and very-hidden sheets, hidden or zero-width columns, and hidden or zero-height rows are omitted; cells covered by a merged range are blank; and values are rendered with their saved number format (`12.5%`, `0007`) on a best-effort basis, falling back to the raw value for a format it does not render (`.xls` scientific notation included), while saved formula results are kept. When a workbook's visibility records cannot be read, the raw visibility is kept and an `excel_final_view` warning is emitted. The CLI exposes it as `--spreadsheet-final-view`. Raw extraction is unchanged (#3444).
- **ocr:** the error for a Tesseract language that is missing and cannot be downloaded now names the missing `<lang>.traineddata` path next to the `xberg cache warm --tessdata-model <set> --tessdata-languages <lang>` command that pre-fetches it; the OCR guide documents offline installs with German and Fraktur (#3723).
- **docker:** the `best` targets of `Dockerfile.core` and `Dockerfile.full` take an `XBERG_TESSDATA_LANGS` build argument (comma or space separated, for example `deu_latf,frk`) that bakes further `tessdata_best` languages into `/usr/share/xberg/tessdata/best`. Each must be pinned in `pins.rs` and is checked against its SHA-256 in `scripts/ci/tessdata/tessdata_best.all.sha256`; an unpinned name fails the build, and the default adds none (#3723).
- **docker:** the default `fast` target of `Dockerfile.core` and `Dockerfile.full` takes an `XBERG_TESSDATA_FAST_LANGS` build argument (comma or space separated Tesseract codes, for example `deu_frak,frk`) that installs the matching Debian `tesseract-ocr-<code>` packages (`_` becomes `-`). A code without a Debian package fails the build; the default adds none, and `publish-docker.yaml` accepts a `tessdata_fast_langs` and a `tessdata_best_langs` dispatch input that default to empty (#3723).
- **cli:** `xberg cache warm --tessdata-only` downloads only the Tesseract packs chosen by `--tessdata-model` and `--tessdata-languages`, skipping the PaddleOCR and other model downloads a full warm runs first, so an air-gapped host can be staged with German and Fraktur without those models.
- **redaction:** opt-in national identifier detection. Eight `PiiCategory` variants, `national_id`, `tax_id`, `social_security_id`, `health_insurance_id`, `identity_document`, `passport_number`, `driver_license` and `vat_id`, are appended after `Custom`; none is in the default category set. `RedactionConfig.countries` (ISO 3166-1 alpha-2, case-insensitive, `UK` read as `GB` and `EL` as `GR`; empty means every country) narrows them, and a code with no detectors is a validation error that lists the supported codes. Each finding, and each `PatternMatch`, records its `country` and `identifier` (e.g. `"de.tax_id"`). Germany ships first: the Steuer-IdNr, Rentenversicherungsnummer, Krankenversichertennummer, Personalausweis and Reisepass numbers, each validated against its issuing authority's specification, by check digit where the format has one: the nine-character serial printed on the identity card and passport has none and is checked by its alphabet and a nearby keyword only; identifiers whose format random text passes too often are reported only with a keyword such as `Steuer-ID` or `KVNR` nearby. `scan_text_in` is `scan_text` with a country filter; it reads the codes as `RedactionConfig.countries` does and returns the same validation error for a malformed or unsupported code. `PiiCategory`'s `From<String>` and `FromStr` now map `tax_id` and the other new wire names to the new variants instead of `Custom`, so a string that used to name a custom category with one of these labels now selects the built-in one. Exhaustive matches on `PiiCategory` in Rust and in the bindings need arms for the new variants, Rust struct literals of `RedactionFinding` and `PatternMatch` need the two new fields, and those of `RedactionConfig` need `countries`. France ships the numéro de sécurité sociale (NIR, INSEE), Spain the DNI and NIE (Ministerio del Interior), the Netherlands the burgerservicenummer (Belastingdienst 11-proef) and Poland the PESEL (gov.pl, ustawa o ewidencji ludności), each validated by its check digit and structure; the NIR and NIE fire alone, the DNI, BSN and PESEL only with a keyword such as `DNI`, `BSN` or `PESEL` nearby (#3720).
- **redaction:** `passport_number` detection reads the document number from the second line of a German passport machine-readable zone (ICAO Doc 9303 TD3 and TD2 layouts), where the check digit and the `D<<` nationality code follow the number with no word boundary and the standalone Reisepass detector found nothing. The number's 7-3-1 check digit is verified and only the nine-character number is reported, without a keyword, as `de.passport_mrz`. The standalone numbers and their boundaries are unchanged (#3748).
- **redaction:** `tax_id` detection covers Italy and Poland. The Italian codice fiscale of a person (`it.codice_fiscale`, D.M. 23 dicembre 1976) is checked by its layout, a birth month letter and a day that exists in that month, and its control letter, accepts homocodes whose rightmost digits were replaced by letters, and fires without a keyword. The Polish NIP (`pl.nip`, weights 6, 5, 7, 2, 3, 4, 5, 6, 7 modulo 11, compact or grouped `123-456-32-18` and `123-45-63-218`) is reported only with a keyword such as `NIP` nearby. The Spanish CIF is not detected, because the issuing authority does not publish its control-character rule. `IT` is now a supported `RedactionConfig.countries` code (#3720).
- **redaction:** `social_security_id` detection covers Austria. The Versicherungsnummer (`at.svnr`, ten digits whose check digit is the weighted sum of the others modulo 11, per the Hauptverband der österreichischen Sozialversicherungsträger, compact or `1237 010180`) is reported only with a keyword such as `Versicherungsnummer` or `SVNR` nearby. `AT` is now a supported `RedactionConfig.countries` code (#3720).
- **html:** `security_limits.max_html_elements` (default 1,000,000) caps HTML input by an approximate count of markup tags: start and end tags, comments, declarations and processing instructions, including tag-shaped text inside scripts and styles. A linear pre-scan takes the count before any DOM is built. An HTML document over the cap fails with a security error naming the count and the limit. Each EPUB spine member is charged to one total as it is read, navigation and empty members included, and the EPUB fails the same way. An EML or MSG HTML body over the cap is neither converted nor parsed into document structure: its text comes from tag stripping, with a warning, or from the plain-text body. PST message bodies use the default cap. Conversion memory grows by about 0.9 KB per element, so the cap bounds the peak for hostile or very large pages; raise it for trusted input. Rust struct literals of `SecurityLimits` without `..Default::default()` need the new field (#3918).
- **cli:** `xberg batch --stream` extracts inputs in windows of 16 and writes each window as it finishes (JSON Lines with `--format json`, plain documents with `--format text`, files with `--output`), so peak memory is one window of results instead of the whole batch. The default envelope output is unchanged (#3832).
- **benchmarks:** the harness reports character and word error rate (`cer`, `wer`) per fixture, report-only, and ships the `handwriting-page-v1` cohort with a PAGE XML line-scoring library function for handwriting evaluation. (#3722)

### Removed

- **Breaking, rust:** deprecated Rust-only items are removed. Use the replacement: `PdfDocument::page_count()` for `page_count_u32`, `PdfDocument::from_bytes` for `open_from_bytes`, `erase_header` / `erase_footer` for `edit_header` / `edit_footer`, `decompress_ccitt` with `CcittParams { k: -1, .. }` for `decompress_ccitt_group4`, `PaddleOcrEngine` for `OcrLite` and the `class_name` field for `LayoutRegion::class()` / `LayoutDetection::class()`. `ConversionOptions::expand_ligatures` (no effect), `DocumentStructure::node_rendered_offset` (always `None`) and the candle GLM-OCR `forward_compat` shim have no replacement and are gone. Still deprecated until the bindings are regenerated: `paddle_ocr_config` and the CLI `--output-format` flag.

### Changed

- **pdf:** The markdown layout pass keeps a page's raster only when region validation, the table model, a formula or VLM region reader may read it (a page with a table, picture, formula or other region); the other pages hold a small placeholder, so a long document no longer holds every page raster for the whole extraction. When any raster was dropped, OCR renders its own pages and runs its own layout pass instead of reusing the markdown pass's. Output is unchanged. (#3851)
- **native-pdf:** a path fill or stroke under overprint, CMYK compose-first, spot-ink mirroring or a soft mask snapshots only the pixels its outline can reach (grown for anti-aliasing and the stroke's joins and caps) instead of the whole page; rendered pixels are unchanged. Text, `Do` and `sh` paints keep the whole-page snapshot. Rendering six pages of a corpus PDF at 150 DPI took 4.9 s instead of 52.7 s and copied 0.5 MB of snapshots instead of 2.0 GB (#3892).
- **heuristics:** `boundaries_from_extraction_result` returns `Result` and errors when the result has no pages, instead of treating it as one page and returning bogus `1-1` ranges. The default extraction config returns no pages, so request them with `pages.extract_pages = true` (#4199).
- **wordperfect, pdfium:** the WordPerfect result blob is decoded in place and freed afterwards, and the Pdfium backend decodes page and region text straight from the UTF-16 code units Pdfium wrote, each without an extra copy of the buffer (on wasm32 the Pdfium text still takes one copy); output is unchanged (#3885).
- **pdf:** the layout pass renders the pages of a chunk across the Rayon pool, up to the thread budget, instead of one at a time. Chunks, rasters, detections and render warnings are unchanged, and a window renders only the pages predicted to fit the open chunk's memory budget. A 16-page scanned PDF's layout pass took 6.9 s instead of 13.2 s (peak RSS 587 MB instead of 536 MB); text PDFs, where inference dominates, gained 3-11% (#3852).
- **engine-cache:** every in-memory model engine cache (dense, static, sparse and late-interaction embeddings, rerankers, tokenizers, GLiNER and Candle NER, Whisper, Candle OCR) now keeps at most 2 engines and drops the least recently used one, instead of growing with every distinct model, path or revision a request names. This is a behaviour change: a process that alternates between more than 2 models per cache reloads them; raise the bound with the new `xberg::set_engine_cache_limits(Some(n))`, or lift it with `None`. The per-family `set_engine_cache_limit` setters stay. A caller still holding an evicted engine keeps using it. The per-file download and publish lock maps also drop locks nobody holds. (#3856)
- **csv:** CSV and TSV parsing keeps every cell in one flat text buffer with offsets and builds the `Table.cells` strings once at the end, so a 50 MB table takes about half the allocations and 2.8 times less time to extract; content, tables and metadata are unchanged (#3869).
- **native-pdf:** span de-duplication compares against the last kept span's text instead of copying it for every kept span; spans are unchanged. (#3893)
- **native-pdf:** a soft-masked transparency group keeps only the pixels its result covers as the mask's backdrop, and a knockout form group keeps and merges only the pixels inside its clip, instead of copying the whole page. Rendered pixels are unchanged. At 150 DPI, 300 soft-masked groups on one page rendered in 12.6 s instead of 15.5 s with 2.5 GB less allocated, and a 120-paint knockout group in 0.14 s instead of 2.1 s with a 16 MB lower peak (#3892).
- **native-pdf:** a knockout form group that may show Type 3 text also keeps and merges only the pixels inside its clip, instead of the whole page. Rendered pixels are unchanged (#4245).
- **native-pdf:** `PdfImage::into_dynamic_image` is the by-value form of `to_dynamic_image`: a raw RGB or DeviceGray raster is moved into the `DynamicImage` instead of copied, and the page renderer uses it for the `/Mask` and `/SMask` images it no longer needs. `to_dynamic_image` is unchanged, as are the pixels and PNG bytes. (#3887)
- **engine:** a scraped or crawled page moves its markdown into the extraction and borrows its HTML instead of copying the page text first; results are unchanged. (#3893)
- **ocr:** assembling the OCR document structure reads the pages by reference instead of copying every page's paragraphs for the prose-retention check and the layout-ordered assembly; results are unchanged. (#3893)
- **html:** the HTML extractor no longer decodes inline images in its structure pass, which discarded them (the dedicated image pass supplies them when the config asks), and borrows a UTF-8 page instead of copying it. Output is unchanged (#3861).
- **html:** the HTML extractor takes its inline images, SVG included, from the structure pass instead of parsing the page a second time for them, and no longer copies the converted text to pre-render it. Output is unchanged (#3861).
- **pdf:** the renderer keeps the mask plane of the last soft mask it applied on a page and reuses it for the next paint under the same mask, instead of re-rendering the mask form after every paint. It applies only to a mask form with its own `/Resources`, only outside knockout groups, and holds one mask at a time, so a page that alternates between two masks redraws at each change. The plane counts toward the page working-memory limit and is not kept when it would pass it. A mask drawn at a different form nesting depth is not reused, so output pixels are unchanged. (#4146, #4147)
- **runtime:** the shared runtime and the `serve` and `mcp` runtimes cap the Tokio blocking pool at eight threads per unit of the thread budget (`max_threads`, cgroup quota or default cap), within 64 to 512, instead of Tokio's 512; surplus blocking tasks queue rather than spawn threads. The `Dockerfile.full` allocator stays on `MALLOC_ARENA_MAX=2` (#3870).
- **engine:** the per-item and http(s) URL groups of a mixed batch draw from one concurrency budget, so a batch no longer runs a URL conversion on top of a full set of per-item workers (#3831).
- **csv,sqlite:** a CSV or SQLite file read from a path is read and parsed inside one blocking task, mapped rather than copied for the hop, and SQLite deserializes straight from the mapped file instead of through an extra owned copy of the database; output is unchanged. SQLite in-memory input now runs on the shared blocking helper (#3869).
- **docx:** the per-page content DOCX prebuilds moves the rendered text and the converted tables into the single page instead of copying them; output is unchanged (#3890).
- **candle-ocr:** the GLM-OCR, PaddleOCR-VL and DeepSeek-OCR decoders write each step's keys and values into a preallocated cache instead of re-concatenating it, and grouped-query attention uses K and V as cached instead of expanding and copying them per query-head group; generated tokens are unchanged (#3882).
- **odt,odp,doc,ppt:** an ODP or DOC file read from a path is read and parsed inside one blocking task, and a PPT file is opened inside its blocking task, so a mapped file is no longer copied to the heap before the hop. ODT and ODP open their ZIP archive over the input slice instead of a copy of it. Output is unchanged (#3816).
- **wordperfect,transcription:** a WordPerfect or audio file read from a path is opened inside the blocking task and decoded from the mapped file instead of being copied to the heap first; byte input still copies and output is unchanged (#4171).
- **odt:** the list-style merge and the header/footer pass share one read and parse of `styles.xml` instead of each reading it; output and warnings are unchanged (#4166).
- **Breaking (odt,odp):** ODT and ODP return embedded image bytes only when image data is requested (`images.extract_images`, embedded-image OCR, captioning or QR codes), as the other formats do. Images stay listed with the same count, format and descriptions but with empty `data`, and Markdown image links name the package path (`Pictures/<file>`). (#3890)
- **pages:** building pages from elements clones a table only when a page references it, instead of every table of the document; output is unchanged. The spreadsheet and page table copies that remain need a shared table type in the public result and are tracked in (#3868).
- **html,rtf,epub,odt,hwp,markdown,email,pst:** extraction of in-memory input of 64 KiB or more parses on the blocking pool instead of an async worker, as path input already did; smaller input, foreign runtimes and wasm32 parse inline, and output is unchanged. (#3862).
- **image,code:** HEIC decoding and the OCR DPI normalisation of an image of 64 KiB or more, and extraction of source code of 64 KiB or more (bytes, or a file of that size), run on the blocking pool instead of an async worker; smaller input, foreign runtimes, wasm32 and builds without `tokio-runtime` run inline, and output is unchanged (#3862).
- **json:** JSON, JSONL, YAML and TOML extraction moves the flattened fields, parser metadata and the GeoJSON summary into `metadata.additional` instead of copying them; output is unchanged (#3866).
- **chunking:** chunking a formatted rendering no longer locates the pages in the plain text it never reads; chunks and page numbers are unchanged. (#3880)
- **chunking:** page-boundary recomputation borrows a page that is already paragraph-normalised instead of copying it; boundaries are unchanged. (#3880)
- **chunking:** with tokenizer sizing, `token_count` is taken from the size the splitter already measured for each chunk instead of tokenizing every chunk a second time; chunks and counts are unchanged (#3879).
- **classification:** a request waiting for admission or for a pooled local classifier session now gives up after five minutes with a timeout error instead of waiting indefinitely (#3858).
- **pdf:** `XBERG_PDF_FONT_CACHE_ENTRIES` sets the entry cap of the process-wide parsed-font cache (default 1024, `0` disables), applied once when the first PDF is opened; `set_global_font_cache_capacity` was previously not reachable from xberg (#3855).
- **paddle-ocr:** the angle classifier scores crops in batches of six per inference instead of one per crop, falling back to per-crop inference for a model exported with a fixed batch of one. Angles are unchanged (#3885).
- **paddle-ocr:** DBNet scoring reads the prediction map in place instead of copying it and each region's crop, and the page-hash for the confidence debug log is computed only when that log is enabled. Boxes and scores are unchanged (#3885).
- **candle-ocr:** PaddleOCR-VL picks its dtype from the resolved device like DeepSeek-OCR does: BF16 on CUDA, F16 on Metal, F32 on CPU. CPU output is unchanged (#3883).
- **pdf:** the page probes, the script and picture-layer checks and the OCR page renderers reopen the PDF from the extraction's shared buffer instead of copying the whole file for each open (#3807).
- **ocr:** the WebAssembly Tesseract backend borrows the caller's `tessdata_bytes` entry or the bundled English model instead of copying several megabytes per request, and a standalone image that needs no resize is passed to OCR as-is instead of being re-encoded as PNG; a resized one is re-encoded with fast compression (#3829, #3863).
- **pdf:** the page rasterizer's font file cache is bounded by a 128 MiB least-recently-used budget (`set_global_font_file_cache_budget`), evicts the parsed faces built over an evicted file, and is released by `clear_global_font_cache`. The unused `load_unicode_fallback_bytes` and `load_cjk_fallback_bytes` helpers are removed. (#3842)
- **rtf:** whitespace normalization composes its offset mapping from a lazily generated first stage instead of a dense per-character vector, and the plain variant scans its text without a `Vec<char>` copy; text and offsets are unchanged (#3865).
- **pdf:** table stitching borrows the native tables and clones each once instead of three times, and paragraph plain text is borrowed for paragraphs of at most one segment; structure output is unchanged (#3853).
- **pdf:** script-evidence segment comparisons (the inline-math glyph lookup, run-context checks and script ordering) compare a stored key against a segment in place instead of copying the segment text into a temporary key for every pair; structure output is unchanged (#3853).
- **pdf:** the page rasterizer reads a system font file once and shares it across every face of a `.ttc` collection instead of copying the whole file per face, and the bundled CJK fallback font is held in memory once instead of three times (#3842)
- **pdf:** an ICC profile is hashed once when it is parsed instead of on every transform-cache lookup, and a PNG-predicted stream (Predictor 10-15, TIFF Predictor 2, Predictor 1 inside the filter pipeline) is decoded in place instead of into a second buffer, halving the peak memory of a large raster. Output is unchanged.
- **pdf:** a DeviceN or Separation `/BC` colour whose alternate space is an `/ICCBased` stream now inflates, parses and compiles that profile once per document instead of once per colour. Output is unchanged.
- **chunking:** the semantic chunker, sparse and late-interaction chunk vectors embed in engine-sized batches, shortest text first within each batch so the tokenizer pads less, and stop at the extraction time limit between batches; a topic-detection run the limit ends reports a `time_limit` warning and leaves the document without chunks (#3879)
- **pdf:** the page annotation walks (widget spans, annotation content spans, non-widget annotation text) share the cached page, `/Annots` array and annotation dictionaries instead of deep-copying them per annotation (#3896)
- **pdf:** the fallback LZW decoder keeps its string table as prefix links instead of a string per entry, and the corrupt-Flate header-correction retry no longer copies the stream (#3889)
- **pdf:** the text-show operators move their strings and `TJ` elements out of the parsed operands instead of cloning them, and Type0 glyphs are classified (ink, letter count) from the memoised mapping without allocating a `String` per glyph (#3888)
- **pdf:** the native layout projection of a page is planned on the page's own worker after the table filter runs once, instead of serially on a clone of its segments, and the native tables are moved into table emission rather than copied; paragraph text is joined without an intermediate vector. Extraction output is unchanged.
- **image:** the OCR bytes of a standalone image are moved into the shared buffer instead of copied, and an image that cannot be normalised no longer copies the original first (#3863)
- **cli:** on macOS a mapped large block that is reallocated within the pages it already owns is returned as is, and a shrink unmaps the tail instead of copying into a new mapping (#3873)
- **archive:** a member decoded through charset detection has its BOM removed in place instead of copied (#3835)
- **archive:** a text member that is valid UTF-8 without a BOM is held once, as its decoded text, instead of as both raw bytes and a copy of the text; child extraction reads the text's bytes, and extracted output is unchanged (#3835).
- **csv,xlsx:** the CSV table's element text is moved in rather than copied, CSV inputs of 256 KiB or more parse on the blocking pool instead of an async worker, and a workbook's cells and sheet markdown are moved into the document instead of cloned
- **json,jsonl:** documents whose root the structure builder walks no longer pretty-print a second copy of themselves
- **cache:** the engine result cache (`Engine` with a cache backend) stores results as msgpack instead of JSON, so image bytes stay binary rather than becoming arrays of numbers about 3.5 times their size; entries written as JSON by an earlier build fail to decode and are re-extracted. The file extraction cache reads a source's `.meta` sidecar once per lookup instead of twice, and runs its periodic size and age cleanup on a background thread instead of inside the writing call (#3828, #3830).
- **pdf:** resolving a page by walking the page tree reads each node it passes without deep-copying it, so reaching one of the first pages of a flat tree no longer copies every earlier leaf dictionary (#3844).
- **pdf:** native structure assembly skips outline heading recovery when the document has no outline, borrows a paragraph's text instead of cloning it in the heading and changelog checks, and compares consecutive paragraphs' collapsed text only when their cheap shape checks already agree (#3853).
- **pdf,cli:** appending a polygon annotation reserves its output buffer once instead of reallocating the whole PDF on the first write, and `xberg extract --format json` streams the envelope to stdout instead of building the whole string first (#3896).
- **pdf:** layout page rasters are shared as `Arc<RgbImage>` through the layout pass, native formula and region-VLM readers and the OCR route, so the auto path holds them once instead of deep-cloning every page image (#3851).
- **email,xml:** an email attachment's base64 body is decoded once instead of twice, and the XML and SVG extractor no longer allocates a name, text and trimmed-output copy per element (#3891).
- **docx,pptx,ppt:** a DOCX table's cells, header and Markdown are handed to the document builder from the conversion instead of being rendered and compared a second time, PPTX extraction skips the whole-deck Markdown render when no page tracking reads it, and a legacy PPT deck stops inflating embedded objects once `max_files_in_archive` is reached and passes an OLE object's bytes on without copying (#3890, #3891).
- **ppt:** a legacy PPT deck's embedded OLE objects are read from the stream and persist chain the text parse already resolved, so the compound file is no longer opened and its `PowerPoint Document` and `Current User` streams reread (#3891).
- **odt,odp:** a picture referenced by several frames is held once instead of copied per frame, picture and formula names are listed without opening every archive entry, and ODT and ODP read their metadata from the archive already opened and validated for the body instead of opening and validating it a second time (#3890).
- **language-detection,keywords,quality:** language detection, keyword extraction and quality scoring of text of 64 KiB or more run on the blocking pool instead of the async worker when the shared runtime drives the extraction, so a large document no longer stalls other requests; smaller text, other runtimes, wasm32 and builds without `tokio-runtime` run inline (#3836).
- **html:** under batch extraction the HTML extractor runs on a blocking thread instead of the async worker, so a large page no longer stalls other requests (#3862).
- **html,rtf,epub,odt,hwp,email,pst:** extracting a file by path parses it on a blocking thread instead of the async worker, so a large document no longer stalls other requests (#3862).
- **pdf:** the global font cache also holds at most 128 MB of embedded font programs (oldest fonts leave first; a font larger than the cap is not cached), and a font's per-code Unicode memo stops growing at 65,536 entries, so a long-running server no longer accumulates full CJK fonts or adversarial CID codes. The 64-bit font identity hash is unchanged (GH#3855).
- **langchain:** `XbergLoader.lazy_load` and `alazy_load` extract a multi-input load in groups of 32 and yield each group's documents before reading the next, instead of holding the whole directory's results (#3885).
- **gliner:** Token encoding reuses the encoding of a word already seen in the same call, so the label prompt repeated in every row is no longer re-encoded per row (#3885).
- **wasm:** `XbergEngine.extract` reads a `Uint8Array` `bytes` field with one copy instead of deserialising it byte by byte through the JS iterator, which cost seconds for a multi-megabyte document. Retaining the layout and orientation models across calls and enabling `simd128` are not part of this change (#3871).
- **wasm:** The Tesseract WebAssembly backend keeps one initialised engine per model and language and shares its cached tessdata, instead of rebuilding the engine and copying about 4 MB of tessdata for every page. Caller-supplied tessdata still builds a fresh engine per call (#3884).
- **ocr:** The source-raster quantity retry reads from a pooled Tesseract engine instead of creating and initialising a new one for every table region with a blank quantity cell (#3823).
- **stopwords:** keyword extraction and token reduction parse only the stopword list of the language they need, once, instead of building all 64 languages (about 45,000 strings) on first use. The public `STOPWORDS` static still holds every language (GH#3873, item 1; the duplicate crates and the per-request tessdata digest are not part of this change).
- **pdf:** a document's VLM layout-region requests, from `layout.vlm_regions` or `ocr.vlm_fallback`, go as one batch with at most `ocr.vlm_config.max_concurrency` in flight (one at a time when it is unset, as before), logged as one `VLM batch` line on the `xberg::region_vlm` target. A task prompt's temperature 0 is set on the request alone, so those requests count against the same `max_concurrency` cap as the rest.
- **heic:** HEIC, HEIF and AVIF still images are decoded, and HEIF output encoded, by the pure-Rust [heifer](https://crates.io/crates/heifer) crate (0.11.0) instead of libheif, with the same security limits. No build, package, archive or Docker image links or ships libheif, libde265, libaom or any other native HEIF codec any more, so `XBERG_LIBHEIF_PATH` is gone, the CLI archives drop the codec libraries and their LGPL source offer, and Windows, macOS PHP and Elixir builds no longer need a separate HEIF stack. HEIC, HEIF and AVIF now decode in every binding and on every platform: `heic` is part of `windows-target`, `windows-gnu-target`, `wasm-target`, `android-target` (also used for iOS) and the desktop FFI default. The `heic-dynamic` feature remains as an alias of `heic`, and the `xberg-libheif` crate is no longer published. On the 289 av1-avif test files both decoders read, heifer and libheif agree to at least 30 dB PSNR (median 48 dB) except on 11 where libheif differs from libavif and dav1d (odd `clap` offsets, full-range files with unspecified matrix coefficients, limited-range alpha); heifer matches libavif on those. heifer upsamples chroma as Apple's decoder does, so pixels can differ slightly from earlier releases (49 to 58 dB PSNR against libheif on real photos), and a truncated HEIC that libheif decoded partially is now a parsing error.
- **Breaking (keywords):** keyword extraction scores at most `keywords.max_input_bytes` (default 4 MiB) of text, sampled evenly across the document, and warns when it samples. `ngram_range.max` is limited to 5 and `max_keywords` to 1000 (#3881).
- **Breaking (pages):** `pages` is returned only when `pages.extract_pages` is true (enabled automatically for chunking, element-based output, the PDF heading hierarchy, vector geometry and plan regions). Earlier versions returned pages for every paged format regardless of the setting. Page counts and page boundaries in metadata are unchanged (#3868).
- **Breaking (Rust):** the `full-no-heic` feature is removed. Use `full`, or the new `full-no-candle` (`full` without the Candle OCR backends) where `full-no-heic` was used to leave Candle out.
- **release:** the `xberg-cli-x86_64-pc-windows-msvc-no-gpl-lgpl.zip` archive is no longer published: the regular Windows archive carries no LGPL or GPL codec either.
- **Breaking (release):** Intel macOS (`x86_64-apple-darwin`) is no longer supported. No Python wheel, CLI archive, CLI proxy wheel or Go FFI library is built for it, and the Rust `macos-intel-target` and `xberg-cli` `macos-intel` features are removed, because ONNX Runtime 1.24 and later ship no x86_64 macOS build. Apple Silicon (`aarch64-apple-darwin`) is unchanged.
- **Breaking (Rust):** the `ort` crate now targets ONNX Runtime API 24 (was 18), because no shipped target needs an older runtime since Intel macOS was dropped (ADR 0025): the packages and glibc images bundle 1.32, and the Alpine images link Alpine's onnxruntime (1.24.4 in 3.24, 1.30 in edge). Anyone who loads an ONNX Runtime 1.18-1.23, whether as a library user through `ort-dynamic` or by pointing `ORT_DYLIB_PATH` at it from the CLI or a Docker image, must move to 1.24 or newer; the runtimes bundled with the language packages, CLI archives and Docker images are compatible.
- **layout:** `layout.strategy: auto` selects a PDF page for the layout model by what its text layer gets wrong: numbered or displayed equations, aligned numeric columns, heavy ruling, damaged glyphs (unmapped or private-use glyphs, stacked bracket pieces, detached accents, empty brackets), scanned and outlined pages, and pages where the bounding boxes of images and drawn shapes, page backgrounds and straight lines left out, add up to at least 15% of the page. The previous geometry pre-screen selected nearly every page. Setting the new `layout.auto_graphics_pages` (default `true`) to `false` also skips graphics-heavy pages unless their text needs layout. `layout_gate_reasons` adds `math_text`, `table_text`, `text_damage`, `scanned_page` and `blank_page`; drops `sparse_text`, `multi_column`, `table_grid`, `ruled_lines` and `form_widgets`; `no_text_layer` now marks outlined text only.
- **candle-ocr:** the DeepSeek-OCR, GLM-OCR, TrOCR and PaddleOCR-VL engine pools keep at most two engines resident each and drop the least recently used one, instead of holding every distinct model path, revision and dtype for the life of the process (GH#3856).
- **llm:** the LLM client pool evicts the least recently used client once 256 distinct configurations are held, instead of leaving later configurations unpooled, so the provider in-flight limit keeps applying to them. The local embedding semaphore admits the number of model sessions the thread budget supports, as the reranker does, rather than the full budget (GH#3858; pool waits that ignore cancellation are unchanged).
- **keywords:** keyword positions for all of a document's keywords come from one Aho-Corasick pass over the text instead of one scan per keyword; offsets are unchanged (#3834).
- **keywords:** YAKE preprocessing slices words out of the input text and lowercases each distinct word once, sharing the result between its occurrences, instead of allocating three strings per word occurrence; keywords and scores are unchanged (#3834).
- **quality:** the script and style penalty matches `<script>` and `<style>` tags case-insensitively in place instead of lowercasing a copy of the whole text; scores are unchanged (#3881).
- **pdf:** the native PDF engine shares a page's cached `/Resources` dictionary, page dictionary and font sets between readers instead of deep-copying them on every page read, so a document whose pages point at one large `/Resources` object no longer copies it per page and per XObject lookup; extracted output is unchanged (#3840).
- **pdf:** a page's cached text spans are handed to the search index without a second copy, and cached font sets are shared by reference on a cache hit (#3844).
- **pdf:** the native PDF engine keeps its cross-reference table in a `Vec` indexed by object number instead of a `HashMap`, falling back to a map for object numbers past 4 million or far beyond the entries held, so a file declaring huge object numbers allocates nothing for them; a presized (image) Flate stream is pinned to skip the corrupt-stream brute-force scan (#3889).
- **image:** OCR of a multi-frame TIFF shares one file buffer across its frames instead of copying the whole file for every frame; extracted text is unchanged (#3859).
- **pdf:** the native PDF engine reads a ToUnicode range-mapped character, the byte-to-character table and the rasterizer's per-glyph character without allocating a `String` for each; decoded text is unchanged (#3888).
- **pdf:** native script-evidence inventory counts and lookups key on borrowed segment text instead of an owned copy per segment, and a line validates its script owners against one inventory count instead of one per owner; output is unchanged (#3853).
- **pdf:** the native PDF engine decodes each glyph of a simple font into an inline buffer instead of an owned `String`, and takes `Tf` font names and `BDC` operands out of the parsed operand list or borrows an inline marked-content dictionary instead of cloning them; extracted text and spans are unchanged (#3888).
- **bindings:** alef is bumped to 0.135.16 and the bindings are regenerated. The Java binding now declares the `Option<Vec<u8>>` accessors `xberg_email_attachment_data` and `xberg_extract_input_bytes` with their `out_len` parameter, matching the C header (alef#1090).
- **Breaking (structured):** Structured formats (JSON, JSONL, YAML, TOML) no longer copy the document into `metadata.additional`: `flattened_fields` and the per-path text keys are removed. Every field value is in `content`. `field_count`, `data_format` and the GeoJSON keys are unchanged. In Rust, `StructuredDataResult.text_fields` is now the count `text_field_count` and `flattened` is removed (#3866).
- **Breaking (Rust):** `PdfError` no longer converts from lopdf 0.45 errors (`From<lopdf::Error>` of that release); the conversion from the lopdf version xberg depends on remains. The `lopdf` 0.45 dependency is dropped from the lock. (#3873)
- **deps:** `deny.toml` sets `multiple-versions = "deny"` with a reasoned skip list of the duplicate crate versions that ship today, so a new duplicate fails the license/bans gate (`mise run rust:check:licenses`) instead of arriving unnoticed. (#3873)
- **Breaking (engine):** `CacheBackend::get` returns `Result<Option<Bytes>>` instead of `Option<Vec<u8>>`, so a backend can report a failed read. The engine logs the error at `warn` and treats it as a cache miss; an extraction never fails because the cache did.

### Fixed

- **runtime:** a process that forks after using xberg no longer hangs at random in the child on Linux: liter-llm 3.0.6 stops turning on tokio's `parking_lot` feature, so the Rust library, the CLI and the Python and Node.js packages build without it. The PHP extension and the C library behind the Go, Java, C# and Zig bindings still enable it through tokio's `full` feature (#3849).
- **asciidoc:** a table's `cols` attribute that is a single number (`[cols=3]`) is read as that many columns, and `;` separates column specs like `,` does (`[cols="1;2;1"]`). Before, both counted as one column, so a table written one cell per line came out as one-column rows. Repeat counts are added with saturation, so `[cols="18446744073709551615*;1"]` no longer overflows (#4232).
- **asciidoc:** a `<<<` page break and a `'''` thematic break (three or more characters) on a line that starts a block are read as markup instead of being kept as paragraph text: `<<<` becomes a page break and `'''` is dropped. Block attributes and a block title written before either break are cleared there, as other blocks clear them, so they no longer apply to the block after it (#4235).
- **asciidoc:** explicitly numbered items (`1. first`, `2. second`) are read as an ordered list instead of a paragraph, and keep their source numbers in the output, so a list starting at `3.` or a line of prose such as `14. März 2024` loses nothing. A numbered line that wraps a running paragraph, or an item outside a numbered list (`* Founded in` / `2024. Then more text.`), continues its text (#4234).
- **ocr:** Candle OCR backends no longer fail `backend_options` validation when caching is disabled (`--no-cache`, `use_cache = false`) (#4275).
- **orgmode:** a heading's priority cookie (`[#A]`, or an integer from `[#0]` to `[#64]`) is no longer kept as heading text, and tags right after it (`* [#A] :tag:`) are split off as they are after a title. The heading anchor changes with the text, so `* [#A] Task` is anchored as `task` instead of `a-task`; an Org link `[[#a-task]]` that targeted the old anchor no longer resolves; point it at `[[#task]]` (#4239).
- **pdf:** a `gs` operator whose ExtGState has `/Font [fontRef size]` now sets the text font and size as `Tf` does, in rendering and in text extraction; text shown after it used to keep the previous font, or none, so a page that selects its font only through an ExtGState rendered and extracted blank (#4223).
- **pdf:** a Type 3 glyph procedure is clipped by the clip in force where the text is shown, both a `W n` clip and the `/BBox` or caller clip of the form it is shown in, instead of painting past it; the procedure's own clip narrows that clip (#4222).
- **asciidoc:** an escaped pipe (`\|`) inside a table cell stays a literal pipe in the cell instead of splitting it (#4233).
- **pdf:** an embedded font whose `/Encoding` is a bare name such as `/WinAnsiEncoding` now decodes through that named encoding wherever it defines the code; the font program's built-in encoding only fills codes the named encoding leaves undefined (ISO 32000-1 §9.6.6.1). Previously the built-in entries overrode the named encoding, so a font whose program remapped a defined code (for example a space at 0xCA) decoded to the program's glyph instead of the named encoding's. This applies to a Type 1 program, and to a CFF program in a font not declared `/Type1` or `/MMType1`; the built-in encoding of a CFF program in a `/Type1` or `/MMType1` font was not read here before and is not now. StandardEncoding code 0x60 now decodes as `‘` (U+2018) instead of a grave accent in every font read through StandardEncoding, embedded or not, including an `/Encoding` dictionary and a font with no `/Encoding`; code 0xD0 already decoded as an em dash (#4033, #4308, #4309).
- **tesseract:** the paragraph-metadata test no longer assumes a paragraph without a model is skipped. Tesseract 5.5.5 defines every output of `PageIterator::ParagraphInfo` (justification unknown, not a list item, not a crown, indent 0), so such a paragraph is now reported with those defaults; the test accepts either outcome and checks the values stay fixed across reads.
- **pdf:** with pages requested, `pages[n].content` carries a picture's OCR words exactly when the document `content` of the same format does, with `images.append_ocr_text` on or off: `dot` and a registered custom renderer whose output has no paragraph text carry none, while `djot` and a registered renderer that returns the plain rendering carry them, JSON carries the words of a picture anchored in the text and not those of an image element. Plain, Markdown, HTML and a custom format name with no renderer are unchanged (#4231).
- **wasm:** `detectLayout` no longer traps with "time not implemented on this platform". Core timing used `std::time::Instant`, whose `now()` panics on `wasm32-unknown-unknown`; every `Instant` in `xberg` is now `web_time::Instant` (the std type on native targets, `performance.now` on wasm), and `tests/no_std_instant.rs` fails if `std::time::Instant` returns to `crates/xberg/src` (#4212).
- **pdf:** the kept soft-mask plane no longer lowers the DPI of a page near its memory limit. The plane is dropped when a reservation would pass the limit and is not counted against it otherwise, so a page renders at the DPI it had before the plane was kept; the retry handling of the plane is covered by tests (#4207, #4197).
- **pdf:** the title of an IRS Publication 15-T Wage Bracket table page and the payroll period under it are no longer dropped as a running header on a page whose content stream is over 256 KiB. The producer tags the table's repeated header rows, title included, as an untyped `/Artifact << /Type /Pagination >>`; since #4052 read that tag on these pages, the title in the top band was dropped. A top-band line centred on a table is now kept when the tagged header rows below the band stack down to the table's rows; a running head set flush with the table's edge is still dropped (#4126).
- **cli:** `xberg cache warm --tessdata-only` is rejected when combined with a flag that selects another model family (`--embedding-model`, `--all-embeddings`, `--layout-model`, `--all-table-models`, `--all-grammars`, `--grammar-groups`, `--grammars`, `--ner`, `--ner-model`, `--all-ner-models` and the captioning and classification flags), where it used to exit 0 without fetching them, and its summary no longer names a Hugging Face cache it never reads.
- **benchmarks:** the `concurrency_scaling` bench sets `output_format = markdown`, so its layout cohort no longer panics on the validation that rejects layout with plain output (#4062). `scripts/benchmarks/ab-rss.sh` measures a byte copy of A as a null side, prints `null_pct` and marks a delta within that band as `noise`, and alternates the A/B order per round, because two byte-identical binaries read about +23% apart in peak RSS (#4075).
- **benchmarks:** `scripts/benchmarks/ab-rss.sh` rejects an extraction that exits 0 with empty output, summarises fixture names that contain a backslash, and sets `MALLOC_ARENA_MAX=1` next to `MallocMaxMagazines` so glibc runs use one arena too (#4075).
- **build:** a build with `ocr`/`candle-ocr` but no individual Candle OCR backend (the Dart and Swift binding feature sets) no longer fails on an unused engine-cache bound; the bounded cache is gated on the backends that use it.
- **wasm:** extracting a PDF with embedded files no longer leaves the `extract` promise pending forever; the attachment scan called `tokio::task::spawn_blocking`, which panics without a Tokio runtime, and now runs inline on wasm32.
- **pdf:** the document structure keeps the spaces a page draws between Korean words. It treated Hangul as a script without word spaces, so `오늘 아침에` came out as `오늘아침에`, and a page of 20 words or more then failed the structure/text coverage check and fell back to flat text with no bounding boxes or headings (#4059).
- **pdf:** in the document structure, a line break with no space drawn at it reads as a space next to Korean text, as it does in the plain text output. The page does not tell a break between two words from one inside a word, and rejoining the two fused real words (`시원했다` + `아이들은` became `시원했다아이들은`); a Korean word split across two lines now reads as two words. Chinese and Japanese text still joins across a line break (#4059).
- **ocr:** a line of names, surnames or product names that Tesseract reads with a mean word confidence of 88 or more is kept, however many of its words the dictionary rejects. Before, the dictionary-noise filter dropped it whole with no warning; random-letter lines read at lower confidence are still removed (#4044).
- **formula-recognition:** `recognize_crop_blocking` is built only with `pdf`, its sole caller, so a build with `ocr` and `formula-recognition` but no `pdf` no longer fails `-D warnings` on dead code (#4050).
- **excel:** a cancelled or timed-out extraction now stops the workbook parse at the next sheet instead of finishing every remaining sheet; the token was checked only before and after the whole parse (#3875).
- **pst,pptx,ner:** a cancelled or timed-out extraction now stops the PST message loop, the PPTX slide loop and GLiNER inference at the next message, slide or window batch instead of finishing the whole document (#3875).
- **transcription,ocr:** a cancelled or timed-out extraction now stops Whisper transcription at the next 30-second window and GLM-OCR paired mode at the next layout region instead of decoding the rest of the recording or page (#3875).
- **ocr,formula-recognition:** a cancelled or timed-out extraction now stops the Candle TrOCR, PaddleOCR-VL, DeepSeek-OCR and GLM-OCR whole-page decode at the next generated token, and LaTeX formula recognition at the next crop or decode step, instead of decoding to the token limit (#3875).
- **pdf:** a table's spanning header line, such as the "And your filing status is" line over each panel of an IRS credit table, is no longer dropped as a running header when the page wraps its text in an untyped `/Artifact << /Type /Pagination >>` and the line lies in the top or bottom band. A line in those bands that sits within a table's columns and a few line heights of its rows now stays body text; a band line with no table beside it is still dropped (#3982).
- **pdf:** a page set as two copies of one table side by side, such as the IRS earned income credit tables, reads its left copy and then its right copy whether or not the producer tags the header cells as untyped pagination. Header texts that recur at one offset between the copies, written copy after copy, now keep the content-stream order; before, the row sort interleaved the two header halves, and only a page whose header cells were partly untagged was kept in stream order by accident. An untyped-pagination title set across the full width of a table is kept with the header the table owns instead of being dropped as a running header (#4093).
- **pdf:** one-line entries set apart by space after, such as opening hours (`Monday 8 to 12`, `Tuesday 8 to 12`, ...), stay one paragraph each when three or more of them follow each other without punctuation at one left edge and size, each ending more than two font sizes short of the column's wrapped lines. Before, the continuation merge rejoined them into one line because no entry ended a sentence (#3987).
- **pdf:** one-line entries set double-spaced directly below a heading, with no tighter paragraph on the page, such as opening hours under `Opening hours`, now stay one paragraph each when four or more short lines in a row open with a capital at one left edge and size. Before, their pitch was taken as the page's leading and they were joined into one paragraph; double-spaced prose, whose lines run wider than 20 font sizes, still stays one paragraph (#3987).
- **pdf:** a sentence wrapped in a narrow double-spaced column, each line opening with a capital, is one paragraph again, with or without a heading above it. The rule for one-line entries set double-spaced (opening hours under `Opening hours`) now needs a heading directly above the entries and lines narrower than 12 font sizes; before, it cut such a sentence into one paragraph per line (#4144).
- **pdf:** on a page whose content stream exceeds 256 KiB, a text region that follows a marked-content `BDC` now starts at the `BDC` operands instead of the start of its line, so a `cm` or properties dictionary wrapped onto that line is no longer cut and no longer builds a wrong matrix (#3697).
- **pdf:** on a page whose content stream exceeds 256 KiB, the name before a `Do` is no longer lost when a NUL byte or a `%` comment stands between it and the operator, and a `Do` inside a comment is no longer read as an operator (#3973). The two array skippers in the content-stream scanners also treat `%` as a comment (#3974).
- **ocr:** formula recognition on the image layout route uses the same provider as layout detection: `XBERG_ORT_EP`, then `layout.acceleration`, then the top-level `acceleration`, then `auto`; a global `acceleration` with no `layout.acceleration` no longer leaves it on `auto` (#3725).
- **pdf:** an embedded Type 1 font with `MacRomanEncoding` draws `quotesingle` and `grave` for codes 39 and 96 instead of StandardEncoding's `quoteright` and `quoteleft`; WinAnsi and PDFDoc already did, and a test now pins all four named encodings (#4038).
- **api:** a request that disconnects mid-extraction (`/extract`, `/process`, `/v1/convert/file`) keeps its `XBERG_MAX_CONCURRENT_REQUESTS` slot until its blocking work has stopped, and the two OpenWebUI routes now cancel that work on disconnect. An async job that hits its timeout keeps its execution slot until its extraction stops. Previously the slot freed at once, so aborted or timed-out work could run beyond the limit (#3876, #3877).
- **markdown:** a table cell that starts with `-`, such as the `-` a spreadsheet's number format shows for zero, is written bare again; comrak 1.4 had made it `\-`.
- **ocr:** a document or batch that is cancelled or reaches its time limit while waiting for a free Tesseract engine stops waiting at once instead of holding its blocking thread until another page releases one (#3858).
- **pdf:** the process-wide font cache is keyed by a 128-bit BLAKE3 digest of the font's resolved content instead of a 64-bit hash, so unrelated fonts in different documents cannot collide on one key (#3855).
- **structured:** JSON, JSONL, YAML and TOML input larger than `security_limits.max_content_size` is rejected before parsing instead of after the document was copied several times (#3866).
- **pdf:** a formula region whose recognition fails now adds a `formula_recognition` processing warning, naming the page and, for an explicit GPU provider, that provider. Before, PDF extraction wrote only a log line and the page silently kept its OCR text (#3730).
- **ocr:** the `layout-ocr` warning on an image whose layout-region OCR failed now names an explicit execution provider that had no CPU retry, as the PDF layout stage does (#3726).
- **runtime:** a forked child (gunicorn `--preload`, `multiprocessing` with the fork start method) builds its own Tokio runtime on first use instead of waiting forever on the parent's, which has no worker threads after `fork`.
- **runtime:** a forked child runs xberg's parallel stages (PDF pages, OCR and render batches, PDF image and OCR JPEG decoding, embedding normalisation) on a Rayon pool of its own instead of waiting forever on the parent's global pool, which has no worker threads after `fork`; the concurrency guide lists what still needs xberg loaded after the fork (#3849).
- **engine:** a batch that mixes http(s) URLs with files or bytes runs the shared-URL group and the per-item group concurrently instead of one after the other.
- **api:** `POST /extract-async` answers 429 while the job store is full before reading its body, so a submission that would be refused no longer buffers and parses up to the body limit first; a full store now returns 429 ahead of any validation error. `/detect`, a MIME sniff, no longer takes an extraction concurrency slot, so it answers while every extraction slot is busy (#3877).
- **pdf:** `disable_ocr = true` or `ocr.enabled = false` stops only page OCR again. Table, picture and unclassified layout regions (`layout.vlm_regions`, `ocr.vlm_fallback`) and formula regions (`layout.formula_model = "vlm"`) are read by `ocr.vlm_config` whenever their own settings select them, since such a read happens only where a VLM is configured for it; earlier in this release, disabling OCR stopped these reads too.
- **pdf:** `layout.formula_model = "vlm"` with no `ocr.vlm_config` is no longer refused as invalid configuration. It is treated as no formula model: formula regions keep their text layer, a display equation is not cut out of the paragraph around it, and a warning is logged.
- **formulas:** a formula's LaTeX loses `\(...\)` delimiters as it loses `$$...$$`, `\[...\]` and `$...$`, and an empty delimiter pair (`$$$$`) gives no formula, wherever delimited math is stored as a formula (HTML `math/tex` scripts and equation images, Jupyter, AsciiDoc, MathML, formula XML, GLM-OCR formula regions and PDF formula regions read by a VLM), and GLM-OCR writes no empty `$$` block for a formula region with no LaTeX.
- **pdf:** the `formula_model = "vlm"` answer check counts a Greek letter as one letter however it is written: a styled math symbol (bold, italic, sans-serif), a capital or small letter, a variant form (`\varepsilon`, the kappa symbol U+03F0) or its LaTeX command. An array's column spec with nested braces (`{@{}c@{}}`) is skipped as markup. The native math rebuild spells the kappa symbol as `\varkappa`, as it already spells the other variant Greek letters, where it wrote the raw glyph before.
- **pdf:** page text holding a bracketed address that ends in `/>`, such as `<www.example.org/data/>`, is no longer read as html, so the address and the lines between two such addresses stay in the output. Only a real self-closing tag (`<br/>`, `<img src="x" />`) marks a page as html (#4008).
- **pipeline:** the divergence checks for the preserved element tree and the rendered output format keep a 64-bit fingerprint of the pre-processing text (and of its NFC form) instead of full copies of `content` and `formatted_content` through post-processing. The checks' decisions are unchanged. (#3880)
- **language:** `detect_multiple` slices the text into 200-character chunks by byte offsets instead of decoding it into a `Vec<char>` and building a `String` per chunk. Detected languages are unchanged. (#3836)
- **quality:** the script and style noise check no longer makes an ASCII-lowercased copy of the whole text twice per score; it matches the tag needles ASCII-case-insensitively on the original bytes. Scores are unchanged. (#3881)
- **keywords:** keyword positions no longer decode the whole document into a `Vec<char>` once per keyword, and the `min_score` filter runs before positions are computed, so discarded keywords cost no scan. Keyword output is unchanged. (#3834)

- **email:** an MSG whose compound-file header declares more FAT sectors than the file holds is zero-padded only up to `security_limits.max_content_size` (default 100 MB; it was a fixed 256 MiB), so a tiny truncated file can no longer force a large allocation. An MSG that needs more padding than that fails to parse (#3864).
- **pdf:** the layout detection pass stops at the next page when the extraction is cancelled or its timeout fires, instead of rendering and running inference on every remaining page while holding the model session and page rasters (#3875).
- **ocr:** each Candle OCR engine pool (TrOCR, PaddleOCR-VL, DeepSeek-OCR, GLM-OCR) keeps at most two engines resident and drops the least recently used, instead of growing with every distinct model path, revision or dtype a request names. A workload that alternates among more than two configurations of one backend reloads the evicted model (#3856).
- **api,mcp:** a dropped `POST /extract` request and a cancelled MCP `extract` or `extract_batch` task now cancel their extraction token, so blocking work stops at its next checkpoint instead of running to completion unobserved (#3876).
- **api:** finished async jobs keep their result as serialised JSON and the finished-job store is bounded by result bytes (256 MiB, at most 10,000 jobs) instead of entry count alone, so large results with image bytes no longer exhaust memory and `GET /jobs/{id}` no longer copies the result tree. A result larger than the budget now fails its job with a retention-limit error. The response body is unchanged (#3825).
- **pdf:** a column head printed inside a table's box but in none of its cells, such as the `0` over the credit columns `0 1 2 3` of the IRS EIC table, is kept as text when body cells also hold `0`. A short run made of whole cell words is a table's copy only when a row that holds a word printed beside it also holds the run, or when cells holding its words are left over once every copy printed in its row is counted. Before, the word anywhere in the grid suppressed it. (#3983)
- **pdf:** the column edge that keeps a loose-pitch block together (#3943) is confirmed only by wrapped lines of the block's own column near it: lines that start at the block's left edge and end within twice the width the block's lines reach, of paragraphs within six line heights of the block. Two wrapped lines of a paragraph further down the page that shares the block's left margin no longer join one-line paragraphs ending where they do into one paragraph, and lines set across two columns no longer confirm an edge wider than the block's column and split a block that fills it. Cached extraction results are invalidated (#3961).
- **pdf:** a cross-reference stream or an object stream that inflates by more than 100:1 is no longer refused as a decompression bomb. The refusal made the reader rebuild the cross-reference table by scanning the file, which lost the fonts packed in object streams, so page text came out as control characters. A cross-reference stream is now bounded by the exact size its `/Index` counts (or its `/Size`, without `/Index`) and `/W` imply, and a `/Type /ObjStm` stream, where the reader parses it as one, by a 64 MB inflate budget the whole document shares. Every other stream, including an object stream without `/Type /ObjStm`, keeps the 100:1 check, whatever `/Type` it claims (#3993, #4016).
- **pdf:** a structure-tree `/ActualText` replacement is applied only when it covers what the glyphs show: every letter, digit and hyphen the glyphs carry must have a counterpart in the replacement, where any letter stands for any letter. A spoken form of a formula that drops its digits, a caption text shorter than the table it covers, and a replacement that drops the hyphen of a line-end word split no longer replace the glyphs. Before, a replacement was declined only when it held no letter or digit, so a tagged PDF whose structure tree became readable lost words from such pages.
- **pdf:** an equation set in a font whose family ends in `Math`, as a word processor sets one, keeps the word spaces of its prose: a fraction whose numerator or denominator is a phrase is rebuilt as `\frac{students\ reaching\ proficiency}{...}` instead of one run of letters per part. Two words a word space apart keep a TeX control space, as do a one-glyph word or number beside a word of letters (`of a school`, `grade 3 students`), a number before a word (`2023 enrollment`) and upright text-font words; the space is measured against the smaller of the two words, so a stretched bracket in the formula does not widen it. A lone letter stays a variable and a number before a letter stays its coefficient (#3971).
- **pdf:** an image in a `/Separation` colour space, such as a black-only scan stored as `/Separation /Black` over `DeviceCMYK`, is painted and decoded through its tint transform, so a sample of 0 shows the paper and a sample of 1 full ink. The native renderer, `PdfImage::to_dynamic_image`, extracted images and the OCR image fallback read the tints as gray or passed the stored JPEG through, which turned the page into its negative and left a faint scan with no OCR text (#3972).
- **pdf:** with `word_boundary_mode = Primary`, a `TJ` offset is judged as a word gap on the distance it leaves between the glyph edges, taking back the pull of a negative `Tc` as the default mode does since #3960, and the adaptive threshold is in thousandths of an em, the unit of the offset: 2.5% of an em, past half the character spacing for gaps that have not already taken back a negative `Tc` and with no allowance for the word spacing, which never moves the pen by an offset, where it mixed points with thousandths of an em and read every negative offset as a word gap (about -0.71 at 8.5 pt and `-1 Tc`). (#3963)
- **pdf:** tracked text that a producer breaks into several `TJ` operators, at a font change mid-word or a fallback glyph, keeps its words whole (`probn i` for `probni`). A negative `Tc` pull that one array takes back stays taken back for the rest of the `BT` while `Tc` and the font size stay the same: in a later short array whose glyph boundaries are all a one-glyph string followed by an offset, and in the lead offset of a `TJ` that follows the last glyph of an earlier `Tj` or `TJ`. Text not adjusted glyph by glyph ends it (an array of whole-word strings, a `Tj` of several glyphs, an array under a `Tc` of 0 or more, in a composite font or replaced by `/ActualText`), a lead offset takes the pull back only after a glyph drawn under the same `Tc`, and word gaps wider than the pull still split. (#3967)
- **ocr:** a page whose native text fails the OCR check only on its share of one- and two-letter words, as labels drawn one letter at a time do, is now judged by the retention limit like any readable page: OCR replaces its native text only if it keeps at least half of the letters and digits (#4015).
- **ocr:** that retention limit counts only the letters and digits of the scripts the OCR text holds, so a PDF whose wrong-mapped Khmer layer sits beside English prose takes the OCR read of the prose instead of keeping the unreadable layer.
- **pdf:** with `word_boundary_mode = Primary`, a `TJ` array's text is shown once, with a space where the word-boundary detector finds a word gap between its glyphs. The detector judged the previous array's characters at the start of each `TJ` and, when it found a boundary, showed that array's text again in place of the current one, so `[(Plain) -250 (offset)] TJ [(gaps) -250 (here)] TJ` read `Plain offsetPlainoffset`. Several offsets between the same two glyphs add one space. (#3981)
- **pdf:** a `/DeviceN` image is painted and decoded through its tint transform, so an image of at most eight inks whose inks are not Cyan, Magenta, Yellow and Black in that order, or that holds one, two or more than four inks, shows the colours its alternate space gives instead of its tints read as CMYK or left packed. An image of at most 32,768 distinct tuples is evaluated tuple by tuple; a larger or DCT-coded one, and any image after a document has evaluated 262,144 tuples, is interpolated from at most 4,096 evaluated colours per colour space, so its colours are approximated. Each colour space's interpolated colours are evaluated once per document; an image in a 65th such colour space is skipped with a `tint_transform_budget` warning rather than show its tints, and one that cannot be mapped for another reason, such as a JPEG frame that disagrees with its dictionary, is skipped with a `tint_transform_unapplied` warning naming the page and cause. An `/Indexed` image over a `/Separation` or `/DeviceN` base maps each palette entry through the base's tint transform, so it no longer renders as a negative. Both apply to the native renderer, `PdfImage::to_dynamic_image`, `to_png_bytes`, extracted images and the OCR image fallback; separation plates still read the raw tints (#3975).
- **html:** with the `office` feature, MathML in an HTML page or an EPUB chapter is written as LaTeX in Markdown output, `$...$` inline and `$$...$$` for display math, instead of the flattened text html-to-markdown gives it (`wi` for `w_{i}`). Display math inside a list item no longer splits the item, and a `|` in an equation inside a table cell is escaped so the row keeps its columns. An equation holding an HTML named reference such as `&alpha;` converts too, and a TeX annotation holding only a comment gives way to the presentation markup. Djot and plain output are unchanged.
- **pdf:** with a formula model configured, a display equation that native text extraction joined to the sentence above or below it is cut out at its layout `Formula` region and becomes its own formula element, so the surrounding prose stays ordinary paragraphs and the region pairs with that element, instead of the recognised LaTeX being added beside a paragraph that still holds the equation's glyphs. A line that runs from the equation into its `where` clause is cut at the region edge.
- **ocr:** a `<br>` in a table cell of a VLM OCR answer kept as plain text reads as a space, so the cell's two lines no longer run together in `tables` (`NorthAmerica`).
- **pdf:** a display formula whose text layer ends with an equation number (`(10)`, `(4.12)`, `(2a)`), followed or not by `.`, `,` or `;`, gets that number as a `\tag{n}` unless its recognized LaTeX already has a `\tag`, `\eqno` or `\leqno` or carries the same number however it is set (`\quad(3)`, `\left(3\right)`, `_{(3)}`), so an answer that leaves the number out, as PaddleOCR-VL 1.8 does, keeps the anchor prose cites. It applies to `latex_ocr` and `vlm` answers alike and takes the number only from the text the answer replaces.
- **pdf:** text tracked with a negative character spacing (`Tc`) and a per-glyph `TJ` adjustment, as InDesign sets justified body text, no longer splits words (`pr obni` for `probni`). When a `TJ` array adjusts glyph by glyph, at least half of its glyph boundaries being a one-glyph string followed by an offset and at least a third of those offsets cancelling the pull of a negative `Tc`, the first offset after a glyph is judged as a word gap on the real distance it leaves between the glyph edges once that pull is taken back; whole-word strings and negatively tracked text without such adjustments keep their offset word gaps. (#3960)
- **pdf:** a spacing accent (grave, acute, circumflex, tilde, dieresis, macron, cedilla, ring, breve, dot, double acute, ogonek or caron) in a Helvetica or Times standard-14 font takes its Adobe width of 333/1000 em wherever extraction falls back to the standard-14 metrics (a code outside the font's `/Widths`, a font without them, or a zero width repaired where no embedded font program gives an advance), under WinAnsi, StandardEncoding, MacRoman or an `/Encoding` dictionary, instead of the generic default of 550. An acute or a dieresis that a `TJ` kern takes back over the next letter now composes with it (`École`, `Übung`) as a grave in the same place already did, instead of staying a separate character (`´Ecole`). Cached extraction results are invalidated (#3976).
- **pdf:** a wrapped line of a table cell that opens with a spacing accent drawn over its letter is extracted once, in its cell, instead of a second time as a paragraph after the table with the accent apart (`´Ecole du nord`). The step that drops body text a table already holds compares both with their accents removed, since cells are read with an accent drawn over a letter composed into it and body text without, and reads a run and the run after it that opens with an accent drawn back over its last letter as one, so a cell's `Fröhlich` drawn as `(Fro)(¨hlich)` no longer leaves `Fro¨hlich` after the table. Cached extraction results are invalidated (#3979).
- **pdf:** a spacing character that opens a word, such as the tilde of `~half full` at the start of a wrapped table cell line, stays a character instead of becoming an accent on a later letter (`hãlf`). An accent that opens a run is folded into a letter only when it is drawn over that letter, judged on the page's glyph positions where they place both and on the run's own advances otherwise, and an accent run drawn back over the last letter of the run before it composes with that letter, so `(Fro)(¨hlich)` reads `Fröhlich` instead of `Froḧlich`. (#3925)
- **pipeline:** with `result_format="element_based"`, a document whose text the final Unicode NFC normalization changes keeps its elements from the extracted structure, so a PDF no longer loses its list items, table bounding box and element order when its text holds a decomposed accent. With the `quality` feature, for unified and element-based results alike, the normalization that composes `content` and page text, and still leaves `formatted_content` as rendered, now also composes the text of `tables` (cells, markdown and `columns`), `pages[].tables`, image descriptions and captions, the `document` structure's nodes and table grids, and the elements, moving their annotation offsets with the text and composing link titles; code and raw blocks, formulas, metadata entries and identifying attributes such as `src`, URLs and ids keep their exact bytes, and only `alt`, `title`, `description`, `label`, `caption` and `speaker` attributes are composed. (#3924)
- **pipeline:** with the `quality` feature, an annotation or entity range next to a mark that the final NFC normalization composes with the result of an earlier composition, such as Kannada U+0CC6, U+0CC2 and U+0CD5 composing to U+0CCB, grows over the composed letter, so it no longer ends past the composed text or lands inside a letter, and the ranges after it keep their text. A range before a Hangul vowel that composes with nothing, such as one after a Latin letter, keeps its width. Cached extraction results are invalidated (#3977).
- **pipeline:** with the `quality` feature, the final NFC normalization moves the annotations of a definition item in the `document` structure with its term, as it does for a paragraph, so a range after a decomposed accent in the term no longer points past its text; a definition without a term moves them with the definition, the text they index. Cached extraction results are invalidated (#3978).
- **cache:** a test pins a hash of the committed expected PDF Markdown (`crates/xberg/tests/fixtures/pdf/regression_pages/*.md`) to `CACHE_SCHEMA_VERSION`, so a change of extraction output fails until the version is bumped and the new hash recorded, and a second test fails when a version bump and its `Invalidate` doc line do not come together (#3946).
- **rendering:** the test that guards linear rendering of a block with many annotations measures the rendering thread's CPU time instead of wall time, so a loaded machine no longer fails it while a quadratic scan still does (#3958).
- **pdf:** a margin note beside body text that the two-column column repair reorders is read as one block before the paragraph it sits beside, instead of line by line between that paragraph's lines, as happened on a single-column page where a two-column table gave the repair its split (#3926).
- **pdf:** a margin note whose last or first line runs on from the margin into the body is no longer split by the margin-note pass (#3926): its lines in the margin used to be moved before the paragraph while the run-on line stayed behind it. Such a note now keeps the order the repair gives it, as a caption straddling the body's edge does (#3965).
- **pdf:** a page's `/PlacedPDF` region whose text is shown in codes that hold no ASCII word (one-byte codes above 127, or Identity-H two-byte codes) is judged by the text its codes decode to, so a unique region is kept instead of being dropped as a duplicate; a region that copies the text beside it in the same codes is still emitted once (#3921)
- **ocr:** OCR elements whose backend reports no recognition confidence, such as VLM OCR text, no longer count as zero confidence: `extraction_confidence.ocr_aggregate` and the `quality_score` cap skip them and fall back to the page confidence, so a clean VLM-read page no longer reports `ocr_aggregate: 0` and `quality_score: 0`. Such an element keeps `confidence.recognition = 0.0` and carries `backend_metadata.recognition_confidence_unavailable = true`, and `ocr.element_config.min_confidence` keeps it instead of dropping it as low confidence. Cached extraction results are invalidated (#3968).
- **ocr:** OCR of an image that holds no text no longer logs two `WARN` lines claiming Tesseract dropped a word and declined a paragraph. Tesseract's word and paragraph walks read the first position of a page even when the page recognised nothing, and counted that empty position as a failed word and a paragraph without a box. A real extraction failure on a page that does hold words still warns (#3920).
- **pdf:** a PDF whose page tree is damaged is counted once per opened document instead of once per caller, so its page-tree recovery warnings are logged once rather than a dozen times per extraction. A page recovered by scanning the file now also resolves for rendering and annotations, so OCR no longer fails with `Page tree node 2 is not a dictionary` on a page text extraction already read. A document with no readable page fails as a `ParsingError` whose message says the page tree is damaged or empty and whose source is `PdfError::InvalidPdf`, instead of `No page boundaries provided for PageStructure` (#3923).
- **pdf:** a PDF whose root page tree node declares a `/Count` larger than the pages its `/Kids` hold extracts again instead of failing with `Page index 3 not found in tree`: a page tree whose `/Count` disagrees with the pages it holds, at the root or below it, is counted by those pages, followed by page objects outside the tree up to the declared `/Count`, and a lookup past the listed pages recovers such a page as for other damaged trees. A `/Count` that matches the tree still ends it (#3969).
- **pdf:** a damaged page tree is reported once per document: each page lookup, reference lookup and annotation read walked the tree again and repeated its warnings, so one extraction of a one-page file with a cut-off `/Pages` node logged 17 `WARN` lines; each distinct warning is now logged once, and the scan that recovers pages from a broken tree runs once per document. A page tree whose `/Kids` names a missing object or its own node now resolves the recovered page for rendering too, so forced OCR no longer fails with `Page 0 not found`. A catalog without `/Pages`, or whose `/Pages` is not a reference, fails with the same "page tree is damaged or empty" `InvalidPdf` message as a tree with no readable page, instead of `Failed to get page count` (#3947, #3948, #3949).
- **pdf:** a table cell bullet whose item starts with a short word such as `IT` keeps its words in order and is written once. The bullet is drawn in its own text object, and the space that joins it to the item text took the item's first real space when glyph positions were matched, so the short word was placed over the next one (`SItTeering Group`) and the item was repeated as a list after the table. Other runs with such a joining space, such as `Long-Line Systems` in a table of IRS Publication 946 and the unit expressions of NIST SP 811, also keep their glyphs in order (#3927).
- **tables:** a header row the source declares is kept as the table's header again: the GFM delimiter row in Markdown, `<w:tblHeader/>` on a DOCX table's first row, an ODT table's first row inside `<table:table-header-rows>`, a PPTX table with `<a:tblPr firstRow="1">`, and in XLSX the header row of a range formatted as an Excel table that starts at the sheet's first used cell. Such a table now has its first row in `Table.columns`, its row 0 cells marked `is_header` in the document structure, and a `<thead>` in HTML output, as HTML `<th>` rows already did. A first row the source does not declare stays a data row (#3909).
- **pdf:** a page rendered for OCR looks up each XObject it paints without copying the page's `/XObject` dictionary, its resources or the cached XObject, so render time grows in proportion to the number of paints instead of with its square (a page painting 16,000 empty forms took about four minutes). Rendered output is unchanged (#3910).
- **pdf:** the page renderer that OCR uses and the separation-plate renderer look up each XObject a page paints without copying the `/XObject` dictionary or the cached XObject, and a form that inherits or shares its `/Resources` no longer copies them per paint, so render time grows in proportion to the number of XObject paints instead of with its square (a page painting 16,000 empty forms took about four minutes to extract with OCR). Type 3 glyphs and tiling patterns that inherit their resources still copy them per use. Rendered output is unchanged (#3910).
- **pdf:** consecutive paragraphs separated by a fixed space after each paragraph rather than a blank line, as in LibreOffice Writer's "Text body" style (12pt text at a 16.1pt line pitch, 23.1pt between paragraphs), are no longer merged into one, and the last item of a list no longer absorbs the paragraph after it. A line advance now also counts as a paragraph break when it exceeds the page's line pitch by more than half a line height and the same advance recurs elsewhere on the page, not only when it reaches 1.5 times that pitch (#3906).
- **pdf:** a block set at one constant line pitch below a paragraph with tighter lines stays one paragraph instead of splitting at every line. The space-after rule of #3906 compared every advance with the tightest line pitch on the page, so each line of the looser block counted as space after a paragraph. An advance inside a run of lines at the same pitch is now that block's own pitch once the run has at least three such advances after the advances into and out of it are dropped (four lines below a tighter paragraph; at a page top with tighter text below, more are needed), when most of the run's lines run out of room at the column edge, which the wrapped lines of other paragraphs in that column set; the advances into and out of the run still break, and one-line paragraphs with space-after, which end short of the column, stay separate however many follow each other (#3943).
- **pdf:** a paragraph inside a table's region is dropped as a copy of the table only when the table's rows carry each of its lines, not merely every word somewhere in the table, so words the grid left out of a row, such as the `(R/W)` of four register rows in the Intel SDM, stay in the page content (#3942).
- **pdf:** a tagged PDF's tables are read from its structure tree (`Table`, `THead`, `TBody`, `TR`, `TH`, `TD`) where no ruled table was detected, so a table that only its tags identify is no longer extracted as a paragraph. A declared table is skipped, and its page left to the heuristic table pass, when its rows differ in cell count (the structure tree route does not read `/ColSpan` or `/RowSpan`), when it holds a nested table, or when it is not a data grid (fewer than two rows or columns, prose fragments, or cells that mostly hold several sentences); the heuristic pass still runs on the page and keeps candidates outside the tagged tables. A ruled table whose every cell is closed by stroked rule segments (filled bars do not count) is no longer rejected as prose because many of its cells start with a lowercase word (`ca. 6 Wochen`); the sentence-tail and dot-leader checks still apply. Unruled, untagged tables of this shape are still not detected (#3903).
- **xlsx:** the check for row-only worksheet `<dimension>` elements stops at the first `<dimension>` or `<sheetData>` instead of parsing and rewriting every worksheet, and a workbook that does need normalizing is rewritten by copying unchanged ZIP entries compressed as they are, so large workbooks load with less CPU and memory. Extracted content is unchanged (#3833).
- **reranker:** the Qwen3 reranker runs at most as many documents per ONNX call as keep its `[batch, seq, vocab]` logits tensor within 1 GiB (3 documents at the default 512-token limit, instead of the requested batch size of up to 32 that needed about 10 GB); scores are unchanged. The published graph still computes vocabulary logits at every position, so removing that cost needs a model re-export (#3820).
- **rendering:** a bullet list item that starts with a number and a period, such as the German date `14. März`, keeps the number in Markdown output instead of losing it as a duplicate list marker (#3904).
- **mcp:** the text block of `extract` and `extract_batch` results is compact JSON instead of pretty-printed; the structured content is unchanged. (#3827)
- **markdown-footnotes:** a footnote definition's `offset` is the position of its definition line. Before, it was the first occurrence of `[^label]:` anywhere in the document, which could be earlier prose, and found by scanning the whole document per definition. (#3893)
- **chunking:** the async pipeline keeps the chunk classifications and translated chunk text that Middle and Late post-processors write, which the final chunking pass used to replace with fresh chunks. It also chunks ahead of post-processors only when one will run, and computes dense, sparse and late-interaction chunk vectors once instead of twice per extraction. (#3878)
- **email:** a header written as raw 8-bit bytes instead of RFC 2047 encoded-words (legacy Korean mail labelled `ks_c_5601-1987` or `euc-kr`, for example) is read in a charset the message declares: the first ASCII-compatible one that decodes every such header line, trying the charsets of the message body before those of attachments and windows-1252 (`us-ascii`, `iso-8859-1`) last. The subject, the `Subject:` and `From:` lines and `metadata.authors` no longer come out as mojibake with U+FFFD, and every header after a long header section keeps its value. UTF-8 headers and encoded-words are read as before. (#3897)
- **cache:** result-cache entries are written to a temporary file in the cache directory and renamed into place, so another process sharing the cache (Python multiprocessing workers, replicas on a shared volume) reads the old entry or the new one and never a partially written one. (#3810)
- **embeddings:** a first-use model load no longer blocks lookups of other already-loaded models: the engine cache builds per key, so only callers of the same model wait on its load. (#3811)
- **cache:** the metadata sidecar next to a result-cache entry, which holds the source-file size and modification time and the TTL, is written through a temporary file and renamed into place, so a concurrent reader never sees a truncated sidecar.
- **chunking:** the tokenizer cache, the GLiNER and candle NER backend caches and the Whisper engine cache load a model under a per-key slot instead of a cache-wide lock, so a first-use download or load of one model no longer blocks lookups and loads of the others.
- **ocr:** page rasters that already hold RGB8 pixels are PNG-encoded in place instead of being copied first, which saves about 25 MB per Letter page at 300 DPI for every page encoded at once. (#3808)
- **html:** an HTML or XHTML page that is not UTF-8, has no `<meta>` charset and is not mostly UTF-8 is read in the encoding its XML declaration names (`<?xml version="1.0" encoding="euc-kr"?>` at the start of the page) when the decode used for undeclared pages replaces characters and the declared encoding decodes the page without any replacement, as the HTML standard's encoding sniffing does after the prescan. Without the `quality` feature every non-ASCII character of such a page became U+FFFD with a warning; now a declaration that names an encoding the page is not written in, but that decodes it without replacement (for example windows-1252 over Korean text), gives that encoding's mojibake with no warning. A page that is mostly UTF-8 with a stray byte keeps its single warning. (#3817)
- **hwp:** the pictures of an HWP 5 document come out as usable image files. A BinData stream is inflated when its `BIN_DATA` record in DocInfo marks it compressed, or follows the default of a compressed document, instead of being returned as raw deflate data, and `ExtractedImage::format` is named by the helper the DOCX, PPTX and FictionBook extractors share (`png`, `jpeg`, `bmp`, `wmf`, `unknown`) instead of a MIME type. A picture that cannot be inflated within the security limits is skipped with a warning, and the text and the other pictures still come out; what an inflate produced, also one that failed or went over the limit, is charged to the `max_archive_size` budget the sections share, so once it is spent later compressed pictures are skipped; stored pictures are not charged. A stored picture without a `BIN_DATA` record, such as a thumbnail, is kept as stored whatever its size. (#3806)
- **markdown:** with `escape_markdown = false`, `<`, `>`, `!`, `` ` `` and `\` in text are written without their escapes where the bare character cannot change how the output parses, so prose such as `Price < 5 EUR`, `!beta`, `C:\reports` or ``it`s`` comes through as written instead of as with `escape_markdown = true`. The escape stays where the bare character could start HTML, an autolink, an image, a code span (any other backtick in the block, including escaped ones, code and link destinations), a fence, a block quote (a `>` with no letter before it on its line), or would escape the next character; code, link destinations and table cell pipes are unchanged. (#3805)
- **quality:** the encoding cache of the shared decoder keys on every byte of a document instead of its first kilobyte and its length, so a document that shares both with an earlier one (for example a long ASCII header over CP949 rows after the same header over Shift_JIS rows) is decoded in its own encoding instead of the earlier document's. (#3788)
- **quality:** with `quality`, valid UTF-8 text is returned as written by the shared decoder used for plain text, XML, AsciiDoc, WebVTT and archive members. Before, its mojibake cleanup also ran on valid UTF-8 and deleted every combining mark in U+0300-U+036F (decomposed accents such as `e` + U+0301, Vietnamese tone marks), form feeds between pages, and literal U+FFFD characters; builds without `quality` already kept them. (#3787)
- **markup:** a Markdown, MDX, reStructuredText, Org, Djot or Typst file that is not valid UTF-8 (for example a Korean file saved as CP949, or a Japanese one as Shift_JIS) is decoded the way plain text is: with `quality`, in its detected encoding instead of as replacement characters. Valid UTF-8 is read as before, and without `quality` the decode is unchanged. (#3786)
- **html:** with `quality`, a page that is not UTF-8 and declares no charset (for example a Korean page saved as CP949 without the HTTP header that named it) is decoded in its detected encoding, as plain text is, instead of becoming U+FFFD; the lossy-decode warning is reported only when characters were actually replaced. A declared charset is still used first, and without `quality` the decode is unchanged. (#3789)
- **kmz:** a ZIP with a root `.kml` beside other root-level files is no longer typed as KMZ by content, so its file listing and the text of its other entries are kept; a ZIP is a KMZ by content only when every root-level entry is a `.kml`, and the `.kmz` extension still selects KMZ (#3753).
- **gpx:** the text nodes of a GPX file (route point names, waypoint type and link text, comments, descriptions, extension values, every point time, and waypoints beyond the 1000 listed) follow the summary again, as the XML extractor read them (#3754).
- **gpx:** an ISO-8859-1 or other declared-encoding GPX file is decoded by its XML declaration, and a UTF-16 file by its byte-order mark, once, before both the limits check and the tree parse (#3755).
- **summarization:** TextRank summaries now stay within `max_tokens`: a single long sentence is cut to the budget, a top-ranked sentence that exceeds it is skipped for the next one that fits, and when none fits the best sentence is truncated to the budget. TF-IDF norms and cosine scores are summed in sorted term order, so rankings no longer vary with hash iteration order. Only the first 256 sentences are scored; later ones are ignored (#3763).
- **tiff:** with `images.extract_images` on, a multi-frame TIFF returns one compact image per frame, each re-encoded from its own single-frame slice with its `page_number`, its own placeholder on its own page and a page marker for every page, instead of the whole file as one image with no page number. (#3669)
- **ocr:** a scan whose page render is refused and whose embedded-image retry reads with a low mean confidence is kept under the default `discard_suspected_ocr_noise = false`, so a one-page PDF returns its text instead of an error. The retry read is refused only when its render was dimension-clamped and suspected as noise, or when it is low in confidence and `discard_suspected_ocr_noise` is true. The page-level OCR route now judges the read by the caller's quality thresholds, and a refused read leaves no "text was retained" warning (#3678)
- **ocr:** when every OCR pipeline stage fails on a page, its embedded-image retry read is now judged by the caller's quality thresholds: a low-confidence or fragmented read is discarded when `discard_suspected_ocr_noise` is true, otherwise kept with a recognition-noise warning. Unlike the stage-level retry, this last retry also keeps a noisy read from a dimension-clamped render under `discard_suspected_ocr_noise = false` (#3691)
- **ocr:** the whole-document image recovery keeps the "text was retained" warning of a clamped read it keeps; the page retry of the multi-stage route drops it when it refuses the read, and the single-backend page retry never holds it. Cached extraction results with the old warnings are invalidated. (#3704)
- **ocr:** a read the page gate refuses as noise but whose tables are kept now leaves one warning saying the page text was discarded and the tables were kept, instead of no warning on a table-only page. Cached extraction results without it are invalidated. (#3794)
- **config:** layout detection with plaintext output is rejected with a validation error, since plaintext discards the headings, lists and tables layout detection produces. The benchmark harness refuses the combination in its in-process config builder too.
- **layout:** when layout assembly drops elements no detection covers, the pipeline keeps the plain image read instead of publishing the assembly, on both the cached-element and region paths; the comparison candidate is read with layout cleared, so it measures what the plain route reads.
- **ocr:** a table or formula detected in a render below the legibility floor no longer vetoes the source strips that read the page; a retry read from a dimension-clamped render is refused; and the embedded-image pass no longer re-reads a picture whose page retry already recovered nothing.
- **deps:** geo 0.34, liter-llm 2.8.0, jsonschema 0.64, rmcp 3.12.1, unhwp 0.24.2 and windows-sys 0.101; liter-llm 2.8.0's fallible client builder and `cache_control` content part are adopted.
- **docx:** a paragraph's style, list level and numbering now come from its current properties, not from the older ones a tracked formatting change (`w:pPrChange`) records. A paragraph whose numbering was removed is no longer numbered, and with `include_hidden_text: false` a paragraph whose current style hides it is dropped while one whose old style hid it is kept. A paragraph whose `w:numPr` sets `w:numId` without `w:ilvl` is now a list item at level 0, where it was written as plain text. (#3653)
- **hwp:** a fixed-width space, a non-breaking space and a hyphen in paragraph text no longer swallow the seven characters after them. These char controls (codes 24-31) take one code unit, not the eight of an extended or inline control; the spaces come out as a space and the hyphen as `-`. (#3745)
- **docx:** a table's style, width, alignment, layout, look, borders, cell margins, indent and caption now come from its current `w:tblPr`, not from the older properties a tracked formatting change (`w:tblPrChange`) records, so a table whose caption was changed is no longer extracted with its old caption. A property after the `w:tblPrChange` is no longer ignored. The column widths in `w:tblGridChange` (the table's previous grid) are no longer added to the table's grid. (#3658)
- **doc:** a table nested inside another table's cell keeps its text only in the nested table, with its rows and columns intact, instead of also flattening that text into the outer cell. (#3673)
- **markdown:** display math alone in a paragraph is written again as a `$$` line, its TeX lines and a closing `$$` line; since the comrak 1.3 update it was written as one line with the TeX escaped as text. The pass that drops comrak's surplus backslash escapes from the output no longer rewrites display math or code, so their `\_`, `\[`, `\]`, `\*` and `\=` (and `\(`, `\)`, `\-`, `\#` with `escape_markdown: false`) keep their backslash, and a code block keeps a line that holds only an HTML comment and its runs of blank lines. A U+FDD0 or U+FDD1 in the document body is written as U+FFFD. (#3702)
- **pdf:** with a region VLM configured (`ocr.vlm_config` with `ocr.vlm_fallback` enabled), an en dash (U+2013) that opens a number is compared as a minus, as `-` and U+2212 are, so an answer that drops the sign no longer replaces the native table or paragraph, and one that writes the value with `-` now does.
- **ocr:** when the automatic execution provider fails during LaTeX recognition of an image, for example Core ML on macOS, the recognition runs again on CPU and the result carries a processing warning. Before, the LaTeX was dropped and only a log line recorded it. An explicit provider is not retried: for the PDF layout stage and for the formula stage of an image, its failure becomes a processing warning that names the provider. Layout detection on PDF shares the same CPU retry. A failed model download is still tried once per 60 seconds, not once per region and retry. (#3690)
- **embeddings:** the ONNX embedding, sparse-embedding, reranking and late-interaction engines carry the applicable fastembed-rs fixes up to 7.7.1 (7.8.0 adds none). A cross-encoder reranker whose `max_length` cannot hold a query-document pair's special tokens is rejected at load instead of underflowing the truncation length of every pair; rerankers read the `logits` output by name and fail on an output with no score column or without one score per document; tied rerank scores keep their input order with `top_k` set; SPLADE models that name their logits `last_hidden_state` are read from that output; dense and late-interaction outputs that do not hold one row per input text or token are a shape error instead of a panic or a short result; and a special token from `special_tokens_map.json` that cannot be registered fails the load (#3410).
- **chunking:** when a single character already exceeds the chunk budget, as with a tokenizer that adds special tokens to every text and a very small `max_characters`, it becomes a chunk on its own instead of being merged with the next character when the sizer counts that pair no higher, which put that chunk over the budget too. (#3406)
- **hwpx:** a table cell after a vertically merged cell keeps its column. Cells were laid out by their index in the row, so every value in a row under a `rowspan` moved one column left and the last column came out empty; each cell now goes to the column `unhwp` reports, and a position covered by a merge is empty, as in HWP output. (#3742)
- **pdf:** a page whose text is drawn as glyph outlines now goes to OCR when its only visible native text sits in the top or bottom 10% of the page, so the body is no longer lost. The check runs only with the automatic OCR strategy and with `ocr_near_empty_fallback` not set to false. It also needs an `ocr` block in the configuration, or an OCR backend that is available when the document has no native text or `ocr_near_empty_fallback` is true. It reads only pages that hold 1 to 200 native characters that are not spaces, and at most the first 32 of them in a document. This covers a header painted by a form that draws only text, and content streams of up to 1,000,000 operators. A header form that draws a rule, a logo or a fill, and scanned pages with a picture body, stay native. A page whose margin also holds text in render mode 3 or 7, or white text that extraction keeps, keeps the previous route. (#3665)
- **pdf:** a section or paragraph sign with a number (`§ 2.1`, `¶ 3`) set in a heading font no longer becomes a heading on every page when it is a running head or page number; the page furniture pass drops it again. When every page with body text has a section label in its top margin, a label that heads two or more pages, or that the page body repeats, leaves the content; a label that heads one page only stays a heading. A label in the bottom margin is a page number: it leaves the content when a label stands in the bottom margin of every page with body text. A sign followed by a row of values (`§ 12 14 16 18`) stays bold text. A label such as `§ 12` is a cell of a table without ruling lines and stays bold text when two or more other paragraphs share its baseline, one of their lines stands as a row of its own, and the row above or below it in its column lines up with them, whatever the length of the cells. A section label beside columns of text or between side notes stays a heading. A label of numbers that a dash, an em dash, a comma or a slash join, such as `§ 12, 13, 14`, stays a heading. A label with a sub-paragraph, a colon, a slash or an em dash (`§ 12 (1)`, `§ 2:1`, `§ 12/14`, `§§ 12—14`) is a heading, as `§§ 12–14` already was. (#3711)
- **pdf:** when a content filter is set or structured output is requested, text tagged as a pagination artifact with no subtype or an unknown subtype (`/Artifact << /Type /Pagination >>`) now follows its position on the page. In the top margin band it is kept only when `include_headers` is true. In the bottom margin band it is kept when `include_headers` or `include_footers` is true. With both settings false it is dropped in either band. Outside the bands, such as a column header in a table body, it is ordinary text in every mode. On a page whose displayed height is zero, the text has no position and is dropped in every mode. (#3715)
- **hwp:** a table comes out right after the paragraph that anchors it instead of after the whole section, so a headline or contact table stays before the body text it precedes. `HwpTable` gains a `paragraphs_before` field recording that position; a model serialized without it deserializes to `usize::MAX`, which keeps such a table after the section's paragraphs as before. (#3743)
- **hwp, hwpx:** a table nested in a table cell is extracted as a table of its own, listed depth first after the table that holds it (an outer table, then its first nested table and the tables inside that, then the next nested table), instead of being flattened into the outer cell (HWP) or dropped (HWPX). HWP nesting is read up to eight levels deep, and a nested HWP table that cannot be read whole (a cell outside its grid or placed twice, a short cell header, text outside every cell or before a cell's first paragraph) or does not fit the cell budget it shares with the tables around it stays text in the cell that holds it, as before; HWPX nesting follows `unhwp`'s limit of 64 levels, and an empty nested HWPX table is skipped. (#3744)
- **pdf:** on a mostly tabular page, spill cleanup removes a paragraph only when one overlapping table contains every word as written, with enough occurrences for repeated words. (#3782)
- **pdf:** a table cell word split by a kerning pair (`Body T` + `emperature`) is suppressed from prose only when the seam is between letters and the right run is the rest of one word. A run that goes on to further words, or touching digit runs such as `10.1` + `1`, no longer drags the left piece out of the prose flow.
- **pdf:** explicit layout-page selection (`extract_with_layout_pages`, `extract_with_layout_region_text`) works again with a default plaintext config: the layout it turns on itself is no longer rejected by the plaintext-with-layout check, which applies only to a `layout` the caller sets, and region text is returned again.
- **pdf:** a full sentence ending in a period, set larger than the rest of the document, stays prose instead of becoming a heading because it opens with an article.
- **pdf:** a ruled header band closes its open stub and last columns again, and a grid that holds only that band no longer shadows the line cluster that reads the body under it, provided the cluster stays within the column rules' extent. The Redfish Bay row keeps its table, and the HCBS measure, partb-rates, budget, SF-1449 and Form 941 tables that the single-band gate lost are read as before.
- **pdf:** the revision list no longer reports a linearized file's first-page `/Prev` as an incremental update, finds `/Prev` in a cross-reference stream dictionary, and reads a bounded window at each xref section instead of scanning to the end of the file (#3894).
- **pdf,security:** embedded attachments are inflated one at a time with an output limit of the smaller of `max_compression_ratio` times the compressed size and `max_embedded_file_bytes`, so a Flate bomb stops at the limit instead of being fully inflated before the caps apply, and the attachment parse and inflate run on the blocking pool. A bomb is reported as exceeding the limit, with the byte count where decoding stopped. An attachment with any other filter chain still decodes through lopdf, and only when its compressed length is within `max_embedded_file_bytes` (#3895).
- **pdf:** page-limited extraction keeps the shared checkbox and radio selections visible on retained pages and omits selections supported only by skipped widgets or malformed form data. (#3798)
- **pdf:** the running-margin pass removes a repeated top or bottom line only when the line also sits on at least half of the pages that hold text, so a section label on 3 of 12 pages stays in the text. A page counts toward that share when a paragraph on it starts or ends with the line, also when a short page joins the line to its own text; that joined copy stays, as before. A line on every page with body text is also kept when pages with little text, such as forms or appendices, outnumber those pages and hold no such line. (#3757)
- **pdf:** with layout detection on, a one-page document whose page box differs from its media box is judged against its page box, so a running author line in a cropped page is now dropped like the same line on an uncropped page. A page box that lies wholly below zero keeps its own top edge, so its top margin band stays inside the box. When the page box has no height, the page is judged against its layout height. (#3689)
- **pdf:** heuristic (unruled) table detection keeps the right half of a table split from a neighbouring text column next to its left half, so its table is emitted in page order and can join the band below it, and a split pair is never joined back as two bands. A page with many candidate regions keeps both halves of a split pair together. Rejected ruled and heuristic table candidates emit `debug` tracing events naming the check, the failing metric and its limit, inside per-page and per-region spans. (#3652)
- **pdf:** an unruled region goes through the generic table reconstruction only when it has three or more rows that split into two or more cells, a text header row over one aligned row (next entry), two or more rows of numbers, or a vertical rule between two cells of a row. A region with horizontal rules of its own and a page that allows single-column tables keep the old path, and a skipped region still reaches the definition-grid fallback. Indented paragraphs, chart labels and columns of stacked fractions no longer go through the reconstruction. (#3652)
- **pdf:** a header row of text over one aligned row is a table again when they are the only two lines of an unruled region; a listing or a formula with other lines around two aligned lines stays text. A header cell made only of numbers, or one that holds a math operator as the lines of a formula do, keeps the region as text. (#3682)
- **pdf:** the pieces of a formula that TeX sets around a fraction bar (prescripts, a numerator beside its operator, a line of plus signs between fractions) are bound to their formula, so they no longer split from it. A compound assignment such as `a /= b` is not read as math. (#3652)
- **pdf:** a wrapped remainder of a list item is merged into the item when it sits in the item's text column, on the next line and after a line of at least four words that does not end a sentence. (#3652)
- **pdf:** a hanging label (a heading number or a footnote mark) at the margin of a body is read in line with the body text, not before it. (#3652)
- **pdf:** an underscore in text that can open emphasis is escaped in Markdown and HTML output, and the vertical rules of a page are read so that a rule between two cells admits a region as a table. (#3652)
- **pdf:** the bracket pieces of a Symbol font (U+F8EB to U+F8FE, which Word draws a tall bracket from) read as the Unicode pieces U+239B to U+23AD in every output format, plain text included, instead of as raw private-use characters. The font is judged by the PDF font reader's own Symbol-font check, so a font with a name like `SymbolicMath` is treated as a Symbol font too. (#3685)
- **pdf:** an inline math span ends before an opening bracket that its own text does not close, so `(t is a real variable)` after an equation stays prose with its brackets together instead of `(t` joining the equation. (#3686)
- **pdf:** an inline math span now pairs its brackets by one rule. A bracket that pairs with no other is prose and ends the span, so `(t is a real variable)` after an equation stays prose, `(for example x = 0)` gives the span `x = 0`, `(x = 0 and ...` gives `x = 0`, and `(0])` gives no span. A round and a square bracket pair when exactly one comma separates them, so the half-open intervals `[0, 1)` and `(0, 1]` stay in the span. The reversed open interval `]0, 1[` pairs by the same comma test, and a span that starts or ends with it keeps both of its brackets, as in `x ∈ ]0, 1 [` and `] 0, 1[ = y`; the reversed half-open forms `]0, 1]` and `[0, 1[` give no span. A closing bracket that ends a standalone token keeps the span before it, so `x = ( 0 )` is one span. (#3686)
- **ocr:** the frames of a multi-frame TIFF share one `ocr.vlm_escalation_max_pages` allowance, as the pages of a PDF do, and each frame counts as one page. A 4-frame TIFF with an allowance of 1 sends one frame to the VLM provider instead of four, the other frames keep their local OCR text, and the skip warning names the page of each refused frame instead of page 1. (#3781)
- **ocr:** a short line repeated in the body of scanned pages, such as a form label, is kept with OCR forced. The cross-page furniture pass of the document-wide heading pass compared OCR boxes in raster pixels with page heights in points, so almost every line counted as a top-margin line and a repeated short one could be dropped as running page furniture (#3898).
- **pdf:** a line whose fields are separated by middle dots (U+00B7), such as the return address of a German letter (`Stadt Musterstadt · Marktplatz 1 · 12345 Musterstadt`) or a footer, stays one line of text instead of a paragraph followed by list items. A middle dot that opens a line still marks a list item, and bullets (`•`) inside a line still split it into items. (#3905)
- **pdf:** a line that opens with a German date (`14. März: Tag der offenen Tür`, also `Jänner` and the usual month abbreviations) is text, not a one-item ordered list numbered from the day with `<!-- end list -->` between such lines. A number above 31 or a word other than a month still opens a numbered item, as in `1. Item`. (#3904)
- **html:** warnings that html-to-markdown returns with a conversion, such as the depth-limit warning for nodes nested deeper than its DOM depth limit, are added to `processing_warnings` of HTML, EPUB, EML, MSG and PST results. Before, a page nested past that limit lost its deeper text with no warning, so a truncated extraction looked like a short page (#3919).
- **pdf:** two code listings set side by side, as a slide comparing a Java class with its C++ twin, are read one listing after the other instead of line by line across both. A band of lines that an empty corridor splits is read side by side when each side opens and closes a block and has at least three lines ending in `{`, `}` or `;`, and those lines with its `//` comment lines make up at least half of the side, so tables, prose beside code, aligned trailing comments and a column of `break;` statements beside one listing keep their row order. Lines above and below the listings stay in place, except one row of short labels under them. Pages whose columns another reading-order pass already split are not changed (#3928).
- **pdf:** code on lecture slides is no longer written as `$...$` inline math: a paragraph set entirely in a monospace font (CMTT, SFTT, ECTT, Latin Modern Mono, TeX Gyre Cursor, Courier, Monaco, Lucida Console) gets no inline math, and neither does an assignment closed by a semicolon that reads as code, by an equals sign with no space around it (`a=w+v;`), a declaration before it (`int x = 512;`, `uint32_t n = 0;`, `let mut x = 5;`) or another such statement beside it on its line. An equation that a semicolon closes in prose (`we set x = 2k; then`) and a formula set in a slide's sans text font, as Beamer does without a math font, keep their `$...$`. SFTT, ECTT, TeX Gyre Cursor, Monaco, Lucida Console and Lucida Sans Typewriter now count as monospace for word spacing and code-block detection as well (#3929).
- **markdown:** a paragraph line that holds only underscores, alone or after a list marker (`___`, `_ _ _`, `* ___`, the blank last line of a form after a hard line break), is written with its first run as `&#95;`, so CommonMark no longer reads it back as a thematic break that drops the text. A blank beside other text (`Name: ____`) stays as it is.
- **markdown:** with `escape_markdown: false`, an underscore in prose or a table cell is written as `_` instead of `&#95;`, as the option's other prose escapes are dropped; this includes a line of only underscores, which is written bare as `- ___` already is. An underscore right after a backslash keeps its character reference, and the default output is unchanged.
- **markdown:** with `escape_markdown: false`, an underscore in inline `$...$` math and one-line `$$...$$` math is written as `_` instead of `&#95;`, as in prose. One after a letter or digit (`$V_{x}$`) already was; one after a brace, a parenthesis, a symbol or a backslash (`$\mathrm{R}_{e}$`, `$(x)_{R}$`, `$a\_b$`) was not. The default output is unchanged.
- **pdf:** a table page whose group headings sit on shared baselines reads each heading as one run of words again, so the headings no longer interleave. A row label that the table holds is no longer repeated as text after the table. A pagination tag with no subtype is now typed as a header or a page number after the reading order of the page is settled, not before, so it no longer changes that order. The page title of such a page now comes after the table body, where the content stream writes it. (#3784, #3790)
- **pdf:** a row of column numbers above a table, such as `1 2 3 1 2 3`, stays on the page. A number with a thousands group, such as `1,914`, now counts as one word when page text is matched against a table, so its digit groups no longer stand in for a printed `1` or `2`. The marker `2` in the header of one budget table column is no longer lost. (#3935)
- **ocr:** the text of a table on a scanned page is written once, not twice. A page after the first of an OCR batch was rebuilt with its tables numbered by their page in the document, so the rebuild never found the paragraphs that a table already held. The heading and list pass of Markdown and HTML output compared paragraphs in raster pixels with tables in page points, so it dropped none on any page. Both now compare in one frame. A page of a document no longer reads longer than the same page extracted alone. (#4012)
- **ocr:** a scanned page after the first of a mixed PDF keeps its own page number on its tables and elements. The #4012 rebuild numbered them 1, so the page's table was attached to page 1 in place of the native table there and the page's Plain text kept the table as a Markdown block.
- **pdf:** text set in an embedded Type 1 font (`/FontFile`, as pdfTeX writes every Computer Modern font) is now rendered from the font's own outlines, so page images and the layout-region crops sent to a VLM show the document's glyphs. A math italic font was drawn with a substitute face instead: with a Symbol face installed, `arctan V_y` rendered as Greek letters, and on a host with no system fonts all such text fell back to one sans face.
- **pdf:** a formula answer read by `ocr.vlm_config` needs 30% of its letters and digits in the region's text layer to replace it, not 60%. On 634 formula regions of eight arXiv papers, no answer under a 0.9 share was worse than the text layer it would replace, and the higher bar refused correct answers where the PDF's math font writes Greek letters as unrelated symbols or drops them.

### Removed

- **Breaking (engine):** the `ModelProvider`, `DefaultModelProvider`, `ModelId`, `StructuredPolicy` and `DefaultStructuredPolicy` Rust traits and types in `xberg::engine::seams` are removed; nothing in xberg consulted them, and `Engine` offers no way to inject them. Use `LayoutModelManager` and `heuristics::choose_call_mode` directly.

## [1.5.5] - 2026-11-30

### Added

- **doc, docx:** `content_filter.include_hidden_text` and `content_filter.include_comments` (both default `true`, so output does not change until one is set). Set both to `false` to extract the text of the printed document. `include_hidden_text: false` drops text hidden with `w:vanish` in DOCX or `sprmCFVanish` in DOC, whether set on the run or through its character style, its paragraph style or (DOCX) the document defaults, from the body, tables, headers, footers, notes, comments and (DOCX) text boxes. In DOCX, a paragraph left with no visible text is dropped too, so a hidden list item takes no number. `include_comments: false` drops comment bodies and, in DOCX, their reference markers, and keeps the text the comment is attached to (#3440).
- **pdf:** native PDF math. Formulas set in TeX math fonts (CMMI, CMSY, CMEX, MSBM and the like) are rebuilt from glyph geometry (scripts, fractions, limits, accents, radicals) and written as `$...$` inline and `$$...$$` display math, in markdown and in plain text; equation numbers, footnote markers and table minus signs stay outside the math. Pages without a math-font span produce the same output as before.
- **pdf:** author-year bibliographies under a References or Bibliography heading are emitted as one list item per entry, with a wrapped entry kept in its item, instead of as loose paragraphs. Numbered bibliographies were already lists.
- **ocr:** `tessdata_model` selects the Tesseract model set, `"fast"` (default, `tessdata_fast`) or `"best"` (`tessdata_best`), for every OCR an extraction performs, automatic and fallback OCR included, without enabling OCR; `ocr.tessdata_model` overrides it for one section, and a per-file `ocr` section without one keeps the base set. `--ocr-tessdata-model` and `XBERG_OCR_TESSDATA_MODEL` set the top-level field, in that order of precedence over the config file; every CLI command that extracts (`extract`, `batch`, `serve`, `mcp`, `doctor`) reads the variable, and for `extract` and `batch` it is the only `XBERG_*` override applied. REST and MCP requests cannot change the server's set. Both sets are downloaded on demand from one pinned upstream revision each and verified against a SHA-256 digest, into `<cache>/tessdata/fast/` and `<cache>/tessdata/best/`; `best` also reads a read-only `/usr/share/xberg/tessdata/best/` on Unix. `best` never reads the flat cache or system tessdata, which hold `tessdata_fast`, but copies `osd` and `equ` (identical in both sets) from them after checking their digests; an explicit `tessdata_path` or `TESSDATA_PREFIX` holding every requested language is used as given for either set, with a warning for `best`. `best` results get their own OCR cache entries. WebAssembly stays on `fast` and refuses `best` without `tessdata_bytes` (ADR 0023). `xberg cache warm` takes `--tessdata-model fast,best` and `--tessdata-languages eng,deu`; a CLI built without PaddleOCR warms tessdata only when one of them is given.
- **docker:** `tessdata_best` twins of the Docker images: `ghcr.io/xberg-io/xberg:<version>-core-best` (floating `core-best`) and `:<version>-best` (floating `latest-best`). They ship the `tessdata_best` models for the image languages plus `jpn_vert`, `kor`, `osd` and `equ` in `/usr/share/xberg/tessdata/best`, checked against the digests pinned for the downloader, and set `XBERG_OCR_TESSDATA_MODEL=best`. Build them with `--target best`; the default target is unchanged.
- **helm:** `ocr.tesseractModelSet` (`fast` or `best`) sets `XBERG_OCR_TESSDATA_MODEL`. With `best` and `ocr.tesseractModelSource: image` (the default) the chart runs the `-best` twin of the image tag (`""` becomes `<appVersion>-best`, `latest` becomes `latest-best`, `core` becomes `core-best`); with `download` it keeps the tag and the models are downloaded into the cache volume.
- **pdf:** `pdf_options.keep_white_text` (default `false`) keeps white text that sits on no painted content instead of dropping it, and an extraction that drops such text now reports how many spans on which pages in a `pdf_white_text` processing warning. `xberg-native-pdf` gains `PdfDocument::set_keep_white_text` and `PdfDocument::dropped_white_text_spans`.
- **Rust:** the `heic-dynamic` cargo feature on `xberg` and `xberg-cli` opens libheif on the first HEIF decode instead of linking it, and the `xberg` feature `ort-strict-discovery` applies the release CLI's ONNX Runtime search policy (absolute paths, owner checks) on top of `ort-dynamic`.
- **tracing:** native PDF stages emit DEBUG spans under the `xberg::pdf` target (`text_pass`, `metadata_pass`, `ruled_tables`, `heuristic_tables`, `segment_carriers`, `structure_tree_roles`, `structure_pipeline`, `annotations`), so `RUST_LOG=xberg::pdf=debug` selects them, and OCR stages under the `xberg::ocr` target (DEBUG `tesseract_page` and `paddle_fallback`, TRACE `prepare`, `preprocess` and `recognize`). `xberg_native_pdf` adds DEBUG `structure_tree_parse` and `structure_tree_traverse` spans, TRACE `get_annotations` and `interpret_page` spans, DEBUG events when the page-pass cache starts and is released, and a TRACE per-read event saying whether the page-pass cache served, interpreted, paired or reordered the page; reading-order memo hits, misses and refusals are logged at TRACE. TRACE spans per page (`text_pass_page`, `ruled_tables_page`, `page_read`) carry the page index, and the native page passes, the native PDF extraction task, the image layout workers and the Tesseract and PaddleOCR recognition tasks keep the caller's subscriber and span, while the rayon page render and encode pools do not. Spans carry counts and sizes, never document text.
- **ocr:** with Djot or HTML output, a VLM OCR response and the GLM-OCR, PaddleOCR-VL and DeepSeek-OCR candle backends' Markdown are parsed into headings, lists and tables as with Markdown output, instead of entering the page as escaped paragraphs; plain and other output formats keep the response text (#3494)
- **ocr:** an HTML `<table>` that is a whole HTML block inside a list item or blockquote of a VLM, region VLM or candle backend OCR response is parsed into a table in place, as one at the start of a line is, merged cells and `max_table_cells` included, instead of staying escaped text; a block with other text beside the table stays text (#3495)
- **ocr:** a PDF page recovered from its embedded images, after its OCR came back blank or failed on the single-backend route or the render budget refused it on the pipeline route, keeps the headings, lists and tables of VLM or candle backend reads parsed from Markdown, joined in paint order, instead of flat paragraphs; when any kept read has no parsed document the page keeps the flat text as before, and table boxes, which are in each image's own pixels, are dropped. The batched page route and multi-page pipeline recovery still use flat text, tracked in #3579 (#3499)
- **html:** `html_options` reaches `html-to-markdown-rs`'s new `underline_symbol`, which wraps the Markdown output for `<u>` and `<ins>` text in that notation. It defaults to the empty string, which keeps the text and drops the underline as before, so output does not change until it is set.

### Changed

- **ocr (API):** `TessdataManager::ensure_languages` and `ensure_all_languages` download the pinned packs of their set into the manager's directory and return `OcrError`; for `best` they fail when a wrong pack cannot be replaced, and `is_language_cached` reports a `best` pack that is not the pinned file as not cached. A wrong pack moved aside stays beside the pinned one as `<lang>.traineddata.unverified` (or `.unverified.<time>.<pid>`) and is never deleted by xberg.
- **ocr:** a cache without `tessdata_fast` packs in the flat `<cache>/tessdata/` now downloads them into `<cache>/tessdata/fast/`, and so do `xberg cache warm` and `TessdataManager::new(None)`. A cache that already has packs in the flat directory keeps reading them first and keeps downloading into it when it holds some of the requested languages, copying packs found in `tessdata/fast/` when they match their pins; otherwise a missing pack is copied from the flat directory into `tessdata/fast/` when it matches its pin, at runtime and in `cache warm`, instead of being downloaded again. `xberg cache manifest` lists both sets under `tessdata/fast/` and `tessdata/best/`. OCR result cache entries written before the upgrade are not reused, since results are now keyed on the model files that produced them.
- **pdf:** the native PDF text path hashes its per-span lookup maps with ahash instead of SipHash, which speeds up text extraction on long documents; output is unchanged.
- **helm:** `xberg.tessdataPrefix` defaults to empty and `TESSDATA_PREFIX` is set only when it is not. xberg finds the image's `tessdata_fast` without it, so default deployments keep their models; a set prefix is rejected with `ocr.tesseractModelSet: best`, where it would replace the best models.
- **ocr:** in builds with PaddleOCR, a standalone camera photo (a JPEG or WebP that is not page-sized at a scan resolution) whose default Tesseract read is sparse (1 to 80 words) and has unreliable word confidences, such as a receipt or scene text, is read again with the built-in PaddleOCR backend. The PaddleOCR read is kept when its text holds at least four, and at least as many as Tesseract read with confidence, word- or number-shaped tokens, its share of such tokens reaches Tesseract's (up to 60%), and it passes the OCR pipeline's quality gate; `metadata.ocr_fallback_backend` and `pages[].ocr_confidence.backend` then name `paddle-ocr`. The re-read never downloads a model, so the output for such a photo depends on whether the PaddleOCR models are cached locally; the extraction cache keys on their state. It applies only to the default `tesseract` backend with no other OCR setting (no `tesseract_config`, `element_config`, PaddleOCR settings, pipeline, VLM fallback, layout detection or document structure) and one Latin-script language. An explicit `backend: "tesseract"` with no other setting cannot be told apart from the default: the new `ocr.image_paddle_fallback` option (default `true`) turns the re-read off. Any other backend choice is never replaced.
- **Breaking (native-pdf):** In the Rust-only `xberg-native-pdf` crate, `PdfDocument::source_bytes` is now `bytes::Bytes` instead of `Vec<u8>`, and `PdfDocument::from_bytes` accepts `impl Into<Bytes>`. A `Vec<u8>` is adopted without copying and a `Bytes` shares the caller's buffer, so the document no longer holds a second copy of the file. Callers that mutated or took ownership of the field as a `Vec` use `.to_vec()`.
- **cli:** the Linux (glibc) and macOS CLI release archives and the `core`/`full` Docker images no longer link ONNX Runtime. They ship Microsoft's pinned `libonnxruntime` next to the `xberg` binary and load it the first time a model runs, so text-only extraction starts without mapping ONNX Runtime or CoreML. `ORT_DYLIB_PATH` now selects the runtime these builds use and must be an absolute path; a path that does not load is an error rather than a silent fallback. A discovered library is loaded only when it and its directory are owned by root or the current user and not writable by other users, and `<prefix>/lib` is searched only for a binary in `<prefix>/bin`. If the library is missing, model features fail with an error naming every path searched. Keep the library beside the binary when moving it. The Windows, musl and `binstall` archives and the Alpine `cli` image are unchanged.
- **cli:** the Linux (glibc) and macOS CLI release archives no longer link libheif and its codecs. They ship libheif and its codec libraries next to the `xberg` binary and open them on the first HEIF / HEIC / AVIF decode, so other documents start without mapping them (ADR 0019). `XBERG_LIBHEIF_PATH`, an absolute path, selects another libheif; a discovered libheif passes the same owner check as ONNX Runtime. If libheif is missing, HEIF decoding fails with a missing-dependency error naming every path searched instead of a parsing error. The `xberg-libheif` crate gains a `dynamic` feature for this, and with it its public entry points return an error rather than panic when the library cannot be loaded.
- **Intel macOS packages:** the language packages that load ONNX Runtime dynamically now look for `libonnxruntime.dylib` beside their native library first, skip a discovered library another user could have written, try the next candidate when one fails to load, and report a missing runtime as an error instead of panicking; `ORT_DYLIB_PATH`, the Homebrew paths and the `DYLD_LIBRARY_PATH` / `DYLD_FALLBACK_LIBRARY_PATH` search keep working. The other language packages link ONNX Runtime and are unchanged.
- On Linux and macOS, CPU-only layout and inference sessions save ONNX Runtime's optimised graph under `<cache dir>/ort-optimized/` and reuse it on later cold starts instead of re-optimising the model; Windows keeps optimising online. A graph is saved only for a model verified against its pinned SHA-256 in the same process, is re-hashed against its sidecar before every load, and is used only from an owner-only directory; any failed check rebuilds from the verified model. Set `XBERG_ORT_OPTIMIZED_CACHE=0` to disable it (ADR 0018).
- The shared Tokio runtime that runs extraction starts `min(thread budget, CPU count)` worker threads, at least one, instead of one per CPU core; `TOKIO_WORKER_THREADS` still overrides it. The thread budget is `concurrency.max_threads`, else the cgroup CPU quota, else the default cap, so the language packages and the API server start fewer idle workers on large hosts. The first extraction in a process fixes the count.
- **cli:** `extract` and `batch` run on that shared runtime instead of building a runtime of their own, and size it from `--max-threads` / `concurrency.max_threads`: `--max-threads 4` now starts four workers instead of one per core up to the default cap. `batch` writes its JSON output in one buffered pass instead of one write per line.
- **Breaking (Rust):** `xberg::transcription::engine::TranscriptionError` has a new `RuntimeUnavailable` variant, returned when a dynamically loaded ONNX Runtime cannot be found or loaded; exhaustive `match`es on it need a new arm. The language packages do not expose this type.
- **structured:** JSON, YAML and TOML array items are no longer rendered under invented `Item N` headings. Each item's fields render directly under the array's key, markdown output separates consecutive records with a thematic break (`---`), and plain output separates them with a blank line without indenting their fields. Scalar arrays stay one list. Integrations that matched on the `Item N` headings need updating.
- **pptx:** plain output no longer includes speaker notes; they stay in `pages[].speaker_notes`, as markdown output already did. Text runs are joined as written instead of with a space at every run boundary, so a word PowerPoint split across runs when its language or formatting changes is no longer broken, and shapes laid out side by side on a slide are read left to right.
- **pdf:** native PDF reading order. Plain text now follows the same page order as markdown, so ruled tables read row by row instead of column by column. Multi-column pages read each column's story in turn, including three-column pages and pages whose gutter is narrow or crossed by full-width blocks; a column cut no longer falls between a numeric table's value cells or on a table's column boundary. Rotated margin stamps and footnotes written after the running head are read after the column text, a table nested at the top of another table is read first, and side-by-side table halves under a repeated header are read one after the other.
- **pdf:** text fidelity. Line-wrap hyphens are rejoined on every plain text path, including words wrapped at U+2010/U+2011, while compounds such as `24-hour`, `5-year` and `INTER-ACTIONS` keep their hyphen; U+2010/U+2011 are written as ASCII hyphens. Words in an invisible OCR text layer (for example Acrobat Paper Capture) are no longer run together, a TJ word space takes its font's weight, touching punctuation and decimal points stay joined across style switches and table cells, and a space is kept where joining would break emphasis.
- **pdf:** white text that sits on no painted content (hidden duplicate headers, blanked cells, VerDate stamps) is dropped from every output, including text in Form XObjects and text filled with `sc`/`scn`. Pages painting a shading or a fill in another colour space keep all their text, and invisible (render mode 3) text is unaffected.
- **pdf:** headings and structure. Bold numbered section titles, body-size bold titles in narrow multi-column pages and wrapped bold titles are promoted to one heading each; numbered headings are levelled by section-number depth, roman sections at H2 and lettered subsections one level under the section they follow; a document whose only headings are short bold body-size titles emits them at H2. Bold is read from more font names (TeX bold shapes, weight abbreviations, Advent 3B2 `.B` faces) and a weight in the name wins over StemV. Running heads are matched with or without their page counter, outline titles are cut out of the paragraph they were welded into, and folios, table titles, caption labels and parenthesized acronyms or years are no longer taken for headings or list markers.
- **pdf:** tables. Stacked header cells are read as one header row column by column, a ruled column label row stays the header of its tables, interior-ruled tables close their outer columns, unruled value columns beside a ruled table and rows of boxed form fields are recovered, and wrapped schedule records collapse only when their row geometry supports it. Line-numbered code listings, bulleted lists with aligned qualifiers and numbered reference lists are no longer read as tables, and numbered link and parameter tables are no longer read as code.
- **markdown:** a PDF bullet list that runs over a page break is one list instead of two separated by a `<!-- end list -->` line. Numbered lists and lists from other formats are unchanged.
- **pdf:** native PDF extraction starts faster and uses less memory. Files over 1 MiB are memory-mapped instead of read onto the heap (the file must not change during extraction), stream payloads and cached objects share the source instead of copying it, each page's content is interpreted once per option set, and the outline, revisions, attachments and system fonts are read only as far as needed. Structure and table passes run across the thread budget, freed heap pages are returned to the OS between phases on macOS, and the macOS and Linux x86_64 glibc CLI binaries are linked with a training-run function order (ADR 0020), so a run touches fewer code pages; the macOS binary also no longer exports its static libraries' symbols.
- **pdf:** fewer whole-document copies per extraction: the `max_pages` check counts pages on the buffer extraction already shares instead of a fresh copy (once, not twice, for explicit layout-page runs), the markdown layout pass shares that buffer instead of copying the file twice, the OCR layout pass copies it once instead of twice, and the check that falls back to flat text when the structure drops native words no longer builds a string per word.
- **pdf:** concurrent extractions that share a CID font no longer serialise on a lock for every glyph: a cached glyph's Unicode text is read under a shared lock, and a repeated warning check for a legacy CJK CMap without a code table (`90ms-RKSJ-H`, `GBK-EUC-H`, ...) no longer touches a process-wide lock. Output and warnings are unchanged.
- **Breaking (native-pdf):** the public `FontInfo::type0_unicode_memo` field is now `Arc<RwLock<HashMap<u32, Option<String>>>>` instead of `Arc<Mutex<HashMap<u32, Option<String>>>>`, so the memo is read under a shared lock. Callers that build `FontInfo` literals construct an `RwLock`, and callers that called `lock()` use `read()` or `write()`.
- **ocr:** OCR uses less memory and time. Tesseract preprocessing starts from an 8 bpp gray image, LSTM-only engines no longer load the legacy engine's ambiguity tables, nested clip masks share one page mask until a clip narrows it, selected pages are rendered without a PNG round trip, and embedded images whose OCR read nothing would use are no longer recognized.
- **ocr:** grayscale images reach Tesseract without one native call per pixel, and a standalone image's sparse-text retry is skipped when its JPEG header already shows the retry cannot be prepared within `security_limits.max_content_size` (no known source DPI, and either the full decode does not fit or the DPI estimate has no room beside it). Output is unchanged.
- **ocr:** two-column scans are read column by column on the default and forced OCR routes, not only with layout detection, at the cost of one extra recognition pass on pages detected as interleaved.
- **onnx:** ONNX Runtime sessions (OCR, layout, embeddings, reranking, transcription, NER) no longer spin-wait between operators, so idle ONNX Runtime threads stop taking CPU from extraction's own workers. Output is unchanged. PaddleOCR photo reads use about half the CPU time (6.3 s to 3.1 s of user and system time over four receipt photos, wall time 4% lower).
- **layout:** layout inference runs one page per batch on CPU, the table model is loaded only when a page has a table region, and ONNX Runtime places model weights outside its CPU arena, lowering peak memory.
- **ocr:** PaddleOCR starts faster and uses less memory. A read with `use_angle_cls: false` (the camera photo fallback among them) builds an engine without the textline orientation classifier, neither downloads nor hashes that model, and does not wait for it to be cached before the photo fallback runs; it reuses an engine already built with the classifier instead of building a second one. ONNX Runtime reads the model files itself instead of from a second in-memory copy. A replaced model file is hashed again before the load and refused if it differs; a change during the load fails engine initialization with "changed while it was loaded" (on Linux and macOS detected from device, inode, size and timestamps; elsewhere by hashing the file again). In `xberg-paddle-ocr`, a missing model file is now reported as `OcrError::Ort` instead of `OcrError::Io`.
- **models:** on Linux and macOS a model file verified against its SHA-256 is not hashed again by any later check in the same process (PaddleOCR, layout, embedding, retrieval and other ONNX models) while its size, timestamps, device and inode are unchanged and its modification and change times are at least 2 s old. Every PaddleOCR request used to re-hash the recognition model and dictionary. Elsewhere, including Windows, files are still hashed on every check.
- **macOS:** the pip, npm and agent plugin launchers run the CLI with `MallocMaxMagazines=1` unless the environment already sets it, lowering peak memory on native PDFs (ADR 0022). The CLI itself maps allocations of 1 MiB or more directly, so OCR no longer keeps freed raster buffers resident (ADR 0021).
- **benchmarks:** published results now give liteparse each fixture's OCR language and run it on images and LibreOffice formats, measure every framework's peak memory the same way, score a leading front-matter block as metadata rather than body text, and use corrected ground truth for the table papers, Federal Register, ParseBench, OSHPD, image, msg, docx and pptx fixtures.
- **pdf:** heuristic table reconstruction finds the row each word overlaps by binary search over the sorted row positions instead of scanning every row, with the same result.
- Replace `chrono` with `jiff` for timestamps in `xberg`, `xberg-native-pdf` and `xberg-pdfium-render`, and drop calamine's `dates` feature and rmcp's default `chrono` feature. `PdfPageAnnotationCommon::set_creation_date` and `set_modification_date` in `xberg-pdfium-render` now take `jiff::Timestamp`. `chrono` remains only through `nom-exif` and `hf-hub` (RUSTSEC-2026-0543).
- Upgrade `crawlberg` to 1.13.6, `liter-llm` to 2.7.8, `html-to-markdown-rs` to 3.23.5, `sceptre` to 0.10.5, `tree-sitter-language-pack` to 1.28.0, `tract-onnx` to 0.23.11 and `rmcp` to 3.12.
- Upgrade `crawlberg` to 1.13.6, `liter-llm` to 2.7.7, `html-to-markdown-rs` to 3.23.5, `sceptre` to 0.10.5, `tree-sitter-language-pack` to 1.28.0, `tract-onnx` to 0.23.11 and `rmcp` to 3.12.
- Upgrade `html-to-markdown-rs` to 3.24.0, `calamine` to 0.39.0, `mail-parser` to 1.0.3 and `mel_spec` to 0.6.0, and move the remaining crates to their newest compatible versions.
- **cache:** extractions that may retry a page with the Han script models (when `osd` and `chi_sim` are installed) are now cached under a key naming those models instead of bypassing the extraction cache, so a repeated OCR extraction is served from the cache; an extraction whose page the retry actually re-read is still not stored in the extraction cache, though its OCR results are cached. On Unix, once the pack digests are memoized, computing the tessdata part of a cache key no longer waits for the blocking thread pool; a cold memo, and every non-Unix build, still uses it.
- **pdf:** native PDF page passes share more of their work without changing output. The page-pass cache shares its entries instead of copying them and holds an exact-capacity copy of each fresh read, pages read only for their spans no longer build per-character lists, the structure tree is parsed and traversed once per document, and memoized reading orders are fingerprinted and served outside the memo lock.
- **ocr:** an OCR pipeline made only of built-in Tesseract stages renders no more pages ahead than recognition sessions can read, so rasters waiting for a session no longer stay resident; pipelines with any other backend keep their batch width. An extraction stopped by its time limit can stop on an earlier page boundary than before.
- **ocr:** the bundled Tesseract (`build-tesseract`, `build-tesseract-wasm`, the `core`/`full` Docker images and the Windows and Linux CI builds) is 5.5.5, previously 5.5.4. Leptonica stays 1.87.0.
- **onnx:** builds that load or link Microsoft's ONNX Runtime rather than the `ort-bundled` prebuilt, such as the Linux (glibc) and macOS CLI archives and the `core`/`full` Docker images, now use ONNX Runtime 1.32.0 instead of 1.24.2; Intel macOS stays on 1.23.2, Microsoft's last x86_64 macOS release. PaddleOCR photo reads peak lower. github.com/microsoft/onnxruntime no longer serves its release archives, so the build stages the SHA-256-pinned `Microsoft.ML.OnnxRuntime` NuGet package and, on Linux and macOS, falls back to the pinned `onnxruntime` PyPI wheel.
- **onnx:** builds that load or link Microsoft's ONNX Runtime rather than the `ort-bundled` prebuilt, such as the Linux (glibc) and macOS CLI archives and the `core`/`full` Docker images, now use ONNX Runtime 1.32.0 instead of 1.24.2; Intel macOS stays on 1.23.2, Microsoft's last x86_64 macOS release. PaddleOCR photo reads that use the fallback peak about 45% lower (689 MB to 380 MB on a receipt photo) with identical output. github.com/microsoft/onnxruntime no longer serves its release archives, so the build stages the SHA-256-pinned `Microsoft.ML.OnnxRuntime` NuGet package and, on Linux and macOS, falls back to the pinned `onnxruntime` PyPI wheel.
- **pdf:** PDF image extraction holds less memory: embedded JPEG and decoded pixel buffers are handed to the PNG encoder instead of copied, pages capped by `max_images_per_page` encode each image as it decodes instead of holding every decoded image of the page, and the native engine bounds its cache of decoded page content streams at 128 MiB as well as 64 pages. The Form XObject stream cache now charges each stream once under its lock, so concurrent pages can no longer push it past its 50 MiB budget. Output is unchanged.
- **pdf:** native PDF extraction interprets each page's content fewer times. Pages the page-pass cache cannot hold are read again from a small cache of the latest refused pages instead of being interpreted once more by each read that follows. Output is unchanged. A debug event from `xberg_native_pdf::document` reports how each extraction's page reads were served.

### Removed

- **integrations:** the `@xberg-io/llamaindex-xberg` npm package is retired because LlamaIndex TS is archived upstream and its `@llamaindex/*` packages are deprecated. The Python `llama-index-readers-xberg` and `llama-index-node-parser-xberg` packages are unchanged.

### Fixed

- **pdf:** with layout detection and `layout.formula_model` or a region VLM (`ocr.vlm_config` with `ocr.vlm_fallback` enabled) configured, one page whose `/Rotate` is not a multiple of 360 no longer turns off layout formula recognition and region VLM for every page of the PDF: the other pages now get them, and the rotated page keeps its native text, as before. (#3646)
- **pdf:** with a region VLM configured (`ocr.vlm_config` with `ocr.vlm_fallback` enabled), a region's answer and the native text it may replace are compared as alphanumeric runs rather than whitespace-separated words, so an answer that writes a value with different punctuation or as inline math (`18,100$^{5}$` for `5 18,100`, `$hm^{2}$` for `hm 2`, `Asian- American`) now carries the native table's or paragraph's words and replaces it, where the table used to be written twice. An answer must still carry nine tenths of the native words, and without a region VLM nothing changes. (#3647)
- **docx:** `w:val="off"` on an on/off run property such as `w:b`, `w:i` or `w:strike`, on the run or in a style, now turns it off instead of on.
- **ocr:** an embedded-image retry that reads only as recognition noise is no longer adopted as the page text. On a tall page whose render the budget clamped to 72 DPI, the retry read 875 characters at 39% confidence; adopting it made the page look read, which skipped the source-image strips that recover every source word, and a forced run published the noise instead of refusing the page.
- **ocr:** a tall page whose source image needs no line certificate is accepted on its strips' own evidence again. `complete_source_rows` started false for such a source, so a strip read that recovered every source word at 95% confidence was rejected whenever the downscaled read's dictionary-invalid ratio happened to be marginally lower.
- **ocr:** the sparse retry is skipped only when the full-size JPEG decode does not fit `security_limits.max_content_size`. The previous estimate also refused a page that `budgeted_downscale` shrinks and reads, so such a page kept the worse primary read instead of attempting the retry.
- **ocr:** any whitespace spelling of `<br>` (`<br  />`) is a line break in OCR Markdown, as it already was inside an HTML table cell, so the two routes read the same tag the same way.
- **html:** an HTML `<br>` is written as a backslash hard break instead of two trailing spaces, the form the Markdown renderer writes, so HTML-to-Markdown output no longer leaves trailing whitespace behind a line break.
- **swift:** the Swift package builds again. Alef emitted the `appendPolygonAnnotation` wrapper without the matching swift-bridge member for its `Result<Vec<u8>>` shape, so the generated code did not compile; the function and its `PolygonAnnotationInput` type are excluded from the Swift surface while every other language keeps them. Re-enable them when #3642 lands.
- **ocr:** with the default OCR language, the vertical-Japanese script retry reaches the Meiji scans' dense column fields and is admitted on what it reads: the sparse gate counts a column field at two thirds of its clusters near square (column rules and long reads stay ignored), a page without three confident lines is admitted on at least 60 confident Han or kana characters when the page is three quarters Japanese and carries kana, and a stray first-read fragment inside the columns keeps its place in the column order instead of refusing the read. Pages 01, 05, 08, 10, 15 and 17 read Japanese instead of the first read's Latin noise (character error rate 1.21 → 0.74, 1.00 → 0.89, 1.00 → 0.92, 2.37 → 1.23, 1.00 → 0.66, 2.57 → 0.82). (#3587)
- **pdf:** a sign TeX draws at the axis baseline as the script of a lowered index stays in that index (`u_{k^{-}}`, `c_{K^{+}}`), and no longer reads as an operator after the index (`u_{k}-`, `c_{K}+`), so the algebra page 1555 formulas read whole; a raised sign is not taken across a smaller glyph on the base row. A grave slot in a math-italic font is written `\ell` instead of a backtick. (#3574)
- **pdf:** rebuilt TeX math is refused where its geometry cannot support it: punctuation-only scripts with no base, base-less chains of number or label fragments (`{}_{4}{}_{.}{}_{.}{}_{1}`), a full-size label line hung as a script, and script-size fragment columns with no operand in their axis. Formulas these rules used to refuse are kept (`K^{\times}`, `f^{(3)}`, `-\frac{2}{4}=-\frac{13}{26}.`), and a page whose two prose sizes tie picks the same body size every run. (#3487)
- **pdf:** an embedded picture's faint prose line is recovered again under Tesseract 5.5.5: the private retry renders the picture at a measured 320 DPI (4.4x the 72 DPI panel) with contrast enhancement and Otsu, where the normal 300 DPI target read the exact words at 0.839 confidence, under the 0.85 gate, and the default read kept only the first and last lines. The primary pass is unchanged. (#2327)
- **pdf:** a ruled table column whose values share unruled gutters is split at those gutters, so a two-column ruled grid that held `$577 $1,036 $0.00 10% $577` in one cell reads one figure per cell (IRS `p15t--2025` p57/p58/p60); a heading cell that reads across the gutters keeps its width. A ruled label block of up to four rows that heads a record table attaches as its header, so the Federal Register wrapped-record tables (`fr-2026-08190-hcbs` p10/p11/p12/p15) are read instead of rejected as `parallel_column_wraps`. (#3603)
- **ocr:** the PSM 11 gate that admits the vertical-Japanese script retry ignores stroke-shaped words (aspect ratio 3 or more, such as column rules) when it counts near-square glyph clusters, so ruled Meiji scans take the retry instead of keeping an empty default read. (#3605)
- **ocr:** a `jpn_vert` (or any `*_vert`) read no longer rebuilds a vertical page's text columns as a table grid: table detection declines a vertical-script read, including a page a script retry read with the vertical Japanese model, and the columns stay text. On the Meiji vertical scans this replaces a table grid at character error rate 0.92-1.12 with the text read, at the table-detection-off rate. OCR result cache entries written before the upgrade are not reused. (#3607)
- **ocr:** a JPEG, PNG or TIFF with no resolution metadata whose full-size raster, or its resize to `max_image_dimension`, needs more than `security_limits.max_content_size` is shrunk to the largest size that fits and read, instead of failing with "The image exceeds security_limits.max_content_size" or "OCR image DPI resize workspace … exceeds"; 4000-5200 px scan pages were refused under the default limit. (#3586)
- **pdf:** an equation whose operand is two adjacent bracketed groups (`x = (a+b)(c+d) y = z`, `a = (b)+(c) d = e`) reads as one formula instead of side-by-side equations. (#3582)
- **llm:** two configs in one process may name the same custom provider with different endpoints or keys, and each now reaches its own endpoint with its own key. Providers are registered under a name scoped to the provider's name, base URL, auth header and model prefixes, and each request carries that scoped prefix, which the provider strips, so the model the server receives is unchanged. A custom provider with an empty `model_prefixes` list, or an empty prefix, is rejected. (#3589)
- **pdf:** small caps set in a monospace font with `TJ` letter spacing under half a character cell read as one word (`ROTWORD()`) instead of being split at every gap (`RO TWO R D()`). (#3550)
- **pdf:** a small-caps word ending a line whose smaller letters are drawn as several runs no longer splits the full-size line after it into a new paragraph. (#3548)
- **pdf:** a region VLM table answer's tables now take the place of the native tables they replace in `tables`, or come before the tables of later pages, instead of being listed last; an answer no larger than the tables it replaces is accepted under a `security_limits.max_table_cells` the document's tables already exceed, and a fence closed by a longer run of backticks or tildes is removed from the answer. (#3549, #3551)
- **pdf:** on a Mixed extraction, the native pages' `pages[].tables` now list the document's tables after canonical filtering and after region VLM table answers, instead of the tables found before filtering or the native table an answer replaced; pages read by OCR keep their own tables. (#3545)
- **docx:** each parsed header and footer now carries the page type (`default`, `first` or `even`) of the section reference that shows it in `HeaderFooter.header_type`, which was always `Default`, so first-page and even-page parts can be told apart. (#3496)
- **ocr:** on Windows, the digest of a Tesseract language pack is read once per file version instead of on every request: a pack's stamp there now carries its volume, file ID and change time, as a Unix stamp carries its device, inode and ctime, so the cache key, the cache-hit check and the wildcard (`all`) listing no longer re-read every installed pack (a `best` pack is tens of MB) for each request, including containers and Office files with embedded children. A file system that reports no file ID or change time is still read every time. (#3482)
- **cache:** an `all`/`*` OCR request now keys its extraction cache entry on the packs the wildcard expands to (not `osd`, `equ` or unknown names), so a language pack swapped and restored, or added and removed, between the key and the OCR read no longer publishes text read from the other pack set. (#3544)
- **pdf:** a display formula whose bracketed group is followed by a factor (`a = ( b ) c = d`), whose big operator's summand follows its membership range (`∑ x∈ S x_1≤∞`) or whose operator is written against a bracket (`a = b +( c ) = d`, `a = ( b )+ c = d`) is no longer read as relations set side by side and turned into a paragraph. (#3547)
- **markdown:** a list item that begins with a table now starts with the table's first row on the marker line (`- | x |`) instead of a blank line after the marker, which CommonMark read back as an empty item followed by a table outside the list. (#3578)
- **djot:** a list in Djot output is now followed by a blank line, so a table or paragraph after it is no longer read as part of the list's last item. (#3577)
- **markdown:** text after a table, code block, heading or display formula inside a Markdown list item (including VLM OCR Markdown output) now stays in that item instead of becoming an extra list item that shifted the numbers of the items after it. (#3576)
- **pdf:** a panic caught while loading a PDF object no longer leaves that object marked as being resolved on the worker thread, so a later document there no longer fails with a false circular-reference error or climbs toward the recursion limit. (#3526)
- **ocr:** a figure or table caption (`Figure 4: ...`) that a sparse Tesseract read of a scanned PDF page splits into one block per line is one paragraph again, in plain text and in the document structure, instead of one paragraph per wrapped line. (#3531)
- **ocr:** the Han script retry reads the page with `chi_sim` alone instead of the configured languages plus `chi_sim`, so Tesseract no longer keeps the first read's Latin noise on a Han line (with Tesseract 5.5.5 it did for every line of a tightly cropped Han image); lines the retry does not read mostly in Han still keep the first read. The retry now needs only `osd` and `chi_sim` installed, not the configured languages in the same directory as `chi_sim`.
- **pdf:** a ruled table whose frame is drawn and crossed by one rule, with its other rules stopping a few points inside the frame, keeps its stub and last columns in native table detection instead of losing them or the last row's outer cells. (#3538)
- **pdf:** fills and strokes in an overprinted DeviceN colour space that names process colorants (`[/DeviceN [/Cyan /Magenta /Yellow /Black] ...]`, common for rich black body text, and mixed process and spot DeviceN) paint their process plates instead of vanishing, and images and shadings painted while such a colour is current no longer vanish, so automatic OCR of such a page reads its body instead of replacing the native text with the few words in other colours. Every cached extraction result is invalidated. (#3522)
- **pdf:** more overprinted paints keep their ink on the page raster OCR reads: text and fills in a spot-only Separation or DeviceN show their alternate colour over the backdrop instead of vanishing, a Separation `/All` registration mark writes every plate, an uncoloured pattern over a Separation or DeviceN paints in its underlying colour and plates (it rendered white before), a DeviceN naming only some process colorants keeps the plates it does not name, and an inline image mask overprints like an image-mask XObject. Images, shadings and coloured patterns paint their own colours under overprint and transparency instead of the current fill colour. Process-colour images and shadings without a soft mask also write their own process colour into the separation plates, and process-colour images no longer write the fill's spot ink. Every cached extraction result is invalidated. (#3530)
- **pdf:** more separation and overprint fixes. An image in a Separation or DeviceN space, directly or through Indexed and at any bit depth, writes its own tints into the spot plates instead of the current fill's, its process colorants into their process plates (every plate for `/All`), erases the other process plates without overprint, and writes nothing where its colour key or stencil mask hides it; a Separation shading writes its function's tints. A stencil mask writes its fill colour into the process plates. Inline images write their process colour into the separation plates and take the soft mask as image XObjects do, and an inline stencil mask finds its pixels by its own coverage, so one that matches its backdrop still writes its spot ink. An image or shading under a partly transparent soft mask writes its process colour at the mask's opacity. A Separation or DeviceN fill without overprint writes its own process tints and erases the other process plates, instead of a stale colour. An overprinted DeviceN that names both process and spot colorants also shows its spot part on the page raster. (#3557)
- **ocr:** a caller-set `ocr.output_format` now reaches the VLM backend (and the candle GLM-OCR, PaddleOCR-VL and DeepSeek-OCR backends) on standalone images, embedded images and PDF inline-image OCR, as it already did for scanned PDF pages, so `ocr.output_format = "plain"` keeps the unstructured answer instead of having it parsed into Markdown structure. Other backends still receive the extraction's output format. (#3503)
- **pdf:** a region VLM's answer for a table region that holds a Markdown or HTML table, also inside one wrapping ```` ``` ```` or `~~~` fence (untagged, `markdown` or `md`), is now parsed like a VLM OCR page, so the table is a table at the region's page and box: listed once in `tables` (in place of the native tables it replaces) and, on Native extraction, in `pages[].tables` (Mixed extraction: #3545), in the document structure, and rendered as a table in every output format, with `<br>` in a cell kept as a line break. As on the OCR page route, inline formatting in a cell (bold, code, links) becomes plain text and other HTML stays escaped text; unlike it, a heading in the answer becomes a paragraph. Any answer without a table stays a paragraph, a table region's with its rows on their own lines in Markdown. An answer whose tables are over `security_limits.max_table_cells`, or would take the document's tables over it, leaves the native content it would replace, or stays as that paragraph of text when it replaces none, with a `region_vlm` processing warning. Region answers, figure descriptions included, now get element IDs unique in the document. (#3491, #3506)
- **cache:** an archive, email or Office file whose child photos can take the PaddleOCR image fallback now keys its extraction cache entry on the PaddleOCR model files, so a result read with a cold model cache is not served once the models are cached. (#3498)
- **cache:** the extraction cache key of a request with an `ocr.pipeline` now follows the Han (`chi_sim`, `osd`) and vertical Japanese retry models each Tesseract stage may load, and those of the `ocr` section when it reads embedded images, so replacing one of them no longer serves an extraction read with the old models. A pipeline never takes the mixed-PDF Khmer retry, so a host `khm` pack does not bypass the cache for it; a wildcard (`all`/`*`) language list still does. (#3500)
- **cache:** an extraction whose OCR read its language packs from another tessdata directory than the one its cache key resolved (the keyed directory stopped serving them mid-request and served them again before the write) is no longer stored under that key. (#3501)
- **cache:** when two inputs of a batch key the same OCR language list to different tessdata directories (each with its own `tessdata_path` or `tessdata_model`), an OCR read of one input's languages from the directory the other input keyed no longer lets the batch result be stored under the key. (#3520)
- **cache:** a wildcard (`all`/`*`) OCR language request whose language list was expanded from, or whose packs were read from, another tessdata directory than the one its cache key resolved is no longer stored under that key, as #3501 already did for named languages. (#3515)
- **ocr:** two processes or threads sharing a `tessdata_best` directory no longer race to move the same wrong pack aside: the move and the publication of the pinned pack hold a lock, an advisory lock on `<lang>.traineddata.lock` beside the pack plus a lock within the process, so the second mover finds the published pack instead of moving it aside and leaving the path missing until it puts it back. The `.lock` file stays in the directory. A lock file another user created is locked read-only; on a file system without file locks the move goes ahead with a warning, serialized within the process only. A lock that cannot be opened or taken, or one held longer than the download time limit (600 s), fails the request instead of moving the pack unlocked. (#3483)
- **api:** the OpenAPI schema types `PdfAnnotation.measure` and `PageViewport.measure` as a direct `MeasureData` reference instead of a union with `null`, since an absent measure dictionary is omitted from the payload, never serialised as `null`.
- **pdf:** a line of side-by-side assignments such as a key schedule row (`w0 = 2b7e1516 w1 = 28aed2a6`) stays a paragraph with its subscripts instead of becoming one display equation. (#3512)
- **pdf:** a line of side-by-side assignments that sets one relation without spaces (`x = 1 y=2`) or brackets its values (`α = ( 1 ) β = ( 2 )`) also stays a paragraph instead of becoming one display equation. (#3525)
- **pdf:** a run in another size that continues a word inside a wrapped paragraph, such as the smaller `2` of `59½` on IRS Publication 590-B, no longer splits the paragraph at the size change. (#3524)
- **pdf:** a superscript or subscript that the PDF sets on a line of its own (unit exponents in a table such as `m · kg · s⁻³`, `v_{i₁}`, `Γ⁻¹`, `F_{M−1}`) is moved onto its base's line and marked there, instead of standing as a separate line of bare digits; a script that already reads in place, a footnote mark and a stacked script are left alone, and the rows it stood between are joined again only where the stray split one row.
- **pdf:** a superscript is attached to its base where the base's last glyph ends, not where its character and word spacing carry the pen, so the exponents of a table cell padded with spacing (`m⁻¹ · kg · s⁻²` on NIST SP 811 p. 18) read as superscripts of their base.
- **ocr:** with Markdown output, a VLM OCR response is parsed into headings, lists and tables (GFM pipe tables and HTML `<table>` blocks, merged cells flattened), so they are no longer escaped or joined onto one line and each table appears once, in place; other block-level HTML stays escaped text, and a `<` in text stays escaped as `\<`, which renders the same, and a line indented four spaces is a code block; a page recovered from an embedded image keeps its tables but not yet its headings and lists, tracked in #3499 (#3474)
- **pdf:** a wrapped title merged into one span above two columns is read before both columns instead of after the left one, also outside a page's header band. (#3489)
- **pdf:** the first rows of a body set in three columns below a table no longer join the table's header band, so each column is read whole instead of the columns' top lines being read before the rest of the first column. (#3490)
- **ocr:** with Markdown output, inline `<br>` in a page OCR response from the VLM backend (a paragraph, list item or table cell, GFM or HTML `<table>`) is a line break (`\` in a paragraph, `<br>` in a cell), and a `<sup>`/`<sub>` pair without attributes is a superscript or subscript, instead of escaped text; a `<br>` in a heading is a space, and every other inline tag, a tag with attributes, an unpaired tag and a crossed pair stay escaped text, while inside an HTML `<table>` cell other tags and attributes are flattened to their text by the HTML parser as before; a table's cells stay plain text (`10-3`, a line break as `\n`) as DOC and native PDF cells do, and its `markdown` writes `<sup>`, `<sub>` and `<br>`; a region VLM's answer for a table region gets the same handling when it holds a table (#3506) (#3492)
- **ocr:** with Markdown output, the GLM-OCR, PaddleOCR-VL and DeepSeek-OCR candle backends parse their Markdown into headings, lists and tables the way the VLM backend does, so it is no longer escaped and each table appears once, in place, instead of also being appended from `tables`; other output formats keep the backends' content and `tables` as before; on these routes a parsed page whose tables together exceed `max_table_cells` now fails with a security error, as it does for the VLM backend (#3493)
- **pdf:** inside a page's header band, a page tag set beside a title ("Keep for Your Records") is read with the title ahead of the worksheet rows below it, and a running head above a table is read before the table's cells instead of after the left-hand cells. (#3465)
- **docx:** `include_headers` and `include_footers` emit only the header and footer parts a section shows: its default part, its first-page part when `w:titlePg` is set and its even-page part when `w:evenAndOddHeaders` is set in settings, with a section inheriting its predecessor's parts. Parts no section references are no longer emitted, including every part of a document that has no `w:sectPr`, and parts no section shows are no longer read, so a malformed one no longer fails the extraction. Within a section the first-page part comes before the default and even-page parts. A `w:sectPrChange` (the section's previous properties) no longer overrides its page size, margins, orientation or columns, a section break inside a `w:pPrChange` no longer creates a section, and a tracked-deleted section break leaves its header and footer references to the following section. (#3460)
- **docx:** a section break on a paragraph mark that was moved away (`w:pPr/w:rPr/w:moveFrom`) leaves its header and footer references to the following section, as a tracked-deleted one does, so a header Word no longer shows at that place is not emitted. (#3502)
- **docx:** a table cell whose deletion is tracked (`w:tcPr/w:cellDel`) is dropped with its text, footnotes, comments and drawings, and the cells after it in the row shift left (a row left short is padded to the table's width, and a row whose cells are all deleted is dropped); a `w:cellDel` inside `w:tcPrChange` no longer deletes the cell. (#3453)
- **pptx:** slides, charts, SmartArt and comments now resolve PresentationML, DrawingML, relationship and math elements by namespace URI, so equations and image or hyperlink relationships survive a prefix other than `m`/`r` or a default namespace, and strict (ISO 29500) namespaces extract like transitional ones. (#3467)
- **docx:** a formula nested hundreds of levels deep (OMML `m:sSup`, `m:f`, `m:rad`, ...) overflowed the stack and aborted the process before the XML depth limit fired. The converter now follows at most 64 nested levels and drops a deeper formula with a warning, keeping the text around it; the same limit applies to every OMML caller. (#3479)
- **docx:** body text, tables, lists, footnotes, comments and headers/footers are no longer silently dropped when the WordprocessingML namespace is bound to a prefix other than `w` (or to the default namespace), or uses the strict ISO 29500 namespace URI. (#3437)
- **extractors:** `include_headers` and `include_footers` now put header and footer text into markdown and plain output for RTF, HWPX and WordPerfect, after the body, one entry per distinct variant. HWPX header and footer text is now read from the section XML, and HWPX and WordPerfect no longer ignore the filter. Default RTF output changes: header and footer text is no longer printed at the start of the body. (#3456)
- **xlsx:** a formula cell whose saved result is missing or empty is now output as its formula text with a leading `=` (for example `=SUM(A1:A3)`) instead of a blank cell that shifted the columns, and a warning counts such cells per sheet; cells with a saved result, including an empty string, are unchanged and formulas are never evaluated. The same applies to `.xlsm`, `.xltm`, `.xlam`, `.xls`, `.xlsb` and `.ods`; the table-cell budget counts these cells, a truncated sheet keeps the formula list of its kept rows, and when their text would exceed `max_content_size` they are left empty with a warning instead of failing the workbook (#3442)
- **xlsx:** a workbook whose `sharedStrings.xml` declares a `uniqueCount` larger than the strings it holds is no longer rejected as too large; the content-size limit now applies to the strings actually present. (#3443)
- **rtf:** adjacent runs with the same formatting, such as `{\b pre}{\b fix}`, merge into one emphasis span, so Markdown output is `**prefix**` instead of `**pre****fix**`. (#3433)
- **rtf:** footnotes are emitted as footnote references and definitions instead of literal `[^N]` text, so Markdown output is `Text[^1]` with an unescaped definition rather than `Text[\^1]`. (#3434)
- **doc:** legacy `.doc` extraction drops tracked-deletion runs (`sprmCFRMarkDel`) instead of emitting the deleted text beside its replacement, matching DOCX; text is kept when the character properties cannot be read. (#3435)
- **doc:** a table nested in a legacy `.doc` table cell, including one that starts at level two, is now also emitted as a table of its own, after the outer table, with its rows and columns intact and an internal tag naming the containing cell (read from `sprmPItap` and the inner cell and row marks). The outer cell keeps the nested words as before, so they appear twice, once in the cell and once in the nested table; DOCX still only flattens nested tables. An inconsistent depth yields no extra table. (#3438)
- **xlsx:** a date-formatted cell holding serial 0 in a workbook using the 1904 date system is rendered as the date `1904-01-01` instead of the time `00:00:00`; time-formatted zeros stay `00:00:00`. (#3441)
- **pdf:** a centred title, author or affiliation block above two columns no longer stops the column cut, so the page is read column by column again instead of alternating lines of the left and right column (regression since 1.3.10). (#3446)
- **docx:** `include_headers` and `include_footers` now put header and footer text into markdown and plain output for DOCX, DOC and ODT; the layers were kept but never rendered. The text follows the body, DOCX emits each distinct header or footer paragraph block and each distinct table once, and a header or footer table that the filter drops no longer stays in `tables`. Default markdown and plain output is unchanged; without a content filter, a header or footer table repeated across variants is now listed once in `tables`. (#3439)
- **ocr:** a multi-page TIFF is now read frame by frame: every frame is OCR'd on its own and returned as its own page in `pages[]`, in frame order, with `metadata.pages.total_count` set to the real frame count (also with OCR disabled), instead of OCR'ing the first frame and splitting its text across the other pages. A frame that cannot be read leaves a blank page and an `ocr_page_failures` entry, and a damaged frame directory ends the walk with a `tiff_frames` warning, instead of silently dropping frames. A TIFF with more frames than `security_limits.max_pages` is rejected, and when `max_pages` is unset the ceiling is 1000 frames. (#3447)
- **pdf:** native PDF math reads the radical signs of the TeX extension fonts (CMEX and Latin Modern) as `\sqrt{...}` instead of the letter of their slot, nests consecutive radicals, takes the `×` or `÷` line between two rows of fractions as the axis, and sets a math glyph it leaves as plain text apart from the prose it overlaps. The radicand of a sign is not drawn, so it is read as the item after the sign and only where that item ends the formula or a relation, punctuation or a closing delimiter follows it (`\sqrt{x^2+y^2}` is not read); any other formula with a radical keeps its earlier reading. Centred title lines above a borderless table stay out of its header row and rows, except a line whose words each sit over a cell of the row below it, which is that row's header. (#3445)
- **pdf:** native math keeps a degree'd radical's radicand whole where a relation ends it (`(11)y=\sqrt[3]{\log_{\epsilon}x}` on Gutenberg 33283 p161, whose line used to scatter into a bare sign and loose digits), a decimal point inside that radicand (`\sqrt[3]{1.25}`), reads the `1` drawn over a `3` at a superscript's height as `\frac{1}{3}`, and splits a formula row at a word between two statements instead of splicing across it, keeping every script the row attached to its base. A numerator stacked over its denominator 1.36 em away, as tall brackets stretch it, is bound to that denominator when the exercise number sits level with its bar, so p139's `(18)` reads `\frac{x^{2}}{(x^{3}-8)(x-2)}`. (#3445)
- **pdf:** native math rebuild takes a problem label set level with a fraction bar as the formula's axis (`(15)\frac{3x^{2}+2x+1}{(x+2)(x^{2}+x+1)^{2}}.`), sets a numbered label apart from its formula (`14.\ 16c^{2}`), leaves the exponent of the next line to that line (`12.\ (a+3b)^{2}` instead of `(a+3b)_{2}^{2}`), and keeps a group's source text instead of publishing TeX that hangs a label as a script, splices across a word, joins two glyphs set apart, or drops part of a script or numerator. A number stacked over another keeps every piece of its scripts with its own row, so `3409.2^{+0.3}_{-1.0}` set over `3409.0` reads whole instead of `3409.2^{+0}`. (#3487)
- **pdf:** a radical sign of a TeX extension font left as page text reads `√` instead of the letter of its slot, and a literal brace inside an inline formula is written `\{` or `\}`, so the formula's TeX stays balanced. (#3487)
- **pdf:** a table follows a paragraph drawn under its top row even where that paragraph's block starts above the table, and a formula whose glyphs a table already holds, scripts included, is not printed again beside it. (#3487)
- **pdf:** native math rebuild takes a text-font word set as a script of a formula into it as upright text (`H^{(g),\mathrm{des}}`) instead of printing it before the formula, and leaves a formula as its source text when a text-font script it cannot spell would be dropped from it (the `þ` a text font draws as the `+` of `R_+^{n_x}`), so that glyph stays on its base. (#3487)
- **pdf:** native math rebuild refuses a script that is only punctuation, an operator or a printed label on no base (`{}_{9.}`, `{}^{(16)}`, `K^{\times}` only on a base), two or more base-less scripts that are each a piece of a number or a label (`{}_{4}{}_{.}{}_{1}`), a problem number set above an expression and hung on it as a script, and a run of table-cell fragments set at script size around a lone sign (`{}_{1}-` of a `1/2` column); it keeps the base-less indexes TeX sets on purpose (`{}^{X^{\infty}}{}_{(n-1)!}`, `{}_{j=1}e`, `{}_{n-1}x`, `{}^{Z}{}_{0}{}^{\infty}`). A full stop or comma printed after a formula is written as punctuation (`]_{.}` reads `].`) instead of as a subscript. (#3487)
- **ocr:** a table detected on a standalone image is placed before the first paragraph below its top edge instead of after every paragraph, so a summary under a table no longer reads before it. Tables are ordered top to bottom; images recognized rotated keep the previous order.
- **ocr:** `use_cache: false` on the extraction request now bypasses the OCR result cache; before, repeated runs still read cached OCR results. An `ocr.backend_options` that sets only `use_cache` no longer moves OCR off the default route.
- **layout:** multi-page 300 dpi scans no longer lose layout detection because a fixed eight-page chunk exceeded the content-size budget; chunks now close before the page that would exceed it.
- **pdf:** a large scanned image painted near its own resolution is decoded or drawn within the image budget instead of leaving the page without an image for layout and OCR.
- **pdf:** reads after a successful `authenticate()` no longer return page content, spans or characters cached before it.
- **docx:** script carets in table cells are kept when markdown escaping is off.
- **docx:** underline and strikethrough in table cells, footnotes, endnotes, comments, headers and footers render as `<u>x</u>` and `~~x~~` in Markdown output, as in body paragraphs, where they rendered escaped (`\<u\>x\</u\>`, and `\~\~x\~\~` with `escape_markdown`); Djot output writes them as `[x]{.underline}` and `{-x-}`. A table's `cells` hold the text without the markup. (#3541)
- **markdown:** DOCX table cells, footnotes, endnotes, comments, headers and footers, and HTML input, now write a superscript as `<sup>x</sup>` and a subscript as `<sub>x</sub>`, as the rest of Markdown output does, where they wrote `^x^` and `~x~`. A DOCX table's `cells` hold the text without the script markers (`H2O` where they held `H~2~O`), its `markdown` holds the tags, and a cell's bold and links stay in `cells` as Markdown as before. An HTML table's `cells` also hold `H2O` when the source reading of the table accounts for every tag the conversion wrote; a nested table, or a table whose source spells a script tag as text or in an attribute, keeps `H<sub>2</sub>O` in its cells (#3546). Djot output writes table cell scripts as `^x^`/`~x~`, now also for DOC, PDF and OCR tables, whose scripts it dropped; plain output no longer carries the markers. A `sup_symbol`/`sub_symbol` set in `html_options` is still used as given. (#3505)
- **markdown:** DOCX table cells, footnotes, endnotes, comments, headers and footers, and HTML input, now write a superscript as `<sup>x</sup>` and a subscript as `<sub>x</sub>`, as the rest of Markdown output does, where they wrote `^x^` and `~x~`. A DOCX table's `cells` hold the text without the script markers (`H2O` where they held `H~2~O`), its `markdown` holds the tags, and a cell's other Markdown (bold, links, underline) stays in `cells` as before. An HTML table's `cells` also hold `H2O` when the source reading of the cell accounts for every tag the conversion wrote; a nested table keeps `H<sub>2</sub>O` in its cells, and a cell whose source spells a script tag as text or in an attribute keeps its text as converted while the table's other cells hold their scripts as annotations (#3546). Djot output writes table cell scripts as `^x^`/`~x~`, now also for DOC, PDF and OCR tables, whose scripts it dropped; plain output no longer carries the markers. A `sup_symbol`/`sub_symbol` set in `html_options` is still used as given. (#3505)
- **redaction:** a term split by inline markup in a table's `markdown`, a cell or a column label (`Jane <sup>Doe</sup>`) is now redacted: each is matched as its Markdown reads, and one whose source matches cannot cover that reading is rewritten, a cell or label as its redacted text and the `markdown` from the redacted cells. Redaction fails when a cell's Markdown is too large or deeply nested to read. A table's `markdown` rendered from its cell annotations, as for DOCX tables with scripts or equations, now follows `escape_markdown` as `content` does, where it was always escaped. (#3541)
- **markdown:** DOCX table cells, footnotes, endnotes, comments, headers and footers, and HTML input, now write a superscript as `<sup>x</sup>` and a subscript as `<sub>x</sub>`, as the rest of Markdown output does, where they wrote `^x^` and `~x~`. A DOCX table's `cells` hold the text without the script markers (`H2O` where they held `H~2~O`), its `markdown` holds the tags, and a cell's other Markdown (bold, links, underline) stays in `cells` as before. An HTML table's `cells` also hold `H2O` when the source reading of the table accounts for every tag the conversion wrote; a nested table, or a table whose source spells a script tag as text or in an attribute, keeps `H<sub>2</sub>O` in its cells (#3546). Djot output writes table cell scripts as `^x^`/`~x~`, now also for DOC, PDF and OCR tables, whose scripts it dropped; plain output no longer carries the markers. A `sup_symbol`/`sub_symbol` set in `html_options` is still used as given. (#3505)
- **docx:** a table row whose deletion is tracked (`w:trPr/w:del`) is no longer extracted; it is dropped from every output, as Word hides it, while inserted rows stay (#3436).
- **pdf:** native math in a list item renders as `$..$` math instead of escaped TeX source; a raised mark in a short table cell (`R2`) keeps its superscript; and a table whose wrapped cells continue together and stop after one line, or whose lowercase unit names end in a short bracketed unit, is no longer rejected as side-by-side prose columns (columns that wrap on consecutive lines, or on rows the others do not, are still prose).
- **pdf:** a table ruled by a single column rule over halves that each hold several text columns keeps those columns instead of fusing each half into one cell; a word wrapped at a hyphen drawn as its own run is rejoined; a formula inside a table is not printed again as prose unless the cells omit its words; a page whose native text differs from the structure only in how formulas are written keeps its structure; and rebuilt math with an empty group, a script after an operator or unbalanced braces stays as the plain reading.
- **docker:** the `core` and `full` images no longer carry the Tesseract language data twice. A recursive `chmod` over the already world-readable tessdata copied every language file into a second layer.
- **helm:** the full image's pre-downloaded PaddleOCR and layout models are used instead of downloaded again. The cache volume mounted at `/app/.xberg` hid them; a `seed-cache` init container now copies the image's `/app/.xberg` into the volume, keeping files it already holds. `cache.seedFromImage: false` turns it off.
- Ruled PDF tables with an unruled text column are no longer split into fragments and duplicated as paragraph text (SGS lab reports). A wide unruled span between ruled columns is a cell when horizontal text runs down it, and a gap between side-by-side grids otherwise.
- Markdown tables from DOCX files no longer backslash-escape the `^` of superscript runs (`10^9^`) when `escape_markdown` is off, matching the subscript `~`. comrak 1.2 started escaping `^` in text.
- PDF: a lone wide glyph raised above its base, such as the minus of `5.0 × 10^−4`, no longer reads as a multi-glyph run, so a negative exponent stays in its sentence instead of splitting the line (regression from the ordinal-suffix fix).
- PDF Markdown no longer wraps number records, tick-label rows, equation fragments or citation lists in `$...$` math. An equation line needs a relation joining two operands on both the font-based and heuristic paths; native exponents and indices inside a math run or display equation are written as `^{..}` and `_{..}` instead of being flattened (`x5`, `HNf`), and a bracketed reference such as `[45, 48]` stays outside inline math.
- PDF tables drawn with a 90, 180 or 270 degree text matrix (no page `/Rotate`), such as a landscape table on a portrait sheet, now extract one row per line in displayed top-to-bottom order, each label next to its value, instead of scrambling the cell order.
- **security:** DOCX, PPTX, XLSX and other ZIP-based documents with large EMF/WMF chart drawings are no longer rejected as ZIP bombs. These drawings reach several MiB at 100-300:1, past `max_compression_ratio` for the member and, in a short document, for the whole archive. The ratio limit now applies to a member or the archive total only from 32 MiB of uncompressed output, up from 1 MiB per member; `max_archive_size` and the per-member read caps still bound memory. (#3416)
- **excel:** an XLSX, XLSM, XLTM or XLAM worksheet whose cells exceed the remaining `security_limits.max_table_cells` budget keeps its leading rows that fit instead of extracting as an empty sheet; a processing warning names the number of rows kept and the limit to raise. A later sheet with no budget left for even its first row is still skipped with a warning, and a truncated sheet's formulas are not collected. XLSB, XLS and ODS sheets over the budget are still skipped whole. (#3417)
- **ocr:** cached OCR results, Tesseract engines and cached extractions are keyed on the model files that produced them, so replacing a `.traineddata` pack (or switching between `fast` and `best`) no longer serves results read with the old one. Pinned packs are keyed by their pin digest and other packs by their content; a pack that changes while a request uses it makes that request uncacheable, and a pack that cannot be identified disables caching for the extraction with a warning instead of keying it on nothing, and that includes archives, email, Word and PowerPoint files and Excel workbooks in the OOXML formats while `max_archive_depth` allows embedded objects to be extracted, since their children are read with the same models. A `best` pack found in xberg's cache or the built-in `best` directory is checked against its pin before use (an explicit `tessdata_path` or `TESSDATA_PREFIX` is used as given), and `ensure_languages` fails when a wrong `best` pack cannot be replaced (one in a read-only cache is used as given). A file in the managed `best` cache that is not the pinned pack is renamed to `<lang>.traineddata.unverified` before the pack is fetched, and every pack a `best` ensure provides is checked against its pin afterwards. Tesseract language names that are paths are rejected and names are limited to two components (`script/Latin`), failed tessdata downloads are not retried for 60 seconds, the bundled `eng` model is published atomically, and wasm builds prefer tessdata bytes supplied by the caller.
- **pdf:** two placements of one Form XObject at different small scales no longer share a cache key, so the second is no longer dropped or given the first one's text; text in Type0 fonts with a UTF-8 CMap advances by one width per decoded character instead of one per byte, and under a predefined `Uni*-UTF8-*` CMap takes each width from the decoded character's CID instead of the raw bytes; and PNG-predicted streams use `ceil(Colors * BitsPerComponent / 8)` bytes per pixel, fixing 16-bit and multi-component sub-byte images. (#3471)
- **pdf:** TIFF predictor 2 now differences 16-bit samples as big-endian 16-bit values and 1, 2 and 4-bit samples as packed samples within each row, instead of stepping by `Colors` bytes, so 16-bit and sub-byte images no longer decode corrupted. (#3481)
- **markdown:** Markdown output now writes a subscript as `<sub>x</sub>` where it wrote `~x~`, which GitHub-flavoured Markdown readers show as struck-through text; `content`, `pages[].content` and chunk text all change, matching superscript's `<sup>`. Readers that treat `~x~` as subscript, such as Pandoc, now see inline HTML. HTML input (html-to-markdown's default `sub_symbol`) and DOCX table cells, footnotes, endnotes, comments, headers and footers still write `~x~`. (#3491)
- **markdown:** Markdown output now writes a subscript as `<sub>x</sub>` where it wrote `~x~`, which GitHub-flavoured Markdown readers show as struck-through text; `content`, `pages[].content` and chunk text all change, matching superscript's `<sup>`. Readers that treat `~x~` as subscript, such as Pandoc, now see inline HTML. (#3491)
- **pdf:** a VLM answer for a table region keeps its rows on their own lines in Markdown output, so it reads as a table, and DOCX and PDF output, which render from that Markdown, show it as a table. Its text is still escaped like any other text, so `<br>` or other HTML in a cell is shown literally. (#3491)
- **email:** `mail-parser` 1.0.3 ends the line at block elements when it converts an HTML body to plain text, so `<div>One</div><div>Two</div>` reads as two lines instead of `OneTwo`, a table cell is separated by a space, a `<br>` or `<p>` inside `<template>`, `<style>` or `<script>` adds no break, and an ISO-2022-JP run with two escape sequences in a row decodes without U+FFFD.
- **xlsx:** `calamine` 0.39 refuses to build a worksheet range over 100 million cells instead of aborting the process while allocating it. A streamed sheet whose kept rows span more than that is now skipped with a warning naming the limit and the setting to lower, instead of failing the workbook; only `security_limits.max_table_cells` set above 100 million can reach it.

## [1.5.4] - 2026-11-25

### Added

- Ship the CLI binary inside per-platform npm packages (`@xberg-io/xberg-cli-<os>-<cpu>[-<libc>]`) that the `@xberg-io/xberg-cli` launcher resolves first, so `npx` works in sandboxes without network access. The GitHub download remains the last-resort fallback. There is no Windows arm64 build yet, so Windows arm64 hosts still download the binary.
- Precompiled Ruby 3.4 and 4.0 gems.

### Changed

- Upgrade dependencies, including `crawlberg` 1.13.4, `html-to-markdown-rs` 3.23.3, `tree-sitter-language-pack` 1.27.3 and `liter-llm` 2.7.5.

## [1.5.3] - 2026-11-25

### Fixed

- The 1.5.2 release did not finish publishing: the Windows archives carried CRLF line endings in `LICENSE`, the macOS Elixir NIF archive rejected the generated third-party notice, the Java package failed its style check and the `n8n-nodes-xberg` package failed to build. 1.5.3 ships the 1.5.0 changes with those packages fixed.

## [1.5.2] - 2026-11-24

### Fixed

- The 1.5.0 and 1.5.1 releases did not publish: the Linux arm64 and musl Python wheels and the Windows CLI archives failed packaging checks. 1.5.2 ships the 1.5.0 changes with those artifacts fixed. The Windows CLI archives now include `z.dll` and the LGPL compliance and modification notices in `THIRD_PARTY_LICENSES.md`.

## [1.5.1] - 2026-11-24

### Fixed

- Release artifacts for 1.5.0 did not publish: the Linux arm64 and musl arm64 Python wheels and the Windows CLI archives failed packaging checks. 1.5.1 ships the 1.5.0 changes with those artifacts fixed; the Windows CLI archives now include `z.dll`.

## [1.5.0] - 2026-11-23

### Added

- **models:** the experimental candidate inventory (`crates/xberg/src/candidate_models/inventory.json`) is now the only pin store. It records every staged artifact's owned repository, immutable revision, SHA-256, size, license and per-file source, and selects an explicit fp32 or int8 subset per task so a consumer never downloads another task's graphs. The NLI preparation path derives both its SHA-256 and size manifests from the inventory and rejects a truncated or extended file before reading it; a wrong or floating revision fails before any byte is checked. A caller-supplied `LocalNliModel` must now also provide `size_manifest`, and an omitted size fails closed. Every entry stays experimental and unqualified; none is a default or a supported preset. (#2336)
- **classification:** `LocalNliModel::staged` builds the experimental zero-shot NLI descriptor from the candidate inventory, selecting the host graph through `CandidateModel::files_for_target` (the fp32 NLI graph exceeds the adapter's cap; an unsupported architecture fails instead of substituting one). `LocalClassificationMode` records that caller labels are zero-shot, and `LocalTextClassifier::classify_trained_taxonomy` rejects a trained-taxonomy request while no fixed-taxonomy head is staged. Still behind `classification-onnx`, still unqualified. (#2335)
- **captioning:** the experimental `captioning-onnx` feature adds a CPU-only local image captioner over the staged SmolVLM-256M/500M graphs (`xberg::local_captioning`). It selects fp32 or int8 through the candidate inventory, stages or verifies every artifact by SHA-256 and exact size, preprocesses and prompts the export, runs a bounded greedy decoder with cancellation and deadlines, and never falls back to a provider. Florence-2 pins and descriptor validation are included, but the adapter refuses that family explicitly because its encoder-decoder, task-token and per-task post-processing pipeline is not implemented. `LocalCaptioningModel::staged` and `LocalImageCaptioner::stage`/`prepare` are Rust-only and unqualified; the default feature set and the liter-llm captioning path are unchanged. (#2335)
- **captioning:** SmolVLM preprocessing follows the pinned Idefics3 processor's `do_image_splitting` path: the image is resized to the processor's `size`, split into `max_image_size` tiles tagged `<row_N_col_M>` in row-major order, and closed by the squashed global frame. Tile count and total image tokens are bounded before inference, the prompt's token ids match the pinned processor for a 2x2 grid, and the single global-frame expansion is unchanged. Florence-2 stays refused explicitly: the earlier merged-decoder failure does not reproduce on the bundled ONNX Runtime 1.31.0, where both pinned quantizations load and run cached steps; the blocker is the unimplemented encoder-decoder/task-token/post-processing pipeline, recorded in the module docs. (#2335)
- **cli:** `xberg cache warm` and `xberg doctor` can select the experimental local candidates with `--captioning-model`/`--classification-model`, `--*-precision` and `--*-backend`, and report the selected/effective backend plus the prepared model identity. Doctor's offline output lists every pinned candidate artifact with its id, revision, size, SHA-256 and staged/missing state; `cache warm` stages, verifies and prepares the selection so the first request performs no network access. `LocalTextClassifier` gains the matching `stage` and `artifacts` surface. The CLI features (`captioning-onnx`, `classification-onnx`) stay opt-in and are absent from `default`/`all`/`full`; no candidate is a default preset. (#2335)
- **pdf:** `pdf_options.extract_vector_geometry` (default `false`) returns each PDF page's vector geometry on `pages[].geometry`: every painted path's subpaths, segments, bounding box, fill colour, stroke colour/width/dash, and Optional Content layer, in page coordinates with the content-stream and Form XObject transforms applied. The coordinate frame is the same one text bounds use, so a label can be matched to the shape it annotates. Off by default because a dense drawing sheet can hold more than ten thousand paths. (#2966)
- **pdf:** measured annotation and viewport data. `PdfAnnotation` now carries `vertices` for Line, Polygon and PolyLine annotations, `ink_list` for Ink, and `measure` for the `/Measure` dictionary (producer scale text plus the `/X`, `/Y`, `/D`, `/A`, `/T` and `/S` number-format arrays). `pages[].viewports` carries every `/VP` page viewport with its bounds, name and measure. A native writer appends a Polygon annotation with a copied measure dictionary to an existing PDF as an incremental update, preserving every original byte and other object. (#2966)
- **pdf:** `pdf_options.plan_regions` (opt-in `plan-regions` Cargo feature, default off) closes line segments from the vector geometry into a planar graph, bridges door-sized gaps up to `gap_tolerance`, splits crossings and returns each bounded face on `pages[].geometry.regions` with its area in square page points and the page text inside it. `snap_tolerance`, `gap_tolerance` and `max_segments` are settings; work is bounded and degeneracies are skipped. The one added dependency is `geo` (MIT OR Apache-2.0), reachable only through that feature. (#2966)
- **pdf:** `extraction::plan_geometry::DrawingSetText` parses the text conventions of a construction drawing set: title-block sheet number, title and revision; feet-and-inch dimension strings (`12'-0 5/8"` to 144.625 inches) paired with the caller's text position; and architectural or ratio scale notes (`3/8" = 1'-0"` to 1:32, `1:100` to 100). Every field is optional and no parser invents a value. (#2966)
- **ocr:** `OrtSessionOptions` (`memory_pattern`, `cpu_arena`) now applies to PaddleOCR detection, classification and recognition ONNX Runtime sessions (`max_threads` does not affect PaddleOCR), and `set_ort_session_options` / `ort_session_options` are exposed to the language bindings, so variable-size documents can run with a bounded memory footprint. PaddleOCR engines are pooled per option set. (#3284)
- **api:** `XBERG_API_TOKEN` enables bearer-token authentication on every REST route except `GET /health`, and on the MCP HTTP transport (`xberg mcp --transport http`). The token must be ASCII. The Helm chart takes the token from a Secret (`xberg.apiTokenSecret`).

### Changed

- **release:** Every published CLI archive (Linux gnu/musl, macOS, Windows) and the `core`/`full`/`cli` Docker images now build libheif decode-only: the Linux and Docker builds pass `-DWITH_X265=OFF`/`-DWITH_X264=OFF`, the macOS CLI uses the source-built `decode` profile instead of Homebrew's x265-linked bottle, and the Windows vcpkg install requests `libheif[core,aom,libde265]` instead of the port's default `hevc` feature. A release gate opens each archive and fails on an x265 file, symbol or `DT_NEEDED`/load-command reference. HEIC/HEIF decoding is unchanged, but HEIF/HEIC image output via `ImageOutputFormat::Heif` now reports `EncoderUnavailable` on these artifacts instead of linking the GPL-2.0 encoder; the macOS Elixir NIF keeps its deliberate encoder profile and is conveyed under GPL-3.0-or-later with a written corresponding-source offer (`GPL-SOURCE-OFFER.txt`, valid three years, contact `contact@xberg.io`). (#3338)
- **release (windows):** The Windows x64 CLI ZIP now links the LGPL-3.0 libheif and libde265 as shared libraries from vcpkg's dynamic `x64-windows` triplet instead of embedding them in `xberg.exe`, and bundles only the codec DLLs reachable from `heif.dll` (plus `libde265.dll`, `aom.dll` and their closure), `LGPL-3.0.txt`, `GPL-3.0.txt`, the upstream codec notices and a `GPL-SOURCE-OFFER.txt` offer of the Corresponding Source for three years. That is the LGPL-3.0 §4(d)(1) shared-library route rather than the §4(d)(0) relink material a static link needs, and it covers the §3/GPL-3.0 §6 source obligation because the vcpkg ports patch the codecs (`THIRD_PARTY_LICENSES.md` records the method and the §2 modification notice). A new release gate reads the archive's PE imports, notices and offer and fails a Windows CLI ZIP whose executable stops importing `heif.dll`, whose codec DLL closure is incomplete, or that omits a text or the offer. (#3339)
- **api:** Breaking. The REST server and the MCP HTTP transport now refuse to start on a non-loopback host (the Docker images bind `0.0.0.0`) unless `XBERG_API_TOKEN` is set or `XBERG_ALLOW_UNAUTHENTICATED=true` opts out (only for a trusted network). CORS is denied unless `XBERG_CORS_ORIGINS` lists origins (`*` allows all); the library `serve*` functions now read `XBERG_CORS_ORIGINS` and `XBERG_JOB_TIMEOUT_SECS` from the environment as the CLI does. `ServerConfig.cors_allows_all()` and `is_origin_allowed()` (exposed in the bindings) change meaning: an empty `cors_origins` list now denies instead of allowing every origin, and only `*` allows all. Also, `DELETE /cache/clear` and `POST /cache/warm` now count against the concurrency limit. Migration: set `XBERG_API_TOKEN` and send `Authorization: Bearer <token>`, or set `XBERG_ALLOW_UNAUTHENTICATED=true` behind a trusted proxy; add browser origins to `XBERG_CORS_ORIGINS`. (#3165)
- **Breaking (libheif):** In the Rust-only `xberg-libheif` crate, `ImageHandle`, `Track`, `RegionItem` and the `Region` geometry types carry the input lifetime (`ImageHandle<'a>`, `Region<'a>`) and share ownership of the context's native state and input, so they stay valid after the `HeifContext` is dropped but cannot outlive a borrowed input; a live region also keeps the context from loading another image, since libheif resolves its transformed getters against that context's image properties. `Reader` now requires `Send` and is called under a lock, since libheif may read from worker threads. `HeifContext` is no longer `Send`. `read_file`, `read_reader` and `read_bytes` return a usage error while handles derived from the context are alive, and methods that take an `ImageHandle` reject one from another context. The `image` integration buffers its input in memory (up to 512 MiB). The removed internal `ImageHandle::context()` wrapped the shared native context without carrying its source. (#3229)
- **Breaking (tesseract):** `xberg-tesseract` iterators are tied to the engine and its current recognition result. `PageIterator`, `ResultIterator`, `ChoiceIterator` and `MutableIterator` gain an `<'api>` lifetime and cannot outlive the `TesseractAPI` that produced them. Their `new` constructors and public `handle` fields are removed, and `TesseractAPI::handle` is `pub(crate)`. `ResultIterator::choices()` replaces raw `ChoiceIterator` construction, and `get_mutable_iterator` returns `MutableIterator`. An iterator call made after Init, `set_image`, `recognize`, `clear`, layout analysis or another call that replaces the result fails with the new `TesseractError::StaleIterator`. `TesseractError` is now `#[non_exhaustive]`. (#3228)
- **Breaking (tesseract):** `Pix::grayscale_bytes` returns `InvalidParameterError` for an image that is not 8 bpp or has a colormap, instead of narrowing raw pixel values. (#3228)
- **pdf/ocr:** Embedded-image OCR reads identical image bytes once and shares the result with every occurrence, so a native PDF that paints one image on every page no longer pays an OCR read per page. (#3260)
- **pdf:** Scan grading is skipped when PDF metadata output is off and OCR is disabled or absent from the build, removing an extra pass over the pages; with OCR enabled or metadata requested the grade and the OCR routing it feeds are unchanged. (#3386)

### Fixed

- **pdf:** A fixed-arity operator reads its trailing operands, as other readers apply them, so an operand leaked by an unknown operator ahead of it (`bcolor [0]`, `pagesize width 597.5pt height 845pt`) no longer shifts a matrix or drops the operator. `[0] 1 0 0 1 -72 -779 cm` applies the documented translate instead of a shifted matrix, and a page whose text it places no longer extracts empty. (#3383)
- **pdf:** A Form XObject's text survives the large-stream prescan: a `Do` region now includes the `/Name` operand that precedes it, so pages over 256 KiB of glyph outlines with an invisible OCR text layer in a form extract their text instead of nothing. (#3384)
- **pdf:** Two ruled schedules side by side on one sheet, sharing row bands and separated by a wide graphics-free gap, are returned as separate tables instead of one whose bbox spans both; a cell wider than 60 points is only closed when a horizontal rule spans it, so a shared banded table bridged by its rules stays one table. (#3377)
- **api:** The drawing-set types (`SheetMetadata`, `ParsedScale`) and `PolygonAnnotationInput` serialize, so the Java, Kotlin, C# and FFI JSON bridges for the new geometry surface exist instead of naming symbols the native library never exported. (#2966)
- **pdf:** Separately titled tables printed as one band are split at each title again, both when a ruled detector joins stacked tables whose rules line up and when three titled tables sit side by side in one borderless band. Each title stays a full-width row and the header band that follows it stays with its own table; a spanning row inside a body and a header band that repeats without a title do not split. (#3348)
- **pdf:** A ruled table split by a taller row gap under a subtotal is rejoined into one table when adjacent bands repeat their column tracks and one family of long rules spans both, keeping the wrapped header and the first-column row span. (#3349)
- **pdf:** A two-column page letterhead in the top band is no longer emitted as a table; it stays text, while ruled tables and tables with retained grids remain tables. (#3350)
- **ocr:** Default preprocessing measures a raster's own paper level instead of comparing it with a fixed near-white value, so a lightly tinted or shaded scan page is still read as a page and takes the 300 DPI resample. A 100 DPI tinted table with 9 px digits keeps 72 of its 72 numbers instead of 65, and its 7 px variant 71 of 72 instead of 49, while a 300 DPI page is not resampled. (#3337)
- **pdf:** A leading ruled band whose cells wrap over several lines is one header row again, with each column's lines joined by position, instead of one body row per wrapped line that pushed the body down and dropped the header role. (#3346)
- **pdf:** A stacked header keeps the leaf band under its spanning title as header cells in the table grid and plain HTML output, spans intact, so those labels are no longer body cells there; Markdown and the styled HTML renderer still mark one header row, the spanning title. (#3347)
- **layout:** `serve` and `extract` read layout models from the Xberg cache (`XBERG_CACHE_DIR/layout`, the platform cache directory by default) before the Hugging Face cache, so the models the Docker image warms at build time are used instead of downloaded again; a warmed model now resolves with `HF_HUB_OFFLINE=1` and no Hub request. `cache warm` defaults to the same root as the runtime instead of `.xberg` in the current directory, and `xberg::cache::resolve_cache_base_dir()` exposes the resolved root. (#3320)
- **pdf:** Native extraction keeps a raised ordinal suffix (`2nd`, `24th`) in its sentence when the mark is a multi-glyph run set up to 0.5em above its base, while a lone raised mark keeps the narrower reach. (#3317)
- **ocr:** A recognized dot-leader table row is no longer printed beside the row the detected table already carries. The row claim now compares rows without the leader artifacts a recognizer adds between a label and its values, including a leader that picked up a stray dash, while letters, digits, signs and currency still have to match in order. (#2503)
- **ocr:** A leader-aware table proof now also claims the rows it leaves behind, matching whole rows only and never every line inside the table's rectangle. On a 150 dpi six-column dot-leader scan read with PSM 6, HTML printed the row whose short leader the table cell did not carry beside the table that already carried it; the table is now emitted once. (#2503)
- **tesseract:** The text getters on `TesseractAPI` (UTF-8, hOCR, ALTO, TSV, box, LSTM box, word-str box, UNLV) free the native text when UTF-8 conversion fails. (#3228)
- **pdf:** Honor global OCR disable settings by skipping inline-image OCR and image loading requested only for OCR. (#3389)
- **pdf:** A born-digital equation line is written as display math (`$$...$$`) and an equation inside a sentence as inline math (`$...$`) in Markdown, instead of plain text; Plain keeps the undelimited source. (#2331)
- **pdf:** A running header or footer whose only change is its page number no longer stays in the body, on native and scanned pages. Scanned pages also strip cross-page furniture by default, matching `ContentFilterConfig::strip_repeating_text`. (#2331)
- **release:** The non-musl Go archive ships `LICENSE` and `THIRD_PARTY_LICENSES.md` beside the FFI library and link metadata, matching the musl archive, so the five Go downloads carry the notices for the libheif, libwpd and ONNX Runtime bytes they redistribute. (#3342)

## [1.4.2] - 2026-11-19

### Added

- **pdf:** Warning when a tall scanned page was read at reduced resolution and source-image strip recovery did not run or did not improve it. (#2502)
- **ocr:** `XBERG_TESSDATA_SYSTEM_PATHS=0` (or `false`) stops tessdata resolution from searching the system Tesseract directories.

### Changed

- **cli:** The wrapped Linux musl tarball uses mimalloc with immediate purging and process-wide transparent huge pages disabled by default, including for native libraries and inherited by child processes. The Docker CLI image and static binstall binaries keep their existing allocator. (#3171)
  Set `MIMALLOC_PURGE_DELAY` or `MIMALLOC_ALLOW_THP` before launching to override either setting.
- **docker:** The CLI image uses stable Alpine packages and runs as UID/GID 10001. (#3168)
- **Breaking (ocr):** All-page PDF OCR failures retain the typed backend source and use Rust `XbergError::Ocr`. The raw FFI code changes from 1008 (Plugin) to 1002 (OCR). Python callers should catch `OcrError` where they previously caught `PluginError`, except for a custom Python OCR backend, whose own exception is raised instead (below). REST and batch retain their previous plugin classification. (#3175)
- **Breaking (python):** An exception raised by any custom Python OCR backend callback reaches the caller as the original exception object, including `initialize()` in `register_ocr_backend`, `shutdown()` in `unregister_ocr_backend` and `clear_ocr_backends`, and the `AttributeError` for a missing `process_image*` method. Extraction previously raised `OtherError`, or `OcrError` when every PDF page failed, and the registry functions raised `RuntimeError`. `except xberg.XbergError` no longer catches these failures unless the backend raises an `XbergError` subclass. In `extract_batch` a failed image OCR callback is reported as `ocr` (1002) instead of `other` (1017); an all-page PDF failure keeps `plugin` (1008). A callback raising `xberg.CancelledError` is an ordinary page failure, not a typed cancellation: PDF OCR continues with the remaining pages. Other bindings are unchanged. (#3175)
- **docx:** Parsing and document assembly run on Xberg’s shared native Tokio blocking pool and check for cancellation between parsing stages. (#3171)
- **excel:** Single and batch workbook reads use the shared native blocking pool. Timeouts abort queued reads while in-progress Calamine reads finish before releasing their resources. (#3171)

### Security

- **rendering:** HTML, Markdown and Djot output drop links and image sources whose scheme is not `http`, `https`, `mailto`, `tel` or `ftp` (relative, scheme-relative and fragment links are kept, as are `data:image/` image sources), so a `javascript:` or `vbscript:` link in a source document no longer becomes clickable script; the link text is kept.
- **install:** The install script verifies CLI release archives against SHA-256 digests from GitHub release metadata before extraction. (#3168)
- **ocr:** Runtime Tesseract language-pack downloads are verified against pinned SHA-256 digests and use bounded timeouts. (#3168)

### Fixed

- **chunking:** `ChunkSizing::Tokenizer` with a registered tokenizer backend whose `count_tokens` includes special tokens keeps every chunk within `max_characters` tokens; chunks were over by up to the special-token count. (#3291)
- **pdf:** Native extraction keeps two separately outlined ruled tables with a blank gap between them apart and in page order in Plain and Markdown, unless they share both width and column count. (#3286)
- **ocr:** A process no longer crashes at exit when a page abandoned by the extraction time limit releases its Tesseract engine after `exit()` has begun. Recognitions still in flight at exit are stopped and get up to 2 seconds to return. (#3290)
- **pdf:** CCITT-compressed scans with `/Rows 0` use the image height, so their pages render and can be read by OCR. (#3253)
- **ocr:** PaddleOCR-VL and DeepSeek OCR reject images over their decoding budget before model loading.
  DeepSeek also budgets local crop resizing, so images accepted before may exceed the limit. (#3168)
- **ocr:** TrOCR checks decode, resize and tensor buffers before allocating pixels. Previously accepted images can exceed the
  configured budget. The standalone API exposes typed image errors and accepts decoded rasters through `process_decoded_image`.
  The dimensions helper reads the header without validating pixels. (#3168)
- **ocr:** GLM-OCR honors the configured image budget in both modes. Its standalone byte APIs use a 100 MiB decode and RGB-conversion budget. GLM decode failures now return `CandleOcrError::Image` in place of `InferenceFailed`. Use `GlmOcrEngine::process_rgb_image_with_task` for decoded RGB input. (#3168)
- **pdf:** Native extraction handles scanner PDFs that add spaces or tabs between `stream` and the line ending, preserving the declared stream bytes. (#3252)
- **pdf:** Native structured extraction keeps verified footnotes as `Footnote` content and omits them from Plain and Markdown bodies unless `include_footnotes` is set. (#2331)
- **runtime:** Dynamically loaded ONNX Runtime libraries are discovered without changing the process environment. Sceptre OCR reports the native loader error if a discovered library cannot be loaded. (#3172)
- **pdf:** Explicit zero page margins preserve the same OCR text recovery as omitted margins. (#3172)
- **ocr:** In Plain output, scanned PDFs rejoin witnessed words split across eligible lines and retain lexical hyphens; Markdown already joined line-end hyphens. (#3170)
- **pdf:** Structured warnings stay with the document that produced them, including when fonts are shared across documents. (#3172)
- **pdf:** A running head whose page number is set off by spaces no longer makes a two-column page interleave its columns.
- **pdf:** Tick labels under a row of plot panels are no longer emitted as a Markdown table.
- **rtf:** No space is inserted where an inline group closes, so `12{\i 34}56` extracts as `123456`. (#3176)
- **ocr:** Typed backend cancellation stops PDF OCR before further page batches or fallback and returns `XbergError::Cancelled`. (#3175)
- **pdf:** Bold column labels under a single merged table title are kept as headers in HTML and Markdown. (#2332)
- **pdf:** Layout-assisted TATR recognizes source dividers and preserves source-supported row and column spans. (#2332)
- **ocr:** Default sparse-text OCR keeps a certified standalone table with one unreadable value as a table. (#2503)
- **ocr:** Tesseract PSM 6 preserves verified table row breaks in unified HTML for single-page PDF scans. (#2503)
- **pdf:** Recover sparse missing glyphs with a 120 DPI trial on eligible Tesseract pages in the default OCR pipeline. (Closes #3238)

## [1.4.1] - 2026-11-16

### Added

- **ocr:** Warning when resizing a standalone tall image may leave text incomplete. (#2502)

### Security

- **api, mcp:** REST and MCP requests are rejected when their config names a server file, directory or model source (`html_output.css_file`, `tree_sitter.cache_dir`, `ocr.tessdata_path`, model cache directories, custom model ids, `concurrency`); `/extract` merges the request config over the server config, and a request can only lower security limits, archive depth, timeouts and URL caps.
- **api:** At most `XBERG_MAX_CONCURRENT_REQUESTS` `/extract-async` jobs run at once, separately from synchronous requests; further jobs stay `pending`.
- **api, mcp:** Remote REST or MCP-over-HTTP configs that add or change an LLM stage are rejected unless `XBERG_ALLOW_CALLER_LLM_ENV_CREDENTIALS=1` is set, so callers cannot use the server's LLM credentials.
- **mcp:** Over HTTP, `extract` and `extract_batch` reject local paths and `file://` URIs and `detect_mime_type` is refused, unless `XBERG_MCP_ALLOW_LOCAL_URI_INPUTS=1` is set.
- **mcp:** Over HTTP, tool errors, per-input errors and `cache_stats`/`cache_clear`/`cache_warm` no longer reveal server filesystem paths; `cache_warm` no longer names model cache paths on either transport.
- **api:** Error responses, batch per-input errors and `/cache/stats`, `/cache/clear`, `/cache/warm` no longer reveal server filesystem paths.
- **hwp:** Compressed HWP body-text sections are inflated under `security_limits.max_content_size` each and `max_archive_size` in total.
- **archive:** `max_archive_size` caps decompressed bytes across all nesting levels of an archive and `max_content_size` caps the combined output of its children; what does not fit is skipped with a warning.

### Fixed

- **ocr:** OCR progress is reported once per page, even when a fallback backend or retry reads it again. (#3174)
- Output is stable between runs: heading levels, list indentation, OCR font names and `metadata.additional` key order no longer depend on hash iteration order.
- **rtf:** `\deleted` tracked-change text is dropped from extracted content. (#3164)
- **onnx:** Concurrent ONNX inference no longer shares a session mutably (undefined behavior). (#3166)
- **fictionbook:** Security-limit violations inside paragraphs are reported instead of silently accepted.
- **pdf:** Better paragraph reading order in scanned multi-column PDFs. (#2331)
- **pdf:** Adjacent tables with aligned columns stay separate. (#2332)
- **pdf:** Verified decimal column headers are preserved and decimal records stay in table bodies in HTML. (#2332)
- **ocr:** False short words and repeated texture reads are removed from noisy scanned PDFs in Plain and Markdown output. (#2943)
- **ocr:** Tall scanned PDFs: verified panel dimensions, headings, multiline headings, split words and lines that collapsed to punctuation are recovered. (#2502)
- **tables:** Tables are recovered on forced-OCR PDF pages that need a rotation retry. (#2332)
- **tables:** Verified column headers above repeated numeric groups in PDF tables are preserved. (#2332)
- **ocr:** Tesseract table output for standalone images and embedded PDF images no longer duplicates rows and keeps rows, row breaks and dot leaders intact (PSM 3, 6 and 11). (#2503)
- **ocr:** Opt-in recovery for PaddleOCR ruled JPEG table cells (English PP-OCRv6 Small, ONNX Runtime), off by default. (#2503)

## [1.4.0] - 2026-11-13

### Added

- **math:** Explicit math text annotations (`AnnotationKind::math(display)`, `math_display()` in Rust; `Custom` annotation `xberg.math` with value `inline` or `display` in other bindings) render as LaTeX in Markdown, HTML and Djot.
- **ocr:** Corroborated Khmer numbers are recovered on eligible English-primary PDF pages when `khm.traineddata` is installed. (#2408)
- **layout:** Experimental `LayoutDetectionConfig.model` (`--layout-model`) selects `rt_detr` (default) or `pp_doc_layout_v3`; PP-DocLayout-V3 requires ONNX Runtime and is an error on tract or WASM builds. (#2284)
- **ocr:** Oversized PDF scans are read from their embedded JPEG at the original resolution when a page render exceeds the image budget. (#2530)
- **classification:** Experimental Rust API for CPU ONNX NLI classification. (#2335)
- **layout:** Rust `Engine::extract_with_layout_region_text` returns source-proven text for selected native PDF layout regions in reading order. (#2357)
- **batch:** Per-input `use_layout_for_markdown` override for REST `/extract`, MCP `extract_batch` and the CLI `--file-configs` map. (#2367)
- **structured:** Opt-in partial-response recovery with batch-local validation diagnostics. (#2318)
- **structured:** Caller-selected image size limits and option-aware render caching. (#2319)
- **layout:** `extract_with_layout_pages` selects PDF pages (1-based) for layout detection. (#2255)
- **pdf:** Rust `extract_page_text_with_script_geometry` retains script baselines.
- **api:** `include_image_data: false` omits raw image bytes from extraction responses (JSON and multipart, sync and async). (#2187)
- **pdf:** `PdfError` converts from Lopdf 0.46 errors as well as Lopdf 0.45.
- **llm:** Rust `xberg::llm::usage::usage_from_error` exposes token usage of failed structured responses. (#2139)

### Changed

- **mcp:** Extraction responses omit empty error and crawl URL lists and a zero redirect count. (#2785)
- **python:** Archived releases are installable from the GitHub package index `https://xberg-io.github.io/python-wheels/simple/`; PyPI keeps all releases of the current minor and the latest stable patch of each older minor.
- **html:** Conversion options add `expand_abbreviations` and `include_blockquote_citations` (default on) and `hidden_content` (default drop). Rust exhaustive `ConversionOptions` literals, Java canonical record constructors and Kotlin positional arguments must account for the new fields.
- **url:** Crawler configuration adds content options; query-aware deduplication is on by default. Rust exhaustive crawler configuration literals need the new fields.
- **pdf:** JPEG 2000 palette images clamp out-of-range color indices instead of failing. (GH#2112)
- **html:** `headers[].text` is plain text; superscript and subscript markup no longer appears.
- **excel:** A sheet over `security_limits.max_table_cells` is returned as an empty placeholder with a warning instead of failing with `SecurityError::TooManyCells`; legacy XLS/XLA workbooks with duplicate sheet names still fail. (#2820)
- **markdown:** Math is written as `$...$` and `$$...$$` instead of `` $`...`$ `` and ```` ```math ```` (kept only for TeX that cannot be delimited); TeX is escaped to stay inside its delimiters and a prose `$` next to math becomes `\$`. (#2331)
- **Breaking (ocr):** `OcrConfig.auto_rotate` is tri-state (`Option<bool>` in Rust, nullable in bindings): `false` never rotates or retries, `true` always rotates, unset keeps the orientation retry. Positional constructors moved the field (14th in Python, PHP and WebAssembly); the C ABI adds `xberg_ocr_config_has_auto_rotate`. (#2496)
- **ocr:** A standalone picture that looks like a table is re-read as one uniform block (Tesseract PSM 6) and that read is adopted; such pictures are OCR'd twice. (#2503, #2432)
- **layout:** The `pp_doclayout_v3` model is PaddlePaddle's official ONNX export, re-hosted at `xberg-io/layout-models`. (#2284)
- **ocr:** The default VLM OCR prompt asks the model to transcribe repeated text in order instead of merging it. (#2132)
- **pdf:** Native PDF text expands ligature code points U+FB00 to U+FB06 into their letters in every output; the native `expand_ligatures` option has no effect and is deprecated. (GH#2322)
- **pdf:** Native text extraction allocates less. (#2429)
- Minimum supported versions raised: Node.js 22, Ruby 3.3, PHP 8.3, Go 1.27, Java 25, Android API 24, Dart 3.13, macOS 15, Rust 1.99.
- **python:** Minimum Python is 3.11; wheels target the `abi3-py311` stable ABI.
- **macos:** Every macOS artifact (wheels, CLI, FFI and Node libraries, Elixir NIF, Swift package `.macOS(.v15)`) targets macOS 15.0, previously 11.0 (Swift 26).
- **go:** 50 DTOs implement `json.Marshaler`; 74 required collection fields encode nil as `[]`/`{}`. Anonymously embedding these types promotes the method and drops the wrapper's extra fields.
- **plugin:** The agent plugin uses the Xberg symbol for its icon and logo.
- **Rust:** Crawlberg configuration types gained upstream fields and `WafBlocked` gained status and body fields; exhaustive literals and matches must be updated.
- **elixir:** Native builds accept compatible newer Brotli decompressor and allocator releases instead of pinning decompressor 6.0.1.
- **ocr:** Statically built Tesseract (`build-tesseract`, `build-tesseract-wasm`) is 5.5.4 and requires CMake 3.22 or newer.

### Security

- **deps:** `rmcp` 3.9.0 fixes unbounded response-body reads (RUSTSEC-2026-0462).
- **pdf:** Whole-document OCR retries share stored JPEG payloads, bounding retained bytes. (#2339)
- **pdf:** OCR retries of embedded scans after a pipeline failure honor image decode limits and cancellation. (#2339)
- **excel:** Calamine 0.38.0 fixes a panic and unbounded allocation on malformed CFB/OLE2 spreadsheets (RUSTSEC-2026-0436).
- **build:** zlib 1.1.31 (RUSTSEC-2026-0418).
- **rendering:** Comrak 0.59 removes quadratic work when rendering user-controlled HTML table cells.
- **excel:** XLSX, XLSB, XLS and ODS enforce spreadsheet limits before allocating worksheet buffers and table grids. (#2296)
- **crawl:** Custom headers stay scoped to the seed host when following subdomains (Crawlberg 1.12.3); API requests cannot override the TLS certificate-verification policy.
- **integrations:** Integration package locks updated for advisories: filelock 4.2.4, setuptools 84.2.1 (GHSA-xmj3-9gf7-h52w), Pillow 13.0.0 and NLTK 3.10.4 (Python 3.11 and later).
- **crypto:** ctutils 0.4.5 restores constant-time masks (RUSTSEC-2026-0385).
- **pdf:** Font lookup preprocessing is bounded and malformed lookup types are rejected; extended glyph IDs no longer paint unrelated glyphs.
- **runtime:** Tokio 1.54.1 fixes a data race and use-after-free in async timers.
- **tls:** rustls-webpki 0.103.16 rejects distrusted emSign intermediates (RUSTSEC-2026-0382); bundled trust stores omit the emSign C1 and C3 roots.
- **excel:** ZIP-backed spreadsheets reject mismatched local headers, duplicate member names and overlapping entries.

### Fixed

- **pdf:** The page failure record and warning agree when native text is restored after forced OCR fails. (#3148)
- **ocr:** Automatic script retries reuse Tesseract engines; OCR caches refresh when the installed model changes. (#3153)
- **pdf:** Pages with a few unmapped glyphs are OCR'd at a lower resolution first. (#3150)
- **extraction:** Exact page byte ranges are preserved when page text cannot be located or is out of order; ambiguous ranges are omitted. (#3149)
- **pdf:** Standard Latin Type 1 fonts render with WinAnsi glyphs when the text map disagrees, so OCR reads the visible text. (Refs #2826, #3147)
- **pdf:** Overprinted process-color text stays visible in rasters used for OCR. (Refs #2817)
- **pdf:** Tables on rotated scanned pages are recovered during forced layout OCR, with bounds in page points. (#3131)
- **pdf:** Packed RGB pixels with indirect predictor settings are preserved in PNG export; predictor-wrapped JPEGs keep their original bytes. (#3115)
- **elixir:** Binary extraction input, including non-UTF-8 bytes, is passed through unchanged.
- **pdf:** Nested equation superscripts and subscripts stay attached to their own bases. (#3111)
- **pdf:** Columns stay separate when one text string spans a wide tracking gap.
- **pdf:** Minus signs from unmapped math-axis bar glyphs in symbolic Type1 fonts are preserved. (#2130)
- **tracing, ocr:** Parallel PDF OCR keeps the caller's span context. (#2131)
- **wordperfect:** Plain output retains footnote and endnote bodies. (#2129)
- **pdf, ocr:** Page boundaries match the final Plain output, including UTF-8 and page separators. (#2128)
- **wasm:** OCR-enabled WebAssembly builds link with Rust 1.99.
- **wasm, url:** URL extraction no longer decompresses a response that Fetch already decoded.
- **docx:** Inline equations stay in their sentences and in the formula inventory. (#2123)
- **docx, pptx:** OMML equations resolve character references in attribute values, render `m:groupChr` braces as `\underbrace`/`\overbrace`, and keep the degree of n-th roots.
- **pdf:** Recognized formulas stay attached to their own regions.
- **macos:** Native libraries keep the Mach-O alignment required by the system loader.
- **pdf:** Markdown honors header, footer and watermark opt-ins for tagged pagination artifacts. (#2120)
- **pdf:** Table numbers split across touching text runs keep their thousands separators without inserted spaces. (#2122)
- **pdf:** Decoded JPEG 2000 images are reported as 8 bits per component. (#2112)
- **ppt:** Tables on legacy `.ppt` slides are extracted as tables.
- **html:** Markdown output passes fenced code blocks through unchanged. (GH#2118)
- **macos:** Extraction no longer hangs in hosts that ignore `SIGCHLD`, including the BEAM. (#2117)
- **pdf:** A `•` inside a table row's text no longer turns the row into list items. (GH#2115)
- **pdf:** Two book pages printed side by side are read left page then right page again (regression in 1.3.9). (GH#2116)
- **php:** The Linux extension no longer crashes at PHP shutdown. (#2113)
- **pdf:** Tables on a scanned page on the layout-detection route are reported in page points. (GH#3078)
- **pdf:** Readable Khmer text drawn over a full-page image is kept when OCR cannot replace it. (#2826, #3016)
- **ocr:** Failed-page warnings are kept when the PDF time limit skips embedded-image OCR retries; partial results are not cached. (GH#3102)
- **pdf:** Complex spot-color pages render within the PNG memory budget, at reduced DPI if needed. (#2870)
- **pdf:** Native text is preserved when a PDF OCR read is discarded. (#3013, #3014, #3129)
- **pdf:** Duplicate text is removed from automatic mixed OCR output while split words, repeated identifiers and OCR-only cells are kept. (#2534, #3105)
- **ocr:** Sideways prose is recovered on automatically selected scan pages in mixed PDFs. (#3050, #3062, #3092, #3093)
- **ocr:** Whole-document Tesseract OCR in Paddle-enabled builds keeps sideways-prose recovery and orientation metadata. (#3007)
- **pdf:** Malformed TrueType character maps no longer hang extraction or rendering; they fall back to the declared encoding. (#3034, #3064)
- **pdf:** Malformed embedded font offsets no longer crash the renderer. (#3019)
- **pdf:** A column cut no longer runs through a sentence whose inline script fills a line gap. (GH#2925)
- **ocr:** When automatic OCR takes a whole page with a partly decodable text layer, low-confidence misreads take the layer's spelling and words the read dropped are restored. (GH#2952, GH#3026, GH#3027, GH#3028)
- **pdf:** Backend OCR documents with non-PDF source formats (such as `hocr`) re-render accepted OCR pages from their elements. (#2939, #3014, #3129)
- **extract:** A PDF extraction that reaches `extraction_timeout_secs` returns the pages already read with a `timeout` warning instead of failing; partial results are not cached. (GH#2958)
- **extract:** A native PDF cut short by the time limit returns promptly without tables, images, form fields, document structure, scan metadata or chunk embeddings, with a `pdf_time_limit` warning. (GH#3029)
- **extract:** `extraction_timeout_secs` also bounds chunk embedding, post-processors and structured extraction; stages it ends are dropped with a `time_limit` warning. (GH#3044)
- **extract:** PDF pages OCR did not reach before the time limit are reported as unread with `is_blank` unset. (#3055, #3056)
- **go:** linux-x86_64 and linux-aarch64 Go release archives ship usable static-link flags. (GH#2988)
- **pdf:** Readable native text on pages with unmapped glyphs is preserved during automatic OCR. (#2517, #2637)
- **pdf:** Pages with knockout groups that exceed the render work limit no longer render twice, and pages within it no longer fall back to rendering without knockout. (#2955, #3002, #3058, #3060, #3098)
- **ocr:** Khmer number recovery remains available for later pages after bounded source declines. (#2905)
- **djot:** Straight quotes, apostrophes and runs of dots or dashes in marked rows are preserved. (#2913)
- **djot:** Block-like text in paragraphs, lists and OCR output is preserved, including markup when nested OCR declares Markdown or Djot. (#2891)
- **doc:** Legacy `.doc` list paragraphs are numbered from the document's own list sequences, including roman, letter and `(1)` styles, across intervening headings. Djot output now writes a decimal source label (`1.`) as an ordered-list marker for DOCX, PDF and image extraction. (#2857)
- **ocr:** Symbol-noise lines are pruned on the direct PDF read of a flagged page, not only on the layout and pipeline routes. (#2921)
- **api:** Async jobs expire 5 minutes after they finish instead of after submission; rejected, crashed and cancelled jobs release their slot, and invalid input gets 400 even when the job store is full. (#2621)
- **ocr:** Numeric-only OCR reads no longer count as retaining native prose.
- **ocr:** Only OCR-produced page text is re-rendered as plain; DOCX pages and native pages of mixed PDFs keep their text, footnotes and equation spacing. (#2839, #2902)
- **docx:** Plain content no longer contains paragraph style notes, Markdown link targets, `[Image: ...]` placeholders for unnamed drawings, or inline Markdown markup in table cells. (GH#2947)
- **pages:** For non-PDF sources (DOCX, PPTX, XLSX), each Plain page's text is its part of `content` and its page range points at that text; XLSX sheet pages start with the sheet name in every format; chunk pages follow. (GH#2946)
- **docx:** The description of a drawn shape is written in its place in `content` in every format. (GH#2946)
- **pdf:** Recognized tables render as plain text on the mixed OCR route. (#2903)
- **pdf:** OCR tables are placed in page points when recognition ran on a resampled page image (scans below 300 dpi). (#2990)
- **djot:** Paragraph text that begins with block syntax is escaped and preserved. (#2856, #2869)
- **pdf:** Nested superscript and subscript stacks stay on their base's line. (#2728)
- **djot:** Dot-leader table rows keep all their text, including underscores, stars, brackets and backslashes. (GH#2867, GH#2972, GH#3009)
- **pdf:** Script stacks keep their markup after page ordering, and large-delimiter pieces are not treated as scripts. (#2904, #2884)
- **pdf:** Knockout groups composite against the initial group backdrop; translucent paints, opacity, blend modes and soft masks render consistently, and a group over its work limit renders without knockout with a warning. (#2855)
- **pdf:** Fractions in exponents or indices are no longer read as script stacks (`x^{-1/2}` no longer reads `x^{-2}`). (#2931)
- **pdf:** A base's subscript is read apart from its exponent and the exponent's index. (#2926, #2987, #3010, #3080, #3110)
- **pdf:** Correctly mapped Greek, Cyrillic or Arabic text on an English page with a lost glyph is kept instead of being sent to OCR. (#2861)
- **ocr:** Fragmented symbol lines are removed from images and PDF pages flagged for OCR noise; `OcrQualityThresholds.prune_symbol_noise_lines` controls this. (#2312, #2887)
- **pdf:** Horizontal scaling (`Tz`) applies to string advances, glyph outlines, fallback glyph boxes, invisible text on separation plates and Type 3 glyphs in page renders. (#2677, #2914, #2915, #2957)
- **ocr:** Builds without Paddle can recover an eligible RGB JPEG scan after a render-budget refusal. (#2849)
- **pdf:** Primary word-boundary mode measures run widths consistently when a text matrix moves back into a run. (#2845)
- **ocr:** A blank read of a clamped background image no longer marks the page's other text as illegible. (#2842)
- **ocr:** Each scanned image on a page gets its own noise verdict. (GH#2853)
- **ocr:** Oversized single-page scans are recovered under an explicit OCR pipeline. (#2907)
- **ocr:** OCR metadata and `image_preprocessing` come only from retained embedded-image reads. (#2918)
- **ocr:** Page byte ranges are kept under `OutputFormat::Plain` when OCR page text renders tables differently; `pages[].content` no longer carries Markdown tables there. (#2825)
- **pdf:** Compound glyph names at printable font codes (`/f_f_i`) extract their letters. (GH#2834)
- **ocr:** A large scanned page's embedded-image retry read follows `discard_suspected_ocr_noise` instead of always being dropped as noise. (#2832)
- **ocr:** Embedded-image recovery is reported only when the read survives the noise check. (#2908)
- **ocr:** A sideways paragraph of short words is read as prose. (#2670)
- **excel:** A workbook over `security_limits.max_table_cells` skips only the sheets that do not fit, with a warning per sheet, instead of failing. (#2820)
- **pdf:** An English page whose `ToUnicode` map sends its letters to another script is checked with OCR instead of being kept as native text. (#2830)
- **pdf:** Underscore-joined `/Differences` glyph names decode to all their letters (Adobe Glyph List rules). (#2689)
- **pdf:** Words are no longer split when a producer sets the text matrix back over a run before a large TJ offset (`benefi ts`). (GH#2322, GH#2690)
- **pdf:** Runs drawn without font info keep every glyph in OCR rasters. (#2709)
- **pdf:** Page numbers painted by a form XObject with a separate resource dictionary render all digits. (#2685)
- **pdf:** A block at the right of a page that sits wholly above a left block is read first. (#2680, #2803)
- **pdf:** OCR no longer splits words at TrueType ligature glyphs (`fi nancial`); Markdown, HTML and Djot output of OCR pages changes accordingly. (GH#2322)
- **pdf:** Pages of outlined prose with eight or more rows, or with a picture, are recovered. (GH#2313)
- **pdf:** Ligature glyphs missing from the ToUnicode map return their letters from the font's GSUB ligatures; several horizontal-scale and TJ seam cases no longer insert spaces inside words. (GH#2664)
- **pdf:** arXiv citations and the words before them are kept in Markdown; only the margin stamp is removed, including stamps split into parts. (#2650)
- **ocr:** A process exiting while a thread is still recognizing no longer crashes or segfaults.
- **pdf:** A space drawn inside a ligature's box no longer splits the word; a ToUnicode value of U+0000 falls back to the `/Differences` glyph name. (GH#2322)
- **ocr:** CCITT preview work for invisible-layer probes is budgeted per page, so every page of a multi-page scan can be recovered. (#2694, #2730)
- **ocr:** Automatic all-pages Tesseract OCR keeps native text when the read duplicates it. (#2768)
- **ocr:** Singleton `[/FlateDecode]` filter arrays are decoded like `/FlateDecode` in PDF stream probes and Indexed scan recovery. (#2798)
- **pdf:** Spot-colour plates keep their ink under separable blend modes, per ISO 32000-1. (#2814)
- **pdf:** A Type0 page's native text is kept after OCR ink loss only when the native layer owns, is covered by, or substantially matches the OCR read. (#2802)
- **pdf:** Separation plates handle `/BM` arrays with indirect elements, malformed soft masks and non-standard blend-mode names consistently with the page renderer. (#2735)
- **pdf:** Ink-certified native table pages are preserved when their OCR structure omits words. (Refs #2534)
- **pdf:** A page keeps its native text, with an `ocr` warning, when the OCR stage for its script fails and a later stage for another script reads none of it; affected multi-page documents are re-read page by page. (#2794, #2810)
- **ocr:** Dot-leader table pictures print each row once, including when the row also appears in the table. (#2783)
- **pdf:** A complete Khmer (or other cluster-script) text layer is kept when a later pipeline stage cannot read the script. (#2799)
- **pdf:** Words stay joined after a ligature glyph drawn as its own run (`diff erent`); `TextSpan` gains a `ligature_glyph` field. (GH#2718)
- **ocr:** Standalone dot-leader table pictures with a garbled first read are re-read as one block and the block read is adopted; each row is its own line in Markdown, HTML and Djot. (#2503, #2804)
- **djot:** Every dot-leader table row that starts with punctuation is escaped so it stays one paragraph. (#2838)
- **ocr:** The native page is kept when OCR differs only by hanging underscores or non-text-block bookkeeping. (Refs #2534)
- **bindings:** The `LayoutDetectionConfig` constructors in Python, PHP and WASM have their released eight-argument order again, with `model` last and optional; Java and Swift gain the legacy eight-argument constructor. (#2764, #2717)
- **pdf:** A lone accent letter above a formula line is no longer joined into it (`bX`). (GH#2719)
- **pdf:** A repeated page stamp whose words appear in different orders is removed as page furniture. (GH#2719)
- **ocr:** A picture keeps its first read when the table re-read finds no table. (#2732)
- **ocr:** Han (`chi_sim`) and Khmer (`khm`) text can be recovered with installed models without changing the configured languages. (Refs #2300)
- **pdf:** Graphics states recovered while visiting a Form XObject apply to later strokes. (#2752)
- **pdf:** Pages with many graphics-state names no longer cost quadratic allocations in native path extraction. (#2744)
- **pdf:** A table is printed once when two overlapping table detections hold the same words. (#2739)
- **ocr:** Sideways scans with two stacked tables and prose are recovered, with table boxes in the source PDF frame. (#2497)
- **pdf:** A painted orphan glyph beside a table is removed whatever the glyph (`%`, `-`, currency, non-Latin digits). (#2616)
- **ocr:** Leader runs no longer exempt a whole glued native token from the glued-cell check. (#2704)
- **ocr:** Grayscale preprocessing without binarization uses less memory. (#2699)
- **pdf:** Native path extraction honors ExtGState dash patterns and zero stroke opacity, preventing false HTML table headers. (#2332)
- **pdf:** Native leaf headers beneath repeated column groups are preserved in HTML and document grids. (#2332)
- **ocr:** Words hidden by a glued native token on a table page keep the OCR read. (#2691)
- **pdf:** Math lines such as `X = Y` or `3.2 ± 0.1` are no longer read as numbered headings. (#2688)
- **ocr:** Tall neutral RGB scans are recovered after preprocessing reduces their read resolution; read-frame diagnostics survive per-page OCR. (#2502)
- **pdf:** A native table overlapping a grid that does not hold its rows is no longer dropped. (#2376)
- **ocr:** Table reads with escaped cell pipes are compared correctly with native text, so the native page is kept. (Refs #2534)
- **ocr:** The native page is kept when automatic OCR reads it as a table of the same words. (Refs #2534)
- **php, elixir:** The macOS PHP extension and Elixir NIF load without Homebrew's libheif; the PHP extension links libheif, libde265 and libaom statically (HEIF output unavailable) and the NIF ships its codec libraries. (#2547)
- **pdf:** A ligature drawn as its own run joins the rest of its word in Plain and Markdown output. (#2322)
- **pdf:** An authored space after a ligature (`staﬀ only`) is kept in Plain and Markdown output. (#2322)
- **pdf:** An over-budget embedded JPEG page image is decoded at a reduced scale instead of refusing the page. (#2682)
- **ocr:** `max_threads` applies to PaddleOCR ONNX Runtime sessions. (#2649)
- **pdf:** Prose behind a full-page grayscale ICC image is recovered by OCR. (#2313)
- **pdf:** Raised exponents and footnote marks stay inside their sentence on native pages. (#2647)
- **pdf:** Reading order no longer moves list items and words out of their sentence on native pages. (GH#2658)
- **pdf:** Printed folios and rotated stamps stay separate from nearby prose, and raised table values stay with their row. (#2647, #2658)
- **pdf:** Unversioned arXiv identifiers in citations are no longer removed as page furniture. (GH#2644)
- **ocr:** Raster-proven dot-leader scan rows are recovered whatever their header, label and value text. (GH#2616)
- **ocr:** Dot-leader table rows with values such as `$1,010` or `3.2%`, or labels with digits, are matched correctly. (GH#2616)
- **ocr:** Sideways prose regions are admitted by word-box geometry, so punctuation, digits and short words no longer block the retry. (GH#2616)
- **ocr:** Explicitly rotated tables on the per-page route get in-page bounds. (#2497)
- **ocr:** An implicitly rotated table is recovered together with a heading or prose above or below it. (#2497)
- **ocr:** Tall-scan recovery covers Indexed scans down to 120 DPI, Markdown output and explicit Tesseract page modes, and warns when strips were not used. (#2502)
- **pdf:** A native page in scripts the configured OCR languages cannot read (marked or unmarked, including through a Tesseract pipeline) is kept instead of OCR'd, with an `ocr` warning naming the model to add; scans in such scripts are still read. (GH#2536, #2536)
- **pdf:** A Tesseract pipeline whose first stage reads the script OCRs the page; pages with many scripts no longer fail with an index error; warnings name the setting the languages came from. (#2738)
- **pdf:** A bullet in a larger font or drawn after its text no longer splits its list item. (#2443)
- **pdf:** Table rows are no longer repeated as prose when a marker or sign splits a cell. (#2443)
- **pdf:** Rules from another section no longer split a ruled band into columns. (#2443)
- **ocr:** A wrapped figure caption is kept as text instead of table cells (uncached Plain extraction with English Tesseract defaults). (#2616)
- **engine:** `Engine::extract`, batch and layout-page extraction run on a 16 MiB stack runtime, so FFI hosts with small thread stacks (such as the JVM) no longer crash.
- **ocr:** Coloured graphics with a dark mean reach OCR with their raw pixels. (GH#2515)
- **ocr:** Mixed-route OCR lines are matched to native text in the correct frame, so native lines are no longer duplicated. (#2313)
- **redaction:** `extract_with_external_redaction` runs on the 16 MiB stack runtime, so FFI hosts no longer crash.
- **ocr:** Certified table rows of a standalone image stay on one line in Markdown and Djot. (#2432)
- **pdf:** A native page's text is returned once when automatic OCR only re-reads its ink. (#2534)
- **pdf:** Certified native text on an automatically selected OCR page of a mixed document is kept. (#2533)
- **pdf:** A one-page native text layer is kept when the OCR read does not recover its lost glyphs. (#2533)
- **pdf:** A verified embedded prose line can be recovered with automatic Tesseract segmentation (caches off). (#2327)
- **pdf:** Missing words behind partial hidden text on verified CCITT Group 4 scans are recovered. (#2425)
- **pdf:** Verified scanned figure captions are kept as prose instead of a false table (uncached Plain extraction). (#2530)
- **pdf:** The heading and table of an upright scanned page are placed in PDF points. (#2497)
- **pdf:** Verified right-column text from tall indexed-color scans is recovered (uncached Plain extraction). (#2426)
- **ocr:** Explicit sideways PDF scans are recovered with cached Tesseract orientation data, including counterclockwise tables, sideways prose and upside-down tables; result caches are bound to orientation model revisions. (#2496)
- **ocr:** Detached two-table PDF reading order is corrected and table bounds are in PDF points. (#2497)
- **ocr:** Source-proven dot-leader scan rows are returned as one table in Auto OCR. (Refs #2503)
- **ocr:** Duplicate dot-leader rows are removed from standalone Tesseract PSM 6 output. (#2503)
- **pdf:** Painted exhibit, fee and company tables are preserved without dropping adjacent content. (#2376)
- **pdf:** Source-ruled numeric cells stay separate in fallback tables, and fully ruled wide tables with merged index cells are detected. (#2376)
- **pdf:** Certified side-by-side panel lines stay in source order in Plain output. (#2537)
- **pdf:** Rendered pages retained during OCR keep only RGB pixels, so upright scans fit the default memory budget.
- **pdf:** Aligned indexed assignments stay on separate display rows with their subscripts. (#2443)
- **pdf:** Raised chart legend markers stay with their labels. (#2443)
- **pdf:** Figure tick labels beside native tables are preserved. (#2443)
- **pdf:** Parallel form legends are kept out of synthetic heading blocks. (#2543)
- **pdf:** Separate figure labels are kept out of empty inferred table row spans. (#2332)
- **pdf:** Readable native text is kept when automatic OCR cannot see unpainted Type0 glyphs. (#2533)
- **pdf:** Mapped Khmer text is kept when automatic English OCR produces only noise. (#2536)
- **pdf:** A visibly painted title is kept when automatic OCR noise is discarded. (#2312)
- **pdf:** Only one copy of native text is returned when OCR reads the same words. (#2534)
- **ocr:** PNG and TIFF retries stay within the image budget when upscaling, and oversized PNG/TIFF rasters with unknown DPI are recovered within it. (#2530)
- **ocr:** Upscaling a JPEG with unknown DPI reports the actual budget limit. (#2531)
- **ocr:** A warning is emitted when a budget-clamped PDF render returns suspected noise. (#2532)
- **paddle:** Reading order is preserved after automatically correcting rotated PDF pages. (#2519)
- **pdf:** Source words in merged table cells and two drawn header bands are retained, with the header rowspan in HTML and the table grid. (#2332)
- **pdf:** Identity CID TrueType glyphs are painted when Unicode decoding loses characters. (#2309)
- **pdf:** Word boundaries are preserved when Type0 fonts lack Unicode mappings, with a warning when native characters are unavailable. (#2328)
- **pdf:** Independently shaded table headers and ruled cell boundaries are retained without extra columns. (#2332)
- **pdf:** Grouped leaf headers in ruled tables are preserved; extracted stroked paths record their dash pattern. (#2332)
- **ocr:** Dark-mean images are preprocessed only with dense glyph evidence, keeping words beside large graphics. (#2515)
- **pdf:** Confirmed readable native lines that automatic OCR misses are retained. (#2439)
- **pdf:** Caller font bindings are restored after a Form XObject that shadows the font name. (#2516)
- **pdf:** Signed decimal powers stay with their native bases. (#2511)
- **pdf:** Stepped-baseline prose panels keep source order and separate lines. (#2323)
- **markdown:** Rendered headings and scripts survive canonical Unicode normalization. (#2512)
- **pdf:** Mixed unembedded text runs render on hosts without fonts, using bundled DejaVu Sans Bold for bold text and orienting CJK fallback glyphs correctly. (#2510)
- **pdf:** Empty OCR reads after the raster budget reduces page DPI are reported with requested and actual DPI. (#2504)
- **pdf:** Touching glyphs whose coordinates round to a tiny overlap are no longer split into words.
- **pdf:** Whole-document OCR recovery admits stored image inputs before making copies, keeps the preferred OCR stage options, and honors cancellation and the smaller image byte cap. (#2339)
- **ocr:** Oversized JPEG scans decode at a reduced IDCT scale (1/2, 1/4, 1/8) that fits the content size limit; unsupported JPEG kinds keep a size-limit error naming the reason. (#2339)
- **pdf:** Text on tall scans is recovered when an OCR strip contains only blank space. (#2501)
- **pdf:** OCR rows are recovered from tall one-bit grayscale, neutral RGB and grayscale JPEG scans. (#2502)
- **pdf:** Upper rows stay first when stacked ruled grids merge. (#2494)
- **redaction:** Terms split by a superscript in HTML headings or by font changes in PDF text are redacted. (#2363)
- **pdf:** OCR and layout-only page rasters are fitted to the raster budget before allocation. (#2491)
- **ocr:** Warnings from failed PDF rasterization no longer leak into later extraction results.
- **pdf:** The space after a raised footnote number at the start of its definition is preserved. (#2443)
- **ocr:** Complete tables on sideways PDF scans, including two tables per page, are recovered with a cached orientation model. (#2314, #2497)
- **pdf:** Raised numeric suffixes stay with their bases in Markdown when glyph edges overlap. (#2489)
- **ocr:** Cover and map labels are kept in the page text (Tesseract and PaddleOCR). (#2431)
- **docker:** Core and full images no longer store the binary twice.
- **pdf:** Long Form text is preserved when the Form invocation is marked as placed PDF content. (#2310)
- **pdf:** Text missing from partial invisible scan layers is recovered in Plain Auto extraction with built-in Tesseract. (#2425, #2506)
- **pdf:** Aligned financial amounts stay with their labels, and financial body rows stay out of Markdown headers. (#2315)
- **pdf:** Characters mapped by multiline ToUnicode ranges are preserved. (#2476)
- **pdf:** Row-painted table values stay with their labels across wide gutters in plain text. (#2343)
- **tokenizers:** Callback errors are preserved when registering a tokenizer backend. (#2374)
- **ocr:** Letters on images of repeated aligned text are preserved. (#2472)
- **ocr:** Oversized PNG and TIFF inputs are downscaled within the workspace budget. (#2618, #2619)
- **ocr:** Tall scans with default PNG predictor parameters are recovered. (#2620)
- **pdf:** Layout rasters render within the configured memory budget, keeping detections in PDF points. (#2332)
- **pdf:** Painted table-cell overhangs and figure ticks beside tables are matched by exact source geometry. (#2616)
- **ocr:** A merged table header is separated from its first record in standalone OCR. (#2432)
- **pdf:** Parallel bold legend rows stay separate regardless of punctuation, case or digits. (#2615)
- **pdf:** Wrapped text in painted record rows stays with adjacent cells. (#2613)
- **pdf:** Multirow painted double-rule grids are recovered. (#2614)
- **ocr:** A certified duplicate glyph is removed from a recovered photo title. (#2312)
- **pdf:** Hidden CCITT prose split across two content streams is recovered. (#2425)
- **ocr:** Certified tall grayscale Flate strips are recovered down to 120 DPI. (#2502)
- **ocr:** Verified embedded PDF prose is recovered with caching enabled. (#2327)
- **pdf:** A missing embedded prose line is recovered on any page of a multi-page PDF, and an unrecovered picture's OCR text follows its own page. (#2327)
- **pdf:** Full-page grayscale raster prose beside visible native stubs, and outlined prose beside sparse native text, are recovered. (#2313)
- **ocr:** Recovered photo titles in PNG extraction are placed in source order and recovered in Markdown and Plain output, including cache hits. (#2611, #2312)
- **ocr:** Rows stay together in standalone sparse OCR page text. (#2432)
- **pdf:** A missing prose line in an embedded image is recovered with explicit PSM 6. (#2327)
- **ocr:** Complete numeric rows in scanned PDF tables are recovered. (#2432)
- **pdf:** Ruled table rows stay on the correct side of a section divider. (#2376)
- **ocr:** Automatic PaddleOCR is skipped on uniform PDF page rasters. (#2430)
- **pdf:** Complete native table headers are exposed as column labels. (#2332)
- **dart:** The generated SDK compiles.
- **pdf:** Low-confidence OCR on rotated scanned pages is retried with a cached orientation model. (#2389)
- **pdf:** Latin text renders on hosts without a matching font using bundled DejaVu Sans. (#2347)
- **structured:** The caller's raster budget applies to PDF pages. (#2352)
- **pdf:** An undecodable painted image is reported with its page when OCR sees a blank page. (#2427)
- **pdf:** Scanned images with a singleton DeviceGray color-space array, and CCITT Group 4 images with array-wrapped filters, render. (#2427)
- **docx:** Hyperlinks split across styled runs return their complete label.
- **redaction:** Source IDs in HTML heading metadata are redacted. (#2363)
- **redaction:** Annotation authors and decoded QR payloads are redacted.
- **redaction:** Literal tag names in annotations and raw source blocks are redacted while generated Markdown formatting is kept.
- **pdf:** Word and line breaks are preserved when layout reorders upright PDF text. (#2373)
- **redaction:** Repeated terms split by Djot inline styling are redacted; unverifiable output is rejected.
- **windows:** PHP, CLI, C FFI and Elixir releases bundle their Microsoft runtime dependencies. (#2370)
- **redaction:** HTML is rebuilt from redacted plain text so terms split by inline styling are covered; unverifiable HTML is rejected. (#2361)
- **pdf:** Prime marks stay beside their operands. (#2443)
- **pdf:** Same-baseline small caps are kept out of script markup. (#2443)
- **redaction:** Redaction reports when a post-processor added, removed or renumbered pages. (#2447)
- **redaction:** Markdown projection edges are validated and emptied inline wrappers are removed on Drop. (#2446)
- **pdf:** Native superscript suffixes stay with their base text across paragraph grouping. (#2275)
- **redaction:** Repeated inline-styled terms are redacted in Markdown and DOCX/PDF output. (#2361)
- **pdf, pptx:** With `pages.insert_page_markers`, every PDF page and PPTX slide gets its own marker, including empty pages and slides that fail to parse. (GH#2422)
- **ocr:** The orientation detector, PaddleOCR manifest and table models use one pinned model revision, so a synced cache works offline; caches holding older table models download them once more. (GH#2417)
- **pdf:** Configured spans follow the ordinary page-bounds policy; raw character extraction keeps off-page characters. (#2379)
- **pdf:** Body text placed inside Form XObjects is kept in spans and characters. (#2310, #2380)
- **pdf:** Escaped PlacedPDF form tags are recognized, in form and page-level decisions, and cached output no longer depends on earlier page reads. (#2378)
- **pdf:** Nested Form text at the recursion limit no longer depends on earlier page reads. (#2377)
- **pdf:** Generated image placeholders are omitted when image extraction is disabled. (#2386)
- **pdf:** Cached Form spans stay tied to the destination page's clipping context. (#2382)
- **docx:** Ordered and bullet item kinds are preserved at each level of a shared numbering definition.
- **python:** Enum stringification is unchanged when targeting Python 3.11.
- **formula:** Formula recognition models honor `XBERG_CACHE_DIR`. (#2409)
- **markdown:** Decimal list starts, gaps and nested list boundaries from the source are preserved. (#2387)
- **redaction:** Formatted edits across paragraphs are preserved while redacting current text. (#2361)
- **tesseract:** Building the Tesseract crate (native and WASM) no longer emits routine progress as Cargo warnings.
- **redaction:** Raw and decoded findings are checked before returning edited formatted text; incomplete coverage is rejected. (#2358, #2363)
- **redaction:** Source tag names stay redactable in Markdown, and legitimate post-processor edits are preserved, falling back to redacted plain text with a warning when generated Markdown cannot be verified. (#2358)
- **redaction:** Generated Markdown formatting (superscript, underline) is preserved while its content is redacted. (#2358)
- **markdown:** Superscript and underline annotations render as `<sup>` and `<u>`. (#2358)
- **pdf:** Content-stream comments can no longer become operators or marked-content tags. (#2399)
- **keywords:** YAKE results keep source token order and merge possessive variants. (#2388)
- **markdown:** Frontmatter stays in metadata and out of the body, elements and chunks, with typed YAML and TOML values. (#2392)
- **llm:** Provider schema names are sanitized without changing caller prompts or JSON Schema references. (#2385)
- **python:** Extraction errors keep their typed exception classes, including on progress-enabled calls. (#2383)
- **layout:** PP-DocLayoutV3 preprocessing and output validation match the reference model. (#2284)
- **ocr:** The standalone Sceptre ORT feature compiles. (#2364)
- **pdf:** Admitted table rows are kept when a section would be too small to retain. (#2332)
- **python:** Windows wheels bundle the required Microsoft C++ runtime. (GH#2368)
- **ocr:** Word, table, formula and OCR boxes stay aligned after backend auto-rotation; new metadata key `ocr_backend_rotation_undone: true` marks pages whose geometry is already upright. (#2356)
- **bindings:** Java, C# and PHP exceptions expose shared family interfaces; Python and Ruby `IoError` is catchable as both `LoadError` and `XbergError`; Kotlin JNI declares its resource dependencies; Swift links OpenDirectory on macOS. (GH#2366)
- **ocr:** Cancellation is honored after sparse OCR retries complete. (#2345)
- **ocr:** Scaled, rotated PDF OCR geometry is mapped through its processed image frame. (#2332)
- **pdf:** Native table header roles survive grid conversion and HTML rendering. (#2332)
- **pdf:** Prose-flanked multiplication dots stay in their sentence. (#2275)
- **pdf:** Detached pages are retried from embedded JPEG/JP2 bytes after raster OCR fails. (#2339)
- **pdf:** A photo page keeps its readable text layer, followed by the OCR text, when OCR reads only noise. (GH#2311)
- **pdf:** Superscripts and formatting stay on their characters after ligature expansion, space absorption and Unicode normalization. (#2275)
- **tables:** OCR and native TATR table headers, spans and cell geometry are retained in image and PDF output. (#2332)
- **pdf:** Each text run keeps its own baseline when cached form objects reuse span IDs.
- **pdf:** Adjacent values such as `5.55` and `16` no longer fuse during leftward reading-order jumps.
- **tables:** Declared headers are preserved across PDF table fragments. (#2332)
- **pdf:** Recognized formulas missing from OCR body elements are rendered, or kept in metadata with a warning. (#2331)
- **rendering:** HTML honors table header metadata and keeps headerless data rows. (#2332)
- **vtt:** Overflowing timestamps are rejected and character references in speaker annotations are decoded. (#2330, #2329)
- **excel:** XLSX text limits apply before cell materialization, including repeated shared strings, and workbook limits apply to file inputs. (#2321)
- **excel:** Missing-worksheet warnings are kept alongside readable sheet content.
- **djot:** Nested table captions stay inside footnotes without duplication.
- **vtt:** WebVTT header metadata is skipped while the first timed cue is kept. (#2320)
- **packaging:** Docker images and native release archives include the canonical licensing notices.
- **mobile:** Default Dart and Swift builds for iOS devices and simulators work again.
- **doc:** Legacy Word superscript and subscript formatting (inherited, direct, piece-level, in tables, footnotes and comments) is preserved. (#2275)
- **pdf:** Superscript and subscript annotations are preserved in detected tables, including rotated text. (#2275)
- **pptx:** Slide headings and table grids are preserved in plain document structures. (#2302)
- **pdf:** Word spaces are recovered when subset fonts omit a space-glyph width. (#2303)
- **pdf:** Repeated running headers are classified and header/footer filters apply in every renderer. (#2304)
- **pdf:** Up to six inferred heading font tiers are retained. (#2305)
- **ocr:** Keyed Tesseract sessions reuse secondary dictionaries. (#2306)
- **office:** Native text is recovered from embedded EMF and WMF pictures. (#2297)
- **ocr:** Repeated Tesseract orientation and script detection no longer crashes. (#2300)
- **pptx:** Numeric chart values use 15 significant digits. (#2298)
- **docx:** Numbered list items carry the label Word displays (`Q4.`, `(b)`, `3.2`) in `list_marker` and Markdown. (#2293)
- **csv:** Table-cell limits apply to padded dimensions. (#2296)
- **pdf:** Prose superscripts and subscripts are preserved with table detection enabled. (#2275)
- **docx:** Equations in table cells are preserved as math. (#2256)
- **html:** YAML metadata blocks survive Markdown normalization. (#2295)
- **llm:** Configured provider options are forwarded to hosted embedding and reranking requests.
- **pdf:** Two-up pages are read one half at a time. (#2227)
- **pdf:** Native regions are kept unless VLM answers retain their content; table-model load failures are reported. (#2259, #2269)
- **djot:** Smart punctuation, table captions, line breaks and image alt text are preserved. (#2254)
- **djot:** Caption footnote references are dropped when an empty table is omitted. (#2248)
- **docx, odt:** Equation placement, limits, function names and surrounding text are preserved. (#2258)
- **docx:** Blank paragraphs and list items beside display equations are omitted. (#2262)
- **email:** HTML head metadata and scripts stay out of message text, and malformed base64 parts are recovered. (#2252, #2253)
- **plugin:** All seven Pi skills advertised by the root package are available. (#2257, #2246)
- **ocr:** Sceptre OCR and document orientation can initialize in either order.
- **djot:** Blocks in footnote definitions stay separated. (#2270)
- **extraction:** An `image_tables` or `pdf_tables` warning is emitted when OCR table recognition cannot load its model. (#2244)
- **jupyter:** Terminal-style output overwrites handle wide characters and combining marks, and 8-bit CSI sequences are removed. (#2245, #2288)
- **djot:** Line breaks in footnote definitions and image alt text are kept. (#2247)
- **html:** Superscript and subscript markers (`10^9^`, `H~2~O`) are kept in Markdown when HTML options are unset. (#2275)
- **structured:** Rust `pages_for_call_with_security_limits` and `ParsedDocument::from_bytes_with_security_limits` accept caller image rasterization limits. (#2283)
- **pdf, docx:** Superscripts and subscripts are preserved in native PDF prose Markdown and in DOCX table cells and note definitions. (#2275)
- **images:** Cell-only OCR tables are preserved without duplicating neighboring tables. (#2226)
- **doc:** Floating and inline PNG and JPEG pictures in Word 97-2003 documents are extracted and OCR'd in source order. (#2273, #2210)
- **html:** Non-UTF-8 pages are decoded with the encoding declared by their byte order mark or `<meta>`. (#2220)
- **markdown:** Link labels and image alt text stay in place in plain output. (#2233, #2235)
- **mathml:** LaTeX output escapes `^` and `~`, drops invisible operators, converts `mmultiscripts`, and writes big-operator limits as `_{...}^{...}`.
- **pdf:** A missing table structure model (TATR or SLANeXT) no longer drops the document's layout structure; a `pdf_tables` warning names it.
- **ocr:** `ocr.backend = "vlm"` works on mixed PDFs with layout detection on.
- **pdf:** VLM regions are cropped from the correct pixel box.
- **pdf:** A VLM region on a page with no text layer gets its own page break.
- **pdf:** Formulas are recognised on scanned pages that Tesseract OCRs page by page.
- **layout:** Markdown layout detection runs on the page's CropBox.
- **pdf:** Formula and VLM region recognition keep working when the auto layout gate skips a page.
- **toml:** Dates and times print as TOML text instead of under a `$__toml_private_datetime` key.
- **images:** Legacy OCR Markdown tables render once when the backend also returns structured tables.
- **latex:** `\ref` and `\cite` relationships attach to the paragraph that holds them.
- **latex:** Accent commands, letter commands and control spaces print as their characters (`Schrödinger`, `ß`).
- **archive:** A ZIP archive with an encrypted member extracts its other members and names the skipped one in a warning.
- **markup:** Markdown, Djot, MDX, Org, reStructuredText, Typst, RTF, DocTags and Jupyter documents starting with a UTF-8 BOM are read correctly.
- **jupyter:** ANSI escape codes are dropped from `execute_result` and `display_data` plain text.
- **excel:** Float cells are rounded to Excel's 15 significant digits.
- **structured:** JSON, JSON Lines, YAML and GeoJSON documents starting with a UTF-8 BOM are parsed.
- **html:** Whitespace-only formatted links keep the word separator.
- **mime:** Standard LaTeX, shell script and Apple iWork MIME aliases are accepted. (#2205, #2208)
- **mime:** `application/octet-stream` with parameters or different casing still triggers format detection. (#2206, #2207)
- **downloads:** Percent-encoded proxy credentials are decoded correctly for model and tessdata downloads.
- **asciidoc:** Cross references, passthroughs, escapes and hard line breaks read as Asciidoctor renders them.
- **doc:** Legacy Word tables keep their cell and row structure.
- **vtt:** Numeric character references, `&quot;` and `&apos;` are decoded, and ruby text is left out of the line.
- **rst:** Internal underscores in Unicode words stay intact.
- **rendering:** Markdown output ends raw HTML and JSX blocks before the next block.
- **djot:** Paragraphs of a list item are joined with a space.
- **docbook:** An admonition's body is its text.
- **build:** The `xml` feature compiles without `svg` or `pdf`.
- **fictionbook:** Note references no longer split their paragraph, and a note's repeated title stays out of its definition.
- **jats:** Inline markup stays inside its word, and table rows outside a row group are read.
- **rst:** Named hyperlink references and `replace::` substitutions read as docutils renders them.
- **typst:** Comments are left out and escapes read as their characters.
- **jupyter:** Stream and error outputs drop ANSI escape codes and apply carriage-return overwrites.
- **rst:** Line blocks keep their line breaks, and `Text::` reads `Text:`.
- **latex:** Wrapped source lines form one paragraph, and `~` reads as a no-break space.
- **orgmode:** Comment lines and `#+BEGIN_COMMENT` blocks are left out.
- **swift:** Package release builds no longer pass conflicting dynamic-lookup linker flags.
- **rendering:** Plain output includes footnotes for LaTeX, Markdown, reST, Org, Typst, Djot, DocBook, FictionBook, EPUB and PPT; styled HTML renders footnote definitions, including for DOCX and ODT.
- **html:** Inline MathML keeps its paragraph placement, bold table text keeps literal asterisks, and links in preformatted content keep their destinations.
- **odt:** `text:s` spaces and text after nested spans, spaces or tabs are kept.
- **rtf:** `\~` and `\_` read as non-breaking space and hyphen, and escaped braces and backslashes stay in their table cell.
- **doc:** Fields spanning paragraphs keep their displayed text without leaking instructions. (#2184)
- **ppt:** Speaker notes are referenced from their own slides in Markdown. (#2186)
- **ios:** Native libraries link with bundled ONNX Runtime's CoreML backend.
- **html:** Whitespace-only formatted paragraphs and headings no longer panic. (#2182)
- **markdown:** A list item's text comes before the code blocks, tables, headings and formulas inside it.
- **markdown:** Paragraphs inside a list item keep their breaks and annotation offsets. (#2181)
- **code:** Graphviz `.dot` files and Graphviz/PlantUML MIME aliases extract as source code. (#2180)
- **ocr:** Tesseract reads display-rotated (`/Rotate`) PDF pages upright regardless of `auto_rotate`. (#2172)
- **pdf:** With layout detection, item numbers are no longer deleted because their digits occur in other table cells. (#2171)
- **pdf:** `extraction_confidence.text_coverage` counts known empty pages whether or not page output is requested. (#2170)
- **pdf:** Ruled table records whose cells wrap to different line counts are no longer split into one row per line. (#2169)
- **pdf:** Item schedules with rows about two line heights apart stay one table. (#2168)
- **pdf:** `metadata.pages.boundaries` index the final Markdown, HTML and Djot content; unverifiable ranges are omitted with a `page_boundaries` warning. (#2166)
- **pdf:** Repeated prices in rotated tables are no longer dropped as duplicates. (#2164)
- **pdf:** Splitting multiline table rows keeps merged columns aligned. (#2165)
- **pdf:** Native PDF page tables reflect the final table selection, order, IDs and columns. (#2167)
- **markdown:** Text in code spans, code blocks and math can no longer become raw HTML, and an empty code span no longer panics.
- **api:** `/health`, `/info` and `/version` no longer wait behind `XBERG_MAX_CONCURRENT_REQUESTS`. (#2161)
- **pdf:** Disabling extraction caching also disables the built-in Tesseract result cache.
- **ocr:** Images without resolution metadata are upscaled according to text size instead of a fixed 4.2x; cached results are invalidated. (#2127)
- **reranker:** The default `balanced` reranker works on macOS again (runs on CPU under `auto` acceleration). (#2159)
- **ner:** The default GLiNER model no longer reports identifiers without an address cue as `email`. (#2133)
- **ocr:** Multi-language Tesseract runs no longer drop lines in languages other than the first. (#2158)
- **rendering:** A footnote reference stays on the block that cites it. (#2156)
- **docx, odt:** Footnote and endnote references are written once and numbered like their definitions in every output format.
- **docx:** Prompts of empty content controls (`w:showingPlcHdr`) are no longer extracted.
- **pdf:** Explicit header and footer inclusion preserves geometric page numbers. (#2150)
- **pdf:** Separate two-column bordered tables beside wider tables are preserved.
- **ocr:** Failed PDF OCR pages report the type chain of the underlying error. (#2149)
- **ocr:** Tesseract C API declarations match native return types, fixing the WASM link failure and a crash in `process_pages`. (#2145)
- **ocr:** Table reconstruction keeps closely spaced columns. (#2140)
- **images:** TIFF `XResolution`/`YResolution` is used as the source DPI. (#2143)
- **ocr:** Ordered text and explicit HTML raw blocks from custom OCR backends are preserved; unsupported nested payloads fail explicitly.
- **ocr:** The standalone image OCR pipeline keeps the tables it returns. (#2144)
- **ocr:** PaddleOCR, layout detection and GLiNER share one ONNX Runtime environment. (#2148)
- **csharp:** macOS native-package builds avoid duplicate loader paths. (#2147)
- **images:** Images without EXIF metadata no longer emit a metadata warning. (#2141)
- **docx:** Text moved with Track Changes appears once, at its new location. (#2151)
- **llm:** Failed structured output keeps model, token and finish-reason metadata in `llm_usage`. (#2139)
- **pptx:** Speaker notes are matched to slides through relationships. (#2138)
- **csv:** `Table::markdown` escapes `|` and line breaks in CSV and TSV cells.
- **docx:** Rows using `w:gridBefore`/`w:gridAfter` keep cells under the right columns. (#2153)
- **swift:** iOS simulator release builds omit macOS extension-linker flags.
- **docx:** Lists in non-Latin numbering formats stay numbered. (#2154)
- **pptx:** Tables, charts and SmartArt keep their place in reading order. (#2155)
- **llm:** Strict structured extraction validates output against the original JSON schema. (#2136)
- **ocr:** Tesseract honors the requested OCR engine mode; unsupported modes report an error. (#2135)
- **pdf:** Consecutive-paragraph cleanup keeps repeated body text at distinct or unknown positions.
- **docx:** `w:cr` breaks the line and `w:ptab` separates words. (#2152)
- **ocr:** A confident OCR read replaces an invisible text layer that shares almost no words with the page picture. (#2425)
- **markdown:** Display math starting with `<` no longer opens an HTML block. (GH#2793)
- **ocr:** OCR lines holding a numeral are no longer filtered out, and page ranges follow `content` through Unicode normalization. (GH#2851, GH#2923)
- **core:** Entity offsets follow `content` through Unicode normalization. (GH#2924)
- **pdf:** Words placed one by one no longer run together. (GH#2675, GH#2875)
- **pdf:** Forced whole-document OCR with a Tesseract preprocessing block renders at the requested DPI above 150. (Refs #2711)
- **pdf:** Source-backed words and captions are preserved when mixed OCR accepts a Plain render. (Refs #3046, #3145)
- **djot:** Headings and titles such as `1. Introduction` are no longer escaped. (GH#2975)
- **markdown:** Math keeps its TeX when read by Markdown readers that apply escapes, such as GitHub. (GH#2897)
- **pdf:** Ordinary transparency groups and soft masks no longer count toward the pixel-work limit, restoring rendering of dense pages. (GH#2953)
- **pdf:** Corroborated native Type0 text is retained when a render loses glyphs. (Refs #2817)
- **ocr:** Real words beside stray glyphs are kept on pages flagged as recognition noise. (#2942, #2943)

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

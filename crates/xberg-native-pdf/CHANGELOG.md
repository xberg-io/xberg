# Changelog

All notable changes to this project are documented here.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

`xberg-native-pdf` is a fork of [`yfedoseev/pdf_oxide`](https://github.com/yfedoseev/pdf_oxide)
(PDFOxide), licensed MIT. Upstream's pre-1.0.0 history — the overwhelming
majority of this crate's code — is not reproduced here; it lives in this repository's git history
and in the upstream project itself.

## [Unreleased]

### Security

- **(pdf): Self-referencing objects are read with bounded depth, and page labels are bounded.** Alphabetic labels repeat one letter (`Z`, `AA`, `BB`).

### Added

- **(pdf): `RenderedImage` carries `diagnostics`, the warnings and errors raised while the page was drawn.**
  An attempt that was refused and redone at a lower resolution adds none.
- **(pdf): The `diagnostics` module returns warnings and errors as typed values.** `diagnostics::collect` returns those of any call on its thread; each `RenderDiagnostic` has a `kind` (`GlyphLoss`, `ImageSkipped`, `Other`), an optional `operation` and the message. A collection keeps 1,000 entries and counts the rest, but still keeps the first `GlyphLoss` and the first `ImageSkipped`. The `tracing` events are still emitted.
- **(pdf):** `ResourceLimits` bounds the work one document causes (decoded size and ratio, operators, Form XObject depth, image bytes, canvas edge and pixels). Set it with `PdfDocument::from_bytes_with_limits`; `PdfDocument::decode_stream` and `Object::decode_stream_data_with_limits` apply it.
- **(pdf):** `ResourceLimits::interrupt` and `with_interrupt`, and `Error::Cancelled`: a caller can stop extraction and rendering.
- **(pdf):** `content::parser::parse_content_stream_with_limit` and `parse_content_stream_paths_only_with_limit`.
- **(pdf):** `rendering::FontSource` and `RenderOptions::font_source`. `FontSource::BundledOnly` renders without reading the installed fonts.
- **(pdf):** `BorderEffect`, `quad_points` and `SoftMaskedImage` at the crate root.
- **(pdf): `PdfDocument::extract_spans_shared` and `PdfDocument::get_page_content_shared` return a page's spans and decoded content stream as shared `Arc`s.**
  They hand out the cached allocation; `extract_spans` and `get_page_content_data` still return copies.

- **(pdf): White text over unpainted page area can be kept, and its drop is counted.**
  `PdfDocument::set_keep_white_text(true)` keeps white text that sits on no painted content in spans and characters;
  `PdfDocument::dropped_white_text_spans()` returns `(page index, span count)` for each page that dropped some.
- **(pdf): `Color::is_white()` tells whether every channel of a colour reaches the white-paint threshold.**
  The text reader and the painted-region check use the same threshold.
- **(pdf): `FormExtractor::field_is_hidden` reports whether a form field's widget is suppressed by `/F` (`Hidden` or `NoView`, not `Invisible`) or belongs to a default-off optional-content layer, resolving indirect `/F` entries and treating a `/Kids` field as hidden only when all its kids are hidden.**
- **(pdf): `optional_content::ExcludedLayers` and `compute_default_off_layers` keep optional-content group identity, and `check_ocg_excluded_in`, `resolve_and_check_ocg_excluded_in` and `annotation_is_excluded_in` accept it.**
- **(pdf): `PdfDocument::extract_page_spans_filtered_with_layers` (doc-hidden) extracts ordered page spans with optional-content layers excluded and optional CMSY witnesses.**
  The structured extraction path uses it to omit default-off optional-content layers in Markdown, Djot, and HTML output.

### Removed

- **(pdf):** public access to the internal tally through `diagnostics::recovery_tally` and `extractors::recovery_tally`.
- **(pdf):** the `search`, `api`, `fdf`, `redaction` and `parser_config` modules, with `ParserOptions` and the redaction and sanitisation types and functions (`redact_content_stream`, `RedactionOptions`, `RedactionRegion`, `RedactionReport`, `RegionSet`, `FontInfoMetrics`, `OcgPolicy`).
- **(pdf):** `FormExtractor::export_fdf` and `export_xfdf`, `PdfDocument::prepare_search`, `clear_search_index`, `extract_hierarchical_content` and `open_with_config`, and the hierarchical and synthetic-structure extractors.
- **(pdf):** `converters::whitespace::cleanup_markdown`, `content::parser::set_max_ops_per_stream`, `load_unicode_fallback_bytes` and `load_cjk_fallback_bytes`.
- **(pdf):** the crypto provider setter, the security policy registry and CBOM, the certificate and write encryption handlers and `encryption::generate_file_id`.
- **(pdf):** the doc-hidden `raw_page_spans`, `extract_tables_with_source_ownership`, `render_rgb8_page_with_dpi_budget` and `PageRenderer::icc_transform_cache_cmyk_retarget_build_count` are no longer public.
- **(pdf):** the deprecated `PdfDocument::page_count_u32` (use `page_count`), `open_from_bytes` (`from_bytes`), `edit_header` and `edit_footer` (`erase_header`, `erase_footer`), `decompress_ccitt_group4` (`decompress_ccitt` with `CcittParams { k: -1, .. }`), `content::parse_content_stream_text_only` (`parse_and_execute_text_only`) and `ConversionOptions::expand_ligatures` (it had no effect).
- **(pdf):** the `XBERG_PDF_OXIDE_MAX_DECOMPRESS_MB` and `PDF_OXIDE_MAX_DECOMPRESS_MB` environment variables. Use `XBERG_NATIVE_PDF_MAX_DECOMPRESS_MB`.
- **(pdf):** the `jiff` and `uuid` dependencies.
- **(pdf): `PdfDocument::apply_intelligent_text_processing` and `converters::TextPostProcessor` are removed.**
  Extraction never called them. The typographic-space normalisation that span post-processing uses stays internal.

### Changed

- **(pdf, breaking):** `PdfImage::with_spatial` takes `PdfImagePlacement` for its last argument.
  Move the previous `bbox`, `rotation`, and `matrix` arguments into its `bbox`, `rotation_degrees`, and `matrix` fields.
- **(pdf):** The `annotations`, `outline` and `structured` modules are private. Import their public types
  from the crate root.
- **(pdf):** semantic versioning covers only the crate-root re-exports and the modules `content`, `diagnostics`, `document`, `elements`, `error`, `extractors`, `fonts`, `geometry`, `layout`, `limits`, `object`, `optional_content`, `pipeline`, `rendering`, `structure`, `text` and `xfa`. Other public modules are hidden from the documentation, and `annotation_types` and `config` are private (their items are re-exported at the root).
- **(pdf):** `Error` is non-exhaustive and has `InvalidPageTree`, `LimitExceeded { limit, value, max }`, `NotPresent` and `Cancelled` variants. Filter decoder size and ratio limits are reported as `LimitExceeded` instead of `Decode`, and a missing AcroForm or XFA entry as `NotPresent` instead of `InvalidPdf`. The size limits on unfiltered and Form content streams are still reported as `Decode`.
- **(pdf):** `TextSpan` has the new public fields `inferred_space_offsets`, `sheared` and `style`, `Table` has `closed_box`, `FontInfo` has `has_explicit_base_encoding`, and `ArtifactType` has a new variant, `UnpaintedLayout`. Update struct literals and exhaustive matches.
- **(pdf):** `PdfDocument::source_bytes` is a method instead of a public field.
- **(pdf):** `RenderOptions` has a new public field, so a struct literal needs `..Default::default()`.
- **(pdf):** `RenderedImage` has the new public field `diagnostics`, so a struct literal must set it.
- **(pdf):** a page with more than 4,096 text blocks is not ordered by the block-topology reader; the other reading-order paths handle it.
- **(pdf):** turned-run detection, span merging, text-block ordering and XY-cut do much less work on pages with many spans.
- **(pdf):** `decoders::decode_stream_with_options` takes `Option<&ResourceLimits>`.
- **(pdf):** text, path, painted-region, picture-text, invisible-text, image, ink and render reads follow Form XObjects at most `ResourceLimits::max_form_depth` (16) deep. `get_page_inks_deep` skips deeper forms instead of returning `RecursionLimitExceeded`.
- **(pdf):** every render has a canvas limit, by default 16,384 px per side and 200,000,000 pixels, and reports `Error::LimitExceeded` past it.
- **(pdf):** JPEG 2000 images declaring more than 32 components, palette columns or component mappings are not decoded.
- **(pdf):** the content-stream recovery scans (text-object prescan, inline images, arrays, `Do` operand lookup) do bounded work.
- **(pdf):** link destinations and other page-reference lookups walk the page tree once per document instead of once per lookup, so annotation-heavy documents no longer cost links times pages.
- **(pdf):** plot-heavy content streams and large cross-reference tables parse with less work; number values are unchanged.
- **(pdf):** a page holding one huge glyph no longer makes superscript attachment compare every run with every other.
- **(pdf):** decoded Form XObject images are cached up to 64 MiB, and text assembly uses bounded memory for a table cell with corrupt geometry.
- **(pdf):** the Adobe CJK character-collection tables ship as packed binary tables, which makes the crate smaller to build.
- **(pdf): System-font discovery uses the published `fontdb` 0.24.0 crate, with its `memmap` feature, instead of the vendored copy in `src/vendor/fontdb`.**
  `fontdb`, `slotmap` and `memmap2` rejoin the dependency graph. Font files are memory-mapped during the system-font scan, so truncating an installed font during the scan can end the process with `SIGBUS`. `fontdb` parses with its own copy of `ttf-parser` and logs through `log` under the `fontdb` target. A face without a PostScript name is no longer loaded, and a face without an `OS/2` table counts as Regular 400.

- **(pdf): JPEG full-frame decoding, image extraction and image-budget headers use `zune-jpeg`; lossless JPEG and reduced-IDCT scaling stay on `jpeg-decoder`, keeping CMYK/YCCK and ICC handling unchanged (#4760).**

- **(pdf): Native font metrics retain their 16-bit glyph-count API with the updated font parser.**
  `TrueTypeFont::num_glyphs()` caps larger upstream counts at 65,535; width-table work stays bounded to that range.
  Font ascenders and descenders use normalized above/below-baseline signs.

### Fixed

- **(pdf):** a cancelled read returns `Error::Cancelled` from image, ink-name, page classification, text and separation calls, `classify_document` and `extract_all_text` included, instead of a partial or empty result.
- **(pdf):** every CCITT decode path applies the output limit, and damaged fax rows are bounded.
- **(pdf):** XFA parsing limits nesting depth, field count, binding bytes, decoded size and the total size of dataset values copied into fields.
- **(pdf):** self-closing XFA template elements no longer stay open, so field binding paths are correct.
- **(pdf):** `XfaParser` starts every parse with empty state.
- **(pdf):** `Tr`, `J` and `j` operands are read the same way by both content-stream parsers.
- **(pdf):** cross-reference merging and reconstruction, Type 4 function parsing and mesh shading rasterisation are bounded, with a warning when a shading reaches its pixel budget, and a stitching function with a reversed `/Domain` no longer panics.
- **(pdf): The XY-cut reads the right column of right-to-left text first.** The letters of the columns being cut decide, and the page's letters only for columns without any. New `text::page_reads_right_to_left` and `text::region_reads_right_to_left`.
- **(pdf): Quarter-turned text in tables is placed where it is drawn.** Table word extraction keeps turned runs whole with their rotation.
- **(pdf): A caption just under a ruled table no longer joins its last row.**
- **(pdf): Ruled table cells keep lone digits, `-` nil markers and digit-only rows.** Form line numbering is read from span geometry and a rising sequence, not from the cell text.
- **(pdf): Direct annotation dictionaries in `/Annots` are read.**
- **(pdf): Metadata streams are not decrypted when `/EncryptMetadata` is false (`/V` 4 and 5).**
- **(pdf): A missing `/Length` for encryption version 2 means 40 bits, then 128 bits is tried.** A real `/Length` such as `128.0` is read.
- **(pdf): All-digit glyph names resolve to the one-byte character code they spell.** Only a whole `/Differences` name, in a non-Type3 font, at a code its base encoding leaves without a character.
- **(pdf): A `/Differences` name that resolves to a character outranks the Symbol and ZapfDingbats tables.** The tables still apply to codes the array does not name and to names with no character, such as `/97` over a code the base encoding covers.
- **pdf:** in an encrypted PDF, streams are decrypted when their object is loaded, so Indexed palettes, ICC profiles, embedded CID CMaps, function and mesh shading streams and soft-mask transfer functions are no longer read encrypted (blank, gray or black images and fills, wrong glyph widths), and an output-intent profile looked up before `authenticate()` is read again afterwards, also when the lookup was still running; the document metadata stream that `/EncryptMetadata false` leaves in the clear is not decrypted.
- **pdf:** breaking for callers of `xberg-native-pdf` that decrypted by hand: after a successful `authenticate()`, `load_object` and `resolve_object` return stream data already decrypted. Objects loaded before it, a stream that failed to decrypt and `/Crypt /Identity` streams hold the stored bytes, so reload objects kept from before authentication.
- **(pdf): Overprint removal respects text size and direction.** The position checks treat two copies as one only within half the text size across the line (at most 2 pt); every overprint check requires the same direction.
- **(pdf): A show string past 32,767 bytes is read whole.**
- **(pdf): No decimal point is invented between digit runs.** The split-box merge that joined `123456` and `72` as `123456.72` is removed (upstream #2694).
- **(pdf): On Linux, a symbol font that fontconfig names as the generic serif or sans-serif family no longer draws non-embedded text as symbols.**
- **(pdf): Repeated broken inline image dictionaries no longer make the reader scan the rest of the stream for `>` once per image.** Each inline image dictionary is read from at most 4,096 bytes and unclosed dictionaries and hex strings share one scan record (#5017).
- **(pdf): A named OCMD is evaluated by its groups, and an indirect `/BaseState`, group `/Name`, or OCMD `/Type`, `/P` or `/OCGs` is read.**
- **(pdf): Tagged table cells look up their text by MCID.**
- **(pdf): `/RoleMap` chains are followed to a standard structure type**, stopping at a cycle.
- **(pdf): Tagged reading order matches marked content by content stream and MCID.** An MCID a Form XObject inherits belongs to the stream whose `BDC` opened it.
- **(fonts): Every CMap entry on a line is read.** `bfrange`, `notdefrange`, `cidrange` and `codespacerange` sections kept only the first entry of each physical line.
- **(fonts): Multi-unit ToUnicode destinations decode as UTF-16BE.** A sequential `bfrange` to a ligature or longer string (`<00660069>`) now maps, counting up its last character, and `bfchar`/`bfrange` destinations longer than eight digits keep their surrogate pairs. Destinations repeated by a range are limited to 512 bytes.
- **(fonts): `bfrange` and `notdefrange` entries are no longer cut at 10,001 codes.** One entry now maps up to 65,536 codes, all ranges that count up from one destination share a 1,000,000-code expansion budget (literal destination arrays are not counted), and a reversed sequential or `notdefrange` range maps nothing.
- **pdf:** a `TJ` offset after a glyph with no text moves the following word to the pen it sets, so a word drawn in a clipped form is kept, a small offset between arrays no longer splits a touching word, and a spacing accent drawn before the letter it overlaps stays before it (#4977).
- **pdf:** annotation and form-field `/F` flags resolve indirect references, so a hidden widget stays suppressed in annotation listing, plain text, and structured content (#4924).
- **(pdf): Inline images are read by `/L` or their unfiltered sample size, and consume the whole `EI`. LZW decoding tries `/EarlyChange 1`, the PDF default, first and honours `/EarlyChange 0`.** A `/L` that reaches past the Flate, ASCIIHex or ASCII85 end-of-data is ignored when `EI` follows that end.
- **pdf:** a Widget's `Invisible` flag no longer hides its value; only `Hidden` and `NoView` do (#4998).
- **pdf:** optional-content filtering matches referenced groups by object identity, so duplicate `/Name` values do not hide a visible layer (#4999).
- **pdf:** a form-field widget on a default-off optional-content layer is omitted from widget spans and field visibility (#5007).
- **(pdf): Annotation entries given by reference are resolved, in `get_annotations` and text extraction, with at most 16 MiB copied for each read of a page's annotations, including link addresses and values inherited from a parent; a popup of a hidden annotation adds no text.**
- **pdf:** images whose colour space is a one-element array such as `[/DeviceRGB]` are rendered and extracted.
- **pdf:** a PNG-predicted stream with a partial last row after at least one whole row keeps the bytes it holds instead of failing to decode.
- **pdf:** a JPEG 2000 codestream declaring more tiles than it can hold is refused before decoding.
- **pdf:** one render attempt of a page runs at most 50,000 Type 3 glyph procedures.
- **pdf:** a Pattern colour space naming Pattern as its underlying space is read with bounded depth.
- **pdf:** a page tree whose `/Kids` is an indirect reference keeps its page order, and an array that several nodes name is walked once.
- **pdf:** the backslash of an undefined string escape is dropped, and NUL bytes in hex strings are skipped as white space.
- **pdf:** a dictionary with one unparsable value keeps its other entries, unless the key is `/Contents`, `/DecodeParms`, `/Filter`, `/Kids` or `/Resources`, the value is an unclosed string, a `>>` ends an unclosed array, or a nesting or size limit is reached.
- **pdf:** `/ca` and `/CA` outside 0..1 are clamped, and an odd-length dash array draws dashes instead of a solid line.
- **pdf:** a `trailer<<...>>` written on one line, or with a nested dictionary, keeps its `/Prev` and `/XRefStm`, so incrementally updated and hybrid files merge their older sections.
- **pdf:** xref reconstruction reads trailer entries from xref-stream dictionaries, so a damaged file keeps `/Encrypt`, `/ID` and `/Info`.
- **pdf:** an in-use xref offset at or past the end of the file falls back to a header scan instead of failing with `UnexpectedEof`.
- **pdf:** xref streams apply every filter in `/Filter` with its own `/DecodeParms` entry.
- **pdf:** text under a legacy CJK CMap (GB-EUC, GBpc-EUC, GBT-EUC, GBTpc-EUC, GBK, GBK2K, B5pc, ETen-B5, HKscs-B5, EUC, KSC-EUC, KSCms-UHC, KSCpc-EUC) is split into codes by the CMap's codespace, so ASCII mixed into it is no longer fused with the next byte and a two-byte `/ToUnicode` codespace no longer overrides it.
- **pdf:** text in a PDF whose Type0 font names `CNS-EUC-H` or `CNS-EUC-V` is split by the CMap's codespace and decoded through Adobe-CNS1 instead of Big5, so ASCII mixed with CNS 11643 plane codes (including `41 C4 E3 32`, `A中2`) comes out correctly (#4890).
- **pdf:** text in a PDF whose Type0 font names `CNS-EUC-H` or `CNS-EUC-V` no longer prints a raw character code for an unmapped code or a made-up character for a damaged four-byte code; an unmapped, truncated, or invalid code becomes U+FFFD and the surrounding text keeps its order (#4978).
- **pdf:** an AES-128 or RC4-128 PDF that opens with the empty password is no longer reported as password-protected when the trailer writes its `/ID` or an in-place `/Encrypt` dictionary's `/O` and `/U` as literal strings containing bytes that are not valid UTF-8; the trailer is parsed from the original bytes so the derived key matches producers such as `pdfseparate` (#4980).

## [1.0.1] - 2026-08-20

Vendoring-preparation release. Everything here is in service of moving this crate into the
`xberg` workspace as a path member, where each rough edge would become permanent.

This release carries breaking changes under a patch version deliberately. The crate is consumed
only by `xberg`, which has not yet shipped a release depending on it, so no published consumer can
be broken. Later releases follow semver normally.

### Breaking

- **`ObjectRef.gen` is now `ObjectRef.generation`.** `gen` is a reserved keyword in edition 2024.
  The serde key changes with it, from `"gen"` to `"generation"`.
- **The crate is edition 2024** and its MSRV stays 1.92.
- **`ttf-parser` is replaced by fontations (`skrifa`).** `xberg-ttf-parser` leaves the dependency
  graph entirely. The crate now contains no `unsafe` at all and carries `#![forbid(unsafe_code)]`,
  which is what lets a vendored member adopt the workspace lint set.
- **Ten of the twelve Cargo features are gone**, and their code is unconditional: `rendering`,
  `system-fonts`, `jpeg2000`, `icc`, `icc-qcms`, `legacy-crypto`, `logging`, `test-support`,
  `parallel`, and the `default` set. Only `cjk-render-fallback` and `cjk-form-fonts` survive,
  because they embed multi-megabyte fonts via `include_bytes!` and the consumer's wasm bundle sits
  inside a hard CDN size budget.
- **`ParallelExtractor` and `extract_all_text_parallel` are removed**, along with the `rayon`
  dependency. Nothing called them.
- **`NoOpBackend` and the `NoOpCmykRetarget` / `NoOpSrgbToCmykTransform` / `NoOpSrgbTransform`
  aliases are removed.** `ActiveIccBackend` is permanently `QcmsBackend`.
- **`log` is replaced by `tracing`.** 683 call sites across 50 files. `log` and `env_logger` are no
  longer direct dependencies. Consumers that were filtering this crate's `log` output must switch
  to a `tracing` subscriber; note that `fontdb` and `tiny-skia` still emit through `log`, so a
  `tracing_log::LogTracer` bridge is needed to see those.
- **`CertificateEncryption::build` now returns an error.** It previously returned `Ok` while
  emitting a `/Recipients` array of empty strings — a genuinely AES-encrypted document whose file
  key was never wrapped for any recipient, and therefore permanently undecryptable by everyone
  including the certificate holder. Public-key encryption is not implemented; it now says so
  instead of silently destroying data. Use password-based encryption.
- **`fontdb` is vendored** into `src/vendor/fontdb`, parsing through `skrifa` rather than
  `ttf-parser`. `fontdb`, `slotmap` and `memmap2` all leave the dependency graph. The point is the
  `unsafe`: fontdb's memory-mapped `Source::SharedFile` was its only unsafe code and nothing here
  ever constructed it. Family-name selection now keys off skrifa's BCP-47 language tags rather than
  `ttf_parser::Language` — equivalent for real-world English name records, not byte-identical.
- **The never-wired redaction pruners are removed**: `redaction::font_scrub`,
  `redaction::image_prune`, `redaction::path_prune`, and from `redaction::classify` the
  `Classification` enum, `classify` and `transform_bbox`. All were fully unit-tested and called by
  nothing. `Classification` also leaves the crate-root re-exports. Redaction removes text and
  scrubs the catalog; it does **not** subset embedded fonts, resample image samples under a region,
  or clip vector paths crossing one, and the module now says so rather than implying coverage it
  never had.
- **`lexer` and `parser` are crate-internal.** Neither was named by any consumer; they are the
  tokenizer and object reader the higher-level modules sit on. `lexer::tokens` is removed.
- **`parse_tounicode_cmap` can now fail.** It previously returned `Ok` for any input, so a corrupt
  /ToUnicode stream yielded an empty CMap indistinguishable from a font that legitimately maps
  nothing. A non-empty stream carrying none of `begincmap`, `beginbfchar`, `beginbfrange`,
  `begincodespacerange` or `beginnotdefrange` is now an error. A zero-length stream stays
  legitimately empty; every other malformation warns and keeps parsing.
- **`compute_owner_hash_r5` is removed** and `compute_owner_password_hash` now rejects revisions
  5 and above. Its output omitted `U[0..48]` and so did not conform to ISO 32000-2 Algorithm 8.
  The document-writing path never used it and is unaffected; callers wanting R5/R6 should use
  `compute_u_and_ue` and `compute_o_and_oe`.

### Added

- `#[tracing::instrument]` spans on the public entry points, with stable names: `pdf.open`,
  `pdf.from_bytes`, `pdf.extract_text`, `pdf.extract_spans`, `pdf.render_page`,
  `pdf.extract_fields`. Byte buffers are skipped; only cheap scalar fields are recorded. Span
  names and field keys are semver-relevant.

### Fixed

- **A rotated table's grid is now reported on the table's own axes.** Ruled-table detection buckets
  spans by physical page position, which is correct, but it then always labelled the top-to-bottom
  axis "rows" and the left-to-right axis "columns". A table drawn sideways therefore came out
  transposed, with what should have been one column spread across a header row. The finished table
  is now re-oriented when a strict majority of its spans agree on a 90, 180 or 270 degree quadrant;
  a tie or a disagreement is treated as upright, and the upright path is unchanged. Borderless
  tables, which are grouped by text clustering rather than ruling lines, are not yet covered.
- **Image masks now resolve indirect `/Width`, `/Height` and `/BitsPerComponent`.** ISO 32000-1
  §7.3.10 lets any dictionary entry be an indirect reference, and some scanner producers write the
  stencil dimensions that way. The renderer read them with a plain `as_integer()`, which returns
  nothing for a reference, so the mask was rejected as `ImageMask missing /Height` and the region
  painted blank — starving OCR of the page it was supposed to read. The non-mask image path already
  resolved these; the mask path and the separation-plate renderer now use the same helper.
- **Cross-document font-cache poisoning.** `font_identity_hash_cheap` folded every font attribute
  except the vertical-writing metrics, so two documents whose fonts differed only in `/W2` or
  `/DW2` collided in the global cache and the second silently inherited the first's vertical
  advances.
- **Form XObject glyph loss under skrifa.** skrifa's CFF outline path requires an `hmtx` table and
  reports a font as having no outline source without one. PDF-embedded CFF subsets routinely omit
  `hmtx` because advances live in the PDF `/W` array, so every glyph of such a font vanished;
  `hmtx` is now synthesised when a font genuinely has no outline source.
- **`Pdf::to_bytes` could return another document's bytes.** It serialised through
  `$TMPDIR/pdf_oxide_temp_<pid>.pdf`, a path keyed only on the process id, so two threads in one
  process wrote and read back the same file. The caller received a valid-looking PDF with the wrong
  content — undetectable downstream. It now uses the editor's in-memory `save_to_bytes`, the same
  `write_full_to_writer` path `save()` takes, which additionally works on wasm32 where `std::fs`
  cannot. `flatten_to_images` had the same collision on its scratch directory, plus a
  `remove_dir_all` that deleted a concurrent caller's pages mid-run.
- **A failed ToUnicode CMap parse is memoized.** `LazyCMap::get` sits on the per-character decode
  path and did not record failure, so a broken stream was re-parsed once per character rather than
  once per font. The resulting warning now fires once and names the font it belongs to; a document
  with thirty fonts previously gave no way to tell which lost its mapping.
- Unit and integration tests no longer build fixed paths under `std::env::temp_dir()`, so
  concurrent runs stop truncating each other's files.
- Repeated per-string warnings during decryption are aggregated to one event per object.

### Changed

- Logging levels were re-derived rather than mechanically renamed. Corruption signals a caller can
  act on — xref reconstruction, Catalog synthesis, structure-tree fallback to geometry, unsupported
  shading types, font substitution — were promoted to WARN. Events that fire per glyph, per
  operator or per path were demoted to TRACE regardless of severity, because a warning repeated
  thousands of times per page carries no information.
- `subsetter` builds with `default-features = false`, collapsing a duplicate fontations stack
  (`skrifa` 0.42 / `read-fonts` 0.39) that shadowed the crate's own. `jpeg-decoder` likewise, which
  is what removed `rayon` from the graph.

### Removed

- Dead code and inert configuration: the never-compiled `pipeline::input_parsers` (1,550 LOC), the
  unreferenced `extractors::debug_span_merging` (469 LOC), duplicated bundled fonts, and advisory
  ignores for crates this fork no longer has.
- Roughly 70 tests whose inputs existed only on a private machine, and which therefore either
  reported `ok` without asserting anything or could never run at all.
- Tracker numbers, stale pre-1.0 version citations, upstream marks, and the names of people and
  organisations used as fixture provenance, throughout the source and tests. Spec citations,
  producer names attached to a documented deviation, and reference implementations used as
  correctness baselines are kept, since a reader can still resolve those.
- The CodeQL workflow, and the `release-small` profile, which nothing referenced.

## [1.0.0] - 2026-08-18

This is the first release under the `xberg-pdf-oxide` name: a reduced fork of PDFOxide, stripped
to the Rust library that [`xberg`](https://github.com/xberg-io/xberg) consumes.

### Breaking

- **The Markdown, HTML and Office output converters are removed.** `PdfDocument`'s
  `to_markdown`, `to_html`, `to_plain_text`, `to_docx`, `to_pptx` and `to_xlsx` families (with their
  `_all`, `_bytes` and `_flow` variants), `PdfBuilder::to_markdown`/`to_html`, the
  `pipeline::converters` module and `parallel::extract_all_markdown_parallel` go with them, as does
  the `office_oxide` dependency. Extraction, rendering, table detection, forms, XFA and the
  reading-order pipeline are unaffected — use `extract_text`, `extract_tables` and
  `pipeline::TextPipeline` directly. `converters::ConversionOptions`, `TextPostProcessor` and the
  whitespace helpers remain, since extraction depends on them.
- **The crate and library name changed from `pdf_oxide` to `xberg-pdf-oxide` / `xberg_pdf_oxide`.**
  Every import path moves (`use pdf_oxide::...` → `use xberg_pdf_oxide::...`), and anything derived
  from `CARGO_PKG_NAME` — the `NAME` constant, `log` targets, the `/Creator` and XMP
  `CreatorTool`/`Producer` fields a written document carries, and the CBOM tool component — now
  reports `xberg-pdf-oxide` instead of `pdf_oxide`.
- The language bindings, C FFI layer, CLI binaries, and the Python and WASM modules are removed.
  This is now a Rust-only library crate.
- The OCR, digital-signature, `html_css` (HTML/CSS-to-PDF), PDF/A compliance, and hybrid extraction
  subsystems are removed, along with the unused barcode-writer stub and debug modules.

### Fixed

- Embedded PNGs are encoded with adaptive per-scanline filtering instead of `NoFilter`. Deflate
  alone cannot exploit a smooth gradient, so a 256×256 RGB ramp encoded to 196,947 bytes from
  196,608 raw samples — larger than its uncompressed input; the same image is now 761 bytes with
  byte-identical decoded pixels. Reported upstream by ajbufort.
- Numerals keep left-to-right order inside a right-to-left tagged table cell (UAX #9 class EN/AN);
  only the surrounding script reverses. A figure a producer split across marked-content runs was
  read back reversed — `47.500` became `7.5004`, altering the value rather than its spacing.
  Reported upstream by yfedoseev.
- The Form XObject `/BBox` clip (ISO 32000-1 §8.10.1) now prunes the character layer as well as
  spans, so `extract_chars` no longer reports out-of-BBox text that `extract_text` correctly drops.
  Reported upstream by yfedoseev.

### Added

- Depends on `xberg-ttf-parser` in place of upstream `ttf-parser`: a superset with zero API
  removals that additionally fixes glyphs silently dropped when a CFF font uses the deprecated
  `dotsection` operator (`i`, `j`, `.`, `:`, `;`, `!`, `?` in affected fonts).
- `XBERG_PDF_OXIDE_MAX_DECOMPRESS_MB` controls the Flate decompression bomb guard, falling back to
  the pre-rename `PDF_OXIDE_MAX_DECOMPRESS_MB` when unset, so existing deployments keep working
  across the rename.

### Changed

- The declared MSRV is now `1.92`, matching what the dependency graph actually requires
  (`hayro-jpeg2000`, pulled in by the `jpeg2000` feature that `rendering` enables); the prior
  `1.88` was already false for that feature combination.
- Dependencies upgraded to their latest versions, including major-version bumps, `fontdb` to
  0.24 and `harfrust` to 0.13.

[Unreleased]: https://github.com/xberg-io/xberg-pdf-oxide/compare/v1.0.1...HEAD
[1.0.1]: https://github.com/xberg-io/xberg-pdf-oxide/compare/v1.0.0...v1.0.1
[1.0.0]: https://github.com/xberg-io/xberg-pdf-oxide/releases/tag/v1.0.0

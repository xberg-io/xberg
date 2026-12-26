//! Cache-key version tag folded into every on-disk cache key.
//!
//! A cached extraction result is only valid for the crate version, cache
//! schema, and *build* that produced it. Neither the content hash (bytes of
//! the input) nor the config hash (the `ExtractionConfig`) changes when
//! *extraction behaviour* changes — a fixed extractor, a reordered pipeline
//! stage, a new post-processor — so without this tag an entry written before
//! the fix is served forever, and the bug it encodes outlives its own fix.
//!
//! The tag mixes in five things:
//! - `CARGO_PKG_VERSION` — the crate version.
//! - [`CACHE_SCHEMA_VERSION`] — bumped by hand when a behaviour change is
//!   deliberately recognised as cache-affecting (see its own doc comment).
//! - `XBERG_BUILD_ID` — a best-effort per-build identifier baked in by
//!   `build.rs` (see that file's `build_id` for the full derivation and its
//!   git-SHA / dirty-tree / env-override precedence, and for the cases —
//!   Docker builds, crates.io/docs.rs tarball builds — where it is `""`).
//!   This is the safety net *under* [`CACHE_SCHEMA_VERSION`], not a
//!   replacement for it: most behaviour changes are never recognised as
//!   cache-affecting and so never get a manual schema bump, but they usually
//!   do land as a distinct commit, which `XBERG_BUILD_ID` catches without
//!   anyone having to remember.
//! - `XBERG_FEATURE_HASH` — the enabled cargo features, because a build with more
//!   features can produce output that another build of the same commit cannot.
//! - The debug/release profile bit (`cfg!(debug_assertions)`) — a debug and
//!   a release binary built from the identical commit must not silently
//!   share entries if they ever diverge in output; the bit costs nothing to
//!   include even when they don't.
//!
//! When `XBERG_BUILD_ID` is `""` (no git metadata and no override reached
//! the build), that component stops distinguishing anything: the tag's only
//! remaining discriminating power is crate version + schema version, plus
//! the profile bit above (new here regardless of `XBERG_BUILD_ID`) — the
//! same discriminating power the tag had before `XBERG_BUILD_ID` existed.
//! Note this changes the tag's *value*, not just what it discriminates on:
//! deploying this change invalidates every entry already on disk, the same
//! one-time effect as a [`CACHE_SCHEMA_VERSION`] bump.
//!
//! Every cache key is therefore prefixed with this tag. Changing any of the
//! five inputs makes all previously written entries unreachable; they age
//! out through the normal cleanup pass.

/// Generation counter for cached extraction results.
///
/// Bump this whenever extraction output can change for an unchanged input and
/// an unchanged `ExtractionConfig` — that is, whenever a fix or a behaviour
/// change would otherwise be masked by an entry written before it landed.
/// Bumping it invalidates every existing cache entry process-wide.
/// Bumped for #687: the OCR cache key did not cover the Tesseract engine variables
/// `apply_tesseract_variables` applies (`crates/xberg/src/ocr/processor/config.rs`), so
/// entries written before `hocr_font_info` was enabled in 57e414a6db kept being served
/// after it landed, serving stale font-size data. `hash_config` now folds those variables
/// into its own hash, but this bump is still needed to invalidate the entries that were
/// already on disk before that fix.
///
/// Bumped for #783: `hocr_parser::parse_hocr_to_internal_document_with_dictionary_filter`
/// now drops per-line dictionary-invalid noise from the `InternalDocument`/`content` a
/// Tesseract "markdown"-format OCR call produces, for an unchanged image hash and config
/// hash (`hash_config` never covered this -- it is not a Tesseract engine variable, just a
/// call-site decision in `ocr::processor::execution::perform_ocr`). A prior attempt at
/// this exact fix (reverted as `29738a1f29`) was measured byte-identical with its new
/// threshold on vs. off. Its confirmed cause was representation drift -- it stripped only
/// `page_texts` while rendering reads paragraphs -- not this constant. But that commit
/// also failed to bump it, so a stale entry would have hidden a working fix just as
/// effectively, and the two are indistinguishable after the fact. Any A/B measuring this
/// fix MUST run against a cold cache -- see `ocr::cache::OcrCache`.
///
/// Bumped for the PDF OCR source-DPI fix: `extractors::pdf::ocr` now tells the Tesseract
/// backend the true resolution of each rendered page (`SOURCE_DPI_BACKEND_OPTION`), so
/// `image::preprocessing::normalize_image_dpi_owned` stops assuming 72 DPI for rasters
/// rendered at 150. Every PDF OCR page therefore produces a differently sized raster, a
/// different Tesseract `scan_res`, and different output for an unchanged input and config.
/// `hash_config` now folds `TesseractConfig::source_dpi` in, but that only separates future
/// entries from each other; the entries already on disk were written under the 72 assumption
/// with a key that cannot distinguish them, and this bump is what makes them unreachable. Any
/// A/B measuring this fix MUST run against a cold cache.
///
/// Bumped for the OCR page-number fix: `perform_ocr` (`ocr::processor::execution`) stamped
/// every returned element, table, and `OcrElement` with `1` regardless of which page of the
/// source document the image actually was, because Tesseract numbers every single-image call's
/// hOCR/TSV/iterator page as `0`/`1` internally (see `TesseractConfig::page_number`'s doc
/// comment). `hash_config` now folds `page_number` in, but that only separates future entries
/// from each other; entries already on disk were written with the always-`1` page baked into
/// their cached content and a key that cannot distinguish them, and this bump is what makes
/// them unreachable.
///
/// Bumped for built-in extractor provenance: successful built-in extraction now defaults a
/// missing or unrecognized `extraction_method` to `native`. Cached `ExtractedDocument` values
/// are returned before extractor dispatch, so schema-6 entries could otherwise retain `None`.
///
/// Bumped for plugin lifecycle generations: extraction cache entries now wrap the result with
/// the post-processor and validator registry generations that produced it. ~keep
/// Invalidate cached false EXIF warnings in builds without a Git identity. ~keep
/// Invalidate cached PDFs that omitted bordered tables beside strict tables. ~keep
/// Invalidate cached PDFs that removed explicitly requested geometric headers or footers. ~keep
/// Invalidate cached OCR of images without resolution metadata, now sized by their text (#2127). ~keep
/// Invalidate standalone photo titles appended after lower source text (#2611). ~keep
/// Invalidate cached PDFs missing a source-verified outlined body (#2313). ~keep
/// Invalidate cached PDFs with incomplete painted table rows (#2613, #2614). ~keep
/// Invalidate cached PDFs with merged parallel legend lines (#2615). ~keep
/// Invalidate cached OCR that missed strips with default predictor parameters (#2620). ~keep
/// Invalidate cached oversized-image OCR under the old workspace policy (#2618, #2619). ~keep
/// Invalidate cached PDFs missing source-owned mixed figure ticks (#2616). ~keep
/// Invalidate cached PDFs missing certified raster or embedded prose (#2313, #2327). ~keep
/// Invalidate cached tall scans missing lower-density predictor strips (#2502). ~keep
/// Invalidate cached photo title duplicates and incomplete split-stream scans (#2312, #2425). ~keep
/// Invalidate cached merged table headers and uncertified painted overhangs (#2432, #2616). ~keep
/// Invalidate cached PDFs whose layout raster exceeded the memory budget (#2332). ~keep
/// Invalidate cached lower-density grayscale Flate scans missing certified strips (#2502). ~keep
/// Invalidate tall PDF results cached before certified strips could be recovered (#2426). ~keep
/// Invalidate native PDFs whose indexed rows merged with surrounding prose (#2616). ~keep
/// Invalidate cached PDF results missing certified embedded predictor prose (#2327). ~keep
/// Invalidate cached mixed PDFs missing verified sideways prose (#3092). ~keep
/// Invalidate OCR results from rasters missing overprinted Separation text (#2817). ~keep
/// Invalidate final PDFs cached before receipt-dependent Indexed OCR recovery bypassed the OCR cache (#2502). ~keep
/// Invalidate OCR results from rasters missing overprinted process DeviceN text (#3522). ~keep
/// Invalidate OCR results from rasters missing overprinted spot, registration and pattern ink (#3530). ~keep
/// Invalidate OCR results produced before the VLM page budget covered the whole document (#3778). ~keep
/// Invalidate cached results produced before automatic formula recognition could recover on CPU (#3690). ~keep
/// Invalidate cached extraction results whose retained-text warnings did not follow the read the page kept (#3667). ~keep
/// Invalidate cached extraction results whose table-only pages carried no warning that their refused text was discarded (#3794). ~keep
/// Invalidate cached PDFs whose kerning-split cell words dropped table-adjacent prose and whose single ruled bands lost their table to open-column fragments. ~keep
/// Invalidate cached PDFs whose lone sentences set above body size were promoted to headings. ~keep
/// Invalidate cached extraction results whose chunks lost the classifications and translated text that post-processors wrote to them (#3878). ~keep
/// Invalidate cached PDFs whose ruled header bands lost their open columns or their body cluster to the single-band gate. ~keep
/// Invalidate cached PDFs that reported a linearized file's first-page /Prev as an incremental-update revision (#3894). ~keep
/// Invalidate page-limited PDF results cached before shared button selection was scoped to retained widgets (#3798). ~keep
/// Invalidate cached markdown output of `escape_markdown = false` that kept the escapes of `<`, `>`, `!`, a backtick and `\` (#3805). ~keep
/// Invalidate cached emails with raw 8-bit headers read in the wrong charset (#3897). ~keep
/// Invalidate cached HTML pages with an XML encoding declaration that were read in the wrong encoding (#3817). ~keep
/// Invalidate cached HWP images that were raw deflate data with MIME-type formats (#3806). ~keep
/// Invalidate cached PDFs whose running margin lines and cropped-page frames were misjudged (#3757, #3689). ~keep
/// Invalidate cached PDFs with unruled header-over-one-row tables, list continuations, formulas and underscores read differently (#3652, #3682). ~keep
/// Invalidate cached PDFs whose Symbol bracket pieces and math spans were decoded differently (#3685, #3686, #3687). ~keep
/// Invalidate cached multi-frame TIFFs whose frames each took a fresh VLM escalation allowance (#3781). ~keep
/// Invalidate cached markdown whose bullet items starting with a number and a period lost that number (#3904). ~keep
/// Invalidate cached OCR PDFs whose repeated short body lines were dropped as running margin text (#3898). ~keep
/// Invalidate cached Markdown, DOCX, ODT, PPTX and XLSX tables whose declared header row was not marked as header (#3909). ~keep
/// Invalidate cached PDFs whose middle-dot separated lines were read as list items (#3905). ~keep
/// Invalidate cached PDFs whose middle-dot separated lines and German date lines were read as lists (#3905, #3904). ~keep
/// Invalidate cached HTML, EPUB and email results that lacked the HTML conversion's warnings, such as nodes skipped past the depth limit (#3919). ~keep
/// Invalidate cached PDFs whose paragraphs set apart by space-after at a loose line pitch were merged (#3906). ~keep
/// Invalidate cached PDFs that dropped a page's placed region shown in codes holding no ASCII word (#3921). ~keep
/// Invalidate cached PDFs with a damaged page tree whose recovered page could not be rendered for OCR or read for annotations (#3923). ~keep
/// Invalidate cached PDFs whose bullet items placed a short first word over the next word (#3927). ~keep
/// Invalidate cached PDFs whose tagged tables were not read from the structure tree and whose closed ruled grids were rejected as prose (#3903). ~keep
/// Invalidate cached PDFs whose side-by-side code listings were read line by line and whose typewriter code and semicolon-closed statements got inline math (#3928, #3929). ~keep
/// Invalidate cached PDFs whose spacing tilde opening a word became an accent, and element results that lost their list items (#3925, #3924). ~keep
/// Invalidate cached PDFs whose damaged page tree failed forced OCR, logged repeated warnings or numbered recovered pages apart from the tree (#3947, #3948, #3949). ~keep
/// Invalidate cached PDFs whose margin note was read line by line into the body paragraph beside it (#3926). ~keep
/// Invalidate cached PDFs that split a loose-pitch block at every line or dropped table-region lines no row carried (#3943, #3942). ~keep
/// Invalidate cached PDFs whose tracked words, drawn with a negative `Tc` and per-glyph `TJ` offsets, were split (#3960). ~keep
/// Invalidate cached OCR results whose elements without a backend confidence capped the quality score at zero (#3968). ~keep
/// Invalidate cached PDFs whose page tree root declared a `/Count` larger than the pages its `/Kids` hold (#3969). ~keep
/// Invalidate cached PDFs whose equations in a `*Math` font glued the words of a phrase into one run (#3971). ~keep
/// Invalidate cached PDFs whose `/Separation` page image was rendered and decoded as a negative (#3972). ~keep
/// Invalidate cached zipped shapefiles that kept only 20 features and rows, one layer and none of the other members (#3964). ~keep
/// Invalidate cached PDFs whose loose-pitch block edge was confirmed by lines outside its column or far from it (#3961). ~keep
/// Invalidate cached PDFs whose margin note with a line run on into the body was moved without that line (#3965). ~keep
/// Invalidate cached PDFs whose tracked words, broken into several `TJ` operators under a negative `Tc`, were split (#3967). ~keep
/// Invalidate cached PDFs whose `/DeviceN` or Separation-based `/Indexed` image skipped its tint transform (#3975). ~keep
/// Invalidate cached results whose annotation or entity range sat beside a mark that joins an earlier NFC composition (#3977). ~keep
/// Invalidate cached results whose definition item annotations kept their offsets from before NFC (#3978). ~keep
/// Invalidate cached PDFs whose short run, a cell word printed where no row of its table holds it, was dropped (#3983). ~keep
/// Invalidate cached PDFs whose WinAnsi acute or dieresis kerned over its letter stayed a separate character (#3976). ~keep
/// Invalidate cached PDFs whose table cell line opening with a composed accent was repeated as body text (#3979). ~keep
/// Invalidate cached PDFs whose `layout.strategy: auto` pages were selected by the old geometry pre-screen. ~keep
/// Invalidate cached Markdown whose emphasis, list items and trailing whitespace changed with comrak 1.4. ~keep
/// Invalidate cached PDFs whose untyped pagination text split the reading order of a table page and whose thousands-grouped column numbers were split into tokens (#3784). ~keep
/// Invalidate cached OCR results and PDFs whose scanned table text was written twice, in the page after the first of a batch and in Markdown and HTML (#4012). ~keep
/// Invalidate cached PDFs whose native text was replaced by OCR although the page failed the native-text check only on one-letter words (#4015). ~keep
/// Invalidate cached Markdown whose table cell opening with `-` was written `\-` since comrak 1.4. ~keep
/// Invalidate cached PDFs whose formula region answered by the VLM was refused unless 60% of its letters and digits were in the text layer, and whose Type 1 font text was drawn from a substitute face in the formula crop (#4027). ~keep
/// Invalidate cached PDFs whose native text was kept over OCR because a wrong-mapped layer in a script OCR cannot read was counted as text OCR discarded. ~keep
/// Invalidate cached PDFs whose text on a page over 256 KiB was placed under a `cm` cut by a line break before its `BDC` (#3697). ~keep
/// Invalidate cached PDFs whose `Do` operand was lost on a page over 256 KiB when a NUL or a comment stood between the name and the operator (#3973). ~keep
/// Invalidate cached OCR results that dropped a line of out-of-dictionary names Tesseract read with high confidence (#4044). ~keep
/// Invalidate cached PDFs whose untyped pagination header over a table, such as its spanning header line, was dropped as a running header (#3982). ~keep
/// Invalidate cached PDFs whose document structure deleted the spaces between Hangul words, and whose Korean page then failed the structure coverage check and fell back to flat text (#4059). ~keep
/// Invalidate cached PDFs that joined one-line entries set apart by space after, such as opening hours, into one paragraph when the entries end without punctuation (#3987). ~keep
/// Invalidate cached PDFs that joined one-line entries set directly below a heading at a double-spaced pitch, such as opening hours, into one paragraph (#3987). ~keep
/// Invalidate cached PDFs that dropped a table title centred over header rows tagged as untyped pagination, such as the IRS Publication 15-T wage bracket titles (#4126). ~keep
/// Invalidate cached PDFs that split a wrapped sentence in a narrow double-spaced column into one paragraph per line (#4144). ~keep
/// Invalidate cached PDFs whose margin-only scans repeated or dropped their native band rows (#3665). ~keep
/// Invalidate cached results made before formula and image layout reads took the global acceleration setting, and cached PDFs whose failed formula read had no warning (#3725, #3726, #3730). ~keep
/// Invalidate cached PDFs whose scanned page, drawn as a small image under a finer soft mask or stencil mask, was rendered blank for OCR (#3986). ~keep
/// Invalidate cached PDFs whose words, each placed with its own text matrix a word space apart, ran together into one word (#3992). ~keep
/// Invalidate cached PDFs whose table heading rows over a closed-box table were merged into the paragraph beside it (#3784). ~keep
/// Invalidate cached PDFs whose two shows in a standard-14 font that overlap by a hair were split into two words (#3990). ~keep
/// Invalidate cached PDFs whose pictures were read at an assumed 72 ppi instead of the resolution their placement gives (#4116). ~keep
/// Invalidate cached PDFs that held a word twice when the page drew it a second time on itself a fraction of a point away, as faux bold does (#4007). ~keep
/// Invalidate cached PDFs whose restored native row of one-character values, such as a count of 5 and 3, was written beside the OCR copy of it (#4025). ~keep
/// Invalidate cached PDFs whose short line set below two columns was read between the two halves of the columns, and whose paragraph that ran on in the next column was split at the column break (#4153). ~keep
/// Invalidate cached PDFs whose hidden OCR text layer lost the gap between two of its words, so they ran together (#3990). ~keep
/// Invalidate cached PDFs whose content stream over 256 KiB held a dictionary or hex string that never closes, which hid the colour and the matrix after it from the text pass (#4150). ~keep
/// Invalidate cached PDFs with sheared text measured too wide or a small-caps title printed twice (#4323). ~keep
/// Invalidate cached plain-text PDF results that started a new paragraph where a sentence ran from the foot of one column to the top of the next (#4205). ~keep
/// Invalidate cached PDFs for the golden-output set gaining the `cm`-wrapped marked-content page (#3697). ~keep
/// Invalidate cached PDF images whose `/SMask` was returned as a second image and left out of the image it masks (#4344). ~keep
/// Invalidate cached PDFs with no text layer whose document node boxes were left in OCR raster pixels (#4347). ~keep
/// Invalidate cached Markdown reads of those PDFs whose node boxes the document-global heading pass left in pixels (#4347). ~keep
/// Invalidate cached HTML results whose tables lost their header roles or script annotations because a second source reading did not line up with the conversion (#3861). ~keep
/// Invalidate cached LaTeX results whose `\title`, `\author` or `\date` kept inline markup, a `\thanks` or `\footnote` note or a `\texorpdfstring` pair (#4312). ~keep
/// Invalidate cached OCR of PDFs whose render density changed with an `images` block that set no DPI field (#4346). ~keep
/// Invalidate cached RST, AsciiDoc and DocBook results whose admonition body was missing from DocTags and the document structure, RST admonitions whose body started on the directive line, and DocBook admonitions whose title was read as body text (#4280). ~keep
/// Invalidate cached results whose images, requested with `pdf_options.extract_images`, were dropped after OCR of the embedded images (#4348). ~keep
/// Invalidate cached PDFs whose layout tables changed with the `images` config, which sized the page raster the table model reads (#4300). ~keep
/// Invalidate cached OCR of transparent images whose dark ink, in a transparent margin around a light interior or inside a light halo, was composited onto black (#4344). ~keep
/// Invalidate cached PDFs whose placed pictures were read at a placement resolution that shrank them and lost words (#4164). ~keep
/// Invalidate cached PDFs that split a narrow wrapped sentence below a heading into one paragraph per line (#4276). ~keep
/// Invalidate cached zipped shapefile results that lacked the CRS of each layer, read from its `.prj` (#3721). ~keep
/// Invalidate cached candle-glm-ocr results that kept a looping or cut-off HTML table as escaped text (#4255). ~keep
/// Invalidate cached PDFs whose closed-box table kept the title rows above its label band as body rows, so the Markdown began with an empty header row (#4495). ~keep
/// Invalidate cached PDFs whose extracted vector path bounding boxes were not intersected with the active PDF clipping region (#4519). ~keep
/// Invalidate cached DOCX results whose numbered headings lack the number Word paints (#4351). ~keep
/// Invalidate cached DOCX results whose table cell paragraphs were joined with a space and whose merged cells had no spans (#4352, #4356). ~keep
/// Invalidate cached results whose chunks lost headings from `heading_path` at a DOCX page break (#4357) or, with a registered renderer, at the heading that opens a page, PDFs included (#4359). ~keep
/// Invalidate cached PDFs whose chunks took the page of a far-away repeat of a page's first line instead of the page's own place (#3880). ~keep
/// Invalidate cached PDFs whose content stream names its `/Filter` through an indirect reference, which was read undecoded and extracted as an empty page (#3938). ~keep
/// Invalidate cached PDFs whose diagonal watermark words entered table cells and switched off header-rule and column-rule analysis (#4257). ~keep
/// Invalidate cached PDFs that wrote a borderless table on a turned page twice, as prose and as a table, and stored its box off the page (#4313). ~keep
/// Invalidate cached PDFs whose text lost a font selected by an ExtGState, or by a `Tf` outside its text object on a page over 256 KiB, and OCR routing that missed small text set in such a font (#4296, #4298). ~keep
/// Invalidate cached PDFs whose forced OCR read a table's amount column apart from its row labels (#4258). ~keep
/// Invalidate cached PDFs whose line-numbered code listings ran together as one paragraph or were read as tables (#4260). ~keep
/// Invalidate cached results of user-password PDFs whose OCR, layout or page-limit reopen ran without the configured passwords (#4412). ~keep
/// Invalidate cached OCR results and PDFs that deskewed a page tilted by less than 1.5 degrees (#4043). ~keep
/// Invalidate cached PDFs that welded an unwitnessed `of` or `if` to a following `i`- or `l`-word, welded the space after a final `f` in monospace text, or read an untagged diagonal watermark as page text (#4254). ~keep
/// Invalidate cached PaddleOCR results for /Rotate pages, which now run on an upright raster (#4511). ~keep
/// Invalidate cached AsciiDoc tables whose row lines open with a cell specifier (3+|, h|, .2+|) (#4496). ~keep
/// Invalidate cached RST simple tables whose cells held non-ASCII text or ran past the last separator (#4485). ~keep
/// Invalidate cached Markdown chunks whose repeated table header was cut, missing or stale across a mid-row split (#4354). ~keep
/// Invalidate cached results from builds before the r2b extraction batch, whose output the batch changed (#4272). ~keep
/// Invalidate cached chunks whose heading path was resolved at plain offsets in a Markdown rendering, and LLM results the provider rejected permanently (#4452, #4467). ~keep
/// Invalidate cached OCR results and PDFs whose pages tilted under 1.5 degrees were left unrotated, which lost words (#4597). ~keep
/// Invalidate cached tables with no `has_header` or `cell_annotations`, and PDFs whose ruled band without a header row had its first data row rendered as one (#4265). ~keep
/// Invalidate cached PDFs whose AcroForm fields were stored without their page (#4349). ~keep
/// Invalidate cached results whose PDF/OCR result now carries typed per-page coordinate frames and whose OCR table boxes use the PDF page frame (#4265). ~keep
/// Invalidate cached PDFs whose placed pictures lost small labels when the stated resolution was near the OCR target (#4502). ~keep
/// Invalidate cached page content whose Markdown, HTML or Djot rendering now slices pages from one document rendering, changing list numbering and footnote definitions on multi-page results (#3880). ~keep
/// Invalidate cached PDFs whose pictures with two text sizes lost line ends, gained words the engine was unsure of, or had `ocr_elements` without the added labels (#4502). ~keep
/// Invalidate cached OCR results of scanned pages whose second read lost a heading inside a table's box (#4608). ~keep
/// Invalidate cached PDF results with document structure whose text runs lacked the colour and font annotations (#4520, #4521). ~keep
/// Invalidate cached OCR results and PDFs whose second read repeated words of the first (#4780), and PDFs that split a word cut by a hyphen at a column break (#4821). ~keep
/// Invalidate cached PDFs whose two-column pages were cut at different lines and whose equation number was a heading (#4549). ~keep
/// Invalidate cached spreadsheets whose formula metadata counted cell references from the first formula cell (#4840). ~keep
/// Invalidate cached spreadsheets that lost their short sheets when other sheets were far over the cell limit (#4837). ~keep
/// Invalidate cached KML and KMZ results whose structured output lacks the names of the data fields (#4835). ~keep
/// Invalidate cached spreadsheets whose external formula warning counted its cell from the start of the extracted table (#4845). ~keep
/// Invalidate cached RST and Markdown results whose table cells kept raw markup or lost links and code spans, and RST results whose comments below a list-item or field directive showed (#4850, #4858). ~keep
/// Invalidate cached PDFs whose turned CTM with a flipped Tm dropped a vertical pagination-tagged label in the page body (#4859). ~keep
/// Invalidate cached RST results that lacked the text on a directive's line, or that ended a comment or a directive in the wrong place (#4784), and those that read a line right under a simple table as a row, or whose plain text lacked the source line of a link target or the label of a citation (#4602). ~keep
/// Invalidate cached RST results that read a heading underlined with colons as text (#4839). ~keep
/// Invalidate cached OCR results of turned scans whose long first read was kept as noise (#4849). ~keep
/// Invalidate cached spreadsheets whose final view expanded far-apart cells into a dense table (#4869). ~keep
/// Invalidate cached PDFs that lost a vertical-writing text column near the left edge of its page (#4866). ~keep
/// Invalidate cached PDFs whose sideways line in a column gutter was measured by its flattened box and split the next column's sentence (#4864). ~keep
/// Invalidate cached OCR results of transparent images whose dark labels over transparent pixels stored as black were read as black on black (#4868). ~keep
/// Invalidate cached DOC results that lost table row ends or list bindings stored in the Data stream (#4861). ~keep
/// Invalidate cached DOC results that kept table rows together when Word stored row ends via sprmPTableProps (#4942). ~keep
/// Invalidate cached PDFs whose partial hidden text layer was not recovered with its headings and tables (#4812). ~keep
/// Invalidate cached OCR results of scanned tables whose unbinarized retry duplicated dot-leader rows (#4851). ~keep
/// Invalidate cached RST results that dropped a literal `..` line below a note in a list item or field (#4888). ~keep
/// Invalidate cached PDFs whose CNS-EUC-H or CNS-EUC-V text was decoded as Big5 (#4890). ~keep
/// Invalidate cached PDFs whose Form XObject `/BBox` clip judged a word after a leading `TJ` offset at the array origin instead of the moved pen (#4904). ~keep
/// Invalidate cached PDFs that lost a vertical-writing text column whose lower end fell past the page bottom or into the bottom margin (#4908). ~keep
/// Invalidate cached results whose forced-OCR request was served with the native text layer by a build without OCR support (#4880). ~keep
/// Invalidate cached OCR results of scanned pages whose unbinarized retry hid a whole second-read word behind a fragmented or weaker default-read box (#4910). ~keep
/// Invalidate cached OCR results of scanned pages that lost a printed line when the unbinarized retry added a word to it (#4949). ~keep
/// Invalidate cached PDFs whose hidden form-field widget values were printed or whose default-off optional-content layers rendered in Markdown, Djot, and HTML (#4924, #4940). ~keep
/// Invalidate cached PDFs whose vertical-writing columns were read in an order or joined in plain text by the column's lower end/length rather than its top and font size (#4944, #4945). ~keep
/// Invalidate cached spreadsheets whose final view padded or truncated sparse rows/columns by blank rendered cells or kept far-apart cells dense, and whose default view skipped tall sparse sheets (#4930, #4931, #4932). ~keep
/// Invalidate cached OCR results of scanned pages whose unbinarized retry printed a partial table row twice or kept a misread table cell label (#4946, #4950). ~keep
/// Invalidate cached PDFs whose hidden-layer structured output lost headings and tables or was read twice (#4926, #4933, #4934, #4935). ~keep
/// Invalidate cached PDFs whose scanned page kept a displaced invisible junk text layer instead of its OCR read (#4961). ~keep
/// Invalidate cached PDFs whose scanned layout-model footer was hidden when include_footers was true (#4947), and cached PDFs whose embedded-picture output dropped a faint line under Markdown, HTML or Djot (#4948). ~keep
/// Invalidate cached PDFs whose pages with a sideways stamp or gutter line ordered rotated spans by their painted lower edge or let a gutter line split a column (#4927, #4928). ~keep
/// Invalidate cached PDFs whose CNS-EUC-H or CNS-EUC-V unmapped or damaged codes printed raw characters or a made-up character (#4978). ~keep
/// Invalidate cached PDFs whose numbered math exercises in columns were reconstructed as a table instead of left to the math pass (#4969). ~keep
/// Invalidate cached PDFs whose clipped form lost a word after a glyph with no text, whose small `TJ` offset split a touching word, or whose spacing accent changed order (#4977). ~keep
/// Invalidate cached PDFs whose trailer literal /ID or in-place /Encrypt strings with non-UTF-8 bytes were lossily decoded before key derivation (#4980). ~keep
/// Invalidate cached OCR results of declined Plain pages that omitted a table's dropped section label or another line only the page elements held (#4971). ~keep
/// Invalidate cached PDFs that printed the words of a picture over a text layer a second time (#4897). ~keep
/// Invalidate cached tagged PDFs whose reading order or roles ignored marked-content streams and /RoleMap chains. ~keep
/// Invalidate cached PDFs whose layout reading order changed with the docling head and predecessor sorting. ~keep
/// Invalidate cached PDFs that extracted text from a hidden optional content group. ~keep
/// Invalidate cached PDFs whose scan text layer printed with glued words (#4803). ~keep
/// Invalidate cached PDFs that lacked the text under a layout artifact tag (#4796). ~keep
/// Invalidate cached PDFs whose list lines joined after an end mark, or whose custom markup format name gave text without headings, lists and tables (#4609). ~keep
/// Invalidate cached PDFs whose hidden text layer of one symbol was returned in place of the text of the page (#4720). ~keep
/// Invalidate cached PDF results that lacked the captions of push buttons (#4792). ~keep
/// Invalidate cached spreadsheets that cut a sparse sheet of up to a million positions at 1,000 rows or 50 columns (#4995). ~keep
/// Invalidate cached LaTeX tables that dropped empty cells and shifted later values left (#5011). ~keep
/// Invalidate cached Org tables whose row padding exceeded `security_limits.max_table_cells` (#5015). ~keep
/// Invalidate cached PDFs that dropped an Invisible-flagged widget value, dropped visible text when two optional-content groups shared a name, or printed a form-field value on a default-off layer (#4998, #4999, #5007). ~keep
/// Invalidate cached OCR results whose Markdown table cells misplaced or dropped inline marks beside a line break or script marker (#4992). ~keep
/// Invalidate cached PDFs whose inline image dictionary longer than 4,096 bytes was parsed (#5017). ~keep
/// Invalidate cached PDFs whose vertical-writing columns starting on one line were ordered left-to-right instead of right-to-left (#4944). ~keep
/// Invalidate cached results whose large scanned JPEG page was refused by the default image budget instead of read from source strips (#4991). ~keep
/// Invalidate cached RST results whose simple tables stopped at a blank line before their closing border and lost rows below it (#4823). ~keep
/// Invalidate cached PDFs whose word-list panels merged or whose prose split at a column break when a capitalised line decided the join (#4499). ~keep
/// Invalidate cached OCR results and PDFs whose unbinarized retry dropped repeated words on a split second-read line or joined OCR line words across a line break (#4993). ~keep
/// Invalidate cached PDFs that read single-glyph vertical-writing columns row by row, printed them twice as a table, or put two columns in one cell (#5046). ~keep
/// Invalidate cached PDFs whose tracked table cells drawn in one text run fused neighbouring numbers (#5036). ~keep
/// Invalidate cached PDFs that split a word from an accent at a word start, OCR results that dropped non-English prose lines, and OCR pictures with transparent white margins (#5028, #5030). ~keep
/// Invalidate cached OCR results and PDFs whose unbinarized retry replaced a right table word with a more confident misread or added fragments from a grainy scan (#5020, #5043). ~keep
/// Invalidate cached PDFs that ignored annotation entries given by reference. ~keep
/// Invalidate cached PDFs after ToUnicode and CID CMap parsing fixes. ~keep
/// Invalidate cached PDFs whose encrypted resource streams (palettes, ICC profiles, functions, shadings, CID CMaps) were read without decryption. ~keep
/// Invalidate cached PDFs that lost long show strings or repeated words, or gained an invented decimal point. ~keep
/// Invalidate cached PDFs that skipped inline annotations, lost encrypted files' clear-text metadata or misread `/Differences` names. ~keep
/// Invalidate cached PDFs whose inline images were truncated or whose LZW streams decoded short. ~keep
/// Invalidate cached PDFs read before damaged trailers, xref offsets, page trees, dictionaries and string escapes were tolerated. ~keep
/// Invalidate cached PDFs whose legacy CJK CMap text was split byte by byte, or whose page with a lost Type0 glyph was mixed with OCR text that recovered nothing. ~keep
/// Invalidate cached results of the `pdfium` PDF backend, whose library wrapper changed to `pdfium-render` 0.9.8 (#702). ~keep
/// Invalidate cached PDFs whose alphabetic page labels past 27 read `AB` instead of `BB`, or whose page labels were not bounded (#5058). ~keep
/// Invalidate cached OCR results of PDF pages that Linux fontconfig aliases drew in a symbol font. ~keep
/// Invalidate cached DOCX results damaged by a byte order mark on a part with another prefix than `w`, and office results that dropped parts stored as UTF-16 (#4929). ~keep
/// Invalidate cached PDFs whose word-spaced lines were split, whose hidden popups printed, or that review fixes to CMap, encryption, inline image and recovery parsing now read differently. ~keep
/// Invalidate cached PDFs whose rotated gutter votes, glyph-fragmentation checks, accent/script line spacing, overlapping labels, or vertical-writing paragraphs lost words (#5028). ~keep
/// Invalidate cached PDFs whose mixed horizontal/vertical writing frames were treated as one line or script, or whose rotated spans still contributed gutter or column evidence (#5028). ~keep
/// Invalidate cached Org tables that dropped empty cells and shifted later values left (#4996). ~keep
/// Invalidate cached LaTeX tables that split a cell at an escaped ampersand (#4997). ~keep
/// Invalidate cached pdfium-backend PDFs with U+FFFE, or a dropped hyphen under page margins, at line-end hyphens (#4902). ~keep
/// Invalidate cached DOC results that bound no list to negated sprmPIlfo values (#4894). ~keep
/// Invalidate cached RST tables that dropped empty cells, shifted later values left or ended at a bare list-table dash. ~keep
/// Invalidate cached PDFs whose table cells lost digits or nil markers, took in a caption or scattered turned text, whose hyphenated or right-to-left words joined wrongly, whose visible soft hyphens were deleted, or whose right-to-left columns read left first. ~keep
/// Invalidate cached OCR results whose German, Polish or other-language lines the dictionary-noise filter removed below the English confidence floor (#5028). ~keep
/// Invalidate cached PDFs whose tagged tables lost a column because the tags left out the empty cells (#4856). ~keep
/// Invalidate cached OCR results and PDFs whose transparent pictures with dark and light ink lack the words that only white or black shows (#4937). ~keep
/// Invalidate cached PDFs that lacked a layout-tagged line number in a page margin (#5021). ~keep
/// Invalidate cached PDFs that printed only the hidden text layer of a scanned table page (#4994). ~keep
/// Invalidate cached OCR results of scanned pages with two turned tables that printed noise instead of the tables (#4679). ~keep
/// Invalidate cached PDFs whose characters after a `TJ` offset in vertical writing were placed with the horizontal scaling applied. ~keep
/// Invalidate cached JATS, DocBook and FictionBook tables that lost their self-closed empty cells. ~keep
/// Invalidate cached emails whose inlined attachments were escaped twice, OPML results without outline notes, PDF chunks with a wrong or missing page number, skewed PDF rows with split words, powers on a split decimal base, PDF hierarchies that were turned off, and element-based plain PDF results without headings (#961), or whose words OCR misread were not repaired from the text layer in builds without PaddleOCR (#5145), or whose turned labels mixed into level lines (#5117), or that kept misread source words in structured formats (#5107), or OCR pages that printed table rows twice, HTML and EPUB results with misplaced or undecoded links, or RST results without link addresses. ~keep
/// Invalidate cached results keyed without OCR security limits or the feature set of the build or cut short by a missing runtime dependency or a document limit (#5065, #5067, #5069), and PPTX slide order, spreadsheet time rounding, WordPerfect, LaTeX table row, email attachment, OPML note, PDF chunk page, skewed PDF row and PDF heading output from before (#5049, #4962, #4863, #5100, #961). ~keep
/// Invalidate cached URL, PDF, OCR, email, archive, EPUB, Office, OpenDocument, iWork, HWP, markup and LaTeX results, and redacted, chunked, rendered, token-reduced, summarized, keyword, quality-score, embedding, late-interaction and transcription output, that differ from the current extraction, including chunk pages, headings and node ids, table representation, OCR preprocessing and languages, render warnings and the optional-read limit (#5074, #5077, #5095, #5121). ~keep
pub(crate) const CACHE_SCHEMA_VERSION: u32 = 230;

/// Number of hex characters in the cache version tag.
const VERSION_TAG_HEX_LEN: usize = 8;

/// The version tag of this build's cache entries: 8 hex characters, constant for one binary.
///
/// A [`CacheBackend`](crate::engine::seams::CacheBackend) that keys its own entries mixes this
/// in. It changes with the crate version, the cache schema version, the build id (when known),
/// the enabled feature set and the debug/release profile.
#[cfg_attr(alef, alef(skip))]
pub fn cache_version_tag() -> &'static str {
    static TAG: std::sync::OnceLock<String> = std::sync::OnceLock::new();

    TAG.get_or_init(|| {
        let mut hasher = blake3::Hasher::new();
        hasher.update(env!("CARGO_PKG_VERSION").as_bytes());
        hasher.update(b"\x00");
        hasher.update(&CACHE_SCHEMA_VERSION.to_le_bytes());
        hasher.update(b"\x00");
        hasher.update(env!("XBERG_BUILD_ID").as_bytes());
        hasher.update(b"\x00");
        hasher.update(env!("XBERG_FEATURE_HASH").as_bytes());
        hasher.update(b"\x00");
        hasher.update(&[cfg!(debug_assertions) as u8]);
        hex::encode(&hasher.finalize().as_bytes()[..VERSION_TAG_HEX_LEN / 2])
    })
    .as_str()
}

/// Prefix `cache_key` with the cache-key version tag (see [`cache_version_tag`]).
///
/// The result stays a single safe filename component: the tag is hex, and the
/// separator is `-`, so `Path::file_stem` on `<tag>-<key>.msgpack` round-trips
/// back to the versioned key.
pub(crate) fn versioned_cache_key(cache_key: &str) -> String {
    format!("{}-{}", cache_version_tag(), cache_key)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The generation of main when the provider resolver merged. Another change that bumps the generation
    /// moves this number up in the same commit. ~keep
    const MAIN_GENERATION_AT_MERGE: u32 = 76;

    // The provider resolver made results cached before it unreachable (#3725, #3726, #3730). A generation
    // that does not pass the one of main serves them again. ~keep
    #[test]
    fn the_cache_generation_passes_the_one_main_had_when_the_provider_resolver_merged() {
        // `black_box` keeps the comparison a runtime check: a constant assertion is a lint error. ~keep
        let generation = std::hint::black_box(CACHE_SCHEMA_VERSION);
        assert!(generation > MAIN_GENERATION_AT_MERGE, "generation was {generation}");
    }

    #[test]
    fn tag_is_eight_lowercase_hex_characters() {
        let tag = cache_version_tag();
        assert_eq!(tag.len(), VERSION_TAG_HEX_LEN, "tag was {tag:?}");
        assert!(
            tag.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "tag was {tag:?}"
        );
    }

    #[test]
    fn tag_is_stable_across_calls() {
        assert_eq!(cache_version_tag(), cache_version_tag());
    }

    #[test]
    fn versioned_key_prefixes_the_tag_and_preserves_the_key() {
        let versioned = versioned_cache_key("deadbeefdeadbeefdeadbeefdeadbeef");
        assert_eq!(
            versioned,
            format!("{}-deadbeefdeadbeefdeadbeefdeadbeef", cache_version_tag())
        );
        assert!(versioned.ends_with("-deadbeefdeadbeefdeadbeefdeadbeef"));
    }

    #[test]
    fn versioned_key_is_deterministic_for_equal_keys_and_distinct_for_different_keys() {
        assert_eq!(versioned_cache_key("aaaa"), versioned_cache_key("aaaa"));
        assert_ne!(versioned_cache_key("aaaa"), versioned_cache_key("bbbb"));
    }

    #[test]
    fn versioned_key_stays_a_single_path_component() {
        let versioned = versioned_cache_key("deadbeef");
        assert!(!versioned.contains('/'), "{versioned}");
        assert!(!versioned.contains('\\'), "{versioned}");
        assert_eq!(
            std::path::Path::new(&format!("{versioned}.msgpack"))
                .file_stem()
                .and_then(|s| s.to_str()),
            Some(versioned.as_str()),
            "file_stem must round-trip back to the versioned key"
        );
    }

    /// Recomputes the tag the way [`cache_version_tag`] does, but with every input
    /// parameterised so the tests below can vary one field at a time.
    ///
    /// Kept in lock-step with `cache_version_tag`'s hasher calls deliberately, not
    /// derived from it, so a future edit to one and not the other is caught by
    /// `helper_matches_the_real_derivation_for_this_process` failing rather than
    /// both drifting together unnoticed.
    fn tag_for(
        crate_version: &str,
        schema_version: u32,
        build_id: &str,
        feature_hash: &str,
        debug_profile: bool,
    ) -> String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(crate_version.as_bytes());
        hasher.update(b"\x00");
        hasher.update(&schema_version.to_le_bytes());
        hasher.update(b"\x00");
        hasher.update(build_id.as_bytes());
        hasher.update(b"\x00");
        hasher.update(feature_hash.as_bytes());
        hasher.update(b"\x00");
        hasher.update(&[debug_profile as u8]);
        hex::encode(&hasher.finalize().as_bytes()[..VERSION_TAG_HEX_LEN / 2])
    }

    /// Confirms `tag_for` above is not a hand-derivation that has drifted from the
    /// real one: fed this process's own compile-time constants, it must reproduce
    /// exactly what `cache_version_tag()` returns.
    #[test]
    fn helper_matches_the_real_derivation_for_this_process() {
        let reproduced = tag_for(
            env!("CARGO_PKG_VERSION"),
            CACHE_SCHEMA_VERSION,
            env!("XBERG_BUILD_ID"),
            env!("XBERG_FEATURE_HASH"),
            cfg!(debug_assertions),
        );
        assert_eq!(reproduced, cache_version_tag());
    }

    /// Guards the whole point of #206: a different schema generation must not be
    /// able to collide with the current one.
    #[test]
    fn bumping_the_schema_version_changes_the_tag() {
        let current = tag_for(env!("CARGO_PKG_VERSION"), CACHE_SCHEMA_VERSION, "", "", false);
        let bumped = tag_for(env!("CARGO_PKG_VERSION"), CACHE_SCHEMA_VERSION + 1, "", "", false);
        assert_ne!(current, bumped, "a schema bump must invalidate old entries");
    }

    /// Guards a plain crate-version bump the same way.
    #[test]
    fn bumping_the_crate_version_changes_the_tag() {
        let current = tag_for(env!("CARGO_PKG_VERSION"), CACHE_SCHEMA_VERSION, "", "", false);
        let other = tag_for("0.0.0-test", CACHE_SCHEMA_VERSION, "", "", false);
        assert_ne!(current, other, "a crate version bump must invalidate old entries");
    }

    /// ★ Scope of this test and the two below: they prove the *mixing formula* in
    /// [`cache_version_tag`] is sensitive to `XBERG_BUILD_ID` and to the
    /// debug/release profile bit — i.e. if `build.rs` ever does produce two
    /// different `XBERG_BUILD_ID` values, or two builds ever do differ in profile,
    /// the resulting tags are guaranteed to differ too.
    ///
    /// They do NOT prove that two separately compiled binaries actually receive
    /// different `XBERG_BUILD_ID` values in practice. That is a property of
    /// `build.rs`'s `build_id` function plus the git/CI state at build time — a
    /// single `cargo test` process only ever observes its own one compiled value
    /// of `env!("XBERG_BUILD_ID")`, so no in-process test can exercise "two builds"
    /// for real. Verifying that requires building twice (e.g. once on a commit,
    /// once after an uncommitted edit, or once with `XBERG_BUILD_ID` set and once
    /// without) and diffing the resulting tags or on-disk cache filenames — left
    /// for a manual check, not simulated here.
    #[test]
    fn different_build_ids_produce_different_tags() {
        let a = tag_for(
            env!("CARGO_PKG_VERSION"),
            CACHE_SCHEMA_VERSION,
            "sha-aaaaaaaa",
            "",
            false,
        );
        let b = tag_for(
            env!("CARGO_PKG_VERSION"),
            CACHE_SCHEMA_VERSION,
            "sha-bbbbbbbb",
            "",
            false,
        );
        assert_ne!(a, b, "two builds with different build ids must not share cache entries");
    }

    #[test]
    fn different_feature_sets_produce_different_tags() {
        let a = tag_for(
            env!("CARGO_PKG_VERSION"),
            CACHE_SCHEMA_VERSION,
            "sha",
            "aaaaaaaa",
            false,
        );
        let b = tag_for(
            env!("CARGO_PKG_VERSION"),
            CACHE_SCHEMA_VERSION,
            "sha",
            "bbbbbbbb",
            false,
        );
        assert_ne!(a, b, "two builds with different features must not share cache entries");
    }

    /// See the scope note on `different_build_ids_produce_different_tags` — same
    /// caveat applies: this proves the formula reacts to the profile bit, not that
    /// a debug and a release binary observably diverge in output.
    #[test]
    fn debug_and_release_profiles_produce_different_tags_for_the_same_build_id() {
        let debug = tag_for(
            env!("CARGO_PKG_VERSION"),
            CACHE_SCHEMA_VERSION,
            "sha-cccccccc",
            "",
            true,
        );
        let release = tag_for(
            env!("CARGO_PKG_VERSION"),
            CACHE_SCHEMA_VERSION,
            "sha-cccccccc",
            "",
            false,
        );
        assert_ne!(
            debug, release,
            "a debug and a release binary at the same commit must not share cache entries"
        );
    }

    // Two builds that both land on the empty-`XBERG_BUILD_ID` fallback (no git
    // metadata, no override — a Docker build context per `.dockerignore`, or a
    // crates.io/docs.rs tarball build) collide on that field by construction:
    // `tag_for` is a pure function of its four arguments, so equal arguments
    // always give equal output. That collision is the deliberate, documented
    // degradation described in the module doc, not a bug this suite needs to
    // re-prove — asserting `tag_for(v, s, "", false) == tag_for(v, s, "", false)`
    // would only restate that a function is deterministic. What the module doc
    // promises instead is that this case is *safe* to collide on: crates.io
    // tarballs are immutable per version, so two builds landing here really do
    // share identical source. That claim is about crates.io's guarantees, not
    // this hasher, and isn't something a unit test in this file can check.

    /// Committed expected extraction output: the golden Markdown that `tests/pdf_regression_pages.rs`
    /// compares each regression page against.
    const GOLDEN_OUTPUT_DIR: &str = "tests/fixtures/pdf/regression_pages";

    /// Below the snapshot count; fewer means the read found the wrong set or none.
    const MIN_GOLDEN_OUTPUTS: usize = 300;

    /// `(CACHE_SCHEMA_VERSION, golden_output_hash)` pairs, oldest first. When the golden outputs
    /// change, bump `CACHE_SCHEMA_VERSION` and append a pair; never edit an existing one.
    const GOLDEN_OUTPUT_HASHES: &[(u32, &str)] = &[
        (42, "8927c55289a5e29433c45f9db3292eb0b54708f441e5b1748e9c7c6d91017c0d"),
        (44, "b54680106b4902c0de2a5fcb5e61e71277c586a818e8aca53ec761f8002e5494"),
        (48, "6e84b52004cd29017c887ab32a0c53abf18f061bceb5d9dbc1300da4c9c074f6"),
        (59, "61323eb80272c0a89aedc475b07a8e87d3172b4b235f1152a10fc97275a1f463"),
        (61, "1ba1673b7d7b53d7c6f623bc41ff0ac024e91b075ba6bc2b1e7595502e417f06"),
        (62, "928fdb28f0b2840cb71f5f97a3c8fb1a6a84b72b2de391bfd749e3f03456332a"),
        (71, "49cdd7d0f35cdcfacfe45c06413467c7eaee34f30f971c6bb41cad5280a03aeb"),
        (73, "66e5f05c037a997b787405f48ecfbb0aa1ca5824905051a39551bcb6378e5cf5"),
        (76, "462c88c96a599dc6dc3ca3bdacd2cae396c60998eddfa9e2a405fe6bd2d7c047"),
        (77, "66bdffceb90e0860144e5b26954c6e1f518b97853421f1e8f3e0dadde17dea6b"),
        (81, "133b6c8afcf7225f88b56f91ad54d7e71d05a3db2a4df94de773242a004e827b"),
        (82, "c0eae279652bcc98f413380f34f3e3a30dfcbc3eb26477f17e329c85be9f6952"),
        (86, "4f16378c14d43385765ad67eae25fdcf3fdb7b6205c87d4cf41a3c81b1ccac8b"),
        (87, "5a16f5654f33c664164a2e46d60f3d6a6a0b04538e6016c9a0bc5cc90055f133"),
        (88, "111ea6a196cde2c689dbc97fb8a919229e0edb68f8688560521ff04fa6b1cbb3"),
        (89, "ac23140f891d32522280fbb930a8708b83a4af41d7b2f1ba536b4afd39b52333"),
        (96, "73e6b98bee12937840ea4aa98eecd7d0ac3112d6c63af05d2c12cade0b64658b"),
        (106, "9053c2447d1dd4803eeeb003ec997c77aca1961f9c7bd3522846d15eccc78d00"),
        (124, "b8fa28e0e2afc5a3df97ac050ca10a243b8e03f8db82cb45c270085e94f61a23"),
        (132, "d70bcc46a1580a51536b127cce32359326f0e8074cd6a6fc0be1f0a12699cde4"),
        (133, "ef8cbb5e0ea2bb00e6504d5700eacb56b16b322477d3b7db19e2b8dd388d23eb"),
        (137, "0366676bd5b8dcd0f1aae7a49d07da0d6f203611d7851d3d3ff114db9b154386"),
        (166, "f2fdd36791b2e5a399358a971420762591daf1155902f88546c8e31b8477bd41"),
        (167, "f6a5fc88bab9bbb034833a57d1384005cddfcb6cd025d851c917b92a453d1a70"),
        (172, "e58154fc88f374dfa084b51882a096ba8bc6686123797b81bf3de67b1d573fcc"),
        (183, "4031fd9ba18d2e7266bfbd1473cbb3c2b521447f82dd2567c0fce348dd04a688"),
        (223, "ea32a79efa6c1c5b1c16963e09929fe7102cd9aee07f762c5020d84aa5a2f30a"),
        (230, "249a5ad036d49350651a1cdf4b71bba3ea23e474a096ef844bcfe4ed9952bdde"),
    ];

    /// `/// Invalidate` lines minus `CACHE_SCHEMA_VERSION` when this check landed: earlier bumps
    /// added several lines or none. From then on each bump adds exactly one line.
    const INVALIDATE_LINES_OVER_VERSION: i64 = 15;

    /// Removes the `\r` of every `\r\n`, so a checkout with `core.autocrlf` hashes as LF.
    fn crlf_to_lf(bytes: &[u8]) -> Vec<u8> {
        bytes
            .iter()
            .enumerate()
            .filter(|&(i, &byte)| !(byte == b'\r' && bytes.get(i + 1) == Some(&b'\n')))
            .map(|(_, &byte)| byte)
            .collect()
    }

    /// SHA-256 over the golden outputs sorted by file name, each framed as the little-endian `u64`
    /// length and bytes of its name, then of its LF-normalized content. Returns the file count too.
    fn golden_output_hash() -> (usize, String) {
        use sha2::{Digest, Sha256};

        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(GOLDEN_OUTPUT_DIR);
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
            .map(|entry| entry.unwrap_or_else(|e| panic!("read {}: {e}", dir.display())).path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
            .map(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_else(|| panic!("non-UTF-8 golden output name {}", path.display()))
                    .to_owned()
            })
            .collect();
        names.sort();

        let mut hasher = Sha256::new();
        for name in &names {
            let path = dir.join(name);
            let content = crlf_to_lf(&std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display())));
            hasher.update((name.len() as u64).to_le_bytes());
            hasher.update(name.as_bytes());
            hasher.update((content.len() as u64).to_le_bytes());
            hasher.update(&content);
        }
        (names.len(), hex::encode(hasher.finalize()))
    }

    /// #3946: a change of committed extraction output must come with a cache version bump.
    #[test]
    fn golden_output_change_requires_a_pinned_cache_version_bump() {
        let (count, hash) = golden_output_hash();
        assert!(
            count >= MIN_GOLDEN_OUTPUTS,
            "hashed {count} golden outputs in {GOLDEN_OUTPUT_DIR}, expected at least {MIN_GOLDEN_OUTPUTS}"
        );
        let &(pinned_version, pinned_hash) = GOLDEN_OUTPUT_HASHES.last().expect("at least one pinned pair");
        assert_eq!(
            hash, pinned_hash,
            "the expected extraction output in {GOLDEN_OUTPUT_DIR} changed since CACHE_SCHEMA_VERSION \
             {pinned_version}, so cached results from before the change would still be served. Bump \
             CACHE_SCHEMA_VERSION in src/cache/version.rs, add a `/// Invalidate cached ... (#issue). ~keep` \
             line above it, and append `(<new version>, \"{hash}\")` to GOLDEN_OUTPUT_HASHES"
        );
    }

    /// A pinned pair cannot record a new hash without a new version, nor a version not yet bumped.
    #[test]
    fn golden_output_hashes_advance_with_the_cache_version() {
        for pair in GOLDEN_OUTPUT_HASHES.windows(2) {
            let ((older_version, older_hash), (newer_version, newer_hash)) = (pair[0], pair[1]);
            assert!(
                newer_version > older_version,
                "GOLDEN_OUTPUT_HASHES must pair each new hash with a bumped CACHE_SCHEMA_VERSION: \
                 {newer_version} follows {older_version}"
            );
            assert_ne!(
                older_hash, newer_hash,
                "GOLDEN_OUTPUT_HASHES entry {newer_version} repeats the hash of {older_version}"
            );
        }
        let &(pinned_version, _) = GOLDEN_OUTPUT_HASHES.last().expect("at least one pinned pair");
        assert!(
            pinned_version <= CACHE_SCHEMA_VERSION,
            "GOLDEN_OUTPUT_HASHES pins version {pinned_version}, but CACHE_SCHEMA_VERSION is \
             {CACHE_SCHEMA_VERSION}: bump the constant, never lower it"
        );
    }

    /// A bump without an `Invalidate` doc line, or a doc line without a bump, fails here.
    #[test]
    fn every_cache_version_bump_adds_one_invalidate_line() {
        let lines = include_str!("version.rs")
            .lines()
            .filter(|line| line.starts_with("/// Invalidate"))
            .count();
        let lines = i64::try_from(lines).expect("line count fits i64");
        assert_eq!(
            lines - i64::from(CACHE_SCHEMA_VERSION),
            INVALIDATE_LINES_OVER_VERSION,
            "CACHE_SCHEMA_VERSION is {CACHE_SCHEMA_VERSION} with {lines} `/// Invalidate` lines: each bump \
             adds exactly one `/// Invalidate cached ... (#issue). ~keep` line above the constant"
        );
    }
}

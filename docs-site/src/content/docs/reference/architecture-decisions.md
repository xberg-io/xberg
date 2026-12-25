---
title: "Architecture Decisions"
---

xberg records its lasting decisions as MADR architecture decision records in
[`adrs/`](https://github.com/xberg-io/xberg/tree/main/adrs), checked by
[adrlint](https://github.com/Goldziher/adrlint). An accepted record is not edited: a later decision supersedes or
amends it. Organization-wide decisions live in the
[org decision log](https://github.com/xberg-io/agent-conventions/blob/main/docs/adr-index.md) and are cited, not
repeated, here. This index sits outside `adrs/` because adrlint lints every Markdown file in the log; add a row in the
same change as a new record.

| ADR | Title | Status | Date |
|-----|-------|--------|------|
| [0000](https://github.com/xberg-io/xberg/blob/main/adrs/0000-record-architecture-decisions.md) | Record architecture decisions | accepted | 2026-10-30 |
| [0001](https://github.com/xberg-io/xberg/blob/main/adrs/0001-synchronous-extraction-paths-on-wasm.md) | Synchronous extraction paths on WASM | accepted | 2025-12-13 |
| [0002](https://github.com/xberg-io/xberg/blob/main/adrs/0002-pure-rust-native-pdf-engine-by-default.md) | Pure-Rust native PDF engine by default | accepted | 2026-08-19 |
| [0003](https://github.com/xberg-io/xberg/blob/main/adrs/0003-java-on-panama-ffm-jni-only-for-kotlin-android.md) | Java on Panama FFM, JNI only for Kotlin Android | accepted | 2026-05-15 |
| [0004](https://github.com/xberg-io/xberg/blob/main/adrs/0004-rust-only-engine-seams-for-the-enterprise-boundary.md) | Rust-only engine seams for the enterprise boundary | accepted | 2026-06-29 |
| [0005](https://github.com/xberg-io/xberg/blob/main/adrs/0005-engine-neutral-inference-seam-over-ort-and-tract.md) | Engine-neutral inference seam over ORT and tract | accepted | 2026-07-19 |
| [0006](https://github.com/xberg-io/xberg/blob/main/adrs/0006-bundle-regular-and-bold-latin-fallback-faces-on-all-targets.md) | Bundle regular and bold Latin fallback faces on all targets | accepted | 2026-11-05 |
| [0007](https://github.com/xberg-io/xberg/blob/main/adrs/0007-qualify-windows-wheels-in-isolated-userspace-without-global-vc-runtime.md) | Qualify Windows wheels in isolated userspace without global VC runtime | accepted | 2026-11-05 |
| [0008](https://github.com/xberg-io/xberg/blob/main/adrs/0008-scope-cacheability-to-one-extraction-operation.md) | Scope cacheability to one extraction operation | accepted | 2026-11-05 |
| [0009](https://github.com/xberg-io/xberg/blob/main/adrs/0009-preserve-certified-painted-pdf-cells-when-text-has-decorative-paint.md) | Preserve certified painted PDF cells when text has decorative paint | accepted | 2026-11-05 |
| [0010](https://github.com/xberg-io/xberg/blob/main/adrs/0010-reuse-immutable-windows-wheels-for-isolated-qualification.md) | Reuse immutable Windows wheels for isolated qualification | accepted | 2026-11-05 |
| [0011](https://github.com/xberg-io/xberg/blob/main/adrs/0011-carry-per-input-pdf-layout-options-in-an-additive-batch-input.md) | Carry per-input PDF layout options in an additive batch input | superseded by ADR-0050 | 2026-11-05 |
| [0012](https://github.com/xberg-io/xberg/blob/main/adrs/0012-expose-source-proven-pdf-layout-text-through-an-opt-in-rust-result.md) | Expose source-proven PDF layout text through an opt-in Rust result | accepted | 2026-11-05 |
| [0013](https://github.com/xberg-io/xberg/blob/main/adrs/0013-scope-pdf-image-placement-evidence-to-one-extraction.md) | Scope PDF image placement evidence to one extraction | accepted | 2026-11-06 |
| [0014](https://github.com/xberg-io/xberg/blob/main/adrs/0014-gate-khmer-numeric-recovery-on-locally-provisioned-models.md) | Gate Khmer numeric recovery on locally provisioned models | accepted | 2026-11-10 |
| [0015](https://github.com/xberg-io/xberg/blob/main/adrs/0015-publish-the-encoder-enabled-elixir-nif-under-gpl-3-0-or-later.md) | Publish the encoder-enabled Elixir NIF under GPL-3.0-or-later with a written source offer | superseded by ADR-0024 | 2026-11-21 |
| [0016](https://github.com/xberg-io/xberg/blob/main/adrs/0016-link-the-windows-libheif-decoders-dynamically-to-meet-lgpl-3-0.md) | Link the Windows libheif decoders dynamically to meet LGPL-3.0 | superseded by ADR-0024 | 2026-11-21 |
| [0017](https://github.com/xberg-io/xberg/blob/main/adrs/0017-load-onnx-runtime-on-first-model-use-in-the-cli-release-builds.md) | Load ONNX Runtime on first model use in the CLI release builds | accepted | 2026-11-26 |
| [0018](https://github.com/xberg-io/xberg/blob/main/adrs/0018-reuse-verified-onnx-runtime-optimised-graphs-across-cold-starts.md) | Reuse verified ONNX Runtime optimised graphs across cold starts | proposed | 2026-11-26 |
| [0019](https://github.com/xberg-io/xberg/blob/main/adrs/0019-open-libheif-on-first-heif-decode-in-the-unix-cli-release-builds.md) | Open libheif on first HEIF decode in the Unix CLI release builds | superseded by ADR-0024 | 2026-11-26 |
| [0020](https://github.com/xberg-io/xberg/blob/main/adrs/0020-lay-out-the-cli-release-binaries-with-a-training-run-linker-order-file.md) | Lay out the CLI release binaries with a training-run linker order file | accepted | 2026-11-26 |
| [0021](https://github.com/xberg-io/xberg/blob/main/adrs/0021-map-large-blocks-directly-in-the-macos-cli.md) | Map large blocks directly in the macOS CLI | accepted | 2026-11-26 |
| [0022](https://github.com/xberg-io/xberg/blob/main/adrs/0022-give-the-macos-cli-one-malloc-magazine-from-its-launchers.md) | Give the macOS CLI one malloc magazine from its launchers | accepted | 2026-11-26 |
| [0023](https://github.com/xberg-io/xberg/blob/main/adrs/0023-make-the-tesseract-model-set-configurable-with-per-set-caches.md) | Make the Tesseract model set configurable with per-set caches | accepted | 2026-11-26 |
| [0024](https://github.com/xberg-io/xberg/blob/main/adrs/0024-decode-heif-heic-and-avif-with-the-pure-rust-heifer-crate.md) | Decode HEIF, HEIC and AVIF with the pure-Rust heifer crate | accepted | 2026-12-01 |
| [0025](https://github.com/xberg-io/xberg/blob/main/adrs/0025-drop-intel-macos-support-and-raise-the-onnx-runtime-floor-to-1-24.md) | Drop Intel macOS support and raise the ONNX Runtime floor to 1.24 | accepted | 2026-12-04 |
| [0026](https://github.com/xberg-io/xberg/blob/main/adrs/0026-detect-national-identifiers-with-generic-pii-categories-and-clean-room.md) | Detect national identifiers with generic PII categories and clean-room validators | accepted | 2026-12-04 |
| [0027](https://github.com/xberg-io/xberg/blob/main/adrs/0027-scope-cad-support-to-handwritten-dxf-text-extraction.md) | Scope CAD support to handwritten DXF text extraction | accepted | 2026-12-05 |
| [0028](https://github.com/xberg-io/xberg/blob/main/adrs/0028-recognize-full-page-handwriting-by-segmenting-lines-for-a-line-recognizer.md) | Recognize full-page handwriting by segmenting lines for a line recognizer | proposed | 2026-12-05 |
| [0029](https://github.com/xberg-io/xberg/blob/main/adrs/0029-serve-models-from-a-read-only-store-and-persist-their-verification.md) | Serve models from a read-only store and persist their verification | accepted | 2026-12-12 |
| [0030](https://github.com/xberg-io/xberg/blob/main/adrs/0030-let-pushes-add-corpus-findings-and-nightly-reports-reconcile-them.md) | Let pushes add corpus findings and nightly reports reconcile them | accepted | 2026-12-17 |
| [0031](https://github.com/xberg-io/xberg/blob/main/adrs/0031-support-a-named-list-of-rust-paths-outside-the-crate-root.md) | Support a named list of Rust paths outside the crate root | accepted | 2026-12-16 |
| [0032](https://github.com/xberg-io/xberg/blob/main/adrs/0032-read-ifc-and-step-with-a-handwritten-part-21-lexer-and-gml-with-roxmltree.md) | Read IFC and STEP with a handwritten Part 21 lexer and GML with roxmltree | accepted | 2026-12-19 |
| [0033](https://github.com/xberg-io/xberg/blob/main/adrs/0033-expose-a-bounded-single-page-pdf-render-worker-entry-point.md) | Expose a bounded single-page PDF render worker entry point | accepted | 2026-12-15 |
| [0034](https://github.com/xberg-io/xberg/blob/main/adrs/0034-expose-a-bounded-open-once-pdf-raster-session.md) | Expose a bounded open-once PDF raster session | accepted | 2026-12-16 |
| [0035](https://github.com/xberg-io/xberg/blob/main/adrs/0035-expose-typed-per-page-coordinate-frames.md) | Expose typed per-page coordinate frames | accepted | 2026-12-20 |
| [0036](https://github.com/xberg-io/xberg/blob/main/adrs/0036-pin-the-swift-bundle-before-creating-the-release-tag.md) | Pin the Swift bundle before creating the release tag | accepted | 2026-12-24 |
| [0037](https://github.com/xberg-io/xberg/blob/main/adrs/0037-require-a-green-dry-run-of-the-same-commit-before-publishing.md) | Require a green dry run of the same commit before publishing | accepted | 2026-12-24 |
| [0038](https://github.com/xberg-io/xberg/blob/main/adrs/0038-declare-the-rust-version-the-toolchain-builds-with.md) | Declare the Rust version the toolchain builds with | accepted | 2026-12-24 |
| [0039](https://github.com/xberg-io/xberg/blob/main/adrs/0039-run-the-feature-matrix-as-a-local-gate-that-ci-reads-from-the-same-file.md) | Run the feature matrix as a local gate that CI reads from the same file | accepted | 2026-12-24 |
| [0040](https://github.com/xberg-io/xberg/blob/main/adrs/0040-keep-a-draft-release-on-re-run-and-never-replace-a-published-asset.md) | Keep a draft release on re-run and never replace a published asset | accepted | 2026-12-24 |
| [0041](https://github.com/xberg-io/xberg/blob/main/adrs/0041-fail-the-helm-render-for-configurations-that-cannot-start-or-scale.md) | Fail the Helm render for configurations that cannot start or scale | accepted | 2026-12-24 |
| [0042](https://github.com/xberg-io/xberg/blob/main/adrs/0042-run-every-image-and-the-helm-chart-as-uid-and-gid-10001.md) | Run every image and the Helm chart as UID and GID 10001 | accepted | 2026-12-24 |
| [0045](https://github.com/xberg-io/xberg/blob/main/adrs/0045-treat-the-helper-crates-as-implementation-detail-of-xberg.md) | Treat the helper crates as implementation detail of xberg | accepted | 2026-12-24 |
| [0046](https://github.com/xberg-io/xberg/blob/main/adrs/0046-keep-extractors-to-documentextractor-implementations-and-parsers-in-extraction.md) | Keep extractors to DocumentExtractor implementations and parsers in extraction | proposed | 2026-12-24 |
| [0047](https://github.com/xberg-io/xberg/blob/main/adrs/0047-walk-native-pdf-content-streams-through-one-visitor.md) | Walk native PDF content streams through one visitor | accepted | 2026-12-24 |
| [0048](https://github.com/xberg-io/xberg/blob/main/adrs/0048-keep-native-pdf-resource-limits-in-one-per-document-type.md) | Keep native PDF resource limits in one per-document type | accepted | 2026-12-24 |
| [0049](https://github.com/xberg-io/xberg/blob/main/adrs/0049-support-a-small-public-facade-in-xberg-native-pdf.md) | Support a small public facade in xberg-native-pdf | accepted | 2026-12-24 |
| [0050](https://github.com/xberg-io/xberg/blob/main/adrs/0050-carry-per-input-options-on-extractinput.md) | Carry per-input options on ExtractInput | accepted | 2026-12-24 |
| [0051](https://github.com/xberg-io/xberg/blob/main/adrs/0051-publish-the-caller-config-policy-at-core-config-policy.md) | Publish the caller-config policy at core::config::policy | accepted | 2026-12-24 |
| [0052](https://github.com/xberg-io/xberg/blob/main/adrs/0052-keep-per-call-runtime-state-out-of-extractionconfig.md) | Keep per-call runtime state out of ExtractionConfig | accepted | 2026-12-24 |
| [0053](https://github.com/xberg-io/xberg/blob/main/adrs/0053-keep-only-the-1-x-read-keys-the-changelog-promises.md) | Keep only the 1.x read keys the changelog promises | accepted | 2026-12-24 |
| [0054](https://github.com/xberg-io/xberg/blob/main/adrs/0054-give-each-engine-its-own-plugin-set.md) | Give each engine its own plugin set | accepted | 2026-12-25 |
| [0055](https://github.com/xberg-io/xberg/blob/main/adrs/0055-route-in-core-llm-calls-through-an-injectable-llmclient-transport.md) | Route in-core LLM calls through an injectable LlmClient transport | accepted | 2026-12-25 |
| [0056](https://github.com/xberg-io/xberg/blob/main/adrs/0056-pass-a-structured-cache-key-through-cachebackend.md) | Pass a structured cache key through CacheBackend | accepted | 2026-12-25 |
| [0057](https://github.com/xberg-io/xberg/blob/main/adrs/0057-render-structured-extraction-pages-through-the-bounded-pdf-session.md) | Render structured-extraction pages through the bounded PDF session | accepted | 2026-12-25 |
| [0058](https://github.com/xberg-io/xberg/blob/main/adrs/0058-build-onnx-runtime-sessions-with-one-recipe-and-never-replace-an-explicit.md) | Build ONNX Runtime sessions with one recipe and never replace an explicit provider | accepted | 2026-12-25 |
| [0059](https://github.com/xberg-io/xberg/blob/main/adrs/0059-keep-one-model-registry-one-hugging-face-resolver-and-one-offline-switch.md) | Keep one model registry, one Hugging Face resolver and one offline switch | accepted | 2026-12-25 |
| [0060](https://github.com/xberg-io/xberg/blob/main/adrs/0060-the-disk-cache-is-a-cachebackend-adapter-and-result-caching-is-opt-in.md) | The disk cache is a CacheBackend adapter and result caching is opt-in | accepted | 2026-12-25 |
| [0061](https://github.com/xberg-io/xberg/blob/main/adrs/0061-check-llm-replies-before-using-them-and-bound-what-is-sent.md) | Check LLM replies before using them and bound what is sent | accepted | 2026-12-25 |
| [0062](https://github.com/xberg-io/xberg/blob/main/adrs/0062-the-embed-api-takes-the-role-of-its-input.md) | The embed API takes the role of its input | accepted | 2026-12-25 |
| [0063](https://github.com/xberg-io/xberg/blob/main/adrs/0063-retrieval-calls-have-a-time-limit-that-excludes-model-loading.md) | Retrieval calls have a time limit that excludes model loading | accepted | 2026-12-25 |
| [0064](https://github.com/xberg-io/xberg/blob/main/adrs/0064-chunk-plan-analysis-and-the-preset-catalogue-are-not-part-of-xberg.md) | Chunk-plan analysis and the preset catalogue are not part of xberg | accepted | 2026-12-25 |
| [0065](https://github.com/xberg-io/xberg/blob/main/adrs/0065-start-servers-from-one-serverconfig-with-one-router-and-one-serve-function.md) | Start servers from one ServerConfig with one router and one serve function | accepted | 2026-12-25 |
| [0066](https://github.com/xberg-io/xberg/blob/main/adrs/0066-put-the-api-under-v2-and-the-admin-routes-behind-their-own-token.md) | Put the API under v2 and the admin routes behind their own token | accepted | 2026-12-25 |
| [0067](https://github.com/xberg-io/xberg/blob/main/adrs/0067-use-on-and-off-switches-and-documented-exit-codes-in-the-cli.md) | Use on and off switches and documented exit codes in the CLI | accepted | 2026-12-25 |
| [0068](https://github.com/xberg-io/xberg/blob/main/adrs/0068-size-process-resources-once-through-configure-runtime.md) | Size process resources once through configure_runtime | accepted | 2026-12-25 |
| [0069](https://github.com/xberg-io/xberg/blob/main/adrs/0069-reject-removed-options-in-published-skill-sources.md) | Reject removed options in published skill sources | accepted | 2026-12-25 |
| [0070](https://github.com/xberg-io/xberg/blob/main/adrs/0070-report-contained-panics-as-xbergerror-other.md) | Report contained panics as XbergError::Other | accepted | 2026-12-25 |
| [0071](https://github.com/xberg-io/xberg/blob/main/adrs/0071-keep-pdfium-as-an-opt-in-text-only-pdf-engine.md) | Keep Pdfium as an opt-in, text-only PDF engine | accepted | 2026-12-25 |
| [0072](https://github.com/xberg-io/xberg/blob/main/adrs/0072-give-built-in-ocr-backends-typed-options-and-a-separate-call-context.md) | Give built-in OCR backends typed options and a separate call context | accepted | 2026-12-25 |
| [0073](https://github.com/xberg-io/xberg/blob/main/adrs/0073-read-one-ocr-language-table-for-every-backend.md) | Read one OCR language table for every backend | accepted | 2026-12-25 |
| [0074](https://github.com/xberg-io/xberg/blob/main/adrs/0074-return-render-diagnostics-with-the-render.md) | Return render diagnostics with the render | accepted | 2026-12-25 |
| [0075](https://github.com/xberg-io/xberg/blob/main/adrs/0075-keep-the-ocr-backend-registry-process-wide.md) | Keep the OCR backend registry process-wide | superseded by ADR-0103 | 2026-12-25 |
| [0076](https://github.com/xberg-io/xberg/blob/main/adrs/0076-run-every-extraction-through-engine.md) | Run every extraction through Engine | accepted | 2026-12-25 |
| [0077](https://github.com/xberg-io/xberg/blob/main/adrs/0077-offload-cpu-bound-extraction-in-the-registry-and-check-cancellation-in-the-security-budget.md) | Offload CPU-bound extraction in the registry and check cancellation in the security budget | accepted | 2026-12-25 |
| [0078](https://github.com/xberg-io/xberg/blob/main/adrs/0078-isolate-the-inputs-of-a-batch-and-cache-each-on-its-own.md) | Isolate the inputs of a batch and cache each on its own | accepted | 2026-12-25 |
| [0079](https://github.com/xberg-io/xberg/blob/main/adrs/0079-cache-a-result-only-when-its-key-describes-every-input.md) | Cache a result only when its key describes every input | accepted | 2026-12-25 |
| [0080](https://github.com/xberg-io/xberg/blob/main/adrs/0080-keep-extracted-output-independent-of-cache-state.md) | Keep extracted output independent of cache state | accepted | 2026-12-25 |
| [0081](https://github.com/xberg-io/xberg/blob/main/adrs/0081-cache-path-inputs-through-the-engine-s-cachebackend.md) | Cache path inputs through the engine's CacheBackend | accepted | 2026-12-25 |
| [0082](https://github.com/xberg-io/xberg/blob/main/adrs/0082-give-each-document-limit-one-enforcement-point.md) | Give each document limit one enforcement point | accepted | 2026-12-25 |
| [0083](https://github.com/xberg-io/xberg/blob/main/adrs/0083-define-how-structured-results-are-merged-and-cited.md) | Define how structured results are merged and cited | accepted | 2026-12-25 |
| [0084](https://github.com/xberg-io/xberg/blob/main/adrs/0084-return-the-document-from-a-failed-enrichment.md) | Return the document from a failed enrichment | accepted | 2026-12-25 |
| [0085](https://github.com/xberg-io/xberg/blob/main/adrs/0085-run-post-processors-on-plain-text.md) | Run post-processors on plain text | accepted | 2026-12-25 |
| [0086](https://github.com/xberg-io/xberg/blob/main/adrs/0086-keep-one-html-renderer-and-make-styling-a-wrapper.md) | Keep one HTML renderer and make styling a wrapper | accepted | 2026-12-25 |
| [0087](https://github.com/xberg-io/xberg/blob/main/adrs/0087-resolve-output-formats-through-one-renderer-registry.md) | Resolve output formats through one renderer registry | accepted | 2026-12-25 |
| [0088](https://github.com/xberg-io/xberg/blob/main/adrs/0088-escape-source-markup-in-html-output-unless-the-operator-allows-it.md) | Escape source markup in HTML output unless the operator allows it | accepted | 2026-12-25 |
| [0089](https://github.com/xberg-io/xberg/blob/main/adrs/0089-report-detected-languages-as-iso-639-3.md) | Report detected languages as ISO 639-3 | accepted | 2026-12-25 |
| [0090](https://github.com/xberg-io/xberg/blob/main/adrs/0090-delimit-document-text-in-default-prompts.md) | Delimit document text in default prompts | accepted | 2026-12-25 |
| [0091](https://github.com/xberg-io/xberg/blob/main/adrs/0091-apply-redaction-to-the-returned-result-not-to-model-traffic.md) | Apply redaction to the returned result, not to model traffic | accepted | 2026-12-25 |
| [0092](https://github.com/xberg-io/xberg/blob/main/adrs/0092-keep-original-values-out-of-redaction-reports.md) | Keep original values out of redaction reports | accepted | 2026-12-25 |
| [0093](https://github.com/xberg-io/xberg/blob/main/adrs/0093-do-not-let-a-request-change-a-configured-redaction.md) | Do not let a request change a configured redaction | accepted | 2026-12-25 |
| [0094](https://github.com/xberg-io/xberg/blob/main/adrs/0094-give-every-field-a-remote-caller-can-send-one-class.md) | Give every field a remote caller can send one class | accepted | 2026-12-25 |
| [0095](https://github.com/xberg-io/xberg/blob/main/adrs/0095-read-server-settings-from-a-named-config-file-and-fail-startup-closed.md) | Read server settings from a named config file and fail startup closed | accepted | 2026-12-25 |
| [0096](https://github.com/xberg-io/xberg/blob/main/adrs/0096-stop-config-discovery-at-a-project-home-or-ownership-boundary.md) | Stop config discovery at a project, home or ownership boundary | accepted | 2026-12-25 |
| [0097](https://github.com/xberg-io/xberg/blob/main/adrs/0097-bound-server-requests-and-connections-by-default.md) | Bound server requests and connections by default | accepted | 2026-12-25 |
| [0098](https://github.com/xberg-io/xberg/blob/main/adrs/0098-confine-local-inputs-of-mcp-tools-to-roots.md) | Confine local inputs of MCP tools to roots | accepted | 2026-12-25 |
| [0099](https://github.com/xberg-io/xberg/blob/main/adrs/0099-bound-mcp-extraction-output-and-send-it-once.md) | Bound MCP extraction output and send it once | accepted | 2026-12-25 |
| [0100](https://github.com/xberg-io/xberg/blob/main/adrs/0100-keep-one-shared-ocr-preprocessing-block-with-a-stage-override.md) | Keep one shared OCR preprocessing block with a stage override | accepted | 2026-12-25 |
| [0101](https://github.com/xberg-io/xberg/blob/main/adrs/0101-make-the-render-sessions-the-canonical-pdf-render-surface.md) | Make the render sessions the canonical PDF render surface | accepted | 2026-12-25 |
| [0102](https://github.com/xberg-io/xberg/blob/main/adrs/0102-bound-the-optional-ocr-reads-of-each-page.md) | Bound the optional OCR reads of each page and the pages held for OCR | accepted | 2026-12-25 |
| [0103](https://github.com/xberg-io/xberg/blob/main/adrs/0103-give-each-plugin-set-its-own-ocr-backends.md) | Give each plugin set its own OCR backends | accepted | 2026-12-25 |
| [0104](https://github.com/xberg-io/xberg/blob/main/adrs/0104-keep-element-provenance-internal-in-2-0.md) | Keep element provenance internal in 2.0 | accepted | 2026-12-25 |
| [0105](https://github.com/xberg-io/xberg/blob/main/adrs/0105-let-each-native-pdf-reader-drive-a-shared-content-walk.md) | Let each native PDF reader drive a shared content walk | accepted | 2026-12-25 |
| [0106](https://github.com/xberg-io/xberg/blob/main/adrs/0106-type-the-format-summaries-and-name-every-other-metadata-key.md) | Type the format summaries and name every other metadata key | accepted | 2026-12-25 |

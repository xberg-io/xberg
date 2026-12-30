# Security Policy

## Supported Versions

Security fixes are applied to the latest release on the `main` branch.
Patch releases are back-ported to the current minor series when the
vulnerability is rated High or Critical. Older minor series receive no
security back-ports.

| Version           | Supported              |
| ----------------- | ---------------------- |
| 2.x (pre-release) | Yes                    |
| 1.5.x             | Yes, until 2.0.0 ships |
| < 1.5             | No                     |

## Threat Model

Xberg is a document-extraction library, a REST server (`xberg serve`), an MCP
server (`xberg mcp`) and a command-line tool (`xberg`). In all of them the
principal threat is **hostile input documents** — files crafted to exhaust
memory, CPU, or disk, or to exfiltrate data from the calling process. The two
servers also take requests from callers the operator may not trust; see
[Server mode](#server-mode).

### Protected attack surfaces

| Threat                                          | Mitigation                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| ----------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Decompression bombs (ZIP/OOXML/PDF)             | `ZipBombValidator` enforces `SecurityLimits.max_compression_ratio` (default 100×) and `max_archive_size` (default 500 MiB) across all archive and OOXML paths. PDF embedded-file streams are checked for ratio and absolute size before recursive processing.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| Oversized embedded files                        | `ExtractionConfig.max_embedded_file_bytes` (default 50 MiB) caps any single embedded attachment before recursive extraction is attempted. Applies to OOXML (DOCX/PPTX), email attachments, and PDF embedded files.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| Runaway recursive extraction                    | `ExtractionConfig.max_archive_depth` (default 3) limits archive nesting depth to prevent infinite recursion on mutually-embedded documents.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| Extraction timeout                              | `ExtractionConfig.extraction_timeout_secs` (default 600 s) wraps the entire extraction future in `tokio::time::timeout`. Pathological documents that take longer are cancelled with `XbergError::Timeout`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| Content-size bombs (repeated paragraphs)        | `SecurityBudget` (`StringGrowthValidator`) enforces `SecurityLimits.max_content_size` (default 100 MiB) on accumulated element text for XML-class formats, email, and PDF.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| XML / HTML entity expansion (billion laughs)    | `EntityValidator` (per-token) and `StringGrowthValidator` (cumulative) are wired into every XML/HTML parser path.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| Deeply nested XML / DOM depth bombs             | `DepthValidator` enforces `SecurityLimits.max_xml_depth` and `max_nesting_depth` (both default 1024).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| Table cell bombs (CSV / XLSX / HTML tables)     | `TableValidator` enforces `SecurityLimits.max_table_cells` (default 100 000).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| HTML element bombs (HTML / EPUB / email bodies) | A linear pre-scan counts markup tags (start and end tags, comments, declarations, processing instructions) and enforces `SecurityLimits.max_html_elements` (default 1 000 000) before the markup is parsed, since conversion memory grows with the element count. An HTML document over the cap fails with a security error. Each EPUB spine member is charged to one total as it is read, before any parse and including navigation and empty members, and the EPUB fails the same way. An EML or MSG HTML body over the cap is neither converted nor parsed into document structure: its text comes from tag stripping (with a warning) or from the plain-text body. PST message bodies are checked against the default cap.                                |
| Path traversal in ZIP archives                  | `resolve_container_entry()` in `extractors::security` resolves an entry name against its container-relative base by walking `std::path::Component`s rather than searching for a substring. It is boundary-relative, not `..`-phobic: an in-bounds `..` that leaves and returns without crossing the container root resolves normally (`../media/image1.png` is the ordinary OPC shape for a package-root image), and only a `..` that pops past the root is rejected, along with NUL bytes and drive-letter/UNC prefixes. Percent-decoding is the caller's job and must happen first — decoding after resolution would let a decoded `../` slip past a check that already ran. Filesystem confinement is a separate concern handled by `core::path_resolver`. |
| DDE / external-call formula injection (Excel)   | The Excel extractor scans all string cells against a regex matching `=DDE(`, `=WEBSERVICE(`, `=HYPERLINK(`, and `=cmd                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         | `, emitting `ProcessingWarning` per match (capped at 100 per document). This is a **warning only** — it does not prevent extraction, but gives callers the information needed to reject or quarantine the file. |
| OLE compound file execution                     | OLE binary streams inside OOXML archives (recognised by the `D0 CF 11 E0` magic) are skipped with a `ProcessingWarning` because xberg has no safe OLE execution path.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |

### Out of scope

- **Formula URLs**: `=WEBSERVICE(...)` formulas and `=HYPERLINK(...)` cells
  generate warnings, and their URLs are never resolved.
- **Macro execution**: no VBA, JavaScript, or other macro runtime exists
  inside xberg. Formula strings are read as data, not evaluated.
- **Password-protected PDFs**: an encrypted PDF is opened with the
  passwords the caller supplies in `pdf_options.passwords`
  (`PdfConfig::passwords`). Without a matching one, extraction returns an
  error. Xberg does not guess passwords.
- **Supply-chain / dependency vulnerabilities**: report these directly to
  the dependency maintainer and open a GitHub advisory in this repo so
  we can update the pinned version.

## Trust Boundaries

Xberg treats three sources of input differently.

| Source                                                              | Trust         | Default                                                                                                                                                    |
| ------------------------------------------------------------------- | ------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Operator: CLI flags, environment variables, server config file      | Fully trusted | Decides filesystem paths, models, credentials, network policy and resource limits.                                                                         |
| API caller: request config sent to the REST API or to MCP over HTTP | Untrusted     | May not set LLM credentials or transport settings, server filesystem paths, model sources or process-wide settings. Resource limits can only be tightened. |
| Document content                                                    | Untrusted     | The limits in the table above apply.                                                                                                                       |

Each setting of a request config is caller-allowed, operator-owned, LLM-gated,
tighten-only or fixed when configured; see
[settings a request can change](https://docs.xberg.io/guides/api-server/#settings-a-request-can-change).

For API callers:

- Crawl egress settings come from the operator.
- A request that adds or changes an LLM stage is refused unless the operator sets
  `XBERG_ALLOW_CALLER_LLM_ENV_CREDENTIALS=1`.
- Local paths and `file://` URIs are refused unless the operator sets
  `XBERG_API_ALLOW_LOCAL_URI_INPUTS=1` (REST API) or
  `XBERG_MCP_ALLOW_LOCAL_URI_INPUTS=1` (MCP over HTTP).
- The REST API and MCP over HTTP refuse to bind a non-loopback address without
  `XBERG_API_TOKEN`, unless `XBERG_ALLOW_UNAUTHENTICATED=true` is set.

On both MCP transports, a local input must resolve inside a root: the roots a
stdio client declares, else `XBERG_MCP_ROOTS` or `[mcp] roots`, else the working
directory.

MCP over stdio runs as the operator: it may read local files inside those roots
and its LLM stages need no opt-in. Its tool config is still validated, so it cannot set credential,
transport, filesystem or model-source settings.

## Server mode

These rules cover `xberg serve` (REST API) and `xberg mcp --transport http`.

### Authentication and binding

- Both listen on `127.0.0.1` unless given another host. The container images
  start `serve` on `0.0.0.0`.
- With `XBERG_API_TOKEN` set, every route except `GET /health`, `GET /ready` and
  those under `/admin` requires it, sent as `Authorization: Bearer <token>` or
  `X-Api-Key: <token>`. MCP over HTTP also accepts the admin token.
- The REST routes under `/admin` (cache and metrics) take `XBERG_ADMIN_TOKEN`
  instead, sent the same way. Without a credential they answer `401`, with any
  other one, including the API token, `403`, and while `XBERG_ADMIN_TOKEN` is
  unset they answer `403` to every request.
- Over HTTP, the MCP tools `cache_clear` and `cache_warm` also need
  `XBERG_ADMIN_TOKEN`; any other call of them is refused.
- Without a token, both refuse to bind a non-loopback address unless
  `XBERG_ALLOW_UNAUTHENTICATED=true` is set. Use that only behind a proxy or on a
  network that does the access control.
- The REST API denies cross-origin requests unless `XBERG_CORS_ORIGINS` (or
  `cors_origins`) lists the origin.
- MCP over HTTP accepts loopback `Host` headers only, plus those named with
  `--allowed-host` or `XBERG_MCP_ALLOWED_HOSTS`.
- Neither server terminates TLS. Put a TLS proxy in front of a server that is
  reached over a network.

`xberg mcp` over stdio opens no port and runs with the permissions of the
process that starts it.

### Configuration files

`serve` and `mcp` log the config file they load. Without `--config`, discovery
starts in the working directory and stops after a directory that contains `.git`
or after the home directory. On Linux and macOS it also stops before a directory
owned by another user. If no project file is found, the per-user file
`xberg/xberg.{toml,yaml,yml,json}` in the platform config directory is used.
`--no-config-discovery` turns both off.

### Default bounds

| Bound                                                                                                                                                                                                           | Default                               | Setting                                                 |
| --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------- | ------------------------------------------------------- |
| Request body (REST, MCP over HTTP)                                                                                                                                                                              | 100 MiB                               | `XBERG_MAX_REQUEST_BODY_BYTES`                          |
| Multipart field (REST)                                                                                                                                                                                          | 100 MiB                               | `XBERG_MAX_MULTIPART_FIELD_BYTES`                       |
| Concurrent requests (REST, with `/v2/detect` counted in a second pool of the same size); concurrent requests and, separately, running tool calls, with at most twice as many running or waiting (MCP over HTTP) | twice the CPU count, between 4 and 32 | `XBERG_MAX_CONCURRENT_REQUESTS`; `0` removes it         |
| Queued async job input (REST)                                                                                                                                                                                   | 1 GiB                                 | `XBERG_MAX_QUEUED_JOB_BYTES`; `0` removes it            |
| Async job time (REST)                                                                                                                                                                                           | 600 s                                 | `XBERG_JOB_TIMEOUT_SECS`; a request can only shorten it |
| Request deadline (REST); each extraction tool call too (MCP over HTTP)                                                                                                                                          | 300 s                                 | `XBERG_REQUEST_TIMEOUT_SECS`; `0` removes it            |
| Inputs per request or MCP batch                                                                                                                                                                                 | 64                                    | `XBERG_MAX_INPUTS_PER_REQUEST`; `0` removes it          |
| Request headers, including idle keep-alive (REST, MCP over HTTP)                                                                                                                                                | 30 s                                  | not configurable                                        |
| Request body arrival, `POST /admin/cache/warm` (REST)                                                                                                                                                           | 30 s                                  | not configurable                                        |
| Shutdown wait for open connections (REST, MCP over HTTP)                                                                                                                                                        | 30 s                                  | not configurable                                        |

The extraction limits in the mitigation table apply to every request.

## Network access

Parsing a document needs no network request of its own. Outbound requests come
from the features below. A build without the feature cannot make the request.

| Access                                          | Feature                                                                                                         | When                                                                               | How to turn it off                                                                                                     |
| ----------------------------------------------- | --------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------- |
| URL inputs                                      | `url-ingestion`                                                                                                 | An input is an `http://` or `https://` URI, including one sent by an API caller.   | Do not pass URL inputs, restrict egress at the network layer, or build without the feature.                            |
| Model and tokenizer downloads from Hugging Face | layout detection, PaddleOCR and other OCR models, embeddings, rerankers, NER, transcription, tokenizer chunking | First use of a model that is not cached.                                           | Warm the cache first, then set `XBERG_OFFLINE=1`.                                                                      |
| Tesseract language data from GitHub             | `ocr`                                                                                                           | OCR asks for a language that no searched tessdata directory holds.                 | Set `XBERG_OFFLINE=1` and provide the packs beforehand (`xberg cache warm`, `TESSDATA_PREFIX` or `ocr.tessdata_path`). |
| Formula models from a GitHub release            | `formula-recognition`                                                                                           | A config sets `layout.formula_model` to `latex_ocr` and the models are not cached. | Leave `formula_model` unset, or warm the cache first and set `XBERG_OFFLINE=1`.                                        |
| Tree-sitter grammars                            | `tree-sitter`                                                                                                   | The first source file of a language whose grammar is not cached.                   | Warm the cache first (`xberg cache warm --all-grammars`), then set `XBERG_OFFLINE=1`, or build without the feature.    |
| LLM and VLM calls                               | `liter-llm`                                                                                                     | A config has an LLM or VLM stage.                                                  | Configure no LLM or VLM stage. API callers cannot add one unless the operator opts in.                                 |

`XBERG_OFFLINE=1` stops the model, Tesseract language data, formula model and
tree-sitter grammar downloads: cached files are used, and a missing one is an
error. `HF_HUB_OFFLINE=1` and `HUGGINGFACE_HUB_OFFLINE=1` do the same. `on`,
`yes` and `true` are accepted as well as `1`. None of the three stops URL inputs
or LLM and VLM calls.

See [offline and air-gapped use](https://docs.xberg.io/reference/model-sources/#offline-and-air-gapped-use)
and the [environment variables reference](https://docs.xberg.io/reference/environment-variables/).

URL ingestion denies private networks by default (`SsrfPolicy`); the operator
can override this with `CRAWLBERG_ALLOW_PRIVATE_NETWORK`. On `wasm32`, including
under Node.js, hostnames are not resolved, so the policy checks literal IP
addresses only. Restrict egress at the network layer there.

## Configuring limits

The limits are on `ExtractionConfig.security_limits` (`SecurityLimits`
struct, where `None` means the defaults), `max_embedded_file_bytes`,
`max_archive_depth` and `extraction_timeout_secs`. The defaults are chosen to
be permissive enough for legitimate real-world documents while bounding the
cost of hostile ones. Loosen them only for input you fully trust.

```rust
use xberg::{ExtractionConfig, extractors::security::SecurityLimits};

let config = ExtractionConfig {
    // Tighten limits for untrusted input from an upload endpoint.
    security_limits: Some(SecurityLimits {
        max_content_size: 10 * 1024 * 1024,   // 10 MiB output cap
        max_compression_ratio: 50,             // 50× ratio cap
        max_table_cells: 10_000,
        ..SecurityLimits::default()
    }),
    max_embedded_file_bytes: Some(5 * 1024 * 1024), // 5 MiB per embedded file
    extraction_timeout_secs: 10,                    // 10 s timeout
    ..ExtractionConfig::default()
};
```

## Reporting a Vulnerability

**Do not open a public GitHub issue for security vulnerabilities.**

Email both maintainers directly:

- **Na'aman Hirschfeld** — <naaman@xberg.io>
- **Tobias Perlstein** — <tobias@xberg.io>

You may also use GitHub's [private vulnerability
reporting](https://github.com/xberg-io/xberg/security/advisories/new)
on this repository, which opens a private channel with the maintainers.

Include:

1. A description of the vulnerability and affected versions.
2. A minimal reproducer (if possible, a file that triggers the issue).
3. Your assessment of severity (CVSS score or plain description).
4. Whether you want public credit when the advisory is published.

We aim to acknowledge reports within **2 business days** and to publish a
fix within **14 calendar days** for Critical/High issues and **30 days**
for Medium/Low. We will coordinate disclosure timing with you.

Researchers who follow responsible disclosure will be credited in the
GitHub advisory unless they prefer to remain anonymous.

## Safe Harbor

We will not pursue legal action against researchers who:

- Make a good-faith effort to comply with this policy.
- Do not exfiltrate, modify, or destroy data beyond what is necessary to
  demonstrate the issue.
- Give us a reasonable window to remediate before public disclosure.

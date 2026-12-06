# Platform Support

**Xberg Temporal** is a Rust-only server, worker, CLI, and MCP repository. Polyglot language bindings (Python, Node.js, Go, Java, C#, Ruby, PHP, Elixir, Dart, Swift, Kotlin, Zig, C FFI), WASM, and mobile targets have been intentionally stripped from this fork.

Non-Rust services integrate via:
- **REST API** (`xberg serve`)
- **MCP Server** (`xberg mcp`, stdio or HTTP)
- **Direct Temporal workflows** (`xberg.DocumentExtractionWorkflow`, `xberg.BatchExtractionWorkflow`, `xberg.UrlIngestionWorkflow`, `xberg.ChunkTextWorkflow`, `xberg.EmbedTextWorkflow`) from any Temporal SDK (Python, TypeScript, Go, Java, .NET, Rust)

## Supported Rust Build Targets

| Target | `xberg` / `xberg-temporal` / `xberg-cli` | Notes |
|---|:---:|---|
| **Linux x86_64 (glibc)** | ✅ | Primary production target (Docker `Dockerfile.full` / `Dockerfile.core`, Helm chart) |
| **Linux arm64 / aarch64 (glibc)** | ✅ | Supported in Docker multi-arch builds (`CARGO_PROFILE_RELEASE_LTO=thin` recommended) |
| **Linux x86_64 / arm64 (musl)** | ✅ | Supported via `docker/Dockerfile.cli`, `Dockerfile.musl-build`, and `Dockerfile.binstall-musl` |
| **macOS arm64 (Apple Silicon)** | ✅ | Local development and native builds (Candle Metal supported via `candle-metal`) |
| **Windows x86_64** | Best-effort | Core Rust builds work; production deployment targets Linux containers |

## Optional Native Runtime Dependencies

- **Full build (`--features all`):** Requires `cmake`, `g++`/`clang`, and `pkg-config` at build time (or `ort-dynamic` with pre-staged `libonnxruntime.so`).
- **PDFium (`--features pdf-pdfium-surface`, included in `all`):** Loaded at runtime via `PDFIUM_DYNAMIC_LIB_PATH` (not required unless selecting `pdf_backend = "pdfium"`).
- **GPU Acceleration:** Optional Candle CUDA (`candle-cuda`) or Metal (`candle-metal`) features can be enabled for local VLM OCR workers; standard Docker images run CPU-only.

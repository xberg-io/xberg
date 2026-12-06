# Contributing to Xberg Temporal

Welcome! This fork is a **Rust-only, Temporal + S3/MinIO** distribution of Xberg.

## Prerequisites

- [Git](https://git-scm.com/)
- [rustup](https://rustup.rs/) with stable Rust (1.99+, Rust 2024 edition — see [rust-toolchain.toml](rust-toolchain.toml))
- Native build tools for full-feature builds (`--features all`): `cmake`, `g++`, `clang`, `pkg-config`
- For live integration testing: a running **Temporal Server** and **S3/MinIO** bucket configured in `.env` (copy from [.env.example](.env.example); `.env` is gitignored and must never be committed)

## Workspace Structure

- `crates/xberg` — Core document extraction, OCR, layout, chunking, embeddings, redaction, REST API, MCP, and the 6 pure pipeline stages (`crates/xberg/src/core/pipeline/stages.rs`)
- `crates/xberg-temporal` — Temporal workflows, activities, worker runtime, S3/MinIO `BlobStore` & cache, lossless snapshots, and `PipelineExecutor` implementation
- `crates/xberg-cli` — `xberg` binary (`worker`, `serve`, `mcp`, `extract`, `batch`, `job`, `chunk`, `embed`, `cache`, etc.)
- `crates/xberg-{native-pdf,pdfium-render,tesseract,paddle-ocr,candle-ocr,gliner,libwpd}` — Supporting native Rust extraction/ML crates
- `docker/` & `charts/xberg/` — Container builds, `docker-compose.temporal.yml`, and Kubernetes Helm chart

## Common Commands

```bash
# Fast check / unit tests (slim pure-Rust feature profile)
cargo check -p xberg-cli --no-default-features \
  --features "formats-no-heic,analysis,api,mcp,mcp-http,core-cli,redaction"
cargo test -p xberg-temporal --lib

# Full-feature build (requires cmake, g++, clang, pkg-config)
cargo build -p xberg-cli --features all

# Live end-to-end Temporal + MinIO test suite (uses .env)
cargo test -p xberg-temporal --test live_temporal_e2e -- --ignored --nocapture

# Formatting & lints
cargo fmt --all -- --check
cargo clippy -p xberg-temporal --all-targets

# Reclaim disk space after switching feature profiles (target/ can grow >20 GB)
cargo clean
```

## Coding Standards

- `#![deny(unsafe_code)]` is enforced workspace-wide.
- Avoid `println!`/`eprintln!`/`dbg!` in library crates (use `tracing` macros).
- Keep all Temporal orchestration in `crates/xberg-temporal` and pure stage logic in `crates/xberg/src/core/pipeline/stages.rs` so upstream Xberg updates remain easy to merge.
- Never bypass `PipelineExecutor` in production (`#[cfg(not(test))]`) entrypoints.

## Commit Guidelines

Use [Conventional Commits](https://www.conventionalcommits.org/):
- `feat:` — new feature
- `fix:` — bug fix
- `docs:` — documentation changes
- `perf:` — performance improvement
- `refactor:` — code restructuring
- `test:` — tests
- `chore:` — maintenance, build, deployment configs

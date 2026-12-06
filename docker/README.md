# Xberg Docker Images

This directory contains Dockerfile variants for building Xberg Docker images with different feature sets.

## Base Image

Both variants use **Debian 13 (Trixie) slim** - the latest stable Debian release for optimal package availability and security updates.

## Image Variants

### 1. Core Image (`Dockerfile.core`)

**Size:** ~239 MB compressed
**Base:** debian:trixie-slim
**Features:** PDF, DOCX, PPTX, images, HTML, XML, text, Excel, email, academic formats (LaTeX, EPUB, etc.)
**OCR:** Tesseract (12 languages)
**Legacy Office:** Native OLE/CFB parsing support

**When to use:**

- Production deployments where image size matters
- Cloud environments with size/bandwidth constraints
- Kubernetes deployments with frequent pod scaling
- All use cases (both images have equivalent legacy Office support)

**Build command:**

```bash
docker build -f docker/Dockerfile.core -t xberg:core .
```

### 2. Full Image (`Dockerfile.full`)

**Size:** ~1179 MB compressed (includes the pre-downloaded PaddleOCR and layout models)
**Base:** debian:trixie-slim
**Features:** All core features with native legacy Office format support
**OCR:** Tesseract (12 languages)
**Legacy Office:** Native OLE/CFB parsing for .doc, .ppt, .xls

**When to use:**

- Complete document intelligence pipeline with all optional dependencies
- Development and testing environments
- When you want maximum feature completeness

**Build command:**

```bash
docker build -f docker/Dockerfile.full -t xberg:full .
```

### 3. tessdata_best twins (`--target best`)

Both Dockerfiles have a `best` target: the same image plus the `tessdata_best` Tesseract models for
its OCR languages (the Debian set, `jpn_vert`, `kor`, and `osd`/`equ` for orientation and equation
detection) in the read-only directory `/usr/share/xberg/tessdata/best`, with
`XBERG_OCR_TESSDATA_MODEL=best`. The models are downloaded at the revision pinned in
`crates/xberg/src/ocr/tessdata_download/pins.rs` and checked against
`scripts/ci/tessdata/tessdata_best.sha256` (regenerate with
`python3 scripts/ci/tessdata/generate_best_manifest.py`). `TESSDATA_PREFIX` is left unset: it is
used as given for every model set and would replace the best models. Best OCR is more accurate,
several times slower per page and needs more memory per request. The default target (`fast`) is
the image without them.

```bash
docker build -f docker/Dockerfile.core --target best -t xberg:core-best .
docker build -f docker/Dockerfile.full --target best -t xberg:full-best .
```

To bake further `tessdata_best` languages into a `best` image, pass them in `XBERG_TESSDATA_LANGS`
(comma or space separated). Each must be pinned in `pins.rs` (see
`scripts/ci/tessdata/tessdata_best.all.sha256`) and is verified against its SHA-256; an unpinned name
fails the build. `frk` is fetched from upstream `deu_latf` and stored as `frk.traineddata`. The
default adds nothing. The `fast` target uses the Debian packages and takes no extra languages.

```bash
docker build -f docker/Dockerfile.core --target best \
  --build-arg XBERG_TESSDATA_LANGS=deu_latf,frk -t xberg:core-best-fraktur .
```

## Size Comparison

Compressed (registry) sizes. The best figures add the ~124 MB of compressed `tessdata_best`
models to the measured fast images and are estimates until the first published build.

| Image     | Tag                             | Compressed size |
| --------- | ------------------------------- | --------------- |
| Core      | `VERSION-core`, `core`          | ~239 MB         |
| Full      | `VERSION`, `latest`             | ~1179 MB        |
| Core best | `VERSION-core-best`, `core-best` | ~363 MB (est.)  |
| Full best | `VERSION-best`, `latest-best`   | ~1303 MB (est.) |

## Default Image

The root `Dockerfile` is a symlink to `Dockerfile.full` for backward compatibility and complete feature support by default.

## GPU Support

All published images (Core, Full, CLI) run ONNX Runtime on CPU only — there is no published GPU/CUDA image. GPU acceleration exists in Xberg (the `cuda` Cargo feature) but requires building from source against a CUDA-enabled ONNX Runtime; the prebuilt `download-binaries` ORT these Dockerfiles use has no CUDA support. See the [GPU Acceleration docs](https://docs.xberg.io/getting-started/installation/#gpu-acceleration).

## Multi-Architecture Support

Both images support:

- `linux/amd64` (x86_64)
- `linux/arm64` (aarch64)

Both architectures use the same pure-Rust PDF library — no architecture-specific binaries needed.

## Usage Modes

All images execute exclusively through **Temporal + S3/MinIO** (configure `TEMPORAL_ADDRESS`, `S3_BUCKET`, and S3/MinIO credentials via `--env-file .env` or `-e` flags; see `.env.example`) and support four execution modes via `ENTRYPOINT`:

### 1. API Server (default)

```bash
docker run --env-file .env -p 8000:8000 -e XBERG_API_TOKEN="$XBERG_API_TOKEN" xberg:full
# or override host/port:
docker run --env-file .env -p 8000:8000 -e XBERG_API_TOKEN="$XBERG_API_TOKEN" xberg:full serve --host 0.0.0.0 --port 8000
```

The images bind `0.0.0.0`, so the server exits at startup unless `XBERG_API_TOKEN` is set (clients send
`Authorization: Bearer <token>`; `GET /health` stays open). Set `XBERG_ALLOW_UNAUTHENTICATED=true`
instead only on a trusted network, for example behind a reverse proxy. The token must be ASCII.

### 2. Temporal Workers (Multi-Queue Scaling)

Run dedicated workers per hardware/workload queue (`cpu`, `ocr`, `llm`, `embed`) or a combined worker (`all`):

```bash
docker run --env-file .env xberg:full worker --queues all
docker run --env-file .env xberg:full worker --queues cpu
docker run --env-file .env xberg:full worker --queues ocr
docker run --env-file .env xberg:full worker --queues llm
docker run --env-file .env xberg:full worker --queues embed
```

### 3. MCP Server Mode (stdio or HTTP)

```bash
# stdio transport
docker run -i --env-file .env xberg:full mcp
# HTTP transport
docker run --env-file .env -p 8001:8001 -e XBERG_API_TOKEN="$XBERG_API_TOKEN" xberg:full mcp --transport http --host 0.0.0.0 --port 8001
```

### 4. CLI Mode

```bash
docker run --env-file .env -v $(pwd):/data xberg:full extract /data/document.pdf
docker run --env-file .env xberg:full extract s3://xberg/inputs/example.pdf
docker run --env-file .env -v $(pwd):/data xberg:full batch /data/*.pdf
```

### Multi-Container Stack (`docker-compose.temporal.yml`)

Launch API + MCP HTTP + all four worker pools against an external Temporal & S3/MinIO cluster:

```bash
docker compose -f docker/docker-compose.temporal.yml --env-file .env up -d
docker compose -f docker/docker-compose.temporal.yml --env-file .env up -d --scale worker-cpu=2 --scale worker-ocr=2
```

## Testing

Test scripts are provided to verify both image variants:

```bash
# Test core image
IMAGE_NAME=xberg:core ./scripts/test_docker.sh

# Test full image
IMAGE_NAME=xberg:full ./scripts/test_docker.sh
```

## GitHub Actions

The `.github/workflows/publish-docker.yaml` workflow builds and publishes both variants to GitHub Container Registry:

- `ghcr.io/xberg-io/xberg:VERSION-core` - Core image (minimal runtime)
- `ghcr.io/xberg-io/xberg:core` - Latest core image
- `ghcr.io/xberg-io/xberg:VERSION` - Full image (all optional dependencies)
- `ghcr.io/xberg-io/xberg:latest` - Latest full image
- `ghcr.io/xberg-io/xberg:VERSION-core-best` / `core-best` - Core image with `tessdata_best`
- `ghcr.io/xberg-io/xberg:VERSION-best` / `latest-best` - Full image with `tessdata_best`

For local development, use the local tags shown in the build commands above.

## Recommendations

**Choose Core if:**

- ✅ Minimal runtime setup
- ✅ Standard document processing needs
- ✅ Cloud deployments with cost constraints
- ✅ Kubernetes or container orchestration

**Choose Full if:**

- ✅ Want maximum optional dependencies preinstalled
- ✅ Development and testing environments
- ✅ "Batteries included" experience preferred

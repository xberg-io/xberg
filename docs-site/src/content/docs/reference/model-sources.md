---
title: "Model Sources"
---

Xberg downloads ML models from the HuggingFace Hub on first use and caches them
under the platform cache directory (`~/.cache/xberg/` on Linux/macOS,
`%LOCALAPPDATA%/xberg/` on Windows), or under `XBERG_CACHE_DIR` when set.

Models that Xberg hosts itself live under the
[`xberg-io`](https://huggingface.co/xberg-io) organization. Everything else is
pulled from its upstream publisher. ONNX weights are SHA256-verified after
download where a checksum is pinned.

## Self-hosted (`xberg-io`)

Every model below is downloaded from a checksum-pinned `xberg-io` repository with weights unmodified from upstream. All are permissively licensed (Apache-2.0 or MIT).

| Capability                                                                                                  | Repository                                                                                                                                                                   | Notes                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| ----------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| PaddleOCR — detection, classification, recognition (per-script + unified), text-line / document orientation | [`xberg-io/paddleocr-onnx-models`](https://huggingface.co/xberg-io/paddleocr-onnx-models)                                                                                    | PP-OCRv5 and PP-OCRv6 ONNX exports.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| Table structure — SLANeXt (wired/wireless), SLANet+, table classifier                                       | [`xberg-io/paddleocr-onnx-models`](https://huggingface.co/xberg-io/paddleocr-onnx-models)                                                                                    | `v2/table/*`, `v2/classifiers/*`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| Layout detection — RT-DETR, TATR, PP-DocLayout-V3                                                           | [`xberg-io/layout-models`](https://huggingface.co/xberg-io/layout-models)                                                                                                    | PP-DocLayout-V4 is fetched from its official PaddlePaddle repository (below).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| PaddleOCR-VL 1.6 (candle vision-language OCR)                                                               | [`xberg-io/paddleocr-vl-1.6`](https://huggingface.co/xberg-io/paddleocr-vl-1.6)                                                                                              | Mirror of [`PaddlePaddle/PaddleOCR-VL-1.6`](https://huggingface.co/PaddlePaddle/PaddleOCR-VL-1.6) (Apache-2.0). SigLIP vision encoder + Ernie-4.5 text decoder; tasks `ocr`, `table`, `formula`, `chart`.                                                                                                                                                                                                                                                                                                                                                                                       |
| Named-entity recognition (GLiNER)                                                                           | [`xberg-io/gliner-models`](https://huggingface.co/xberg-io/gliner-models)                                                                                                    | xberg-managed span-mode ONNX exports and tokenizer files. Source model lineage is [`gliner-community`](https://huggingface.co/gliner-community).                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| Dense embeddings — gte-modernbert-base, arctic-embed-m-v2.0, qwen3-embedding-0.6b                           | [`xberg-io/embedding-models`](https://huggingface.co/xberg-io/embedding-models)                                                                                              | Mirrors of [`Alibaba-NLP/gte-modernbert-base`](https://huggingface.co/Alibaba-NLP/gte-modernbert-base) (Apache-2.0), [`Snowflake/snowflake-arctic-embed-m-v2.0`](https://huggingface.co/Snowflake/snowflake-arctic-embed-m-v2.0) (Apache-2.0), and [`Qwen/Qwen3-Embedding-0.6B`](https://huggingface.co/Qwen/Qwen3-Embedding-0.6B) (Apache-2.0).                                                                                                                                                                                                                                                |
| Dense embeddings — potion-base-8M (`lightweight` preset, model2vec)                                         | [`xberg-io/embedding-models`](https://huggingface.co/xberg-io/embedding-models) (`potion-base-8m/`)                                                                          | Mirror of [`minishlab/potion-base-8M`](https://huggingface.co/minishlab/potion-base-8M) (MIT). Pure-Rust static backend — no ONNX Runtime.                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| Sparse embeddings — opensearch-v3-distill                                                                   | [`xberg-io/sparse-embeddings`](https://huggingface.co/xberg-io/sparse-embeddings)                                                                                            | Mirror of [`opensearch-project/opensearch-neural-sparse-encoding-doc-v3-distill`](https://huggingface.co/opensearch-project/opensearch-neural-sparse-encoding-doc-v3-distill) (Apache-2.0).                                                                                                                                                                                                                                                                                                                                                                                                     |
| Reranking — ettin-reranker-150m, qwen3-reranker-0.6b                                                        | [`xberg-io/reranker-models`](https://huggingface.co/xberg-io/reranker-models)                                                                                                | Mirrors of [`cross-encoder/ettin-reranker-150m-v1`](https://huggingface.co/cross-encoder/ettin-reranker-150m-v1) (Apache-2.0) and [`Qwen/Qwen3-Reranker-0.6B`](https://huggingface.co/Qwen/Qwen3-Reranker-0.6B) (Apache-2.0). `qwen3-reranker-0.6b` is a custom causal-LM ONNX export (generative reranker head).                                                                                                                                                                                                                                                                               |
| Late interaction (ColBERT) — gte-moderncolbert                                                              | [`xberg-io/late-interaction-models`](https://huggingface.co/xberg-io/late-interaction-models)                                                                                | Mirror of [`lightonai/GTE-ModernColBERT-v1`](https://huggingface.co/lightonai/GTE-ModernColBERT-v1) (Apache-2.0).                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| Experimental candidates — NLI-MiniLM2 (zero-shot), SmolVLM-256M/500M, Florence-2-base (captioning)          | [`xberg-io/classification-models`](https://huggingface.co/xberg-io/classification-models), [`xberg-io/captioning-models`](https://huggingface.co/xberg-io/captioning-models) | Pinned to immutable commits with a SHA-256, size and per-file source. NLI-MiniLM2 is Apache-2.0, but its base model [`nreimers/MiniLMv2-L6-H768-distilled-from-RoBERTa-Large`](https://huggingface.co/nreimers/MiniLMv2-L6-H768-distilled-from-RoBERTa-Large) publishes no license, so qualified use is blocked by that caveat (recorded in the inventory; the model directory carries no separate notice). SmolVLM is Apache-2.0; Florence-2-base is MIT. Staged for evaluation only: none is a default or supported preset, and captioning requires an explicit fp32 or int8 graph selection. |

### Experimental local CPU adapters

The Rust SDK exposes two opt-in, CPU-only adapters over these candidates. Both are
unqualified: they are not compiled into the default feature set, are not selected by
any default, and produce no supported preset. #2334 must post a go for a workload
before either becomes a default.

| Cargo feature                                                          | Adapter                                                              | Selection                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| ---------------------------------------------------------------------- | -------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `classification-onnx` (`classification-onnx-types` for the DTOs alone) | Zero-shot NLI classification (`xberg::classification::local`)        | `LocalNliModel::staged(id, LocalClassificationPrecision::Quantized)`; the pinned fp32 NLI graph exceeds the adapter's size cap, while aarch64 selects `model_qint8_arm64.onnx` and x86_64 `model_quint8_avx2.onnx`. Caller labels are zero-shot only; a trained taxonomy is a separate, currently unstaged candidate.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `captioning-onnx` (`captioning-onnx-types` for the DTOs alone)         | SmolVLM and Florence-2 image captioning (`xberg::captioning::local`) | `LocalCaptioningModel::staged(id, LocalCaptioningPrecision)` then `LocalImageCaptioner::stage`/`prepare`. Both fp32 and int8 graph sets are pinned; nothing is downloaded by `prepare` or `caption`. SmolVLM follows the pinned Idefics3 `do_image_splitting` path: resize to `size`, split into `max_image_size` tiles with `<row_N_col_M>` tags in row-major order, then the squashed global frame, with the tile count and image-token total bounded. Decoding is greedy. Florence-2 files are pinned and its descriptor is validated, but the adapter refuses it explicitly: its encoder-decoder, task-token and per-task post-processing pipeline is not implemented. Its pinned graphs (both quantizations) do load and run on the bundled ONNX Runtime 1.31.0; the earlier merged-decoder failure does not reproduce. |

Both adapters expose their outline through the CLI when built with the matching feature:
`xberg cache warm --captioning-model <id>` / `--classification-model <id>` stakes and
prepares a candidate so its first request needs no network access, and `xberg doctor`
lists every pinned artifact with its id, revision, size, SHA-256 and staged/missing state.
`--*-precision` selects fp32 or the dynamically quantized graphs and `--*-backend`
accepts only `onnx_cpu`. These CLI features are opt-in and are not in the default
binary.

The provider-backed `classify_text` and `caption_image` paths through liter-llm are
unchanged and remain the default. A local adapter failure never falls back to a
provider. Artifacts are resolved from the Hugging Face cache; pre-stage them offline
with `LocalImageCaptioner::stage` on a connected host and then run with
`HF_HUB_OFFLINE=1`. Never point these adapters at an unverified repository: every
file is checked against the inventory's SHA-256 and exact size before a session loads.

For GLiNER, Xberg downloads only the exported artifacts listed in
`xberg-io/gliner-models`. If the repository is private or not publicly readable,
configure Hugging Face credentials supported by `hf-hub` before warming the
cache or running inference.

## Third-party

| Capability                                       | Repositories                                                                                                                                                                                                                                                                                                                                                                                                          |
| ------------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| PaddleOCR-VL 1.8 (candle, opt-in via `model_id`) | [`PaddlePaddle/PaddleOCR-VL-1.8`](https://huggingface.co/PaddlePaddle/PaddleOCR-VL-1.8) (Apache-2.0), pinned to a revision and verified against a SHA-256 manifest                                                                                                                                                                                                                                                    |
| Layout detection — PP-DocLayout-V4               | [`PaddlePaddle/PP-DocLayoutV4_onnx`](https://huggingface.co/PaddlePaddle/PP-DocLayoutV4_onnx) (Apache-2.0), `inference.onnx` pinned to revision `beb3488e0d7f3a3610d5dc9c2277de8fbdf40d1c` and SHA-256 `47e158c877ba082674a00463e01a52aa84917f3ba5a2c77731688c85eb4b6e75`                                                                                                                                             |
| Embeddings                                       | [`Xenova/all-MiniLM-L6-v2`](https://huggingface.co/Xenova/all-MiniLM-L6-v2), [`Xenova/bge-base-en-v1.5`](https://huggingface.co/Xenova/bge-base-en-v1.5), [`Xenova/bge-large-en-v1.5`](https://huggingface.co/Xenova/bge-large-en-v1.5), [`intfloat/multilingual-e5-base`](https://huggingface.co/intfloat/multilingual-e5-base)                                                                                      |
| Reranking                                        | [`BAAI/bge-reranker-base`](https://huggingface.co/BAAI/bge-reranker-base), [`rozgo/bge-reranker-v2-m3`](https://huggingface.co/rozgo/bge-reranker-v2-m3), [`jinaai/jina-reranker-v1-turbo-en`](https://huggingface.co/jinaai/jina-reranker-v1-turbo-en)                                                                                                                                                               |
| Sparse embeddings (SPLADE)                       | [`prithivida/Splade_PP_en_v1`](https://huggingface.co/prithivida/Splade_PP_en_v1)                                                                                                                                                                                                                                                                                                                                     |
| Late interaction (ColBERT)                       | [`answerdotai/answerai-colbert-small-v1`](https://huggingface.co/answerdotai/answerai-colbert-small-v1)                                                                                                                                                                                                                                                                                                               |
| Transcription (Whisper)                          | [`onnx-community/whisper-tiny`](https://huggingface.co/onnx-community/whisper-tiny), [`onnx-community/whisper-base`](https://huggingface.co/onnx-community/whisper-base), [`onnx-community/whisper-small`](https://huggingface.co/onnx-community/whisper-small), [`Xenova/whisper-medium`](https://huggingface.co/Xenova/whisper-medium), [`Xenova/whisper-large-v3`](https://huggingface.co/Xenova/whisper-large-v3) |
| Tokenizers (token counting / chunk sizing)       | [`Xenova/gpt-4o`](https://huggingface.co/Xenova/gpt-4o), [`thenlper/gte-small`](https://huggingface.co/thenlper/gte-small)                                                                                                                                                                                                                                                                                            |
| Formula recognition (LaTeX)                      | [`RapidAI/RapidLaTeXOCR`](https://github.com/RapidAI/RapidLaTeXOCR) (GitHub release `v0.0.0`)                                                                                                                                                                                                                                                                                                                         |

RapidLaTeXOCR publishes the formula-recognition files in its v0.0.0 release and
provides an MIT license in the repository. Its conversion guide links
ConvertLaTeXOCRToONNX. [Release assets](https://github.com/RapidAI/RapidLaTeXOCR/releases/tag/v0.0.0) ·
[Repository license](https://github.com/RapidAI/RapidLaTeXOCR/blob/v0.0.0/LICENSE) ·
[Conversion guide](https://github.com/RapidAI/RapidLaTeXOCR/blob/v0.0.5/README.md)

The converter downloads `weights.pth` and `image_resizer.pth` from LaTeX-OCR
v0.0.1, whose release notes list CC BY-NC-SA 4.0 for the checkpoints. It uses
those checkpoints for the ONNX components and copies the tokenizer separately.
Redistribution terms for the exact converted assets still require confirmation.
[Checkpoint downloader](https://github.com/SWHL/ConvertLaTeXOCRToONNX/blob/bc9e69b47a7d38f019c8c99b51cb7e0f37115bc8/pix2tex/model/checkpoints/get_latest_checkpoint.py) ·
[Original weights release](https://github.com/lukas-blecher/LaTeX-OCR/releases/tag/v0.0.1)

You can point the reranker and embedding `Custom` presets at any compatible
ONNX repository on the Hub; see the [reranking](/guides/reranking/) guide.

## Model manifest

`xberg cache manifest`, `GET /admin/cache/manifest` and the MCP resource `xberg://models` list the pinned files of the model
families compiled into the build. Each entry has `family`, `repo`, `revision`, `relative_path` (relative to the
repository), `sha256`, `size_bytes` and `source_url`.

| `family`                                                            | Files                                                              |
| ------------------------------------------------------------------- | ------------------------------------------------------------------ |
| `paddle_ocr`, `layout`, `formula_recognition`, `tessdata`, `gliner` | OCR, layout, table, formula and NER models                         |
| `embedding`, `reranker`, `sparse_embedding`, `late_interaction`     | Every file of the built-in presets                                 |
| `whisper`                                                           | Every file of the five Whisper sizes                               |
| `candle_ocr`                                                        | The pinned TrOCR, PaddleOCR-VL, GLM-OCR and DeepSeek-OCR releases  |
| `local_classification`, `local_captioning`                          | Every file of the experimental candidate models, in all precisions |

Models you name yourself (a `Custom` preset or a custom `model_id`) are not pinned and are not listed. Set
`verify_hash` in the transcription configuration to check Whisper files against these hashes when they are loaded.

## Offline and air-gapped use

Warm one directory on a machine with network access, copy it to the target host, and run with the
same environment plus `XBERG_OFFLINE=1`.

```bash title="Terminal"
# On a connected host: one root for both cache layouts
export XBERG_CACHE_DIR=/srv/xberg-cache
export HF_HUB_CACHE=/srv/xberg-cache/huggingface
xberg cache warm --all-table-models   # add --all-embeddings, --ner, --all-grammars as needed

# On the offline host: the same variables, plus offline mode
export XBERG_CACHE_DIR=/srv/xberg-cache
export HF_HUB_CACHE=/srv/xberg-cache/huggingface
export XBERG_OFFLINE=1
xberg doctor        # reports each capability as available, cached or missing
XBERG_API_TOKEN="$(openssl rand -hex 32)" xberg serve --host 0.0.0.0 --port 8000
```

`XBERG_OFFLINE=1` (or `HF_HUB_OFFLINE=1`, or `HUGGINGFACE_HUB_OFFLINE=1`) stops model downloads,
including Tesseract language data and the formula-recognition weights: cached files are used, and a
missing model fails immediately with an `offline mode is enabled` error instead of retrying the
network. Only warm on the connected host: `cache warm` obeys the same flags and cannot download.

`XBERG_CACHE_DIR` is read by `cache warm`, `serve`, `extract`, the MCP server and `doctor` alike, so
one value keeps them on the same models. `--cache-dir` on `cache warm` overrides it for warming only;
the runtime processes still read `XBERG_CACHE_DIR` (and the Hugging Face variables for Hub-downloaded
artifacts), so prefer the environment variables when the warm and serving hosts differ.

| Feature                                                                     | Warmed by `cache warm`                                 | Stored under                           |
| --------------------------------------------------------------------------- | ------------------------------------------------------ | -------------------------------------- |
| Layout detection and table structure — RT-DETR, TATR                        | Always                                                 | `XBERG_CACHE_DIR/layout/`              |
| Layout option — PP-DocLayout-V3 (~131 MB)                                   | `--layout-model pp_doc_layout_v3`                      | `XBERG_CACHE_DIR/layout/`              |
| Layout option — PP-DocLayout-V4 (~137 MB)                                   | `--layout-model pp_doc_layout_v4`                      | `XBERG_CACHE_DIR/layout/`              |
| Layout option — SLANeXt wired/wireless, SLANet+, table classifier (~730 MB) | `--all-table-models`                                   | `XBERG_CACHE_DIR/layout/`              |
| Tesseract language data, `tessdata_fast` (~360 MB for all 126 languages)    | Always (OCR builds); `--tessdata-languages` narrows it | `XBERG_CACHE_DIR/tessdata/fast/`       |
| Tesseract language data, `tessdata_best` (~1.15 GB for all 126 languages)   | `--tessdata-model best` (or `fast,best`)               | `XBERG_CACHE_DIR/tessdata/best/`       |
| Formula recognition (LaTeX-OCR)                                             | Always when compiled in                                | `XBERG_CACHE_DIR/formula-recognition/` |
| PaddleOCR — detection, classification, recognition, orientation             | Always (OCR builds)                                    | Hugging Face cache (`HF_HUB_CACHE`)    |
| Dense, sparse and late-interaction embeddings                               | `--all-embeddings` or `--embedding-model <preset>`     | Hugging Face cache                     |
| Rerankers, tokenizers, Whisper                                              | On first use; no warm flag                             | Hugging Face cache                     |
| GLiNER NER                                                                  | `--ner`, `--ner-model <model>` or `--all-ner-models`   | Hugging Face cache                     |

Layout models are read from `XBERG_CACHE_DIR/layout/` first and fall back to the Hugging Face cache,
so a layout model staged by an earlier `cache warm` needs no Hub request. `cache manifest` lists every
model file with its SHA-256 digest and size if you pre-populate caches by other means.

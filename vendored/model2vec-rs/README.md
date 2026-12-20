# xberg-model2vec

Pure-Rust inference for [Model2Vec](https://github.com/MinishLab/model2vec) static embedding models. This is a vendored, trimmed copy of [`model2vec-rs`](https://github.com/MinishLab/model2vec-rs) 0.6.0 (MIT), ported to Xberg's `tokenizers` 0.23 and `safetensors` 0.8 and published as `xberg-model2vec`. See [`XBERG-PATCH.md`](XBERG-PATCH.md) for the exact local changes.

The library crate is imported as `xberg_model2vec`.

## Usage

```bash
cargo add xberg-model2vec
```

Load a model from a local directory (`tokenizer.json`, `model.safetensors`, `config.json`). The crate does not download anything; fetch the files yourself.

```rust
use anyhow::Result;
use xberg_model2vec::model::StaticModel;

fn main() -> Result<()> {
    // Arguments: (local_path, normalize, subfolder)
    let model = StaticModel::from_pretrained(
        "path/to/potion-base-8M", // local model directory
        None,                     // override the model's normalization; `None` uses config.json
        None,                     // subfolder holding the model files, if not at the root
    )?;

    let sentences = vec!["Hello world".to_string(), "Rust is awesome".to_string()];
    let embeddings = model.encode(&sentences); // Vec<Vec<f32>>
    let flat = model.encode_flat(&sentences); // row-major, sentences.len() * model.dim() values
    println!("{} embeddings, {} floats", embeddings.len(), flat.len());
    Ok(())
}
```

From in-memory bytes (embedded or WASM use):

```rust
use xberg_model2vec::model::StaticModel;

let model = StaticModel::from_bytes(
    include_bytes!("tokenizer.json").as_ref(),
    include_bytes!("model.safetensors").as_ref(),
    include_bytes!("config.json").as_ref(),
    None, // normalize: None reads the value from config.json
)?;
```

Quantize an f32 model to int8 (a quarter of the memory, faster pooling):

```rust
let model = model.quantize_int8();
```

Owned, borrowed and shared constructors (`from_owned`, `from_borrowed`, `from_shared` and their `_i8` variants) and `with_max_length` are also available; see the rustdoc.

## Feature flags

* default: native build, `tokenizers` with the `fancy-regex` backend only
* `wasm`: enables `tokenizers/unstable_wasm` for `wasm32-unknown-unknown`

```bash
cargo build -p xberg-model2vec
RUSTFLAGS='--cfg getrandom_backend="wasm_js"' \
  cargo check -p xberg-model2vec --features wasm --target wasm32-unknown-unknown
```

There is no `cli`, `onig`, `fancy-regex` or `local-only` feature, no Hugging Face Hub loading and no CLI or Python binding in this copy.

---

## Upstream documentation (model2vec-rs)

The sections below describe the upstream project. They are background only: the install commands, CLI, Python bindings, feature flags and four-argument `from_pretrained` they mention do not apply to this crate.

### What is Model2Vec?

Model2Vec distills large sentence transformers into compact, fast static embedding models. See the [Model2Vec repository](https://github.com/MinishLab/model2vec) and its [documentation](https://github.com/MinishLab/model2vec/blob/main/docs/what_is_model2vec.md). This crate provides the Rust inference engine.

### Models

Pre-trained models are listed in the [MinishLab collection on Hugging Face](https://huggingface.co/collections/minishlab/model2vec-base-models-66fd9dd9b7c3b3c0f25ca90e), for example [potion-base-8M](https://huggingface.co/minishlab/potion-base-8M), [potion-base-32M](https://huggingface.co/minishlab/potion-base-32M), [potion-multilingual-128M](https://huggingface.co/minishlab/potion-multilingual-128M), [potion-retrieval-32M](https://huggingface.co/minishlab/potion-retrieval-32M) and [potion-code-16M-v2](https://huggingface.co/minishlab/potion-code-16M-v2).

### Performance (upstream benchmark)

Upstream measured `model2vec-rs` 0.5.1 against Python Model2Vec on 666,808 Wikipedia texts with `minishlab/blink-8m` on an Apple M3 Pro: about 1.13M texts/s on one thread and 4.93M texts/s on all cores, roughly 25x and 37x faster than Python. These numbers were not re-measured for this copy.

### License

MIT. Copyright (c) 2025 The Minish Lab. See [`LICENSE`](LICENSE).

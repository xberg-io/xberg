# model2vec-rs 0.6.0 vendored copy

Upstream: [MinishLab/model2vec-rs](https://github.com/MinishLab/model2vec-rs) 0.6.0 (crates.io), MIT, Copyright (c) 2025 The Minish Lab.
`LICENSE` is byte-identical to the one in the upstream crate.
Source copied: `src/model.rs`, `fast_wordpiece.rs`, `fast_unigram.rs`, `trie.rs`, `piece_table.rs`, `lib.rs`. The package is published as `xberg-model2vec` (the `model2vec-rs` crates.io name belongs to upstream).

Local changes:

- Dependencies ported to the versions Xberg already uses: `tokenizers` 0.23 (was 0.21) and `safetensors` 0.8 (was 0.5). This removes tokenizers 0.21.4, safetensors 0.5.3 and fancy-regex 0.14.0 from the build graph.
- `tokenizers` uses `fancy-regex` only, with no `esaxx_fast`, so the Windows MSVC `/MT` link failure (GH#1389) cannot recur and the former `tokenizers-model2vec` alias dependency is gone.
- Hugging Face Hub loading (`hf-hub`, `ureq`, the `onig`, `fancy-regex` and `local-only` features) and the upstream CLI (`main.rs`, `clap`) and benches are removed. `StaticModel::from_pretrained` takes a local directory only and no longer has a `token` argument. Xberg downloads model files itself and calls `StaticModel::from_bytes`.
- The `wasm` feature now only enables `tokenizers/unstable_wasm`.
- Tests that read the local Hugging Face cache were dropped; the test fixtures (`tests/fixtures/test-model-{float32,int8,vocab-quantized}`) come from the upstream repository.
- `build.rs`, `source_hash.rs` and the hidden `SOURCE_HASH` constant (Xberg addition): a hash of this crate's sources that Xberg mixes into its extraction cache keys (ADR 0120).
- `fast_unigram` (Xberg addition): `FastUnigram::from_tokenizer` returns `None` when the model's `alpha` is non-zero, since a sampling model cannot be reproduced by Viterbi; such a tokenizer keeps using the `tokenizers` crate path. `alpha` is never read from `tokenizer.json`, so only in-memory models can hit this.
- `fast_wordpiece` (Xberg addition): `from_json` assigns added-token ids the way `tokenizers` 0.23 `AddedVocabulary::add_tokens` does on a fresh tokenizer: a token already in the vocab keeps its vocab id, any other takes the next id counted up from `vocab.len()`. When two added tokens would end up on the same id (for example a sparse vocab whose size lands on an id a vocab-resident added token holds), it declines and the `tokenizers` crate path is used.

Remove this crate once upstream model2vec-rs depends on tokenizers 0.23 without `esaxx_fast`.

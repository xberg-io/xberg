# xberg-gliner

GLiNER named-entity recognition for Xberg: a span-mode ONNX Runtime backend, and an optional
Candle backend for GLiNER2.

Implementation detail of `xberg`: no stability guarantee outside the items `xberg` uses.

## Features

- `ort-bundled` (default): ONNX Runtime backend, downloading the runtime at build time.
- `ort-dynamic`: ONNX Runtime backend, loading the runtime through `ORT_DYLIB_PATH`.
- `candle`: GLiNER2 on Candle, independent of ONNX Runtime.

## Example

```rust,no_run
use xberg_gliner::{Gliner, Parameters, TextInput};

fn main() -> xberg_gliner::Result<()> {
    let model = Gliner::new(Parameters::default(), "tokenizer.json", "model.onnx")?;
    let input = TextInput::from_str(&["Ada Lovelace lived in London."], &["person", "city"])?;

    for span in &model.inference(input)?.spans[0] {
        println!("{}: {}", span.class(), span.text());
    }
    Ok(())
}
```

## License

Apache-2.0. See `LICENSE` and `NOTICE`; modifications to third-party code are described in
`ATTRIBUTIONS.md` at the repository root.

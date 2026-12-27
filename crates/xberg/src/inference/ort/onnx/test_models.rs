//! In-memory ONNX models and a word-level tokenizer, so engine tests run the real inference path
//! without downloading a model.

use tokenizers::{
    Tokenizer, models::wordlevel::WordLevel, pre_tokenizers::whitespace::WhitespaceSplit,
    processors::template::TemplateProcessing,
};

use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};

/// `TensorProto.DataType` and `AttributeProto.AttributeType` values from onnx.proto3.
const FLOAT: u64 = 1;
const INT64: u64 = 7;
const TENSOR_ATTRIBUTE: u64 = 4;

fn varint(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            break;
        }
        out.push(b | 0x80);
    }
}

fn pb_bytes(tag: u64, payload: &[u8]) -> Vec<u8> {
    let mut o = Vec::new();
    varint((tag << 3) | 2, &mut o);
    varint(payload.len() as u64, &mut o);
    o.extend_from_slice(payload);
    o
}

fn pb_varint(tag: u64, v: u64) -> Vec<u8> {
    let mut o = Vec::new();
    varint(tag << 3, &mut o);
    varint(v, &mut o);
    o
}

/// An `INT` attribute.
fn int_attribute(name: &str, value: u64) -> Vec<u8> {
    const INT_ATTRIBUTE: u64 = 2;
    [
        pb_bytes(1, name.as_bytes()),
        pb_varint(3, value),
        pb_varint(20, INT_ATTRIBUTE),
    ]
    .concat()
}

/// An `INTS` attribute.
fn ints_attribute(name: &str, values: &[u64]) -> Vec<u8> {
    const INTS_ATTRIBUTE: u64 = 7;
    let mut attribute = pb_bytes(1, name.as_bytes());
    attribute.extend(values.iter().flat_map(|&value| pb_varint(8, value)));
    attribute.extend(pb_varint(20, INTS_ATTRIBUTE));
    attribute
}

/// A node with one output, named after it.
fn node(op: &str, inputs: &[&str], output: &str, attribute: Option<Vec<u8>>) -> Vec<u8> {
    let mut node: Vec<u8> = inputs.iter().flat_map(|input| pb_bytes(1, input.as_bytes())).collect();
    node.extend(pb_bytes(2, output.as_bytes()));
    node.extend(pb_bytes(3, output.as_bytes()));
    node.extend(pb_bytes(4, op.as_bytes()));
    if let Some(attribute) = attribute {
        node.extend(pb_bytes(5, &attribute));
    }
    node
}

/// An opset 11 model over `input_ids` and `attention_mask` with the single float output `output`.
fn token_model(nodes: &[Vec<u8>], output: &str) -> Vec<u8> {
    let mut graph: Vec<u8> = nodes.iter().flat_map(|node| pb_bytes(1, node)).collect();
    graph.extend(pb_bytes(2, b"computed-output"));
    graph.extend(pb_bytes(11, &token_input("input_ids")));
    graph.extend(pb_bytes(11, &token_input("attention_mask")));
    graph.extend(pb_bytes(12, &float_output(output)));
    [pb_varint(1, 8), pb_bytes(8, &pb_varint(2, 11)), pb_bytes(7, &graph)].concat()
}

/// A model whose `[batch, seq, 2]` output holds, for every position, the token id and the padded
/// width of its batch, so a test can read from the result which texts shared a batch.
#[cfg(any(feature = "embeddings", feature = "sparse-embeddings", feature = "late-interaction"))]
pub(crate) fn token_id_and_width_model() -> Vec<u8> {
    token_model(
        &[
            node("Cast", &["input_ids"], "ids", Some(int_attribute("to", FLOAT))),
            node("Sub", &["ids", "ids"], "zeros", None),
            constant("one", &[1], &[1.0]),
            node("Add", &["zeros", "one"], "ones", None),
            node("ReduceSum", &["ones"], "width", Some(ints_attribute("axes", &[1]))),
            node("Add", &["zeros", "width"], "widths", None),
            node("Unsqueeze", &["ids"], "id_column", Some(ints_attribute("axes", &[2]))),
            node(
                "Unsqueeze",
                &["widths"],
                "width_column",
                Some(ints_attribute("axes", &[2])),
            ),
            node(
                "Concat",
                &["id_column", "width_column"],
                "last_hidden_state",
                Some(int_attribute("axis", 2)),
            ),
        ],
        "last_hidden_state",
    )
}

/// A model whose `[batch, 1]` output is the sum of each row's token ids, padding included, so a
/// row's score changes with the width of its batch.
#[cfg(feature = "reranker")]
pub(crate) fn row_id_sum_model() -> Vec<u8> {
    token_model(
        &[
            node("Cast", &["input_ids"], "ids", Some(int_attribute("to", FLOAT))),
            node("ReduceSum", &["ids"], "logits", Some(ints_attribute("axes", &[1]))),
        ],
        "logits",
    )
}

/// Four texts of 3, 6, 3 and 5 tokens under [`word_tokenizer`]. In batches of two, longest first
/// pairs the second with the fourth and the first with the third.
pub(crate) const LENGTH_ORDER_TEXTS: [&str; 4] = ["hello", "hello hello hello hello", "world", "world world world"];

/// [`word_tokenizer`] padding each batch to its longest row with `[PAD]`.
pub(crate) fn padded_word_tokenizer() -> Tokenizer {
    let mut tokenizer = word_tokenizer();
    tokenizer.with_padding(Some(tokenizers::PaddingParams {
        pad_id: 3,
        pad_token: "[PAD]".to_string(),
        ..Default::default()
    }));
    tokenizer
}

/// `value_info` of a `[batch, seq]` int64 input.
fn token_input(name: &str) -> Vec<u8> {
    let dims = [pb_bytes(1, &pb_bytes(2, b"batch")), pb_bytes(1, &pb_bytes(2, b"seq"))].concat();
    let tensor = [pb_varint(1, INT64), pb_bytes(2, &dims)].concat();
    [pb_bytes(1, name.as_bytes()), pb_bytes(2, &pb_bytes(1, &tensor))].concat()
}

/// `value_info` of a float output of any shape.
fn float_output(name: &str) -> Vec<u8> {
    [
        pb_bytes(1, name.as_bytes()),
        pb_bytes(2, &pb_bytes(1, &pb_varint(1, FLOAT))),
    ]
    .concat()
}

/// A `Constant` node writing the float tensor `values` of `shape` to `name`.
fn constant(name: &str, shape: &[usize], values: &[f32]) -> Vec<u8> {
    assert_eq!(
        shape.iter().product::<usize>(),
        values.len(),
        "{name}: shape and values disagree"
    );
    let mut tensor: Vec<u8> = shape.iter().flat_map(|&dim| pb_varint(1, dim as u64)).collect();
    tensor.extend(pb_varint(2, FLOAT));
    let raw: Vec<u8> = values.iter().flat_map(|value| value.to_le_bytes()).collect();
    tensor.extend(pb_bytes(9, &raw));
    let attribute = [
        pb_bytes(1, b"value"),
        pb_bytes(5, &tensor),
        pb_varint(20, TENSOR_ATTRIBUTE),
    ]
    .concat();
    [
        pb_bytes(2, name.as_bytes()),
        pb_bytes(3, name.as_bytes()),
        pb_bytes(4, b"Constant"),
        pb_bytes(5, &attribute),
    ]
    .concat()
}

/// A model that takes `input_ids` and `attention_mask`, ignores them and returns `outputs` in
/// order, each a float tensor of the given shape and values: it stands in for any model output.
pub(crate) fn constant_outputs_model(outputs: &[(&str, &[usize], &[f32])]) -> Vec<u8> {
    let mut graph = Vec::new();
    for (name, shape, values) in outputs {
        graph.extend(pb_bytes(1, &constant(name, shape, values)));
    }
    graph.extend(pb_bytes(2, b"constant-outputs"));
    graph.extend(pb_bytes(11, &token_input("input_ids")));
    graph.extend(pb_bytes(11, &token_input("attention_mask")));
    for (name, ..) in outputs {
        graph.extend(pb_bytes(12, &float_output(name)));
    }
    [pb_varint(1, 8), pb_bytes(8, &pb_varint(2, 13)), pb_bytes(7, &graph)].concat()
}

fn test_err(message: String) -> crate::XbergError {
    crate::XbergError::embedding(message)
}

/// A CPU session for `model`, or `None` (the test is skipped) when ONNX Runtime is unavailable.
pub(crate) fn session(test: &str, model: &[u8]) -> Option<ort::session::Session> {
    crate::inference::discovery::test_ort_environment(test)?;
    let session = super::build_session_with(
        &crate::inference::options::OrtSessionOptions::default(),
        Some(&cpu()),
        test_err,
        |builder| builder.commit_from_memory(model),
    )
    .unwrap_or_else(|e| panic!("{test}: the in-memory test model must load: {e}"));
    Some(session)
}

/// The CPU execution provider, so a test never depends on a GPU or CoreML.
pub(crate) fn cpu() -> AccelerationConfig {
    AccelerationConfig {
        provider: ExecutionProviderType::Cpu,
        device_id: 0,
    }
}

/// A word-level tokenizer over `[UNK] [CLS] [SEP] [PAD] hello world`. It adds two special tokens
/// to a text (`[CLS] $A [SEP]`) and three to a pair (`[CLS] $A [SEP] $B [SEP]`), so `"hello"`
/// encodes to three tokens and the pair `("hello", "world")` to five.
pub(crate) fn word_tokenizer() -> Tokenizer {
    let model = WordLevel::builder()
        .vocab(
            [
                ("[UNK]", 0),
                ("[CLS]", 1),
                ("[SEP]", 2),
                ("[PAD]", 3),
                ("hello", 4),
                ("world", 5),
            ]
            .into_iter()
            .map(|(token, id)| (token.to_string(), id))
            .collect(),
        )
        .unk_token("[UNK]".into())
        .build()
        .expect("word-level vocabulary");
    let mut tokenizer = Tokenizer::new(model);
    tokenizer.with_pre_tokenizer(Some(WhitespaceSplit));
    tokenizer.with_post_processor(Some(
        TemplateProcessing::builder()
            .try_single("[CLS] $A [SEP]")
            .expect("single template")
            .try_pair("[CLS] $A [SEP] $B:1 [SEP]:1")
            .expect("pair template")
            .special_tokens(vec![("[CLS]", 1), ("[SEP]", 2)])
            .build()
            .expect("template processor"),
    ));
    tokenizer
}

/// Writes `model` and the [`word_tokenizer`] files into `dir`, laid out as
/// [`super::download_model_files`] returns them, without `special_tokens_map.json`.
#[cfg(feature = "reranker")]
pub(crate) fn model_files(dir: &std::path::Path, model: &[u8]) -> super::DownloadedModel {
    let files = super::DownloadedModel {
        model: dir.join("model.onnx"),
        tokenizer: dir.join("tokenizer.json"),
        config: dir.join("config.json"),
        special_tokens: dir.join("special_tokens_map.json"),
        tokenizer_config: dir.join("tokenizer_config.json"),
    };
    std::fs::write(&files.model, model).expect("write model.onnx");
    word_tokenizer()
        .save(&files.tokenizer, false)
        .expect("write tokenizer.json");
    std::fs::write(&files.config, "{}").expect("write config.json");
    std::fs::write(&files.tokenizer_config, "{}").expect("write tokenizer_config.json");
    files
}

/// 96 texts of 3 to 291 words in a scattered order, for the tests that run a downloaded model.
pub(crate) fn mixed_length_texts() -> Vec<String> {
    const WORDS: [&str; 8] = [
        "river",
        "invoice",
        "quarterly",
        "engine",
        "harbor",
        "protein",
        "contract",
        "weather",
    ];
    (0..96_usize)
        .map(|text| {
            let words = 3 + (text * 37 % 97) * 3;
            let picked: Vec<&str> = (0..words).map(|word| WORDS[(text + word * 3) % WORDS.len()]).collect();
            picked.join(" ")
        })
        .collect()
}

/// Run both paths once to warm up, then three more times each in turn, print the fastest run of each
/// and return the last results as `(unsorted, sorted)`.
pub(crate) fn time_both_paths<O>(label: &str, unsorted: impl Fn() -> O, sorted: impl Fn() -> O) -> (O, O) {
    fn timed<O>(run: &impl Fn() -> O, fastest: &mut std::time::Duration) -> O {
        let started = web_time::Instant::now();
        let output = run();
        *fastest = (*fastest).min(started.elapsed());
        output
    }

    let mut results = (unsorted(), sorted());
    let (mut unsorted_time, mut sorted_time) = (std::time::Duration::MAX, std::time::Duration::MAX);
    for _ in 0..3 {
        results = (timed(&unsorted, &mut unsorted_time), timed(&sorted, &mut sorted_time));
    }
    println!(
        "{label}: unsorted {unsorted_time:?}, length-ordered {sorted_time:?}, gain {:.1}%",
        (1.0 - sorted_time.as_secs_f64() / unsorted_time.as_secs_f64()) * 100.0
    );
    results
}

/// Fails unless both hold the same number of values, each within 1e-5 of its counterpart.
pub(crate) fn assert_close(expected: &[f32], actual: &[f32], item: usize) {
    assert_eq!(expected.len(), actual.len(), "item {item}: value count");
    for (position, (expected, actual)) in expected.iter().zip(actual).enumerate() {
        assert!(
            (expected - actual).abs() <= 1e-5,
            "item {item}, value {position}: {expected} against {actual}"
        );
    }
}

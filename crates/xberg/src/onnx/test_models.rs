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
    crate::ort_discovery::test_ort_environment(test)?;
    let session = super::build_session_with(
        &crate::ort_options::OrtSessionOptions::default(),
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

use thiserror::Error;

/// Result type used by `xberg-gliner`.
pub type Result<T> = std::result::Result<T, GlinerError>;

/// Errors returned by GLiNER preprocessing, inference, and decoding.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum GlinerError {
    /// Input text or label data is invalid.
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// A sequence holds more model input tokens than one inference call accepts.
    #[error("input too long: at least {tokens} tokens, the limit is {limit}")]
    InputTooLong {
        /// Tokens counted when the limit was passed.
        tokens: usize,
        /// Largest accepted count.
        limit: usize,
    },
    /// Tokenizer loading or encoding failed.
    #[error("tokenizer error: {0}")]
    Tokenizer(String),
    /// Regex splitter construction failed.
    #[error("regex error: {0}")]
    Regex(#[from] regex::Error),
    /// ONNX Runtime failed.
    #[cfg(feature = "ort-backend")]
    #[error("onnx runtime error: {0}")]
    Runtime(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// An expected tensor was missing from model output.
    #[error("missing model output tensor '{0}'")]
    MissingOutput(&'static str),
    /// The loaded model does not expose the expected input or output names.
    #[error("unexpected model {kind} schema: expected {expected:?}, got {actual:?}")]
    UnexpectedModelSchema {
        /// Schema side being validated.
        kind: &'static str,
        /// Required names.
        expected: Vec<&'static str>,
        /// Actual names exposed by the model.
        actual: Vec<String>,
    },
    /// The logits tensor shape did not match the span-mode decoder contract.
    #[error("unexpected logits shape: expected {expected:?}, got {actual:?}")]
    UnexpectedLogitsShape {
        /// Expected dimensions.
        expected: Vec<usize>,
        /// Actual dimensions.
        actual: Vec<usize>,
    },
    /// Internal metadata referred to a missing item.
    #[error("index error: {target}[{index}] is missing")]
    Index {
        /// Indexed collection name.
        target: &'static str,
        /// Missing index.
        index: usize,
    },
    /// Source text offsets were not valid UTF-8 boundaries.
    #[error("invalid source text offsets {start}..{end}")]
    InvalidOffsets {
        /// Start byte offset.
        start: usize,
        /// End byte offset.
        end: usize,
    },
}

#[cfg(feature = "ort-backend")]
#[doc(hidden)]
impl From<ort::Error> for GlinerError {
    fn from(error: ort::Error) -> Self {
        Self::Runtime(Box::new(error))
    }
}

#[cfg(all(test, feature = "ort-backend"))]
mod tests {
    use super::*;

    #[test]
    fn a_runtime_error_keeps_its_source() {
        let error = GlinerError::from(ort::Error::new("boom"));

        let GlinerError::Runtime(source) = &error else {
            panic!("expected a runtime error: {error:?}");
        };
        assert!(source.downcast_ref::<ort::Error>().is_some(), "{error:?}");
    }
}

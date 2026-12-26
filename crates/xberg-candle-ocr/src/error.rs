use thiserror::Error;

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum CandleOcrError {
    /// A tensor or device operation failed.
    #[cfg(not(target_arch = "wasm32"))]
    #[error("candle error: {0}")]
    Candle(#[source] Box<dyn std::error::Error + Send + Sync>),

    #[error("tokenizer error: {0}")]
    Tokenizer(String),

    #[error("image error: {0}")]
    Image(#[from] image::ImageError),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("model load failed: {0}")]
    ModelLoadFailed(String),

    #[error("inference failed: {0}")]
    InferenceFailed(String),

    #[error("unsupported configuration: {0}")]
    UnsupportedConfig(String),

    /// A tensor had a shape that did not match what the operation expected.
    #[error("invalid tensor shape: expected {expected}, got {got}")]
    InvalidTensorShape {
        /// Description of the expected shape or rank.
        expected: String,
        /// Description of the actual shape seen.
        got: String,
    },

    /// A named weight was not found in the checkpoint or `VarBuilder`.
    #[error("missing weight: {0}")]
    MissingWeight(String),

    /// The caller's stop predicate fired during generation.
    #[error("generation cancelled")]
    Cancelled,
}

#[cfg(not(target_arch = "wasm32"))]
#[doc(hidden)]
impl From<candle_core::Error> for CandleOcrError {
    fn from(error: candle_core::Error) -> Self {
        Self::Candle(Box::new(error))
    }
}

pub type Result<T> = std::result::Result<T, CandleOcrError>;

/// Fails with [`CandleOcrError::Cancelled`] once `should_stop` reports a stop. Called once per
/// generated token so a cancelled or timed-out request releases the model instead of decoding
/// to the token limit.
#[cfg(any(
    feature = "trocr",
    feature = "paddleocr-vl",
    feature = "glm-ocr",
    feature = "deepseek-ocr"
))]
pub(crate) fn check_stop(should_stop: &(dyn Fn() -> bool + Sync)) -> Result<()> {
    if should_stop() {
        return Err(CandleOcrError::Cancelled);
    }
    Ok(())
}

#[cfg(all(
    test,
    any(
        feature = "trocr",
        feature = "paddleocr-vl",
        feature = "glm-ocr",
        feature = "deepseek-ocr"
    )
))]
mod tests {
    use super::*;

    #[test]
    fn check_stop_fails_with_cancelled_once_the_predicate_fires() {
        assert!(check_stop(&|| false).is_ok());
        assert!(matches!(check_stop(&|| true), Err(CandleOcrError::Cancelled)));
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod conversion_tests {
    use super::*;

    #[test]
    fn a_tensor_failure_keeps_its_message_and_source() {
        let error = CandleOcrError::from(candle_core::Error::Msg("shape".into()));
        assert_eq!(error.to_string(), "candle error: shape");
        let source = std::error::Error::source(&error).expect("source");
        assert!(source.downcast_ref::<candle_core::Error>().is_some());
    }
}

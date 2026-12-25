use thiserror::Error;

/// Result type used by the `candle` module.
pub type Result<T> = std::result::Result<T, GlinerCandleError>;

/// Errors returned by Candle GLiNER2 inference, LoRA loading, and merge.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum GlinerCandleError {
    /// Underlying Candle tensor/model error.
    #[error("candle error: {0}")]
    Candle(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// `xberg-gliner` prompt-encoding or decode error.
    #[error("gliner error: {0}")]
    Gliner(#[from] crate::GlinerError),
    /// Filesystem or config-parsing error during model/adapter loading.
    #[error("backend error: {0}")]
    Backend(String),
    /// The encoded input (label prompt and text) is longer than the encoder accepts. Pass the
    /// text in shorter pieces.
    #[error("input of {tokens} tokens exceeds the encoder limit of {limit}")]
    InputTooLong {
        /// Subword tokens in the encoded input.
        tokens: usize,
        /// Longest input the encoder accepts.
        limit: usize,
    },
}

#[doc(hidden)]
impl From<candle_core::Error> for GlinerCandleError {
    fn from(error: candle_core::Error) -> Self {
        Self::Candle(Box::new(error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_candle_error_keeps_its_source() {
        let error = GlinerCandleError::from(candle_core::Error::Msg("boom".to_string()));

        let GlinerCandleError::Candle(source) = &error else {
            panic!("expected a candle error: {error:?}");
        };
        assert!(source.downcast_ref::<candle_core::Error>().is_some(), "{error:?}");
    }
}

use thiserror::Error;

#[derive(Error, Debug)]
#[non_exhaustive]
pub enum OcrError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Image error: {0}")]
    ImageError(#[from] image::ImageError),
    #[error("Session not initialized")]
    SessionNotInitialized,
    /// The caller's stop check asked for the read to end.
    #[error("OCR was cancelled")]
    Cancelled,
    /// A failure from either inference backend; `source` holds the backend's own error when
    /// there is one.
    #[error("Inference error: {message}")]
    Inference {
        message: String,
        #[source]
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },
}

impl OcrError {
    /// Build an [`OcrError::Inference`] without an underlying source error.
    pub fn inference(message: impl Into<String>) -> Self {
        Self::Inference {
            message: message.into(),
            source: None,
        }
    }
}

#[cfg(feature = "ort")]
#[doc(hidden)]
impl From<ort::Error> for OcrError {
    fn from(error: ort::Error) -> Self {
        Self::Inference {
            message: error.to_string(),
            source: Some(Box::new(error)),
        }
    }
}

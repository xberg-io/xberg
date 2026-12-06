//! Core extraction service implementing [`tower::Service`].

use crate::core::config::ExtractionConfig;
#[cfg(test)]
use crate::core::extractor::{extract_bytes, extract_file};
use crate::types::ExtractedDocument;
use crate::{Result, XbergError};
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use tower::Service;

use super::request::{ExtractionRequest, ExtractionSource};

/// A [`tower::Service`] that dispatches extraction requests to the xberg
/// core library.
///
/// This service is cheap to clone and can be shared across handlers.
/// Concurrency and timeouts are managed by composing Tower layers on top
/// (see [`super::ExtractionServiceBuilder`]).
///
/// # Example
///
/// ```rust
/// use xberg::service::{ExtractionService, ExtractionRequest};
/// use xberg::ExtractionConfig;
/// use tower::ServiceExt;
///
/// # #[tokio::main]
/// # async fn main() -> xberg::Result<()> {
/// let svc = ExtractionService::new();
/// let req = ExtractionRequest::bytes(b"hello".as_slice(), "text/plain", ExtractionConfig::default());
/// let result = svc.oneshot(req).await?;
/// assert_eq!(result.content, "hello");
/// # Ok(())
/// # }
/// ```
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone)]
pub struct ExtractionService {
    _private: (),
}

impl ExtractionService {
    /// Create a new extraction service.
    pub fn new() -> Self {
        Self { _private: () }
    }
}

impl Default for ExtractionService {
    fn default() -> Self {
        Self::new()
    }
}

impl Service<ExtractionRequest> for ExtractionService {
    type Response = ExtractedDocument;
    type Error = XbergError;
    type Future = Pin<Box<dyn Future<Output = Result<ExtractedDocument>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: ExtractionRequest) -> Self::Future {
        let config = resolve_config(req.config, req.file_overrides);

        if let Some(executor) = crate::engine::seams::global_pipeline_executor() {
            return Box::pin(async move {
                let input = match req.source {
                    ExtractionSource::File { path, mime_hint } => {
                        let mut inp = crate::core::config::ExtractInput::from_uri(path.to_string_lossy().into_owned());
                        inp.mime_type = mime_hint;
                        inp
                    }
                    ExtractionSource::Bytes { data, mime_type } => {
                        crate::core::config::ExtractInput::from_bytes(data.to_vec(), mime_type, None)
                    }
                };
                let res = executor.extract_single(input, &config).await?;
                res.results
                    .into_iter()
                    .next()
                    .ok_or_else(|| {
                        let msg = res
                            .errors
                            .into_iter()
                            .next()
                            .map(|e| e.message)
                            .unwrap_or_else(|| "Temporal workflow returned no extraction result".to_string());
                        XbergError::Other(msg)
                    })
            });
        }

        #[cfg(not(test))]
        {
            let _ = (req.source, config);
            Box::pin(async {
                Err(XbergError::validation(
                    "Temporal pipeline executor is not initialized; configure TEMPORAL_ADDRESS and S3_BUCKET"
                        .to_string(),
                ))
            })
        }

        #[cfg(test)]
        match req.source {
            ExtractionSource::File { path, mime_hint } => {
                Box::pin(async move { extract_file(&path, mime_hint.as_deref(), &config).await })
            }
            ExtractionSource::Bytes { data, mime_type } => {
                Box::pin(async move { extract_bytes(&data, &mime_type, &config).await })
            }
        }
    }
}

/// Merge optional per-file overrides into the base config.
fn resolve_config(
    base: ExtractionConfig,
    overrides: Option<crate::core::config::FileExtractionConfig>,
) -> ExtractionConfig {
    match overrides {
        Some(file_overrides) => base.with_file_overrides(&file_overrides),
        None => base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::task::Poll;
    use tower::Service;

    #[test]
    fn poll_ready_returns_ready() {
        let mut svc = ExtractionService::new();
        let waker = std::task::Waker::noop();
        let mut cx = Context::from_waker(waker);
        assert!(matches!(svc.poll_ready(&mut cx), Poll::Ready(Ok(()))));
    }

    #[tokio::test]
    async fn extract_plain_text_bytes() {
        let mut svc = ExtractionService::new();
        let req = ExtractionRequest::bytes(b"hello".as_slice(), "text/plain", ExtractionConfig::default());
        let result = svc.call(req).await.expect("extraction should succeed");
        assert!(result.content.contains("hello"));
    }

    #[tokio::test]
    async fn extract_from_tempfile() {
        let mut svc = ExtractionService::new();
        let mut tmp = tempfile::Builder::new()
            .suffix(".txt")
            .tempfile()
            .expect("failed to create tempfile");
        tmp.write_all(b"tempfile content").expect("failed to write");
        tmp.flush().expect("failed to flush");

        let req = ExtractionRequest::file(tmp.path(), ExtractionConfig::default());
        let result = svc.call(req).await.expect("extraction should succeed");
        assert!(result.content.contains("tempfile content"));
    }
}

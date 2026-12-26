//! REST API server for Xberg document extraction.
//!
//! This module provides an Axum-based HTTP server for document extraction
//! with endpoints for single and batch extraction operations.
//!
//! # Endpoints
//!
//! The native routes are under `/v2`. `/health`, `/ready` and the OpenWebUI and Docling routes are
//! at the root. The OpenWebUI and Docling routes need the `api-compat` feature.
//!
//! The `/admin` routes require [`ServerConfig::admin_token`](crate::ServerConfig) and answer 403
//! without one.
//!
//! - `POST /v2/extract` - Extract text from uploaded files (multipart form data)
//! - `POST /v2/detect` - Detect MIME type of an uploaded file (multipart form data)
//! - `GET /health` - Health check endpoint
//! - `GET /ready` - Readiness endpoint: 503 until `XBERG_WARM` warm-up finishes, then 200
//! - `GET /v2/version` - Version information
//! - `GET /admin/cache/stats` - Get cache statistics
//! - `GET /admin/cache/manifest` - Get model manifest with checksums and sizes
//! - `POST /admin/cache/warm` - Pre-download models to cache
//! - `DELETE /admin/cache/clear` - Clear all cached files
//! - `PUT /process` - OpenWebUI "External" engine compatibility
//! - `POST /v1/convert/file` - OpenWebUI "Docling" engine compatibility (docling-serve drop-in)
//! - `POST /v1/convert/file/async` - Docling-compatible asynchronous conversion task submission
//! - `GET /v1/status/poll/{task_id}` - Poll a Docling conversion task's status
//! - `GET /v1/result/{task_id}` - Fetch a Docling conversion task's result
//! - `GET /admin/metrics` - Prometheus text-format extraction metrics (requires the `prometheus` feature)
//!
//! # Examples
//!
//! ## Starting the server
//!
//! ```no_run
//! use xberg::{ExtractionConfig, ServerConfig, api::serve};
//!
//! #[tokio::main]
//! async fn main() -> xberg::Result<()> {
//!     let mut server = ServerConfig::default();
//!     server.apply_env_overrides()?;
//!     serve(ExtractionConfig::default(), server).await
//! }
//! ```
//!
//! ## Embedding the router in your app
//!
//! ```no_run
//! use axum::Router;
//! use xberg::{ExtractionConfig, ServerConfig, api::router};
//!
//! # fn main() -> xberg::Result<()> {
//! let mut server = ServerConfig::default();
//! server.apply_env_overrides()?;
//! let xberg_router = router(ExtractionConfig::default(), server)?;
//!
//! // Nest under an /api prefix, next to your own routes.
//! let app: Router = Router::new().nest("/api", xberg_router);
//! # Ok(())
//! # }
//! ```
//!
//! # cURL Examples
//!
//! ```bash
//! # Single file extraction
//! curl -F "files=@document.pdf" http://localhost:8000/v2/extract
//!
//! # Multiple files with OCR config
//! curl -F "files=@doc1.pdf" -F "files=@doc2.jpg" \
//!      -F 'config={"ocr":{"language":"eng"}}' \
//!      http://localhost:8000/v2/extract
//!
//! # Omit Base64 image data and return metadata only
//! curl -F "files=@document.pdf" -F 'include_image_data=false' \
//!      -F 'config={"images":{"extract_images":true}}' \
//!      http://localhost:8000/v2/extract
//!
//! # Health check
//! curl http://localhost:8000/health
//!
//! # Version
//! curl http://localhost:8000/v2/version
//!
//! # Cache statistics
//! curl http://localhost:8000/admin/cache/stats
//!
//! # Clear cache
//! curl -X DELETE http://localhost:8000/admin/cache/clear
//!
//! ```

mod admission;
pub(crate) mod auth;
mod connections;
mod envelope;
mod error;
mod handlers;
#[cfg(feature = "api")]
pub(crate) mod jobs;
mod multipart;
#[cfg(feature = "api")]
pub mod openapi;
#[cfg(feature = "api-compat")]
mod openweb;
pub(crate) mod readiness;
mod response;
mod router;
mod startup;
mod types;

#[cfg(feature = "mcp-http")]
pub(crate) use admission::RequestBounds;
#[cfg(feature = "mcp-http")]
pub(crate) use connections::{DRAIN_DEADLINE, HEADER_READ_TIMEOUT, serve_connections, shutdown_signal};
pub use error::ApiError;
pub use router::router;
#[cfg(feature = "mcp-http")]
pub(crate) use router::{harden_mcp_routes, resolve_max_concurrent_requests};
pub use startup::serve;
pub use types::{
    ApiSizeLimits, ApiState, CacheClearResponse, CacheStatsResponse, DetectResponse, ErrorCode, ErrorResponse,
    HealthResponse, ManifestEntryResponse, ManifestResponse, VersionResponse, WarmRequest, WarmResponse,
};
#[cfg(feature = "api-compat")]
pub use types::{
    DoclingCompatDocument, DoclingCompatError, DoclingCompatResponse, OpenWebDocumentMetadata, OpenWebDocumentResponse,
};

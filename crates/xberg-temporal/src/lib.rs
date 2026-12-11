//! Temporal workflow orchestration and S3/MinIO object-storage pipeline for Xberg.
//!
//! All heavy document payloads, offloaded embedded images, intermediate stage snapshots,
//! and content-addressed cache entries live in S3/MinIO via [`storage::BlobStore`], while
//! Temporal workflow state tracks lightweight control flow, stage status, and object keys.

#![deny(unsafe_code)]
#![deny(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

pub mod activities;
pub mod aws_textract;
pub mod client;
pub mod config;
pub mod deepseek_ocr;
pub mod error;
pub mod executor;
pub mod gcp_documentai;
mod payload_codec;
pub mod snapshot;
pub mod storage;
pub mod types;
pub mod worker;
pub mod workflows;

pub use aws_textract::{
    AWS_TEXTRACT_BACKEND_NAME, AwsTextractOcrBackend, AwsTextractOptions, register_aws_textract_ocr_backend,
};
pub use client::{TemporalJobStatus, XbergTemporalClient};
pub use config::{RuntimeConfig, StorageConfig, TaskQueueConfig, TemporalConfig};
pub use deepseek_ocr::{
    DEEPSEEK_API_BACKEND_NAME, DeepseekApiOcrBackend, DeepseekApiOptions, register_deepseek_api_ocr_backend,
};
pub use error::{Retryability, TemporalPipelineError, TemporalResult};
pub use gcp_documentai::{
    GCP_DOCUMENTAI_BACKEND_NAME, GcpDocumentAiOcrBackend, GcpDocumentAiOptions, register_gcp_documentai_ocr_backend,
};
pub use snapshot::{OffloadedImageRef, PipelineSnapshot};
pub use storage::{BlobStore, ObjectRef, ObjectStoreBlobStore, S3CacheBackend};
pub use types::{
    BatchDocumentItem, BatchExtractionWorkflowInput, BatchExtractionWorkflowOutput, BatchItemOutcome,
    BatchProgressState, ChunkTextWorkflowInput, ChunkTextWorkflowOutput, EmbedTextWorkflowInput,
    EmbedTextWorkflowOutput, ExtractionWorkflowInput, ExtractionWorkflowOutput, UrlIngestionWorkflowInput,
    UrlIngestionWorkflowOutput, WorkflowProgressState, WorkflowStage,
};
pub use worker::{WorkerRunOptions, run_worker};
pub use workflows::{
    BatchExtractionWorkflow, ChunkTextWorkflow, DocumentExtractionWorkflow, EmbedTextWorkflow, UrlIngestionWorkflow,
};

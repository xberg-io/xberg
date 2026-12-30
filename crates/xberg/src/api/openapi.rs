//! OpenAPI 3.1 schema generation for Xberg API.
//!
//! This module generates OpenAPI documentation from Rust types using utoipa.
//! The schema is available at the `/v2/openapi.json` endpoint.

#[cfg(feature = "api")]
use utoipa::OpenApi;

/// OpenAPI documentation structure.
///
/// Defines all endpoints, request/response schemas, and examples
/// for the Xberg document extraction API.
#[cfg(feature = "api")]
#[derive(OpenApi)]
#[openapi(
    info(
        title = "Xberg API",
        version = env!("CARGO_PKG_VERSION"),
        description = "High-performance document intelligence API for extracting text, metadata, and structured data from PDFs, Office documents, images, and 135 formats.",
        contact(
            name = "Xberg",
            url = "https://xberg.io"
        ),
        license(
            name = "Apache-2.0 OR MIT"
        )
    ),
    servers(
        (url = "http://localhost:8000", description = "Local development server")
    ),
    paths(
        crate::api::handlers::health_handler,
        crate::api::readiness::ready_handler,
        crate::api::handlers::extract_handler,
        crate::api::handlers::extract_async_handler,
        crate::api::handlers::job_status_handler,
        crate::api::handlers::cancel_job_handler,
        crate::api::handlers::detect_handler,
        crate::api::handlers::formats_handler,
        crate::api::handlers::cache_stats_handler,
        crate::api::handlers::cache_clear_handler,
        crate::api::handlers::cache_manifest_handler,
        crate::api::handlers::cache_warm_handler,
        crate::api::handlers::version_handler,
    ),
    components(
        schemas(
            crate::api::types::HealthResponse,
            crate::api::readiness::ReadyResponse,
            crate::api::types::PluginStatus,
            crate::api::types::ErrorResponse,
            crate::api::types::ErrorCode,
            crate::api::types::CacheStatsResponse,
            crate::api::types::CacheClearResponse,
            crate::api::types::VersionResponse,
            crate::api::types::DetectResponse,
            crate::api::types::AsyncJobResponse,
            crate::api::types::JobState,
            crate::api::types::JobStatus,
            crate::api::types::ManifestResponse,
            crate::api::types::ManifestEntryResponse,
            crate::api::types::WarmRequest,
            crate::api::types::WarmResponse,
            crate::api::handlers::JsonUnifiedExtractRequest,
            crate::api::handlers::JsonExtractInput,
            crate::api::handlers::JsonExtractInputObject,
            crate::api::handlers::ExtractMultipartForm,
            crate::api::handlers::DetectMultipartForm,
            crate::core::mime::SupportedFormat,
            crate::core::config::MimeDetectionPolicy,
            crate::core::config::ExtractionResult,
            crate::core::config::ExtractionSummary,
            crate::core::config::ExtractionErrorItem,
            crate::core::config::ExtractionErrorType,
            crate::types::extraction::ExtractedDocument,
            crate::types::extraction::Chunk,
            crate::types::extraction::ChunkMetadata,
            crate::types::extraction::ExtractedImage,
            crate::types::extraction::Element,
            crate::types::extraction::ElementMetadata,
            crate::types::extraction::ElementType,
            crate::types::extraction::BoundingBox,
            crate::types::ocr_elements::OcrElement,
            crate::types::ocr_elements::OcrBoundingGeometry,
            crate::types::ocr_elements::OcrConfidence,
            crate::types::ocr_elements::OcrRotation,
            crate::types::ocr_elements::OcrElementLevel,
            crate::types::ocr_elements::OcrElementConfig,
            crate::types::metadata::Metadata,
            crate::types::metadata::SourceInfo,
            crate::types::tables::Table,
            crate::types::page::PageContent,
            crate::types::coordinate_frame::CoordinateOrigin,
            crate::types::coordinate_frame::CoordinateUnit,
            crate::types::coordinate_frame::OcrPageCoordinateFrame,
            crate::types::coordinate_frame::PdfPageCoordinateFrame,
            // Nested schemas reachable from the types above. utoipa emits a `$ref`
            // for each of these but only defines a component for types listed here,
            // so omitting one produces a dangling pointer (#251). ~keep
            crate::types::extraction::ArchiveEntry,
            crate::types::extraction::DocumentCounts,
            crate::types::extraction::LanguageConfidence,
            crate::types::extraction::ExtractionMethod,
            crate::types::extraction::LlmUsage,
            crate::types::extraction::OcrPageFailure,
            crate::types::extraction::ProcessingWarning,
            crate::types::annotations::PdfAnnotation,
            crate::types::classification::PageClassification,
            crate::types::document_structure::DocumentStructure,
            crate::types::entity::Entity,
            crate::types::form_field::PdfFormField,
            crate::types::formula::Formula,
            crate::types::redaction::RedactionReport,
            crate::types::revisions::DocumentRevision,
            crate::types::summary::DocumentSummary,
            crate::types::translation::Translation,
            crate::types::uri::ExtractedUri,
            // Transitive closure of the above. `NodeIndex` is deliberately absent: utoipa
            // registers it anyway through `<NodeIndex as ToSchema>::schemas(..)` when it
            // walks `DocumentNode`, so listing it here would be redundant. It is NOT
            // inlined — a container-level `schema(value_type = u32)` changes `NodeIndex`'s
            // own schema body, not how a referring field is typed, so `DocumentNode::parent`
            // is still emitted as a `$ref`. ~keep
            crate::types::document_structure::DocumentNode,
            crate::types::document_structure::DocumentRelationship,
            crate::types::document_structure::RelationshipKind,
            crate::types::document_structure::NodeContent,
            crate::types::document_structure::ContentLayer,
            crate::types::document_structure::TextAnnotation,
            crate::types::document_structure::AnnotationKind,
            crate::types::document_structure::TableGrid,
            crate::types::document_structure::GridCell,
            // Second-order nested schemas: reachable only through fields on the
            // "transitive closure" types above (`Metadata::pages`/`::format`,
            // `PageContent::layout_regions`/`::hierarchy`, `ExtractedImage::qr_codes`,
            // the post-processor output fields on `ExtractedDocument` — redaction,
            // revisions, classification, entities, summary, URIs, PDF
            // annotations/forms — and `Chunk`'s sparse/late-interaction embeddings).
            // Same rule as above: an unlisted type here leaves its `$ref` dangling
            // (#1424). ~keep
            crate::types::page::PageStructure,
            crate::types::page::PageUnitType,
            crate::types::page::PageBoundary,
            crate::types::page::PageInfo,
            crate::types::page::LayoutRegion,
            crate::types::page::PageHierarchy,
            crate::types::page::HierarchicalBlock,
            crate::types::extraction::ChunkType,
            crate::types::extraction::HeadingContext,
            crate::types::extraction::HeadingLevel,
            crate::types::extraction::PageSpan,
            crate::types::extraction::ImageKind,
            crate::types::qr::QrCode,
            crate::types::qr::QrBoundingBox,
            crate::types::classification::ClassificationLabel,
            crate::types::entity::EntityCategory,
            crate::types::form_field::FormFieldType,
            crate::types::redaction::RedactionFinding,
            crate::types::redaction::RedactionStrategy,
            crate::types::redaction::PiiCategory,
            crate::types::revisions::DiffLine,
            crate::types::revisions::CellChange,
            crate::types::revisions::PropertyChange,
            crate::types::revisions::RevisionKind,
            crate::types::revisions::RevisionAnchor,
            crate::types::revisions::RevisionDelta,
            crate::types::annotations::PdfAnnotationType,
            crate::types::uri::UriKind,
            crate::types::summary::SummaryStrategy,
            crate::types::formats::ImagePreprocessingMetadata,
            crate::SparseEmbedding,
            crate::MultiVectorEmbedding,
            // `Metadata::format`'s discriminated-union target and its variants. Some variant
            // types are registered by `ResultPayloadSchemas` below instead. ~keep
            crate::types::metadata::FormatMetadata,
            crate::types::metadata::ExcelMetadata,
            crate::types::metadata::EmailMetadata,
            crate::types::metadata::PptxMetadata,
            crate::types::metadata::ArchiveMetadata,
            crate::types::metadata::ImageMetadata,
            crate::types::metadata::XmlMetadata,
            crate::types::metadata::TextMetadata,
            crate::types::metadata::TextDirection,
            crate::types::metadata::HeaderMetadata,
            crate::types::metadata::LinkMetadata,
            crate::types::metadata::LinkType,
            crate::types::metadata::ImageMetadataType,
            crate::types::metadata::ImageType,
            crate::types::metadata::StructuredData,
            crate::types::metadata::StructuredDataType,
            crate::types::metadata::HtmlMetadata,
            crate::types::metadata::OcrMetadata,
            crate::types::metadata::CsvMetadata,
            crate::types::metadata::PstMetadata,
            crate::types::metadata::BibtexMetadata,
            crate::types::metadata::CitationMetadata,
            crate::types::metadata::YearRange,
            crate::types::metadata::FictionBookMetadata,
            crate::types::metadata::DbfMetadata,
            crate::types::metadata::DbfFieldInfo,
            crate::types::metadata::JatsMetadata,
            crate::types::metadata::ContributorRole,
            crate::types::metadata::EpubMetadata,
        )
    ),
    tags(
        (name = "health", description = "Health and status endpoints"),
        (name = "extraction", description = "Document extraction endpoints"),
        (name = "cache", description = "Cache management endpoints")
    )
)]
#[cfg_attr(alef, alef(skip))]
pub struct ApiDoc;

// Result payloads reached from `ExtractedDocument` that `ApiDoc` does not list. Leaving one
// unregistered emits a `$ref` with no matching component, which makes the published spec
// unusable for codegen (#251). ~keep
#[cfg(feature = "api")]
#[derive(OpenApi)]
#[openapi(components(schemas(
    crate::types::metadata::CodeDataAttribute,
    crate::types::metadata::CodeDataNodeKind,
    crate::types::metadata::CodeMetadata,
    crate::types::metadata::CodeChunkInfo,
    crate::types::metadata::CodeDataNode,
    crate::types::confidence::ExtractionConfidence,
    crate::types::confidence::SchemaCompliance,
    crate::types::keywords::Keyword,
    crate::types::keywords::KeywordAlgorithm,
    crate::types::pdf_metadata::PdfMetadata,
    crate::types::metadata::DocxMetadata,
    crate::types::metadata::AudioMetadata,
)))]
#[cfg_attr(alef, alef(skip))]
struct ResultPayloadSchemas;

// `/admin/metrics` is only routed when the `prometheus` feature is enabled (it requires both
// `api` and `otel`; see the `prometheus` feature definition), so its path lives in its
// own gated `OpenApi` document rather than in `ApiDoc::paths(..)` directly, which would
// fail to compile without the feature.
#[cfg(all(feature = "api", feature = "prometheus"))]
#[derive(OpenApi)]
#[openapi(paths(crate::api::handlers::metrics_handler))]
#[cfg_attr(alef, alef(skip))]
struct PrometheusPaths;

#[cfg(feature = "api-compat")]
#[derive(OpenApi)]
#[openapi(
    paths(
        crate::api::openweb::openweb_external_handler,
        crate::api::openweb::openweb_docling_handler,
        crate::api::openweb::openweb_docling_async_handler,
        crate::api::openweb::openweb_docling_status_handler,
        crate::api::openweb::openweb_docling_result_handler,
    ),
    components(schemas(
        crate::api::types::OpenWebDocumentResponse,
        crate::api::types::OpenWebDocumentMetadata,
        crate::api::types::DoclingCompatResponse,
        crate::api::types::DoclingCompatDocument,
        crate::api::types::DoclingCompatError,
        crate::api::types::DoclingTaskStatusResponse,
        crate::api::openweb::DoclingMultipartForm,
    )),
    tags((name = "openweb", description = "OpenWebUI compatibility endpoints"))
)]
#[cfg_attr(alef, alef(skip))]
struct CompatPaths;

#[cfg(feature = "api")]
const BEARER_SCHEME: &str = "bearerAuth";
#[cfg(feature = "api")]
const API_KEY_SCHEME: &str = "apiKeyAuth";

/// Declare the supported authentication headers and their error responses.
///
/// Ordinary API routes allow unauthenticated requests when no API token is configured.
/// The /admin operations require the admin token in either supported header.
///
/// Runs on the merged document so it covers paths added after `ApiDoc::openapi()`.
#[cfg(feature = "api")]
fn add_auth(document: &mut utoipa::openapi::OpenApi) {
    use utoipa::openapi::{
        Content, Ref, Response,
        security::{ApiKey, ApiKeyValue, Http, HttpAuthScheme, SecurityRequirement, SecurityScheme},
    };

    let components = document.components.get_or_insert_with(Default::default);
    components.add_security_scheme(BEARER_SCHEME, SecurityScheme::Http(Http::new(HttpAuthScheme::Bearer)));
    components.add_security_scheme(
        API_KEY_SCHEME,
        SecurityScheme::ApiKey(ApiKey::Header(ApiKeyValue::new("X-Api-Key"))),
    );
    let alternatives = [
        SecurityRequirement::new(BEARER_SCHEME, Vec::<String>::new()),
        SecurityRequirement::new(API_KEY_SCHEME, Vec::<String>::new()),
    ];
    document.security = Some(
        std::iter::once(SecurityRequirement::default())
            .chain(alternatives.iter().cloned())
            .collect(),
    );

    let error_response = |description: &str| {
        let mut response = Response::new(description);
        response.content.insert(
            "application/json".to_string(),
            Content::new(Some(Ref::from_schema_name("ErrorResponse"))).into(),
        );
        response
    };
    let unauthorized = error_response("Missing or invalid token");
    let forbidden = error_response("The admin token is required, or the server has none");
    for (path, item) in document.paths.paths.iter_mut() {
        if path == "/health" || path == "/ready" {
            continue;
        }
        let operations = [
            &mut item.get,
            &mut item.put,
            &mut item.post,
            &mut item.delete,
            &mut item.patch,
        ];
        let admin = path.starts_with("/admin/");
        for operation in operations.into_iter().flatten() {
            if admin {
                operation.security = Some(alternatives.to_vec());
                operation
                    .responses
                    .responses
                    .entry("403".to_string())
                    .or_insert_with(|| forbidden.clone().into());
            }
            operation
                .responses
                .responses
                .entry("401".to_string())
                .or_insert_with(|| unauthorized.clone().into());
        }
    }
}

/// Require an input in multipart forms without excluding any accepted spelling.
/// The parser also accepts additional Docling settings as individual fields.
#[cfg(feature = "api")]
fn require_multipart_inputs(document: &mut utoipa::openapi::OpenApi) {
    use utoipa::openapi::schema::{AllOfBuilder, AnyOfBuilder, ObjectBuilder};

    let Some(components) = document.components.as_mut() else {
        return;
    };
    let forms: &[(&str, &[&str])] = &[
        ("ExtractMultipartForm", &["file", "files", "urls", "inputs"]),
        #[cfg(feature = "api-compat")]
        ("DoclingMultipartForm", &["file", "files"]),
    ];
    for &(name, fields) in forms {
        let Some(form) = components.schemas.remove(name) else {
            continue;
        };
        let mut alternatives = AnyOfBuilder::new();
        for &field in fields {
            alternatives = alternatives.item(ObjectBuilder::new().required(field));
        }
        components.schemas.insert(
            name.to_string(),
            AllOfBuilder::new().item(form).item(alternatives).into(),
        );
    }
}

/// Generate OpenAPI JSON schema.
///
/// Returns the complete OpenAPI 3.1 specification as a JSON string.
///
/// # Examples
///
/// ```no_run
/// use xberg::api::openapi::openapi_json;
///
/// let schema = openapi_json();
/// println!("{}", schema);
/// ```
#[cfg(feature = "api")]
#[cfg_attr(alef, alef(skip))]
pub fn openapi_json() -> String {
    #[allow(unused_mut)]
    let mut document = ApiDoc::openapi();

    document.merge(ResultPayloadSchemas::openapi());
    #[cfg(feature = "api-compat")]
    document.merge(CompatPaths::openapi());
    #[cfg(feature = "prometheus")]
    document.merge(PrometheusPaths::openapi());
    add_auth(&mut document);
    require_multipart_inputs(&mut document);

    document.to_pretty_json().unwrap_or_else(|_| "{}".to_string())
}

#[cfg(not(feature = "api"))]
#[cfg_attr(alef, alef(skip))]
pub(crate) fn openapi_json() -> String {
    r#"{"error": "API feature not enabled"}"#.to_string()
}

/// Recursively collect every `$ref` target string in a JSON value.
///
/// A `$ref` key is never descended into, so a schema that legitimately contains
/// a property literally named `$ref` cannot smuggle in a false positive.
#[cfg(all(test, feature = "api"))]
fn collect_refs(value: &serde_json::Value, found: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map {
                if key == "$ref" {
                    if let Some(reference) = child.as_str() {
                        found.push(reference.to_string());
                    }
                } else {
                    collect_refs(child, found);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_refs(item, found);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "api")]
    use super::*;

    #[test]
    #[cfg(feature = "api")]
    fn test_openapi_schema_generation() {
        let schema = openapi_json();
        assert!(!schema.is_empty());
        assert!(schema.contains("Xberg API"));
        assert!(schema.contains("/health"));
        assert!(schema.contains("/v2/extract"));
    }

    #[test]
    #[cfg(feature = "api")]
    fn test_openapi_schema_valid_json() {
        let schema = openapi_json();
        let parsed: serde_json::Value = serde_json::from_str(&schema).expect("Invalid JSON");
        assert!(parsed.is_object());
        assert!(parsed["openapi"].is_string());
    }

    #[test]
    #[cfg(feature = "api")]
    fn should_publish_mime_detection_policy_as_a_snake_case_enum_component() {
        let document: serde_json::Value =
            serde_json::from_str(&openapi_json()).expect("OpenAPI document must be valid JSON");
        let schema = &document["components"]["schemas"]["MimeDetectionPolicy"];

        assert_eq!(schema["type"], "string");
        assert_eq!(
            schema["enum"],
            serde_json::json!(["prefer_content", "trust_extension", "content_only"])
        );
    }

    #[test]
    #[cfg(feature = "api")]
    fn test_openapi_includes_all_endpoints() {
        let schema = openapi_json();
        assert!(schema.contains("/health"));
        assert!(schema.contains("/v2/version"));
        assert!(schema.contains("/v2/extract"));
        assert!(schema.contains("/v2/detect"));
        assert!(schema.contains("/admin/cache/stats"));
        assert!(schema.contains("/admin/cache/clear"));
        assert!(schema.contains("/admin/cache/manifest"));
        assert!(schema.contains("/admin/cache/warm"));
    }

    #[test]
    #[cfg(feature = "api")]
    fn should_document_the_compat_routes_only_with_api_compat_and_never_info() {
        let document: serde_json::Value =
            serde_json::from_str(&openapi_json()).expect("OpenAPI document must be valid JSON");
        let paths = document["paths"]
            .as_object()
            .expect("document must have a paths object");

        for path in [
            "/process",
            "/v1/convert/file",
            "/v1/convert/file/async",
            "/v1/status/poll/{task_id}",
            "/v1/result/{task_id}",
        ] {
            assert_eq!(paths.contains_key(path), cfg!(feature = "api-compat"), "{path}");
        }
        assert!(!paths.contains_key("/info"));
    }

    /// The async job endpoints are routed, so they must also be documented.
    ///
    /// `/v2/extract-async` and `/v2/jobs/{job_id}` are live routes of `router`,
    /// but they were absent from `ApiDoc`'s `paths(..)` list, making the entire
    /// async workflow invisible to `/v2/openapi.json` and to every generated client
    /// (#249).
    #[test]
    #[cfg(feature = "api")]
    fn should_document_async_job_endpoints_in_openapi() {
        let document: serde_json::Value =
            serde_json::from_str(&openapi_json()).expect("OpenAPI document must be valid JSON");
        assert!(document["paths"].is_object(), "document must have a paths object");
        // Index the `Value`, not the inner `Map`: a missing key yields `Null`
        // (a clean assertion failure) instead of panicking inside the indexer.
        let paths = &document["paths"];

        let async_operations: Vec<&str> = ["get", "post", "put", "delete"]
            .into_iter()
            .filter(|method| paths["/v2/extract-async"].get(*method).is_some())
            .collect();
        assert_eq!(
            async_operations,
            vec!["post"],
            "/v2/extract-async must expose exactly POST"
        );

        let job_operations: Vec<&str> = ["get", "post", "put", "delete"]
            .into_iter()
            .filter(|method| paths["/v2/jobs/{job_id}"].get(*method).is_some())
            .collect();
        assert_eq!(
            job_operations,
            vec!["get", "delete"],
            "/v2/jobs/{{job_id}} must expose exactly GET and DELETE"
        );

        // Collect refs from the 202 subtree rather than asserting one fixed JSON
        // path: utoipa may emit the reference bare or wrapped (e.g. in `allOf`),
        // and the property under test is which schema it points at, not the shape.
        let mut accepted_refs = Vec::new();
        collect_refs(
            &paths["/v2/extract-async"]["post"]["responses"]["202"],
            &mut accepted_refs,
        );
        assert_eq!(
            accepted_refs,
            vec!["#/components/schemas/AsyncJobResponse"],
            "the 202 response must reference exactly AsyncJobResponse"
        );

        let schemas = document["components"]["schemas"]
            .as_object()
            .expect("document must have component schemas");
        for name in ["AsyncJobResponse", "JobStatus", "JobState"] {
            assert!(schemas.contains_key(name), "component schema '{name}' must be defined");
        }
    }

    /// `/v2/extract` and `/v2/extract-async` both reject an unsupported request `Content-Type`
    /// with HTTP 415 (see `UnifiedExtractRequest::from_request`), but the OpenAPI document
    /// did not declare 415 as a possible response for either operation — an undocumented
    /// status code that fails contract testing (schemathesis) even though the handler
    /// behavior is correct.
    #[test]
    #[cfg(feature = "api")]
    fn should_declare_415_for_unsupported_content_type_on_extract_operations() {
        let document: serde_json::Value =
            serde_json::from_str(&openapi_json()).expect("OpenAPI document must be valid JSON");
        let paths = &document["paths"];

        for (path, method) in [("/v2/extract", "post"), ("/v2/extract-async", "post")] {
            let responses = &paths[path][method]["responses"];
            assert_eq!(
                responses["415"]["description"].as_str(),
                Some("Unsupported Content-Type"),
                "{path} {method} must declare a 415 response"
            );

            let mut refs = Vec::new();
            collect_refs(&responses["415"], &mut refs);
            assert_eq!(
                refs,
                vec!["#/components/schemas/ErrorResponse"],
                "{path} {method}'s 415 response must reference exactly ErrorResponse"
            );
        }
    }

    #[test]
    #[cfg(feature = "api-compat")]
    fn should_document_docling_async_endpoints_in_openapi() {
        let document: serde_json::Value =
            serde_json::from_str(&openapi_json()).expect("OpenAPI document must be valid JSON");
        let paths = &document["paths"];

        let mut accepted_refs = Vec::new();
        collect_refs(
            &paths["/v1/convert/file/async"]["post"]["responses"]["200"],
            &mut accepted_refs,
        );
        assert_eq!(
            accepted_refs,
            vec!["#/components/schemas/DoclingTaskStatusResponse"],
            "POST /v1/convert/file/async must return DoclingTaskStatusResponse"
        );

        for (operation, path) in [
            ("post", "/v1/convert/file/async"),
            ("get", "/v1/status/poll/{task_id}"),
            ("get", "/v1/result/{task_id}"),
        ] {
            let responses = &paths[path][operation]["responses"];
            let mut server_error_refs = Vec::new();
            collect_refs(&responses["500"], &mut server_error_refs);
            assert_eq!(
                server_error_refs,
                vec!["#/components/schemas/ErrorResponse"],
                "{operation} {path} must declare its 500 ErrorResponse"
            );
        }

        for path in ["/v1/status/poll/{task_id}", "/v1/result/{task_id}"] {
            let mut not_found_refs = Vec::new();
            collect_refs(&paths[path]["get"]["responses"]["404"], &mut not_found_refs);
            assert_eq!(
                not_found_refs,
                vec!["#/components/schemas/ErrorResponse"],
                "GET {path} must declare its 404 ErrorResponse"
            );
        }

        let result_refs = &paths["/v1/result/{task_id}"]["get"]["responses"]["200"];
        let mut result_schema_refs = Vec::new();
        collect_refs(result_refs, &mut result_schema_refs);
        assert_eq!(
            result_schema_refs,
            vec!["#/components/schemas/DoclingCompatResponse"],
            "GET /v1/result/{{task_id}} must return the unified DoclingCompatResponse shape"
        );

        let schemas = document["components"]["schemas"]
            .as_object()
            .expect("document must have component schemas");
        let result_schema = &schemas["DoclingCompatResponse"];
        assert!(
            result_schema["properties"]["errors"].is_object(),
            "DoclingCompatResponse must expose the optional errors collection"
        );
        assert!(
            result_schema["required"]
                .as_array()
                .is_none_or(|required| !required.iter().any(|field| field == "errors")),
            "DoclingCompatResponse.errors must be optional in the schema"
        );
        assert!(
            schemas.contains_key("DoclingCompatError"),
            "DoclingCompatError must be a defined schema"
        );
    }

    #[test]
    #[cfg(feature = "api-compat")]
    fn should_declare_422_499_501_504_on_the_openweb_extraction_operations() {
        let document: serde_json::Value =
            serde_json::from_str(&openapi_json()).expect("OpenAPI document must be valid JSON");

        for (path, method) in [("/process", "put"), ("/v1/convert/file", "post")] {
            let responses = &document["paths"][path][method]["responses"];
            for status in ["422", "499", "501", "504"] {
                let mut refs = Vec::new();
                collect_refs(&responses[status], &mut refs);
                assert_eq!(
                    refs,
                    vec!["#/components/schemas/ErrorResponse"],
                    "{method} {path} must declare {status} with an ErrorResponse body"
                );
            }
        }
    }

    #[test]
    #[cfg(feature = "api")]
    fn should_declare_503_and_504_on_every_admission_limited_operation() {
        let document: serde_json::Value =
            serde_json::from_str(&openapi_json()).expect("OpenAPI document must be valid JSON");

        let mut operations = vec![("/v2/extract", "post"), ("/v2/extract-async", "post")];
        if cfg!(feature = "api-compat") {
            operations.extend([
                ("/process", "put"),
                ("/v1/convert/file", "post"),
                ("/v1/convert/file/async", "post"),
            ]);
        }
        for (path, method) in operations {
            let responses = &document["paths"][path][method]["responses"];
            for status in ["503", "504"] {
                let mut refs = Vec::new();
                collect_refs(&responses[status], &mut refs);
                assert_eq!(
                    refs,
                    vec!["#/components/schemas/ErrorResponse"],
                    "{method} {path} must declare {status} with an ErrorResponse body"
                );
            }
        }
    }

    /// Every `$ref` in the document must resolve to a node that actually exists.
    ///
    /// utoipa only emits a component schema for a type listed in `components(schemas(..))`.
    /// A response or nested field that references an unlisted type still emits a
    /// `$ref` to it, producing a document that parses as JSON but breaks every
    /// client generator that follows the pointer. Nothing else in the suite
    /// dereferences these pointers, so this test is the only thing standing
    /// between us and a shipped-but-unusable spec (#251).
    #[test]
    #[cfg(feature = "api")]
    fn should_resolve_every_openapi_ref_to_a_defined_component() {
        let document: serde_json::Value =
            serde_json::from_str(&openapi_json()).expect("OpenAPI document must be valid JSON");

        let mut references = Vec::new();
        collect_refs(&document, &mut references);
        references.sort();
        references.dedup();

        assert!(
            !references.is_empty(),
            "document contains no $ref entries at all — the walker is broken or the spec is empty"
        );

        let dangling: Vec<String> = references
            .iter()
            .filter(|reference| {
                // Only local pointers (`#/...`) are resolvable in-document; an
                // external/remote $ref is unresolvable here and counts as dangling.
                reference
                    .strip_prefix('#')
                    .and_then(|pointer| document.pointer(pointer))
                    .is_none()
            })
            .cloned()
            .collect();

        assert_eq!(
            dangling,
            Vec::<String>::new(),
            "these $ref targets are missing from the OpenAPI document; add the type to components(schemas(..))"
        );
    }

    /// The concrete second-order nested types from #1424, named so a regression fails
    /// with a readable diff instead of a list of raw `$ref` strings. ~keep
    #[cfg(feature = "api")]
    const SECOND_ORDER_COMPONENTS_FROM_ISSUE_1424: &[&str] = &[
        "PageStructure",
        "PageUnitType",
        "PageBoundary",
        "PageInfo",
        "LayoutRegion",
        "PageHierarchy",
        "HierarchicalBlock",
        "ChunkType",
        "HeadingContext",
        "HeadingLevel",
        "PageSpan",
        "ImageKind",
        "QrCode",
        "QrBoundingBox",
        "ClassificationLabel",
        "EntityCategory",
        "FormFieldType",
        "RedactionFinding",
        "RedactionStrategy",
        "PiiCategory",
        "DiffLine",
        "CellChange",
        "PropertyChange",
        "RevisionKind",
        "RevisionAnchor",
        "RevisionDelta",
        "PdfAnnotationType",
        "UriKind",
        "SummaryStrategy",
        "ImagePreprocessingMetadata",
        "SparseEmbedding",
        "MultiVectorEmbedding",
        "FormatMetadata",
        "ExcelMetadata",
        "EmailMetadata",
        "PptxMetadata",
        "ArchiveMetadata",
        "ImageMetadata",
        "XmlMetadata",
        "TextMetadata",
        "TextDirection",
        "HeaderMetadata",
        "LinkMetadata",
        "LinkType",
        "ImageMetadataType",
        "ImageType",
        "StructuredData",
        "StructuredDataType",
        "HtmlMetadata",
        "OcrMetadata",
        "CsvMetadata",
        "PstMetadata",
        "BibtexMetadata",
        "CitationMetadata",
        "YearRange",
        "FictionBookMetadata",
        "DbfMetadata",
        "DbfFieldInfo",
        "JatsMetadata",
        "ContributorRole",
        "EpubMetadata",
        "SourceInfo",
    ];

    /// Second-order nested types were reachable only through a field on an
    /// already-registered type (e.g. `Metadata::pages` -> `PageStructure`,
    /// `Metadata::format` -> `FormatMetadata` -> `ExcelMetadata`, `ExtractedDocument::
    /// revisions` -> `DocumentRevision::delta` -> `RevisionDelta`, `Chunk::sparse_embedding`
    /// -> `SparseEmbedding`), so their `$ref`s were emitted without a matching component
    /// (#1424). `should_resolve_every_openapi_ref_to_a_defined_component` above already
    /// catches this class of bug for every type in the document; this test additionally
    /// names the concrete offenders so a future regression fails with a readable diff
    /// instead of only a list of raw `$ref` strings.
    #[test]
    #[cfg(feature = "api")]
    fn should_define_second_order_nested_schemas_from_issue_1424() {
        let document: serde_json::Value =
            serde_json::from_str(&openapi_json()).expect("OpenAPI document must be valid JSON");
        let schemas = document["components"]["schemas"]
            .as_object()
            .expect("document must have component schemas");

        let missing: Vec<&str> = SECOND_ORDER_COMPONENTS_FROM_ISSUE_1424
            .iter()
            .copied()
            .filter(|name| !schemas.contains_key(*name))
            .collect();

        assert_eq!(
            missing,
            Vec::<&str>::new(),
            "these types are reachable from ExtractedDocument's response schema but missing \
             from components.schemas — add them to ApiDoc's schemas(..) list"
        );
    }

    #[test]
    #[cfg(feature = "api")]
    fn should_declare_alternative_auth_headers_and_auth_error_responses() {
        let schema = openapi_json();
        let document: serde_json::Value = serde_json::from_str(&schema).expect("OpenAPI document must be valid JSON");

        assert_eq!(
            document["components"]["securitySchemes"]["bearerAuth"],
            serde_json::json!({"type": "http", "scheme": "bearer"})
        );
        assert_eq!(
            document["components"]["securitySchemes"]["apiKeyAuth"],
            serde_json::json!({"type": "apiKey", "in": "header", "name": "X-Api-Key"})
        );
        assert_eq!(
            document["security"],
            serde_json::json!([{}, {"bearerAuth": []}, {"apiKeyAuth": []}])
        );
        let mut refs = Vec::new();
        collect_refs(&document["paths"]["/v2/extract"]["post"]["responses"]["401"], &mut refs);
        assert_eq!(refs, vec!["#/components/schemas/ErrorResponse"]);
        for path in ["/health", "/ready"] {
            let operation = &document["paths"][path]["get"];
            assert!(operation.is_object(), "{path} must be documented");
            assert!(operation["responses"]["401"].is_null(), "{path} is never protected");
        }
        let admin = &document["paths"]["/admin/cache/stats"]["get"];
        assert_eq!(
            admin["security"],
            serde_json::json!([{"bearerAuth": []}, {"apiKeyAuth": []}])
        );
        let mut refs = Vec::new();
        collect_refs(&admin["responses"]["403"], &mut refs);
        assert_eq!(refs, vec!["#/components/schemas/ErrorResponse"]);
        assert!(document["paths"]["/v2/extract"]["post"]["responses"]["403"].is_null());
        assert!(!schema.contains("api.xberg.io"));
    }

    #[test]
    #[cfg(feature = "api")]
    fn should_document_both_request_bodies_of_the_extract_endpoints() {
        let document: serde_json::Value =
            serde_json::from_str(&openapi_json()).expect("OpenAPI document must be valid JSON");

        for path in ["/v2/extract", "/v2/extract-async"] {
            let content = &document["paths"][path]["post"]["requestBody"]["content"];
            assert_eq!(
                content["application/json"]["schema"]["$ref"], "#/components/schemas/JsonUnifiedExtractRequest",
                "{path}"
            );
            assert_eq!(
                content["multipart/form-data"]["schema"]["$ref"], "#/components/schemas/ExtractMultipartForm",
                "{path}"
            );
        }

        let properties = |name: &str| {
            let schema = &document["components"]["schemas"][name];
            let schema = if name == "ExtractMultipartForm" {
                &schema["allOf"][0]
            } else {
                schema
            };
            let mut names: Vec<String> = schema["properties"]
                .as_object()
                .expect("an object schema")
                .keys()
                .cloned()
                .collect();
            names.sort();
            names
        };
        let mut accepted = crate::api::handlers::ACCEPTED_EXTRACT_MULTIPART_FIELDS.to_vec();
        accepted.sort_unstable();
        assert_eq!(properties("ExtractMultipartForm"), accepted);
        assert_eq!(
            properties("JsonUnifiedExtractRequest"),
            ["config", "format", "include_image_data", "inputs"]
        );
        assert!(properties("JsonExtractInputObject").contains(&"type".to_string()));
        assert_eq!(
            document["components"]["schemas"]["JsonUnifiedExtractRequest"]["properties"]["inputs"]["minItems"],
            1
        );
        let alternatives = |name: &str| {
            document["components"]["schemas"][name]["allOf"][1]["anyOf"]
                .as_array()
                .expect("multipart input alternatives")
                .iter()
                .map(|schema| schema["required"][0].as_str().expect("required field"))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            alternatives("ExtractMultipartForm"),
            ["file", "files", "urls", "inputs"]
        );
        let fields = &document["components"]["schemas"]["ExtractMultipartForm"]["allOf"][0]["properties"];
        assert_eq!(fields["files"]["type"], "array");
        assert_eq!(fields["files"]["minItems"], 1);
        for field in ["file", "urls", "inputs"] {
            assert_eq!(fields[field]["type"], "string");
        }
        #[cfg(feature = "api-compat")]
        {
            assert_eq!(alternatives("DoclingMultipartForm"), ["file", "files"]);
            let fields = &document["components"]["schemas"]["DoclingMultipartForm"]["allOf"][0]["properties"];
            for field in ["file", "files"] {
                assert_eq!(fields[field]["type"], "string");
                assert_eq!(fields[field]["format"], "binary");
            }
            for path in ["/v1/convert/file", "/v1/convert/file/async"] {
                assert_eq!(
                    document["paths"][path]["post"]["requestBody"]["content"]["multipart/form-data"]["schema"]["$ref"],
                    "#/components/schemas/DoclingMultipartForm"
                );
            }
        }
    }

    #[test]
    #[cfg(feature = "api")]
    fn test_openapi_includes_schemas() {
        let schema = openapi_json();
        assert!(schema.contains("HealthResponse"));
        assert!(schema.contains("ErrorResponse"));
        assert!(schema.contains("VersionResponse"));
        assert!(schema.contains("DetectResponse"));
        assert!(schema.contains("ManifestResponse"));
        assert!(schema.contains("WarmRequest"));
        assert!(schema.contains("WarmResponse"));
    }
}

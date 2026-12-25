//! Every text field of a result is redacted. The literals name every field, so a new field
//! does not compile until it is added here and either redacted or listed as an identifier.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use serde_json::{Value, json};

use crate::core::config::redaction::{RedactionConfig, RedactionTerm};
use crate::text::redaction::redact;
use crate::types::confidence::{ExtractionConfidence, SchemaCompliance};
use crate::types::internal::InternalDocument;
use crate::types::keywords::{Keyword, KeywordAlgorithm};
use crate::types::office_properties::{CoreProperties, DocxAppProperties};
use crate::types::*;

const CANARY: &str = "Zyxqvcanary";

/// Paths that hold identifiers or fixed vocabulary, not document text.
const DOCUMENT_IDENTIFIERS: &[&str] = &[
    "chunks.metadata.node_ids",
    "children.mime_type",
    "detected_language_confidences.language",
    "detected_language_confidences.script",
    "detected_languages",
    "document.node_types",
    "document.nodes.id",
    "elements.element_id",
    "images.colorspace",
    "images.format",
    "llm_usage.finish_reason",
    "llm_usage.model",
    "llm_usage.source",
    "metadata.output_format",
    "metadata.source.kind",
    "mime_type",
    "ocr_elements.parent_id",
    "pages.layout_regions.class_name",
    "pages.ocr_confidence.backend",
    "pages.tables.table_id",
    "processing_warnings.source",
    "revisions.revision_id",
    "tables.table_id",
    "translation.source_lang",
    "translation.target_lang",
];

const FORMAT_IDENTIFIERS: &[&str] = &[
    "metadata.format.chunks.node_types",
    "metadata.format.column_types",
    "metadata.format.output_format",
];

fn canary() -> String {
    CANARY.to_string()
}

fn some() -> Option<String> {
    Some(canary())
}

fn list() -> Vec<String> {
    vec![canary()]
}

fn map() -> HashMap<String, String> {
    HashMap::from([("key".to_string(), canary())])
}

fn tree_map() -> BTreeMap<String, String> {
    BTreeMap::from([("key".to_string(), canary())])
}

fn counts() -> BTreeMap<String, u64> {
    BTreeMap::from([("key".to_string(), 1)])
}

fn attributes() -> Vec<KeyValueAttribute> {
    vec![KeyValueAttribute {
        key: canary(),
        value: canary(),
    }]
}

fn bbox() -> BoundingBox {
    BoundingBox {
        x0: 0.0,
        y0: 0.0,
        x1: 1.0,
        y1: 1.0,
    }
}

fn measure() -> MeasureData {
    MeasureData {
        subtype: some(),
        scale_ratio: some(),
        x: None,
        y: None,
        distance: None,
        area: None,
        angle: None,
        slope: None,
        origin: some(),
    }
}

fn preprocessing() -> ImagePreprocessingMetadata {
    ImagePreprocessingMetadata {
        original_dimensions: PixelDimensions { width: 1, height: 1 },
        original_dpi: ImageDpi {
            horizontal: 72.0,
            vertical: 72.0,
        },
        target_dpi: 300,
        scale_factor: 1.0,
        auto_adjusted: false,
        final_dpi: 300,
        new_dimensions: None,
        resample_method: canary(),
        dimension_clamped: false,
        calculated_dpi: None,
        skipped_resize: false,
        resize_error: some(),
    }
}

fn annotations() -> Vec<TextAnnotation> {
    [
        AnnotationKind::Link {
            url: canary(),
            title: some(),
        },
        AnnotationKind::Color { value: canary() },
        AnnotationKind::FontSize { value: canary() },
        AnnotationKind::Custom {
            name: canary(),
            value: some(),
        },
    ]
    .into_iter()
    .map(|kind| TextAnnotation { start: 0, end: 5, kind })
    .collect()
}

fn table() -> Arc<Table> {
    Arc::new(Table {
        cells: vec![vec![canary(), "plain".to_string()]],
        page_number: 1,
        bounding_box: Some(bbox()),
        table_id: some(),
        cell_styles: vec![TableCellStyle {
            row: 0,
            col: 0,
            heading_level: None,
            style_name: some(),
        }],
        columns: Some(list()),
        has_header: true,
        cell_annotations: annotations()
            .into_iter()
            .map(|annotation| TableCellAnnotation {
                row: 0,
                col: 1,
                annotation,
            })
            .collect(),
    })
}

fn node(content: NodeContent) -> DocumentNode {
    DocumentNode {
        id: canary(),
        content,
        parent: None,
        children: vec![],
        content_layer: ContentLayer::Body,
        page: Some(1),
        page_end: None,
        bbox: Some(bbox()),
        annotations: vec![],
        attributes: Some(map()),
    }
}

fn structure() -> DocumentStructure {
    let mut annotated = node(NodeContent::Paragraph {
        text: "plain".to_string(),
    });
    annotated.annotations = annotations();
    let contents = vec![
        NodeContent::Title { text: canary() },
        NodeContent::Heading {
            level: 1,
            text: canary(),
        },
        NodeContent::Paragraph { text: canary() },
        NodeContent::List { ordered: false },
        NodeContent::ListItem { text: canary() },
        NodeContent::Table {
            grid: TableGrid {
                rows: 1,
                cols: 1,
                cells: vec![GridCell {
                    content: canary(),
                    row: 0,
                    col: 0,
                    row_span: 1,
                    col_span: 1,
                    is_header: false,
                    bbox: None,
                    heading_level: None,
                    style_name: some(),
                }],
            },
        },
        NodeContent::Image {
            description: some(),
            image_index: Some(0),
            src: some(),
        },
        NodeContent::Code {
            text: canary(),
            language: some(),
        },
        NodeContent::Quote,
        NodeContent::Formula { text: canary() },
        NodeContent::Footnote { text: canary() },
        NodeContent::Comment { text: canary() },
        NodeContent::Group {
            label: some(),
            heading_level: Some(1),
            heading_text: some(),
        },
        NodeContent::PageBreak,
        NodeContent::Slide {
            number: 1,
            title: some(),
        },
        NodeContent::DefinitionList,
        NodeContent::DefinitionItem {
            term: canary(),
            definition: canary(),
        },
        NodeContent::Citation {
            key: canary(),
            text: canary(),
        },
        NodeContent::Admonition {
            kind: canary(),
            title: some(),
        },
        NodeContent::RawBlock {
            format: canary(),
            content: canary(),
        },
        NodeContent::MetadataBlock { entries: attributes() },
    ];
    DocumentStructure {
        nodes: std::iter::once(annotated)
            .chain(contents.into_iter().map(node))
            .collect(),
        source_format: some(),
        relationships: vec![DocumentRelationship {
            source: NodeIndex(0),
            target: NodeIndex(1),
            kind: RelationshipKind::Caption,
        }],
        node_types: list(),
    }
}

fn nested_document() -> ExtractedDocument {
    ExtractedDocument {
        content: canary(),
        mime_type: Cow::Borrowed(CANARY),
        metadata: Metadata {
            title: some(),
            ..Default::default()
        },
        annotations: Some(vec![annotation()]),
        ..Default::default()
    }
}

fn annotation() -> PdfAnnotation {
    PdfAnnotation {
        annotation_type: PdfAnnotationType::Highlight,
        content: some(),
        page_number: 1,
        bounding_box: Some(bbox()),
        author: some(),
        modified: some(),
        color: some(),
        subject: some(),
        quad_points: None,
        marked_text: some(),
        vertices: None,
        ink_list: None,
        measure: Some(measure()),
    }
}

fn page() -> PageContent {
    PageContent {
        page_number: 1,
        content: canary(),
        tables: vec![table()],
        image_indices: vec![0],
        image_preprocessing: Some(preprocessing()),
        hierarchy: Some(PageHierarchy {
            block_count: 1,
            blocks: vec![HierarchicalBlock {
                text: canary(),
                font_size: 12.0,
                level: canary(),
                bbox: None,
            }],
        }),
        is_blank: Some(false),
        layout_regions: Some(vec![LayoutRegion {
            class_name: canary(),
            confidence: 1.0,
            bounding_box: bbox(),
            area_fraction: 0.5,
        }]),
        speaker_notes: some(),
        section_name: some(),
        sheet_name: some(),
        ocr_confidence: Some(PageOcrConfidence {
            score: Some(1.0),
            word_count: 1,
            backend: canary(),
        }),
        native_content: some(),
        geometry: Some(PageGeometry {
            paths: vec![VectorPath {
                subpaths: vec![],
                bounding_box: bbox(),
                fill_color: None,
                stroke: None,
                layer: some(),
            }],
            regions: vec![PlanRegion {
                polygon: vec![],
                area: 1.0,
                bounding_box: bbox(),
                text: canary(),
            }],
        }),
        viewports: Some(vec![PageViewport {
            bounding_box: bbox(),
            name: some(),
            measure: Some(measure()),
        }]),
    }
}

fn image() -> ExtractedImage {
    ExtractedImage {
        data: bytes::Bytes::new(),
        format: Cow::Borrowed(CANARY),
        image_index: 0,
        page_number: Some(1),
        width: Some(1),
        height: Some(1),
        colorspace: some(),
        bits_per_component: Some(8),
        is_mask: false,
        description: some(),
        ocr_result: Some(Box::new(nested_document())),
        bounding_box: Some(bbox()),
        source_path: some(),
        image_kind: Some(ImageKind::Diagram),
        kind_confidence: Some(1.0),
        cluster_id: None,
        caption: some(),
        qr_codes: Some(vec![QrCode {
            payload: canary(),
            confidence: None,
            bbox: None,
        }]),
    }
}

fn chunk() -> Chunk {
    Chunk {
        content: canary(),
        chunk_type: ChunkType::Unknown,
        embedding: None,
        sparse_embedding: None,
        late_interaction: None,
        metadata: ChunkMetadata {
            byte_start: 0,
            byte_end: CANARY.len(),
            token_count: None,
            chunk_index: 0,
            total_chunks: 1,
            first_page: Some(1),
            last_page: Some(1),
            heading_context: Some(HeadingContext {
                headings: vec![HeadingLevel {
                    level: 1,
                    text: canary(),
                }],
            }),
            heading_path: list(),
            image_indices: vec![0],
            node_ids: list(),
            page_spans: vec![PageSpan {
                page: 1,
                bbox: Some(bbox()),
            }],
            classifications: vec![ClassificationLabel {
                label: canary(),
                confidence: None,
            }],
        },
    }
}

fn metadata() -> Metadata {
    Metadata {
        title: some(),
        subject: some(),
        authors: Some(list()),
        keywords: Some(list()),
        language: some(),
        created_at: some(),
        modified_at: some(),
        created_by: some(),
        modified_by: some(),
        pages: Some(PageStructure {
            total_count: 1,
            unit_type: PageUnitType::Page,
            boundaries: Some(vec![PageBoundary {
                byte_start: 0,
                byte_end: CANARY.len(),
                page_number: 1,
            }]),
            pages: Some(vec![PageInfo {
                number: 1,
                title: some(),
                dimensions: Some(PageDimensions {
                    width: 1.0,
                    height: 1.0,
                }),
                image_count: None,
                table_count: None,
                hidden: None,
                is_blank: None,
                has_vector_graphics: false,
            }]),
        }),
        format: Some(FormatMetadata::Pdf(pdf_metadata())),
        image_preprocessing: Some(preprocessing()),
        extraction_duration_ms: Some(1),
        category: some(),
        tags: Some(list()),
        document_version: some(),
        abstract_text: some(),
        output_format: some(),
        ocr_used: false,
        source: Some(SourceInfo {
            index: 0,
            uri: canary(),
            kind: canary(),
            final_uri: canary(),
        }),
        additional: [(Cow::Borrowed("custom"), json!({ "nested": [CANARY] }))]
            .into_iter()
            .collect(),
    }
}

fn maximal_document() -> ExtractedDocument {
    ExtractedDocument {
        content: canary(),
        mime_type: Cow::Borrowed(CANARY),
        metadata: metadata(),
        extraction_method: Some(ExtractionMethod::Native),
        tables: vec![table()],
        counts: DocumentCounts {
            pages: 1,
            tables: 1,
            images: 1,
        },
        detected_languages: Some(list()),
        detected_language_confidences: Some(vec![LanguageConfidence {
            language: canary(),
            confidence: 1.0,
            proportion: 1.0,
            script: canary(),
            reliable: true,
        }]),
        chunks: Some(vec![chunk()]),
        images: Some(vec![image()]),
        pages: Some(vec![page()]),
        pdf_page_coordinate_frames: Some(vec![PdfPageCoordinateFrame {
            page_number: 1,
            origin_x: 0.0,
            origin_y: 0.0,
            width: 1.0,
            height: 1.0,
            unit: CoordinateUnit::Point,
            origin: CoordinateOrigin::BottomLeft,
            clockwise_rotation: 0,
        }]),
        ocr_page_coordinate_frames: Some(vec![OcrPageCoordinateFrame {
            page_number: 1,
            width: 1,
            height: 1,
            unit: CoordinateUnit::Pixel,
            origin: CoordinateOrigin::TopLeft,
        }]),
        elements: Some(vec![Element {
            element_id: canary(),
            element_type: ElementType::NarrativeText,
            text: canary(),
            metadata: ElementMetadata {
                page_number: Some(1),
                filename: some(),
                coordinates: Some(bbox()),
                element_index: Some(0),
                additional: map(),
            },
        }]),
        ocr_elements: Some(vec![OcrElement {
            text: canary(),
            geometry: OcrBoundingGeometry::Rectangle {
                left: 0,
                top: 0,
                width: 1,
                height: 1,
            },
            confidence: OcrConfidence {
                detection: None,
                recognition: 1.0,
            },
            level: OcrElementLevel::Word,
            rotation: Some(OcrRotation {
                angle_degrees: 0.0,
                confidence: None,
            }),
            page_number: 1,
            parent_id: some(),
            backend_metadata: HashMap::from([("key".to_string(), json!(CANARY))]),
        }]),
        document: Some(structure()),
        extracted_keywords: Some(vec![Keyword {
            text: canary(),
            score: 1.0,
            algorithm: KeywordAlgorithm::Yake,
            positions: None,
        }]),
        quality_score: Some(1.0),
        processing_warnings: vec![ProcessingWarning {
            source: Cow::Borrowed(CANARY),
            message: Cow::Borrowed(CANARY),
        }],
        annotations: Some(vec![annotation()]),
        children: Some(vec![ArchiveEntry {
            path: canary(),
            mime_type: canary(),
            result: Box::new(nested_document()),
        }]),
        uris: Some(vec![ExtractedUri {
            url: canary(),
            label: some(),
            page: Some(1),
            kind: UriKind::Hyperlink,
        }]),
        revisions: Some(vec![DocumentRevision {
            revision_id: canary(),
            author: some(),
            timestamp: some(),
            kind: RevisionKind::Insertion,
            anchor: Some(RevisionAnchor::Sheet { index: 0, name: some() }),
            delta: RevisionDelta {
                content: vec![
                    DiffLine::Context(canary()),
                    DiffLine::Added(canary()),
                    DiffLine::Removed(canary()),
                ],
                table_changes: vec![CellChange {
                    row: 0,
                    col: 0,
                    from: canary(),
                    to: canary(),
                }],
                property_changes: vec![PropertyChange {
                    name: canary(),
                    from: some(),
                    to: some(),
                }],
            },
        }]),
        structured_output: Some(json!({ "key": [CANARY] })),
        code_intelligence: Some(json!({ "key": CANARY })),
        llm_usage: Some(vec![LlmUsage {
            model: canary(),
            source: canary(),
            input_tokens: None,
            output_tokens: None,
            total_tokens: None,
            estimated_cost: None,
            finish_reason: some(),
        }]),
        entities: Some(vec![
            Entity {
                category: EntityCategory::Person,
                text: canary(),
                start: 0,
                end: CANARY.len() as u32,
                confidence: None,
            },
            Entity {
                category: EntityCategory::Custom(canary()),
                text: canary(),
                start: 0,
                end: CANARY.len() as u32,
                confidence: None,
            },
        ]),
        summary: Some(DocumentSummary {
            text: canary(),
            strategy: SummaryStrategy::Extractive,
            token_count: None,
        }),
        extraction_confidence: Some(ExtractionConfidence {
            text_coverage: 1.0,
            ocr_aggregate: None,
            schema_compliance: SchemaCompliance::AllValid,
            combined: 1.0,
        }),
        translation: Some(Translation {
            target_lang: canary(),
            source_lang: some(),
            content: canary(),
            formatted_content: some(),
        }),
        page_classifications: Some(vec![PageClassification {
            page_number: 1,
            labels: vec![ClassificationLabel {
                label: canary(),
                confidence: None,
            }],
        }]),
        redaction_report: None,
        formulas: vec![Formula {
            latex: canary(),
            bbox: None,
            page: Some(1),
        }],
        form_fields: vec![PdfFormField {
            name: canary(),
            full_name: canary(),
            field_type: FormFieldType::Text,
            value: some(),
            default_value: some(),
            flags: 0,
            page: Some(1),
            bbox: None,
            max_length: None,
            tooltip: some(),
        }],
        ocr_page_failures: Some(vec![OcrPageFailure {
            page: 1,
            error: canary(),
            recovered: false,
        }]),
        output_format_downgraded: false,
        formatted_content: some(),
        ocr_internal_document: Some(InternalDocument::new("test")),
        raw_ocr_source_frame: None,
        ocr_first_read: None,
        retained_hocr_read: None,
        internal_document: Some(InternalDocument::new("test")),
        #[cfg(feature = "chunking")]
        plain_source_map: None,
    }
}

fn pdf_metadata() -> PdfMetadata {
    PdfMetadata {
        pdf_version: some(),
        producer: some(),
        is_encrypted: Some(false),
        width: Some(1),
        height: Some(1),
        page_count: Some(1),
        scanned_confidence: None,
        scanned_pages: None,
        fabricated_text_pages: None,
        implausible_text_pages: None,
        layout_gated_pages: None,
        layout_gate_reasons: Some(list()),
    }
}

fn docx_metadata() -> DocxMetadata {
    DocxMetadata {
        core_properties: Some(CoreProperties {
            title: some(),
            subject: some(),
            creator: some(),
            keywords: some(),
            description: some(),
            last_modified_by: some(),
            revision: some(),
            created: some(),
            modified: some(),
            category: some(),
            content_status: some(),
            language: some(),
            identifier: some(),
            version: some(),
            last_printed: some(),
        }),
        app_properties: Some(DocxAppProperties {
            application: some(),
            app_version: some(),
            template: some(),
            total_time: None,
            pages: None,
            words: None,
            characters: None,
            characters_with_spaces: None,
            lines: None,
            paragraphs: None,
            company: some(),
            doc_security: None,
            scale_crop: None,
            links_up_to_date: None,
            shared_doc: None,
            hyperlinks_changed: None,
        }),
        custom_properties: Some(HashMap::from([("key".to_string(), json!(CANARY))])),
    }
}

fn html_metadata() -> HtmlMetadata {
    HtmlMetadata {
        title: some(),
        description: some(),
        keywords: list(),
        author: some(),
        canonical_url: some(),
        base_href: some(),
        language: some(),
        text_direction: Some(TextDirection::LeftToRight),
        open_graph: tree_map(),
        twitter_card: tree_map(),
        meta_tags: tree_map(),
        headers: vec![HeaderMetadata {
            level: 1,
            text: canary(),
            id: some(),
            depth: 0,
            html_offset: 0,
        }],
        links: vec![LinkMetadata {
            href: canary(),
            text: canary(),
            title: some(),
            link_type: LinkType::External,
            rel: list(),
            attributes: attributes(),
        }],
        images: vec![ImageMetadataType {
            src: canary(),
            alt: some(),
            title: some(),
            dimensions: Some(ImageDimensions { width: 1, height: 1 }),
            image_type: ImageType::External,
            attributes: attributes(),
        }],
        structured_data: vec![StructuredData {
            data_type: StructuredDataType::JsonLd,
            raw_json: canary(),
            schema_type: some(),
        }],
    }
}

fn shapefile_geometry() -> ShapefileGeometry {
    ShapefileGeometry {
        geometry_type: canary(),
        feature_count: 1,
        null_feature_count: 0,
        point_count: 1,
        bounds: ShapefileBounds {
            x: None,
            y: None,
            z: None,
            m: None,
        },
    }
}

fn ifc_metadata() -> IfcMetadata {
    IfcMetadata {
        schemas: list(),
        entity_count: 1,
        entity_types: counts(),
        units: list(),
        spatial_element_count: 0,
        element_count: 0,
        property_count: 0,
        product_count: 0,
        assembly_count: 0,
    }
}

fn code_node(children: Vec<CodeDataNode>) -> CodeDataNode {
    CodeDataNode {
        kind: CodeDataNodeKind::Element,
        key: some(),
        value: some(),
        attributes: vec![CodeDataAttribute {
            name: canary(),
            value: canary(),
            byte_start: 0,
            byte_end: 0,
        }],
        children,
        byte_start: 0,
        byte_end: 0,
    }
}

fn year_range() -> YearRange {
    YearRange {
        min: Some(2000),
        max: Some(2001),
        years: vec![2000, 2001],
    }
}

/// The match has no wildcard, so a new variant does not compile until it is named here and
/// added to [`every_format_metadata`].
fn variant_name(format: &FormatMetadata) -> &'static str {
    match format {
        FormatMetadata::Pdf(_) => "pdf",
        FormatMetadata::Docx(_) => "docx",
        FormatMetadata::Excel(_) => "excel",
        FormatMetadata::Email(_) => "email",
        FormatMetadata::Pptx(_) => "pptx",
        FormatMetadata::Archive(_) => "archive",
        FormatMetadata::Image(_) => "image",
        FormatMetadata::Xml(_) => "xml",
        FormatMetadata::Text(_) => "text",
        FormatMetadata::Html(_) => "html",
        FormatMetadata::Ocr(_) => "ocr",
        FormatMetadata::Csv(_) => "csv",
        FormatMetadata::Bibtex(_) => "bibtex",
        FormatMetadata::Citation(_) => "citation",
        FormatMetadata::FictionBook(_) => "fiction_book",
        FormatMetadata::Dbf(_) => "dbf",
        FormatMetadata::Jats(_) => "jats",
        FormatMetadata::Epub(_) => "epub",
        FormatMetadata::Pst(_) => "pst",
        FormatMetadata::Audio(_) => "audio",
        FormatMetadata::Code(_) => "code",
        FormatMetadata::GeoJson(_) => "geojson",
        FormatMetadata::Dxf(_) => "dxf",
        FormatMetadata::Gpx(_) => "gpx",
        FormatMetadata::Gml(_) => "gml",
        FormatMetadata::Ifc(_) => "ifc",
        FormatMetadata::Step(_) => "step",
        FormatMetadata::Iges(_) => "iges",
        FormatMetadata::Shapefile(_) => "shapefile",
    }
}

fn every_format_metadata() -> Vec<FormatMetadata> {
    vec![
        FormatMetadata::Pdf(pdf_metadata()),
        FormatMetadata::Docx(Box::new(docx_metadata())),
        FormatMetadata::Excel(ExcelMetadata {
            sheet_count: Some(1),
            sheet_names: Some(list()),
        }),
        FormatMetadata::Email(EmailMetadata {
            from_email: some(),
            from_name: some(),
            to_emails: list(),
            cc_emails: list(),
            bcc_emails: list(),
            message_id: some(),
            attachments: list(),
        }),
        FormatMetadata::Pptx(PptxMetadata {
            slide_count: 1,
            slide_names: list(),
            image_count: None,
            table_count: None,
        }),
        FormatMetadata::Archive(ArchiveMetadata {
            format: Cow::Borrowed(CANARY),
            file_count: 1,
            file_list: list(),
            total_size: 1,
            compressed_size: None,
        }),
        FormatMetadata::Image(ImageMetadata {
            width: 1,
            height: 1,
            format: canary(),
            exif: map(),
            georeferencing: Some(GeoTiffMetadata {
                model_type: some(),
                raster_type: some(),
                crs_epsg: None,
                projected_crs_epsg: None,
                geographic_crs_epsg: None,
                vertical_crs_epsg: None,
                citation: some(),
                pixel_scale: None,
                tiepoint_count: None,
                tiepoints: None,
                transformation: None,
                bounds: None,
            }),
        }),
        FormatMetadata::Xml(XmlMetadata {
            element_count: 1,
            unique_elements: list(),
        }),
        FormatMetadata::Text(TextMetadata {
            line_count: 1,
            word_count: 1,
            character_count: 1,
            headers: Some(list()),
            links: Some(vec![MarkdownLink {
                text: canary(),
                url: canary(),
            }]),
            code_blocks: Some(vec![MarkdownCodeBlock {
                language: canary(),
                code: canary(),
            }]),
        }),
        FormatMetadata::Html(Box::new(html_metadata())),
        FormatMetadata::Ocr(OcrMetadata {
            language: canary(),
            psm: 3,
            output_format: canary(),
            table_count: 0,
            table_rows: None,
            table_cols: None,
        }),
        FormatMetadata::Csv(CsvMetadata {
            row_count: 1,
            column_count: 1,
            delimiter: some(),
            has_header: true,
            column_types: Some(list()),
        }),
        FormatMetadata::Bibtex(BibtexMetadata {
            entry_count: 1,
            citation_keys: list(),
            authors: list(),
            year_range: Some(year_range()),
            entry_types: None,
        }),
        FormatMetadata::Citation(CitationMetadata {
            citation_count: 1,
            format: some(),
            authors: list(),
            year_range: Some(year_range()),
            dois: list(),
            keywords: list(),
        }),
        FormatMetadata::FictionBook(FictionBookMetadata {
            genres: list(),
            sequences: list(),
            annotation: some(),
        }),
        FormatMetadata::Dbf(DbfMetadata {
            record_count: 1,
            field_count: 1,
            fields: vec![DbfFieldInfo {
                name: canary(),
                field_type: canary(),
            }],
        }),
        FormatMetadata::Jats(JatsMetadata {
            copyright: some(),
            license: some(),
            history_dates: tree_map(),
            contributor_roles: vec![ContributorRole {
                name: canary(),
                role: some(),
            }],
        }),
        FormatMetadata::Epub(EpubMetadata {
            coverage: some(),
            dc_format: some(),
            relation: some(),
            source: some(),
            dc_type: some(),
            cover_image: some(),
        }),
        FormatMetadata::Pst(PstMetadata { message_count: 1 }),
        FormatMetadata::Audio(AudioMetadata {
            duration_ms: None,
            codec: some(),
            container: some(),
            sample_rate_hz: None,
            channels: None,
            bitrate: None,
        }),
        FormatMetadata::Code(CodeMetadata {
            chunks: vec![CodeChunkInfo {
                text: canary(),
                context_path: list(),
                node_types: list(),
                byte_start: 0,
                byte_end: 0,
            }],
            data: Some(code_node(vec![code_node(vec![])])),
        }),
        FormatMetadata::GeoJson(GeoJsonMetadata {
            document_type: canary(),
            name: some(),
            name_truncated: false,
            feature_count: 1,
            geometry_count: 1,
            null_geometry_count: 0,
            invalid_geometry_count: 0,
            invalid_feature_count: 0,
            geometry_types: GeoJsonGeometryTypes {
                point: 1,
                multi_point: 0,
                line_string: 0,
                multi_line_string: 0,
                polygon: 0,
                multi_polygon: 0,
                geometry_collection: 0,
                unknown: 0,
            },
            property_count: 1,
            property_keys: list(),
            property_keys_truncated: false,
            position_count: 1,
            malformed_position_array_count: 0,
            empty_coordinate_array_count: 0,
            bounds: None,
            discarded_categories: list(),
        }),
        FormatMetadata::Dxf(DxfMetadata {
            version: some(),
            code_page: some(),
            units: None,
            bounds: None,
            entity_count: 1,
            entity_types: counts(),
            layers: counts(),
            block_references: counts(),
            text_entity_count: 0,
        }),
        FormatMetadata::Gpx(GpxMetadata {
            version: some(),
            creator: some(),
            waypoint_count: 1,
            route_count: 0,
            track_count: 0,
            track_segment_count: 0,
            position_count: 1,
            invalid_point_count: 0,
            bounds: None,
        }),
        FormatMetadata::Gml(GmlMetadata {
            root_element: canary(),
            reference_systems: list(),
            envelope_reference_system: some(),
            bounds: None,
            feature_count: 1,
            feature_types: counts(),
            geometry_types: counts(),
        }),
        FormatMetadata::Ifc(ifc_metadata()),
        FormatMetadata::Step(ifc_metadata()),
        FormatMetadata::Iges(IgesMetadata {
            product: some(),
            file_name: some(),
            system: some(),
            units: some(),
            units_name: some(),
            author: some(),
            organization: some(),
            entity_count: 1,
            entity_types: counts(),
            text_entity_count: 0,
        }),
        FormatMetadata::Shapefile(ShapefileMetadata {
            geometry: Some(shapefile_geometry()),
            layers: vec![ShapefileLayer {
                shp: canary(),
                dbf: some(),
                geometry: shapefile_geometry(),
                crs: Some(ShapefileCrs {
                    kind: canary(),
                    name: canary(),
                    epsg: None,
                }),
                attributes: Some(ShapefileAttributes {
                    record_count: 1,
                    deleted_record_count: 0,
                    fields: vec![ShapefileField {
                        name: canary(),
                        field_type: canary(),
                        length: 1,
                        decimals: 0,
                    }],
                }),
            }],
        }),
    ]
}

fn config() -> RedactionConfig {
    RedactionConfig {
        custom_terms: vec![RedactionTerm::labeled("canary", CANARY)],
        ..Default::default()
    }
}

/// Collect the path, without list indices, of every string that still holds the term. The
/// prefixes of nested documents are removed, so one list of paths covers every depth.
fn remaining_paths(value: &Value, path: &str, found: &mut BTreeSet<String>) {
    match value {
        Value::String(text) => {
            if text.to_lowercase().contains(&CANARY.to_lowercase()) {
                let mut path = path;
                while let Some(rest) = path
                    .strip_prefix("children.result.")
                    .or_else(|| path.strip_prefix("images.ocr_result."))
                {
                    path = rest;
                }
                found.insert(path.to_string());
            }
        }
        Value::Array(items) => {
            for item in items {
                remaining_paths(item, path, found);
            }
        }
        Value::Object(entries) => {
            for (key, entry) in entries {
                let path = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                remaining_paths(entry, &path, found);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn paths_holding_the_term(document: &ExtractedDocument) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let value = serde_json::to_value(document).expect("the result serializes");
    remaining_paths(&value, "", &mut found);
    found
}

fn expected(paths: &[&str]) -> BTreeSet<String> {
    paths.iter().map(|path| (*path).to_string()).collect()
}

#[tokio::test]
async fn redacts_every_string_field() {
    let mut document = maximal_document();

    redact(&mut document, &config()).await.unwrap();

    // Equality also proves that the walk reaches the identifier fields. ~keep
    assert_eq!(paths_holding_the_term(&document), expected(DOCUMENT_IDENTIFIERS));
    assert_eq!(document.formatted_content.as_deref(), Some("[REDACTED]"));
    assert!(document.internal_document.is_none());
    assert!(document.ocr_internal_document.is_none());
}

#[tokio::test]
async fn redacts_every_format_metadata_field() {
    let mut names = BTreeSet::new();
    let mut found = BTreeSet::new();
    for format in every_format_metadata() {
        names.insert(variant_name(&format));
        let mut document = ExtractedDocument {
            metadata: Metadata {
                format: Some(format),
                ..Default::default()
            },
            ..Default::default()
        };

        redact(&mut document, &config()).await.unwrap();

        found.extend(paths_holding_the_term(&document));
    }

    assert_eq!(names.len(), 29);
    assert_eq!(found, expected(FORMAT_IDENTIFIERS));
}

#[tokio::test]
async fn redaction_keeps_a_timestamp() {
    let mut document = ExtractedDocument {
        metadata: Metadata {
            created_at: Some("2024-01-15T12:00:00Z".to_string()),
            ..Default::default()
        },
        ..Default::default()
    };

    redact(&mut document, &RedactionConfig::default()).await.unwrap();

    assert_eq!(document.metadata.created_at.as_deref(), Some("2024-01-15T12:00:00Z"));
}

#[tokio::test]
async fn redaction_keeps_an_annotation_date_except_for_configured_terms() {
    // The 14 digits of this date pass the card number check.
    const DATE: &str = "D:20240115120006+01'00'";
    let document = ExtractedDocument {
        annotations: Some(vec![PdfAnnotation {
            modified: Some(DATE.to_string()),
            ..annotation()
        }]),
        ..Default::default()
    };
    let modified = |document: &ExtractedDocument| document.annotations.as_ref().unwrap()[0].modified.clone();

    let mut by_default = document.clone();
    redact(&mut by_default, &RedactionConfig::default()).await.unwrap();

    assert_eq!(modified(&by_default).as_deref(), Some(DATE));

    let mut by_term = document;
    let config = RedactionConfig {
        custom_terms: vec![RedactionTerm::labeled("day", "20240115")],
        ..Default::default()
    };
    redact(&mut by_term, &config).await.unwrap();

    assert_eq!(modified(&by_term).as_deref(), Some("D:[REDACTED]120006+01'00'"));
}

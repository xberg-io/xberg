use super::pipeline::run_ocr_pipeline;
use crate::core::config::{ExtractionConfig, OcrConfig, OcrPipelineConfig, OutputFormat};
use crate::plugins::set::PluginSet;
use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
use crate::types::{ExtractedDocument, Table};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const BACKEND: &str = "legacy-table-raw-transcript-preservation";
const PROSE: &str = "The inventory record contains the complete approved item counts for this shipment.";
const GFM: &str = "| Code | Count | Status |\n| --- | --- | --- |\n| RAW2144 | 17 | READY2144 |";

fn backend_table() -> Table {
    Table {
        cells: [["Code", "Count", "Status"], ["RAW2144", "17", "READY2144"]]
            .into_iter()
            .map(|row| row.into_iter().map(str::to_owned).collect())
            .collect(),
        page_number: 1,
        table_id: Some("raw-source-table".to_owned()),
        columns: Some(vec![
            "source-code".into(),
            "source-count".into(),
            "source-status".into(),
        ]),
        ..Default::default()
    }
}

struct LegacyBackend(Arc<AtomicUsize>);

impl Plugin for LegacyBackend {
    fn name(&self) -> &str {
        BACKEND
    }
}

#[async_trait::async_trait]
impl OcrBackend for LegacyBackend {
    async fn process_image(&self, _: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
        assert_eq!(config.backend, BACKEND);
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(ExtractedDocument {
            content: format!("{PROSE}\n\n{GFM}"),
            tables: vec![std::sync::Arc::new(backend_table())],
            ..Default::default()
        })
    }

    fn supports_language(&self, _: &str) -> bool {
        true
    }

    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }

    fn capabilities(&self) -> crate::plugins::OcrCapabilities {
        crate::plugins::OcrCapabilities {
            table_detection: true,
            emits_structured_markdown: true,
            ..Default::default()
        }
    }
}

fn pipeline_config() -> (ExtractionConfig, OcrPipelineConfig) {
    let pipeline: OcrPipelineConfig = serde_json::from_value(serde_json::json!({
        "stages": [{"backend": BACKEND, "priority": 100}],
        "quality_thresholds": {"pipeline_min_quality": 0.0}
    }))
    .expect("valid pipeline");
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ocr: Some(OcrConfig {
            backend: BACKEND.into(),
            pipeline: Some(pipeline.clone()),
            ..Default::default()
        }),
        ..Default::default()
    };
    (config, pipeline)
}

#[tokio::test]
async fn should_preserve_raw_markdown_transcripts_while_rendering_the_legacy_table_once() {
    let calls = Arc::new(AtomicUsize::new(0));
    let plugins = PluginSet::with_ocr_backends([Arc::new(LegacyBackend(Arc::clone(&calls)))]);
    let (config, pipeline) = pipeline_config();
    let config = config.with_plugin_set(plugins);
    let images = [image::DynamicImage::new_rgb8(300, 120)];
    let output = run_ocr_pipeline(
        None,
        Some(&images),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        &pipeline,
        None,
        None,
    )
    .await;
    let (text, tables, _, document, _, page_texts, _, _, _, _) = output.expect("legacy stage accepted");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(text, format!("{PROSE}\n\n{GFM}"));
    assert_eq!(page_texts, vec![text]);
    assert_eq!(tables.len(), 1);
    let expected = backend_table();
    assert_eq!(tables[0].cells, expected.cells);
    assert_eq!(crate::table_to_markdown(&tables[0]).trim_end(), GFM);
    assert_eq!(tables[0].page_number, expected.page_number);
    assert_eq!(tables[0].table_id, expected.table_id);
    assert_eq!(tables[0].columns, expected.columns);
    let markdown = crate::rendering::render_markdown(&document.expect("fallback IR retains the table"));
    assert_eq!(markdown.matches("RAW2144").count(), 1, "{markdown}");
    assert_eq!(markdown.matches(PROSE).count(), 1, "{markdown}");
}

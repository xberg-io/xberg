//! Layout detection configuration.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Formula recognition model selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum FormulaModel {
    /// RapidLaTeXOCR (MIT, pix2tex-derived): resizer + encoder + decoder ONNX,
    /// ~180 MB total, downloaded on demand.
    LatexOcr,
    /// The OCR VLM in `ocr.vlm_config`, asked about each formula crop with its task prompt
    /// ([`VlmRegionConfig::formula_prompt`]). Needs the `liter-llm` feature. With no
    /// `ocr.vlm_config` it reads nothing: formula regions keep their text layer and a warning is
    /// logged. `OcrMode::Disabled` stops only page OCR, not these reads. PDF only: the image route
    /// keeps the region's OCR text.
    Vlm,
}

impl std::str::FromStr for FormulaModel {
    type Err = crate::XbergError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        crate::core::config::formats::parse_serde_name(s, || {
            format!("unknown formula model '{s}'; expected: latex_ocr, vlm")
        })
    }
}

/// Which table structure recognition model to use.
///
/// Controls the model used for table cell detection within layout-detected
/// table regions. Wire format is snake_case in all serializers (JSON, TOML,
/// YAML).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TableModel {
    /// TATR (Table Transformer) -- default, 30MB, DETR-based row/column detection.
    #[default]
    Tatr,
    /// SLANeXT wired variant -- 365MB, optimized for bordered tables.
    SlanetWired,
    /// SLANeXT wireless variant -- 365MB, optimized for borderless tables.
    SlanetWireless,
    /// SLANet-plus -- 7.78MB, lightweight general-purpose.
    SlanetPlus,
    /// Classifier-routed SLANeXT: auto-select wired/wireless per table.
    /// Uses PP-LCNet classifier (6.78MB) + both SLANeXT variants (730MB total).
    SlanetAuto,
    /// Disable table structure model inference entirely; use heuristic path only.
    Disabled,
}

impl std::str::FromStr for TableModel {
    type Err = crate::XbergError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        crate::core::config::formats::parse_serde_name(s, || {
            format!(
                "unknown table model: '{s}'. Valid: tatr, slanet_wired, slanet_wireless, slanet_plus, slanet_auto, disabled"
            )
        })
    }
}

impl fmt::Display for TableModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TableModel::Tatr => write!(f, "tatr"),
            TableModel::SlanetWired => write!(f, "slanet_wired"),
            TableModel::SlanetWireless => write!(f, "slanet_wireless"),
            TableModel::SlanetPlus => write!(f, "slanet_plus"),
            TableModel::SlanetAuto => write!(f, "slanet_auto"),
            TableModel::Disabled => write!(f, "disabled"),
        }
    }
}

/// How to resolve overlapping native vs layout (TATR/SLANeXT) tables.
///
/// When both native detection and the layout table model produce a table for
/// the same page region, one must be dropped. This controls which one wins. Wire
/// format is snake_case in all serializers (JSON, TOML, YAML).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TableOverlapPreference {
    /// Keep whichever table carries more content (cell count + markdown length).
    /// This is the historical default. TATR/SLANeXT tables usually recognize more
    /// cells and therefore win, which maximizes table-structure F1 but can lower
    /// text F1 when the recognized cell reflow diverges from the source reading order.
    #[default]
    Content,
    /// Prefer the native table when it overlaps a layout table. Native tables
    /// preserve the source reading order, which scores higher on text F1 for
    /// documents where the layout model's cell reflow diverges from the ground truth.
    Native,
    /// Prefer the layout (TATR/SLANeXT) table when it overlaps a native table.
    Layout,
}

impl std::str::FromStr for TableOverlapPreference {
    type Err = crate::XbergError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        crate::core::config::formats::parse_serde_name(s, || {
            format!("unknown table overlap preference: '{s}'. Valid: content, native, layout")
        })
    }
}

impl fmt::Display for TableOverlapPreference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TableOverlapPreference::Content => write!(f, "content"),
            TableOverlapPreference::Native => write!(f, "native"),
            TableOverlapPreference::Layout => write!(f, "layout"),
        }
    }
}

/// Which PDF pages the layout model runs on.
///
/// Layout detection renders each selected page to a raster and runs ONNX
/// inference on it, which dominates extraction cost. This controls page
/// selection; [`LayoutStrategy::Always`] preserves the historical behavior of
/// running on every page. Wire format is snake_case in all serializers
/// (JSON, TOML, YAML).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutStrategy {
    /// Run layout detection unconditionally on every page.
    #[default]
    Always,
    /// Pre-screen each page and run the model only where plain text
    /// extraction visibly falls short: numbered or displayed equations,
    /// aligned numeric columns, heavy ruling, damaged glyphs, scanned or
    /// outlined pages and, unless
    /// [`LayoutDetectionConfig::auto_graphics_pages`] is `false`, pages
    /// covered by images and drawn shapes.
    ///
    /// Pages the pre-screen skips are processed exactly like pages where the
    /// model ran and found no regions. On the OCR path only inference is
    /// skipped; page rasters are still produced because OCR consumes them.
    /// For non-PDF inputs `Auto` behaves as [`LayoutStrategy::Always`].
    Auto,
}

impl std::str::FromStr for LayoutStrategy {
    type Err = crate::XbergError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        crate::core::config::formats::parse_serde_name(s, || {
            format!("unknown layout strategy: '{s}'. Valid: always, auto")
        })
    }
}

impl fmt::Display for LayoutStrategy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LayoutStrategy::Always => write!(f, "always"),
            LayoutStrategy::Auto => write!(f, "auto"),
        }
    }
}

/// Which layout detection model runs on each page.
///
/// Wire format is snake_case in all serializers (JSON, TOML, YAML).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LayoutDetectionModel {
    /// RT-DETR v2 -- default, 17 classes. Runs on the ORT and pure-Rust tract engines.
    #[default]
    RtDetr,
    /// PP-DocLayout-V3 -- experimental, 25 classes mapped to the canonical labels (~131MB download).
    ///
    /// Requires the ORT-backed `layout-detection` feature: selecting it on a tract-only
    /// or WASM build is an error, never a silent fallback to RT-DETR. Only the
    /// bounding boxes and classes are used; the model's masks and reading-order
    /// output are ignored. Quality relative to RT-DETR has not been qualified.
    PpDocLayoutV3,
    /// PP-DocLayout-V4 -- experimental, 25 classes mapped to the canonical labels (~137MB download).
    ///
    /// Requires the ORT-backed `layout-detection` feature: selecting it on a tract-only
    /// or WASM build is an error, never a silent fallback to RT-DETR. Emits
    /// quadrilateral regions in the model's predicted reading order and predicts a
    /// page-level deformation (roll, shear, perspective). Set `rectify_pages` to
    /// apply the predicted correction to image-route region crops. Quality relative
    /// to RT-DETR has not been qualified.
    PpDocLayoutV4,
}

impl std::str::FromStr for LayoutDetectionModel {
    type Err = crate::XbergError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        crate::core::config::formats::parse_serde_name(s, || {
            format!("unknown layout model: '{s}'. Valid: rt_detr, pp_doc_layout_v3, pp_doc_layout_v4")
        })
    }
}

impl fmt::Display for LayoutDetectionModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LayoutDetectionModel::RtDetr => write!(f, "rt_detr"),
            LayoutDetectionModel::PpDocLayoutV3 => write!(f, "pp_doc_layout_v3"),
            LayoutDetectionModel::PpDocLayoutV4 => write!(f, "pp_doc_layout_v4"),
        }
    }
}

/// Native-PDF layout regions read by the OCR VLM (`ocr.vlm_config`), tables with its task prompt
/// and pictures with xberg's figure prompt, on pages read from their text layer, whatever
/// `ocr.vlm_fallback` says. Once set, `vlm_fallback` selects no region: unclassified (`Other`)
/// regions, and pictures unless `figures`, stay on the text layer. A table answer replaces the
/// native table only when it carries the native words.
/// `formula_prompt` applies under `formula_model: vlm`, which needs no `vlm_regions` of its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VlmRegionConfig {
    /// Send table regions. Default `true`.
    #[serde(default = "default_true")]
    pub tables: bool,
    /// Send picture regions as well. Default `false`: VLMs loop or drop labels on
    /// diagrams, and the text layer already carries a figure's own labels.
    #[serde(default)]
    pub figures: bool,
    /// Prompt for table crops. Default `Table Recognition:` (PaddleOCR-VL's task prompt,
    /// answered in OTSL, which is turned into a Markdown table).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_prompt: Option<String>,
    /// Prompt for formula crops under `formula_model: vlm`. Default `Formula Recognition:`
    /// (PaddleOCR-VL's task prompt).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula_prompt: Option<String>,
}

impl Default for VlmRegionConfig {
    fn default() -> Self {
        Self {
            tables: true,
            figures: false,
            table_prompt: None,
            formula_prompt: None,
        }
    }
}

/// Layout detection configuration.
///
/// Controls layout detection behavior in the extraction pipeline.
/// When set on [`ExtractionConfig`](super::ExtractionConfig), layout detection
/// is enabled for PDF extraction.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    alef,
    alef(legacy_constructor_fields = [
        "strategy",
        "confidence_threshold",
        "apply_heuristics",
        "table_model",
        "formula_model",
        "table_overlap_preference",
        "acceleration",
        "enable_chart_understanding"
    ])
)]
pub struct LayoutDetectionConfig {
    /// Which pages the layout model runs on.
    ///
    /// Defaults to [`LayoutStrategy::Always`], the historical behavior:
    /// every page is rendered and inferred. [`LayoutStrategy::Auto`]
    /// pre-screens pages with cheap signals and skips the model where it
    /// cannot help.
    #[serde(default)]
    pub strategy: LayoutStrategy,

    /// Confidence threshold override (None = use model default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence_threshold: Option<f32>,

    /// Whether to apply postprocessing heuristics (default: true).
    #[serde(default = "default_true")]
    pub apply_heuristics: bool,

    /// Table structure recognition model.
    ///
    /// Controls which model is used for table cell detection within layout-detected
    /// table regions. Defaults to [`TableModel::Tatr`].
    #[serde(default)]
    pub table_model: TableModel,

    /// Formula recognition model for layout-detected formula regions.
    ///
    /// `None` (the default) keeps the plain OCR text of the region. Setting a
    /// model converts each formula region crop to LaTeX. Without `formula-recognition`,
    /// `latex_ocr` is ignored. Selecting `vlm` requires `formula-recognition`,
    /// `layout-detection`, and `liter-llm`; a build missing any returns a validation error. With `vlm`, a
    /// document's formula crops go to `ocr.vlm_config` as one batch, and an answer cut off at its
    /// token limit, or one with fewer than 30% of its letters and digits found in the region's
    /// text layer, is refused: the text layer is kept, as a paragraph. A text layer with no
    /// letters or digits is not checked. To read formulas only, set `vlm_regions.tables` to
    /// `false` and leave `figures` off, or table crops go to the VLM too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula_model: Option<FormulaModel>,

    /// How to resolve overlapping native vs layout tables.
    ///
    /// When a native table and a layout (TATR/SLANeXT) table overlap on the
    /// same region, this controls which one is kept. Defaults to
    /// [`TableOverlapPreference::Content`] (historical behavior: keep the table with
    /// more content). Set to [`TableOverlapPreference::Native`] to favor source
    /// reading order (higher text F1) over the model's cell reflow.
    #[serde(default)]
    pub table_overlap_preference: TableOverlapPreference,

    /// Hardware acceleration for ONNX models (layout detection + table structure).
    ///
    /// When set, controls which execution provider (CPU, CUDA, CoreML, TensorRT)
    /// is used for inference. Defaults to `None` (auto-select per platform).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acceleration: Option<super::acceleration::AccelerationConfig>,

    /// Route regions classified as charts to the chart-understanding OCR task.
    ///
    /// When `true`, layout regions detected as charts are sent to the VLM
    /// chart task (data-series/axis recovery) instead of being treated as
    /// generic image regions. Defaults to `false` — chart understanding is
    /// opt-in and has no effect on standard text/table extraction scores.
    #[serde(default)]
    pub enable_chart_understanding: bool,

    /// Apply the predicted page-level deformation to image-route layout region
    /// crops before OCR (roll, shear and perspective rectification).
    ///
    /// Only [`LayoutDetectionModel::PpDocLayoutV4`] predicts a page deformation;
    /// other models leave this a no-op. Defaults to `false` (plain axis-aligned
    /// crops). PDF pages keep their text-layer geometry and are not rectified.
    #[serde(default)]
    pub rectify_pages: bool,

    /// Layout detection model.
    ///
    /// Defaults to [`LayoutDetectionModel::RtDetr`]. [`LayoutDetectionModel::PpDocLayoutV3`]
    /// and [`LayoutDetectionModel::PpDocLayoutV4`] are experimental and ORT-only.
    #[serde(default)]
    pub model: LayoutDetectionModel,

    /// With `strategy: auto`, also run the layout model on pages where the
    /// bounding boxes of images and drawn shapes, page backgrounds left out,
    /// add up to at least 15 percent of the page; `false` skips them unless
    /// their text needs layout. Ignored by
    /// [`LayoutStrategy::Always`] and by explicit page lists. Defaults to `true`.
    #[serde(default = "default_true")]
    pub auto_graphics_pages: bool,
    /// Route native-page layout regions to `ocr.vlm_config` ([`VlmRegionConfig`]) in place of
    /// `ocr.vlm_fallback`'s region selection, which then sends nothing, unclassified (`Other`)
    /// regions included. `None` keeps that selection. Either way a document's region requests go
    /// as one batch of `ocr.vlm_config.max_concurrency` (default 1). `OcrMode::Disabled` stops only page
    /// OCR, not these reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vlm_regions: Option<VlmRegionConfig>,
}

impl Default for LayoutDetectionConfig {
    fn default() -> Self {
        Self {
            strategy: LayoutStrategy::default(),
            confidence_threshold: None,
            apply_heuristics: true,
            table_model: TableModel::default(),
            formula_model: None,
            table_overlap_preference: TableOverlapPreference::default(),
            acceleration: None,
            enable_chart_understanding: false,
            rectify_pages: false,
            model: LayoutDetectionModel::default(),
            auto_graphics_pages: true,
            vlm_regions: None,
        }
    }
}

impl LayoutDetectionConfig {
    /// Reject a model selection this build cannot run.
    ///
    /// PP-DocLayout-V3 needs the ORT-backed `layout-detection` feature; without it the
    /// layout runner is compiled out, so accepting the selection would silently skip layout.
    /// `formula_model: vlm` requires the PDF formula recognition path and the VLM client.
    #[cfg(feature = "layout-detection-types")]
    pub(crate) fn validate_backend(&self) -> Result<(), crate::XbergError> {
        #[cfg(not(all(feature = "formula-recognition", feature = "layout-detection", feature = "liter-llm")))]
        if self.formula_model == Some(FormulaModel::Vlm) {
            return Err(crate::XbergError::validation(
                "layout.formula_model = vlm requires the `formula-recognition`, `layout-detection`, and `liter-llm` features",
            ));
        }
        #[cfg(not(feature = "layout-detection"))]
        if matches!(
            self.model,
            LayoutDetectionModel::PpDocLayoutV3 | LayoutDetectionModel::PpDocLayoutV4
        ) {
            return Err(crate::XbergError::validation(format!(
                "layout.model = {} requires the ORT-backed `layout-detection` feature; \
                 this build only has the pure-Rust tract engine (RT-DETR only)",
                self.model
            )));
        }
        Ok(())
    }
}

fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vlm_formula_model_and_formula_prompt_deserialize() {
        let config: LayoutDetectionConfig =
            serde_json::from_str(r#"{"formula_model": "vlm", "vlm_regions": {"formula_prompt": "LaTeX:"}}"#).unwrap();
        assert_eq!(config.formula_model, Some(FormulaModel::Vlm));
        assert_eq!(
            config.vlm_regions.and_then(|regions| regions.formula_prompt).as_deref(),
            Some("LaTeX:")
        );
        assert_eq!("vlm".parse::<FormulaModel>().unwrap(), FormulaModel::Vlm);
    }

    #[cfg(feature = "layout-detection-types")]
    #[test]
    fn vlm_formula_model_requires_the_pdf_formula_features() {
        let config = LayoutDetectionConfig {
            formula_model: Some(FormulaModel::Vlm),
            ..Default::default()
        };

        if cfg!(all(
            feature = "formula-recognition",
            feature = "layout-detection",
            feature = "liter-llm"
        )) {
            assert!(config.validate_backend().is_ok());
        } else {
            let error = config.validate_backend().unwrap_err();
            assert!(error.to_string().contains("formula-recognition"), "{error}");
        }
    }

    #[test]
    fn test_default_config() {
        let config = LayoutDetectionConfig::default();
        assert_eq!(config.strategy, LayoutStrategy::Always);
        assert_eq!(config.table_model, TableModel::Tatr);
        assert!(config.apply_heuristics);
        assert!(config.confidence_threshold.is_none());
    }

    #[test]
    fn layout_model_defaults_to_rtdetr_when_field_absent() {
        assert_eq!(LayoutDetectionConfig::default().model, LayoutDetectionModel::RtDetr);
        let config: LayoutDetectionConfig = serde_json::from_str("{}").expect("empty config must deserialize");
        assert_eq!(config.model, LayoutDetectionModel::RtDetr);
    }

    #[test]
    fn layout_model_roundtrips_through_json_and_toml() {
        let config: LayoutDetectionConfig =
            serde_json::from_str(r#"{"model":"pp_doc_layout_v3"}"#).expect("json must deserialize");
        assert_eq!(config.model, LayoutDetectionModel::PpDocLayoutV3);
        let json = serde_json::to_string(&config).expect("config must serialize");
        assert!(json.contains(r#""model":"pp_doc_layout_v3""#), "{json}");
        let back: LayoutDetectionConfig = serde_json::from_str(&json).expect("roundtrip must deserialize");
        assert_eq!(back.model, LayoutDetectionModel::PpDocLayoutV3);

        let from_toml: LayoutDetectionConfig = toml::from_str("model = \"rt_detr\"").expect("toml must deserialize");
        assert_eq!(from_toml.model, LayoutDetectionModel::RtDetr);
    }

    #[test]
    fn layout_model_is_the_last_serialized_field() {
        let json = serde_json::to_string(&LayoutDetectionConfig::default()).unwrap();
        let model_at = json.find(r#""model""#).expect("model is serialized");
        for earlier in [
            "strategy",
            "apply_heuristics",
            "table_model",
            "enable_chart_understanding",
        ] {
            let at = json.find(&format!(r#""{earlier}""#)).expect("field is serialized");
            assert!(at < model_at, "{earlier} must precede model: {json}");
        }
        assert_eq!(LayoutDetectionConfig::default().model, LayoutDetectionModel::RtDetr);
    }

    #[test]
    fn layout_model_rejects_unknown_names() {
        assert!(serde_json::from_str::<LayoutDetectionConfig>(r#"{"model":"yolo"}"#).is_err());
        assert!("yolo".parse::<LayoutDetectionModel>().is_err());
        assert_eq!(
            "pp_doc_layout_v3".parse::<LayoutDetectionModel>().unwrap(),
            LayoutDetectionModel::PpDocLayoutV3
        );
        assert_eq!(LayoutDetectionModel::PpDocLayoutV3.to_string(), "pp_doc_layout_v3");
        assert_eq!(
            "pp_doc_layout_v4".parse::<LayoutDetectionModel>().unwrap(),
            LayoutDetectionModel::PpDocLayoutV4
        );
        assert_eq!(LayoutDetectionModel::PpDocLayoutV4.to_string(), "pp_doc_layout_v4");
        let error = "yolo".parse::<LayoutDetectionModel>().expect_err("unknown must fail");
        assert!(error.to_string().contains("pp_doc_layout_v4"), "{error}");
    }

    #[test]
    fn layout_model_v4_roundtrips_through_json() {
        let config: LayoutDetectionConfig =
            serde_json::from_str(r#"{"model":"pp_doc_layout_v4","rectify_pages":true}"#)
                .expect("v4 config must deserialize");
        assert_eq!(config.model, LayoutDetectionModel::PpDocLayoutV4);
        assert!(config.rectify_pages);
        let json = serde_json::to_string(&config).expect("config must serialize");
        assert!(json.contains(r#""model":"pp_doc_layout_v4""#), "{json}");
        assert!(json.contains(r#""rectify_pages":true"#), "{json}");
        let back: LayoutDetectionConfig = serde_json::from_str(&json).expect("roundtrip must deserialize");
        assert_eq!(back.model, LayoutDetectionModel::PpDocLayoutV4);
        assert!(back.rectify_pages);
    }

    #[test]
    fn rectify_pages_defaults_to_false() {
        let config: LayoutDetectionConfig = serde_json::from_str("{}").expect("empty config must deserialize");
        assert!(!config.rectify_pages);
        assert!(!LayoutDetectionConfig::default().rectify_pages);
    }

    #[test]
    fn vlm_regions_deserialize_with_defaults_and_refuse_unknown_fields() {
        let config: LayoutDetectionConfig = serde_json::from_str(r#"{"vlm_regions": {"figures": true}}"#).unwrap();
        assert_eq!(
            config.vlm_regions,
            Some(VlmRegionConfig {
                figures: true,
                ..VlmRegionConfig::default()
            })
        );
        let regions = VlmRegionConfig::default();
        assert!(regions.tables && !regions.figures && regions.table_prompt.is_none());
        assert!(serde_json::from_str::<VlmRegionConfig>(r#"{"stream": true}"#).is_err());
        assert!(LayoutDetectionConfig::default().vlm_regions.is_none());
    }

    #[test]
    fn layout_strategy_defaults_to_always_when_field_absent() {
        let config: LayoutDetectionConfig = serde_json::from_str("{}").expect("empty config must deserialize");
        assert_eq!(config.strategy, LayoutStrategy::Always);
    }

    #[test]
    fn auto_graphics_pages_defaults_to_true_and_deserializes_false() {
        let absent: LayoutDetectionConfig = serde_json::from_str("{}").expect("empty config must deserialize");
        assert!(absent.auto_graphics_pages);
        assert!(LayoutDetectionConfig::default().auto_graphics_pages);
        let off: LayoutDetectionConfig =
            toml::from_str("strategy = \"auto\"\nauto_graphics_pages = false").expect("toml config must deserialize");
        assert!(!off.auto_graphics_pages);
    }

    #[test]
    fn layout_strategy_serde_roundtrip_is_snake_case() {
        let auto: LayoutStrategy = serde_json::from_str(r#""auto""#).expect("auto must deserialize");
        assert_eq!(auto, LayoutStrategy::Auto);
        assert_eq!(serde_json::to_string(&auto).expect("auto must serialize"), r#""auto""#);

        let always: LayoutStrategy = serde_json::from_str(r#""always""#).expect("always must deserialize");
        assert_eq!(always, LayoutStrategy::Always);
        assert_eq!(
            serde_json::to_string(&always).expect("always must serialize"),
            r#""always""#
        );
    }

    #[test]
    fn layout_strategy_deserializes_from_toml_config() {
        let config: LayoutDetectionConfig =
            toml::from_str("strategy = \"auto\"").expect("toml config must deserialize");
        assert_eq!(config.strategy, LayoutStrategy::Auto);
    }

    #[test]
    fn layout_strategy_from_str_accepts_wire_names_and_rejects_unknown() {
        assert_eq!("always".parse::<LayoutStrategy>().unwrap(), LayoutStrategy::Always);
        assert_eq!("auto".parse::<LayoutStrategy>().unwrap(), LayoutStrategy::Auto);

        let error = "adaptive".parse::<LayoutStrategy>().expect_err("unknown must fail");
        assert!(error.to_string().contains("unknown layout strategy: 'adaptive'"));
        assert!(error.to_string().contains("always, auto"));
    }

    #[test]
    fn layout_strategy_display_matches_wire_format() {
        assert_eq!(LayoutStrategy::Always.to_string(), "always");
        assert_eq!(LayoutStrategy::Auto.to_string(), "auto");
    }

    #[test]
    fn test_table_model_deserialize() {
        let json = r#""tatr""#;
        let model: TableModel = serde_json::from_str(json).unwrap();
        assert_eq!(model, TableModel::Tatr);

        let json = r#""slanet_auto""#;
        let model: TableModel = serde_json::from_str(json).unwrap();
        assert_eq!(model, TableModel::SlanetAuto);

        let json = r#""disabled""#;
        let model: TableModel = serde_json::from_str(json).unwrap();
        assert_eq!(model, TableModel::Disabled);
    }

    #[test]
    fn test_table_model_serialize() {
        let json = serde_json::to_string(&TableModel::SlanetWired).unwrap();
        assert_eq!(json, r#""slanet_wired""#);
    }

    #[test]
    fn test_table_model_round_trip() {
        for model in [
            TableModel::Tatr,
            TableModel::SlanetWired,
            TableModel::SlanetWireless,
            TableModel::SlanetPlus,
            TableModel::SlanetAuto,
            TableModel::Disabled,
        ] {
            let serialized = serde_json::to_string(&model).unwrap();
            let parsed: TableModel = serde_json::from_str(&serialized).unwrap();
            assert_eq!(parsed, model, "round-trip failed for {model:?}");
        }
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let json = r#"{"preset": "accurate", "apply_heuristics": true}"#;
        let error = serde_json::from_str::<LayoutDetectionConfig>(json)
            .expect_err("unknown layout fields must fail deserialization");
        assert!(error.to_string().contains("preset"));
    }

    #[test]
    fn test_backward_compat_old_table_model_field() {
        let json = r#"{"table_model": "slanet_wired"}"#;
        let config: LayoutDetectionConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.table_model, TableModel::SlanetWired);
    }

    #[test]
    fn test_table_model_display() {
        assert_eq!(TableModel::Tatr.to_string(), "tatr");
        assert_eq!(TableModel::SlanetWired.to_string(), "slanet_wired");
        assert_eq!(TableModel::Disabled.to_string(), "disabled");
    }

    #[test]
    fn layout_detection_config_omitting_enable_chart_understanding_defaults_to_false() {
        // enable_chart_understanding uses `#[serde(default)]`.
        let json = r#"{"apply_heuristics": true, "table_model": "tatr"}"#;
        let config: LayoutDetectionConfig = serde_json::from_str(json).unwrap();
        assert!(
            !config.enable_chart_understanding,
            "omitted enable_chart_understanding must default to false"
        );
    }

    #[test]
    fn table_overlap_preference_defaults_to_content() {
        let config = LayoutDetectionConfig::default();
        assert_eq!(config.table_overlap_preference, TableOverlapPreference::Content);
    }

    #[test]
    fn table_overlap_preference_omitted_defaults_to_content() {
        let json = r#"{"apply_heuristics": true, "table_model": "tatr"}"#;
        let config: LayoutDetectionConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.table_overlap_preference, TableOverlapPreference::Content);
    }

    #[test]
    fn table_overlap_preference_serde_snake_case() {
        let config = LayoutDetectionConfig {
            table_overlap_preference: TableOverlapPreference::Native,
            ..LayoutDetectionConfig::default()
        };
        let json = serde_json::to_string(&config).unwrap();
        assert!(json.contains(r#""table_overlap_preference":"native""#), "got: {json}");
        let parsed: LayoutDetectionConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.table_overlap_preference, TableOverlapPreference::Native);
    }

    #[test]
    fn layout_enums_parse_exactly_the_names_they_deserialize() {
        use crate::core::config::formats::assert_parse_matches_serde;

        assert_parse_matches_serde::<FormulaModel>(
            &["latex_ocr", "vlm"],
            &["latexocr", "latex-ocr", "LATEX_OCR", "VLM"],
        );
        assert_parse_matches_serde::<TableModel>(
            &[
                "tatr",
                "slanet_wired",
                "slanet_wireless",
                "slanet_plus",
                "slanet_auto",
                "disabled",
            ],
            &["TATR", "slanet-wired"],
        );
        assert_parse_matches_serde::<TableOverlapPreference>(&["content", "native", "layout"], &["Content"]);
        assert_parse_matches_serde::<LayoutStrategy>(&["always", "auto"], &["Auto"]);
        assert_parse_matches_serde::<LayoutDetectionModel>(
            &["rt_detr", "pp_doc_layout_v3", "pp_doc_layout_v4"],
            &["rt-detr", "yolo", "RT_DETR"],
        );
    }

    #[test]
    fn table_overlap_preference_from_str_and_display_round_trip() {
        for pref in [
            TableOverlapPreference::Content,
            TableOverlapPreference::Native,
            TableOverlapPreference::Layout,
        ] {
            let s = pref.to_string();
            let parsed: TableOverlapPreference = s.parse().unwrap();
            assert_eq!(parsed, pref, "round-trip failed for {pref:?}");
        }
        assert!("bogus".parse::<TableOverlapPreference>().is_err());
    }

    #[test]
    fn layout_detection_config_enable_chart_understanding_round_trip() {
        let config = LayoutDetectionConfig {
            enable_chart_understanding: true,
            ..LayoutDetectionConfig::default()
        };
        let json = serde_json::to_string(&config).unwrap();
        let deserialized: LayoutDetectionConfig = serde_json::from_str(&json).unwrap();
        assert!(deserialized.enable_chart_understanding);
    }
}

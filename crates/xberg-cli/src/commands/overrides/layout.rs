//! `--layout*` overrides and the plain-output-wastes-layout warning.

#[cfg(feature = "layout-detection")]
use anyhow::{Result, bail};
use xberg::ExtractionConfig;

use super::ExtractionOverrides;

impl ExtractionOverrides {
    /// Reject invalid or contradictory `--layout*` flag combinations.
    #[cfg(feature = "layout-detection")]
    pub(super) fn validate_layout(&self) -> Result<()> {
        if let Some(conf) = self.layout_confidence
            && !(0.0..=1.0).contains(&conf)
        {
            bail!("Invalid layout confidence: {conf}. Value must be between 0.0 and 1.0.");
        }
        if self.layout.value() == Some(false)
            && (self.layout_confidence.is_some() || self.layout_table_model.is_some() || self.layout_model.is_some())
        {
            bail!("--no-layout cannot be combined with --layout-confidence, --layout-table-model or --layout-model");
        }
        if self.layout.value() == Some(false) && self.layout_strategy.is_some() {
            bail!("--no-layout cannot be combined with --layout-strategy");
        }
        if let Some(ref strategy) = self.layout_strategy
            && strategy.parse::<xberg::LayoutStrategy>().is_err()
        {
            bail!("Invalid layout strategy: '{strategy}'. Valid: always, auto.");
        }
        if let Some(ref table_model) = self.layout_table_model
            && let Err(error) = table_model.parse::<xberg::TableModel>()
        {
            bail!("Invalid layout table model: {error}");
        }
        if let Some(ref model) = self.layout_model
            && let Err(error) = model.parse::<xberg::LayoutDetectionModel>()
        {
            bail!("Invalid layout model: {error}");
        }
        #[cfg(feature = "formula-recognition")]
        if let Some(ref formula_model) = self.layout_formula_model
            && let Err(error) = formula_model.parse::<xberg::core::config::layout::FormulaModel>()
        {
            bail!("Invalid layout formula model: {error}");
        }
        Ok(())
    }

    #[allow(unused_variables)]
    pub(super) fn apply_layout(&self, config: &mut ExtractionConfig) {
        #[cfg(feature = "layout-detection")]
        {
            if self.layout.value() == Some(false) {
                config.layout = None;
                return;
            }

            #[cfg(feature = "formula-recognition")]
            let has_formula_flag = self.layout_formula_model.is_some();
            #[cfg(not(feature = "formula-recognition"))]
            let has_formula_flag = false;
            let has_layout_flag = self.layout.value() == Some(true)
                || self.layout_confidence.is_some()
                || self.layout_table_model.is_some()
                || self.layout_model.is_some()
                || self.layout_strategy.is_some()
                || self.use_layout_for_markdown
                || has_formula_flag;
            if has_layout_flag {
                let mut layout = config.layout.clone().unwrap_or_default();
                if let Some(confidence) = self.layout_confidence {
                    layout.confidence_threshold = Some(confidence);
                }
                if let Some(ref table_model) = self.layout_table_model {
                    layout.table_model = table_model.parse().unwrap_or_default();
                }
                if let Some(ref model) = self.layout_model {
                    layout.model = model.parse().unwrap_or_default();
                }
                if let Some(ref strategy) = self.layout_strategy {
                    layout.strategy = strategy.parse().unwrap_or_default();
                }
                #[cfg(feature = "formula-recognition")]
                if let Some(ref formula_model) = self.layout_formula_model {
                    match formula_model.parse() {
                        Ok(model) => layout.formula_model = Some(model),
                        Err(error) => tracing::warn!("{error}; ignoring --layout-formula-model"),
                    }
                }
                config.layout = Some(layout);
            }
            if self.use_layout_for_markdown {
                config.use_layout_for_markdown = true;
            }
        }
    }

    /// Warn when the final resolved configuration enables layout detection while
    /// `output_format` stays `Plain` (contract point 4 of the OCR/layout structure
    /// contract — see `xberg::core::config_validation::layout_wastes_plain_output`).
    ///
    /// This is a warning, not a validation error and not a coercion: layout remains off by
    /// default, and `Markdown` is the default output format. A caller who set both
    /// deliberately still gets exactly what they asked for; they are only told that the
    /// layout pass (20s-202s depending on backend, per the WP-E measurements) will run and
    /// its output will be discarded, since no renderer at `Plain` consumes structure.
    #[cfg(feature = "layout-detection")]
    pub(super) fn warn_layout_wastes_plain_output(&self, config: &ExtractionConfig) {
        if xberg::core::config_validation::layout_wastes_plain_output(config.layout.is_some(), &config.output_format) {
            tracing::warn!(
                "layout detection is enabled but the output format is 'plain'; the layout pass \
                 will run and the headings/lists/tables it detects will be discarded because \
                 plain output never renders structure. Pass --content-format markdown (or \
                 html/djot/json) to use the detected structure, or omit --layout to skip the \
                 extra work."
            );
        }
    }
}

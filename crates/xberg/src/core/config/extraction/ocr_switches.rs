//! The four 1.x OCR switches as one set, the form in which 1.x inputs are layered and judged.
//!
//! [`OcrMode`] names what a run does; a 1.x caller could also set switches that a stronger one
//! shadowed (a scan threshold next to `force_ocr`) or that contradicted each other across layers.
//! [`ExtractionConfig`] keeps those so every 1.x input is decided as 1.x decided it.

use serde::{Deserialize, Serialize};

use super::super::ocr::OcrMode;
#[allow(deprecated)]
use super::super::ocr::OcrStrategy;
use super::core::ExtractionConfig;

/// The 1.x OCR switches in effect for a run.
#[doc(hidden)]
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[allow(deprecated)]
pub struct OcrSwitches {
    pub force_ocr: bool,
    pub force_ocr_pages: Option<Vec<u32>>,
    pub disable_ocr: bool,
    pub ocr_strategy: OcrStrategy,
}

#[allow(deprecated)]
impl OcrSwitches {
    /// The mode these switches select: disable over force over pages over strategy.
    pub(crate) fn mode(&self) -> OcrMode {
        if self.disable_ocr {
            OcrMode::Disabled
        } else if self.force_ocr {
            OcrMode::Force
        } else if let Some(pages) = &self.force_ocr_pages {
            let mut seen = std::collections::HashSet::with_capacity(pages.len());
            OcrMode::ForcePages {
                pages: pages.iter().copied().filter(|page| seen.insert(*page)).collect(),
            }
        } else {
            match self.ocr_strategy {
                OcrStrategy::Auto => OcrMode::Auto,
                OcrStrategy::ScannedPages { min_confidence } => OcrMode::ScannedPages { min_confidence },
            }
        }
    }

    /// The switches `mode` stands for on its own.
    fn from_mode(mode: &OcrMode) -> Self {
        let mut switches = Self::default();
        match mode {
            OcrMode::Auto => {}
            OcrMode::ScannedPages { min_confidence } => {
                switches.ocr_strategy = OcrStrategy::ScannedPages {
                    min_confidence: *min_confidence,
                };
            }
            OcrMode::ForcePages { pages } => switches.force_ocr_pages = Some(pages.clone()),
            OcrMode::Force => switches.force_ocr = true,
            OcrMode::Disabled => switches.disable_ocr = true,
        }
        switches
    }
}

#[allow(deprecated)]
impl ExtractionConfig {
    /// The 1.x switches in effect. Stored ones count only while they still select `ocr_mode`, so
    /// assigning `ocr_mode` directly replaces them.
    #[doc(hidden)]
    #[cfg_attr(alef, alef(skip))]
    pub fn ocr_switches(&self) -> OcrSwitches {
        self.ocr_switches
            .as_ref()
            .filter(|switches| switches.mode() == self.ocr_mode)
            .cloned()
            .unwrap_or_else(|| OcrSwitches::from_mode(&self.ocr_mode))
    }

    /// Set `ocr_mode` from 1.x switches, keeping whatever the mode alone cannot express.
    #[doc(hidden)]
    #[cfg_attr(alef, alef(skip))]
    pub fn set_ocr_switches(&mut self, switches: OcrSwitches) {
        self.ocr_mode = switches.mode();
        self.ocr_switches = (switches != OcrSwitches::from_mode(&self.ocr_mode)).then_some(switches);
    }

    /// The pages a page selection names, whether or not a stronger switch shadows it.
    pub(crate) fn requested_ocr_pages(&self) -> Option<Vec<u32>> {
        self.ocr_switches().force_ocr_pages
    }

    /// Whether a non-empty page selection was requested.
    pub(crate) fn requests_ocr_pages(&self) -> bool {
        self.requested_ocr_pages().is_some_and(|pages| !pages.is_empty())
    }

    /// The page-selection strategy requested, whether or not a stronger switch shadows it.
    pub(crate) fn requested_ocr_strategy(&self) -> OcrStrategy {
        self.ocr_switches().ocr_strategy
    }

    /// The requested strategy as a mode, for its range check and threshold rules.
    pub(crate) fn requested_strategy_mode(&self) -> OcrMode {
        OcrSwitches {
            ocr_strategy: self.requested_ocr_strategy(),
            ..Default::default()
        }
        .mode()
    }

    /// Whether scanned-page selection was requested.
    pub(crate) fn requests_scanned_pages(&self) -> bool {
        matches!(self.requested_ocr_strategy(), OcrStrategy::ScannedPages { .. })
    }

    /// Whether OCR was explicitly requested for every page or for selected pages, even if OCR is also
    /// disabled.
    pub(crate) fn requests_forced_ocr(&self) -> bool {
        self.ocr_switches().force_ocr || self.requests_ocr_pages()
    }
}

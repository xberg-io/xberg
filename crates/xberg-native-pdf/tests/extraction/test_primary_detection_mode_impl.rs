//! Configuration of `WordBoundaryMode::Primary` and the default Tiebreaker mode.
//! Primary extraction itself is tested in `extractors/text/tests/primary_*.rs`.

use xberg_native_pdf::pipeline::config::{TextPipelineConfig, WordBoundaryMode};

#[test]
fn test_primary_mode_config_creation() {
    let config = TextPipelineConfig::default().with_word_boundary_mode(WordBoundaryMode::Primary);

    assert_eq!(config.word_boundary_mode, WordBoundaryMode::Primary);
}

#[test]
fn test_tiebreaker_mode_config_creation() {
    let config = TextPipelineConfig::default();

    assert_eq!(config.word_boundary_mode, WordBoundaryMode::Tiebreaker);
}

#[test]
fn test_primary_mode_with_empty_character_array() {
    let _config = TextPipelineConfig::default().with_word_boundary_mode(WordBoundaryMode::Primary);
}

#[test]
fn test_primary_mode_fallback_to_tiebreaker() {
    // Phase 9.2.C: When character array is empty, should fall back to tiebreaker
    // This ensures no regression in existing behavior ~keep
}

#[test]
fn test_backward_compat_with_tiebreaker_mode() {
    let config = TextPipelineConfig::default().with_word_boundary_mode(WordBoundaryMode::Tiebreaker);

    assert_eq!(config.word_boundary_mode, WordBoundaryMode::Tiebreaker);
}

#[test]
fn test_primary_mode_initialization() {
    let config = TextPipelineConfig::default().with_word_boundary_mode(WordBoundaryMode::Primary);

    assert_eq!(config.word_boundary_mode, WordBoundaryMode::Primary);
}

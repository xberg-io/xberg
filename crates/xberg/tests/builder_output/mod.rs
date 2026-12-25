//! Renderer output of documents built with `InternalDocumentBuilder`.
//!
//! Compiled into the library's unit tests: the builder is crate-private.
//!
//! Usage:
//!   cargo test -p xberg --lib builder_output_tests

#[path = "../helpers/mod.rs"]
mod helpers;

mod html_output_quality;
mod issue_163_table_cell_escaping;
mod issue_220_single_table_renderer;
mod issue_221_table_row_wider_than_header;
mod issue_240_table_bbox_reaches_dto;
mod issue_288_footnote_definition_json;
mod issue_56_json_renderer_drops_element_kinds;
mod json_schema_validation;
mod markdown_lint_quality;
mod rendering_integration_tests;

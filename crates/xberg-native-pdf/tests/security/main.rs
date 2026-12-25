#[path = "../common/mod.rs"]
mod common;
#[path = "../common/fallback_pin_pdf.rs"]
mod fallback_pin_pdf;
#[path = "../common/rc4_encrypted_pdf.rs"]
mod rc4_encrypted_pdf;

mod configured_span_page_bounds;
mod deep_object_nesting_bound;
mod dictionary_dimension_overflow_guards;
mod encrypted_auxiliary_streams;
mod encrypted_cleartext_metadata;
mod encryption_v2_default_key_length;
mod glyph_cap_and_fallbacks_4181;
mod hostile_content_stack;
mod hostile_form_field_tree;
mod hostile_page_tree;
mod hostile_structure_tree;
mod hostile_tree_walkers;
mod image_zero_dimension_rejected;
mod object_header_char_boundary;
mod object_header_line_bound;
mod page_label_bounds;
mod page_label_number_tree_cycle;
mod self_referencing_objects;
mod shading_sampled_grid_bound;
mod test_cycle_detection;
mod test_cyclic_page_tree;
mod test_encrypted_cid_fonts;
mod test_predictor_and_decompression_bomb_guards;
mod test_self_referential_form_and_pattern_terminate;
mod test_transparency_flattening_smask_recursion;
mod test_utf8_char_boundary_safety;
mod test_xref_recovery_object_number_bounds;
mod tounicode_bfrange_array_range_overflow;
mod tounicode_cmap_invalid_utf8_char_boundary;
mod type3_glyph_budget;
mod xref_bounds_regression;

#!/usr/bin/env bash
# Runs the tests that the broad test cells skip. They enable
# `full,formula-recognition,classification-onnx,ocr-tesseract-bundled-eng`, so a test behind another feature,
# or behind `not(feature = ...)`, never runs there; nor do `#[ignore]` tests or `xberg-cli`. Each leg names
# tests that must report `ok`, so a renamed or re-gated test fails the leg instead of dropping out of it. ~keep
set -euo pipefail

leg="${1:?expected mcp-http, plan-regions, ocr-wasm, tract-parity, no-tokio, no-optional, captioning-onnx, ner-candle, prometheus, no-paddle-pdf, installed-tessdata or cli}"
cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

log="$(mktemp)"
trap 'rm -f "$log"' EXIT
required=()

xberg_test() {
  cargo test --locked -p xberg --no-fail-fast "$@" 2>&1 | tee -a "$log"
}

case "$leg" in
mcp-http)
  required=(
    mcp_http_requires_the_token_when_set
    mcp_http_refuses_off_loopback_without_token
    should_serve_the_native_routes_under_v2_only
    should_document_the_compat_routes_only_with_api_compat_and_never_info
  )
  # No `api-compat` here: the router and document tests also check that the compat routes are absent. ~keep
  xberg_test --features mcp-http,api --lib -- mcp:: api::router::tests:: api::openapi::tests::
  ;;
plan-regions)
  required=(
    a_closed_rectangle_becomes_one_face_with_its_text
    should_accept_plan_regions_with_the_feature
    a_rectangle_becomes_a_region_with_its_area_and_text
    asking_for_geometry_keeps_the_paths_next_to_the_regions
  )
  xberg_test --features plan-regions --lib -- plan_geometry:: core::config::pdf::
  xberg_test --features plan-regions --test plan_regions_pdf
  ;;
ocr-wasm)
  required=(
    should_use_default_wasm_psm_when_config_has_no_tesseract_config
    default_config_probes_compiled_wasm_ocr_backend
  )
  xberg_test --no-default-features --features ocr-wasm --lib -- \
    ocr::tesseract_wasm_backend:: default_config_probes_compiled_wasm_ocr_backend
  ;;
tract-parity)
  required=(
    should_decode_identical_text_on_both_engines_for_every_generation
    should_predict_the_same_textline_orientation_class_on_both_engines
    should_detect_the_same_regions_on_both_engines
  )
  # A missing model or page fails the test instead of skipping it. ~keep
  export XBERG_REQUIRE_TRACT_PARITY=1
  xberg_test --no-default-features --features paddle-ocr-ort,paddle-ocr-tract,ort-bundled --lib -- \
    paddle_ocr::tract_parity::
  ;;
no-tokio)
  required=(
    configured_redaction_fails_closed_without_post_processing
    source_bound_redaction_path_works_without_tokio
    repeated_styled_terms_are_redacted_through_public_extraction_without_tokio
    the_pipeline_keeps_page_ranges_on_their_page_text_after_nfc
    canonical_normalization_without_a_runtime_feature_preserves_rendered_heading_and_script
    test_extract_bytes_timeout_without_tokio_is_ignored
    test_extract_file_timeout_without_tokio_reports_the_path
  )
  xberg_test --no-default-features --features pdf,redaction,quality --lib -- core::pipeline::
  xberg_test --no-default-features --features pdf,redaction,quality --test extraction_timeout_tests
  ;;
no-optional)
  # The default features plus office, XML and the layout types: no OCR, no `quality`, no ORT layout. ~keep
  required=(
    default_config_skips_when_default_ocr_backend_is_not_compiled
    explicitly_configured_unavailable_ocr_backend_fails
    forced_ocr_without_ocr_support_is_rejected
    forced_ocr_without_ocr_support_is_rejected_before_single_and_batch_cache_lookups
    should_warn_when_text_source_is_not_valid_utf8
    should_warn_when_vtt_source_is_not_valid_utf8
    should_warn_when_undeclared_source_is_not_valid_utf8
    should_warn_when_asciidoc_source_is_not_valid_utf8
    should_decode_non_utf8_markup_lossily_without_quality
    extract_rejects_v3_in_the_request_config
    should_keep_lossy_text_and_warning_without_eligible_charset
    should_warn_when_html_source_is_decoded_lossily
  )
  xberg_test --features layout-types,office,xml --lib -- \
    doctor::tests:: forced_ocr_without_ocr_support should_warn_when should_decode_non_utf8_markup
  xberg_test --features layout-types,office,xml \
    --test layout_model_non_ort --test html_declared_charset --test issue_171_processing_warnings
  ;;
captioning-onnx)
  required=(
    staged_captioning_candidates_expose_the_files_the_adapter_loads
    pixel_capped_rgb_decode_refuses_an_image_over_the_pixel_cap
  )
  xberg_test --features captioning-onnx --lib -- captioning::local:: extraction::image_decode::
  ;;
ner-candle)
  required=(
    category_to_label_maps_known_categories
    from_bytes_rejects_empty_input
  )
  xberg_test --features ner-candle --lib -- text::ner::candle::
  ;;
prometheus)
  required=(
    init_prometheus_is_idempotent
    metrics_endpoint_reports_extraction_total_after_a_real_extraction
  )
  xberg_test --features prometheus --lib -- telemetry::prometheus_exporter::
  xberg_test --features prometheus --test issue_1391_prometheus_metrics
  ;;
no-paddle-pdf)
  # pdf_direct_rgb_budget_recovery's no-Paddle tests run in the focused workflow. ~keep
  required=(
    should_replace_stale_native_pages_after_actual_document_ocr
    discarded_automatic_ocr_preserves_the_native_photo_title_and_its_structure
    a_same_colour_native_title_does_not_replace_discarded_ocr
  )
  xberg_test --no-default-features --features pdf,ocr,ocr-tesseract-bundled-eng --test pdf_annotation_only_fallback \
    should_replace_stale_native_pages_after_actual_document_ocr -- --exact
  xberg_test --no-default-features --features pdf,ocr,ocr-tesseract-bundled-eng --test pdf_discarded_noise_2312
  ;;
installed-tessdata)
  # The `#[ignore]` tests that need the Khmer and German models installed on the host. ~keep
  required=(
    a_khmer_stage_before_an_english_stage_keeps_the_complete_page_when_the_khmer_model_is_installed
    a_khmer_stage_before_an_english_stage_sends_the_scanned_page_to_the_khmer_stage
    a_khmer_stage_before_an_english_stage_reads_a_page_that_lost_glyphs_with_ocr
    a_wrong_mapped_layer_over_a_picture_goes_to_ocr_with_only_khmer_configured
    a_tall_german_scan_recovers_every_source_word_from_its_strips
  )
  export XBERG_REQUIRE_TESSDATA=1
  xberg_test --no-default-features --features pdf,ocr,tokio-runtime,ocr-tesseract-bundled-eng \
    --test pdf_script_language_route_2536 --test pdf_wrong_script_tounicode_2830 \
    --test pdf_tall_scan_language_2502 -- --ignored
  ;;
cli)
  # The only run of the whole crate. One name per test binary that compiles here, so a target
  # that stops being built or a filter that matches nothing fails the leg. ~keep
  required=(
    extract_writes_a_pdf_file_to_stdout
    cache_stats_and_clear_default_to_the_xberg_cache_directory
    extract_text_keeps_stdout_free_of_envelope_output
    test_extract_text_file
    test_discover_xberg_toml_in_current_directory
    test_regression_773_env_override_loading
    should_log_the_path_of_the_named_config_file
    should_start_mcp_when_the_discovered_file_only_sets_server_settings
    should_start_serve_when_the_discovered_file_only_sets_mcp_settings
    test_output_format_default_is_markdown
    test_cli_config_json_flag_basic_parsing
    test_cli_config_json_inline
    test_cli_real_extraction
    test_extract_json_has_result_and_timing
    test_batch_json_has_results_and_timing
    extract_json_has_result_and_extraction_time_ms
    extract_pdf_page_limit_keeps_the_original_page_count
    extract_applies_the_limits_of_inline_json
    should_redact_findings_read_from_stdin
    test_ocr_default_language_tesseract
    should_enable_ocr_when_cli_true_overrides_loaded_disable
    test_extract_pages_applied
    tessdata_only_warm_reports_only_tessdata_and_no_hugging_face_cache
    cli_scanned_page_node_boxes_are_in_page_points_for_every_structured_format
    extract_allows_no_force_ocr_without_ocr_support
    a_missing_llm_key_warning_of_extract_names_every_key_source
    test_serve_command_help
  )
  cargo test --locked -p xberg-cli --no-fail-fast --features api,mcp,mcp-http 2>&1 | tee -a "$log"
  ;;
*)
  echo "unknown feature test leg: $leg" >&2
  exit 2
  ;;
esac

missing=0
for name in "${required[@]}"; do
  if ! grep -qE "^test ([A-Za-z0-9_]+::)*${name}( - should panic)? \.\.\. ok$" "$log"; then
    echo "::error::required test did not pass in the $leg leg: $name" >&2
    missing=1
  fi
done
[ "$missing" -eq 0 ] || exit 1
echo "$leg: ${#required[@]} required tests passed"

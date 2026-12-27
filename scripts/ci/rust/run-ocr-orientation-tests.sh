#!/usr/bin/env bash
set -euo pipefail

repo=models--xberg-io--paddleocr-onnx-models
revision=bc5ec866cf0e798e667808dfa51b0ba8ad0dafc8
file=v2/classifiers/PP-LCNet_x1_0_doc_ori.onnx
export XBERG_REQUIRE_MODELS=1
export XBERG_REQUIRE_TEST_FIXTURES=1
export XBERG_ORIENTATION_TEST_MODEL="${HF_HUB_CACHE:?Pinned model cache required}/${repo}/snapshots/${revision}/${file}"
test -s "${XBERG_ORIENTATION_TEST_MODEL}"
lease_fixture=test_documents/pdf/evalmatch/scanned_lease_rotated_180.pdf
if [ ! -s "$lease_fixture" ]; then
  echo "Missing required orientation fixture: $lease_fixture" >&2
  exit 1
fi

log=$(mktemp)
list=$(mktemp)
trap 'rm -f "$log" "$list"' EXIT
# Every test below runs; a red one is recorded and fails the script at its end, so it hides no later test.
failed=0
cargo test --locked -p xberg --no-default-features --features "${TRACT_FEATURES:?Tract-only features required}" \
  --test ocr_auto_rotate -- implicit_ --include-ignored --list --color never >"$list"
expected=$(grep -cE ': test$' "$list" || true)
if [ "$expected" -eq 0 ]; then
  echo "No implicit PDF orientation tests were listed" >&2
  exit 1
fi
cargo test --locked -p xberg --no-default-features --features "${TRACT_FEATURES:?Tract-only features required}" \
  --test ocr_auto_rotate -- implicit_ --include-ignored --color never 2>&1 | tee "$log" || failed=1
if ! grep -qF "test result: ok. ${expected} passed; 0 failed; 0 ignored;" "$log"; then
  echo "Expected ${expected} executed PDF orientation tests" >&2
  failed=1
fi

# Keep the Tract certificate and the Paddle-enabled detached pipeline in separate feature closures.
direct_features=pdf,ocr,auto-rotate-tract,ocr-tesseract-bundled-eng,tokio-runtime
paddle_features=pdf,ocr,ocr-pipeline,ocr-paddle-ort,ocr-tesseract-bundled-eng,tokio-runtime
executed=0
run_exact() {
  local features=$1 test_target=$2 case_name=$3
  cargo test --locked -p xberg --no-default-features --features "$features" \
    --test "$test_target" -- --exact "$case_name" --include-ignored --color never 2>&1 | tee "$log" || failed=1
  if ! grep -qF "test $case_name ... ok" "$log" ||
    ! grep -qF 'test result: ok. 1 passed; 0 failed; 0 ignored;' "$log"; then
    echo "Expected the pinned orientation test $case_name to pass" >&2
    failed=1
  fi
  executed=$((executed + 1))
}
for target_case in \
  'ocr_multitable_orientation_2497 implicit_rotation_recovers_two_tables_when_primary_iterator_words_cover_its_output' \
  'ocr_multitable_orientation_2497 implicit_sideways_heading_recovers_exact_source_and_table_bounds' \
  'ocr_multitable_orientation_2497 implicit_rotation_keeps_a_noise_read_when_no_tables_are_recovered' \
  'ocr_multitable_orientation_2497 a_number_that_only_the_sideways_read_finds_prints_beside_the_recovered_tables' \
  'ocr_mixed_tables_2497 automatic_two_tables_and_heading_preserve_every_source_word' \
  'ocr_mixed_tables_2497 automatic_upright_tables_stay_in_source_drawing_regions' \
  'ocr_mixed_tables_2497 independent_source_bounds_refuse_degenerate_subboxes' \
  'ocr_mixed_tables_2497 single_table_heading_recovers_both_sideways_source_poses' \
  'ocr_mixed_tables_2497 mixed_tables_keep_primary_words_outside_the_corrected_proof'; do
  read -r test_target case_name <<<"$target_case"
  run_exact "$direct_features" "$test_target" "$case_name"
done
run_exact "$paddle_features" ocr_mixed_tables_2497 detached_mixed_tables_keep_source_words_structure_and_frames

# With `quality` a poor scan is read a second time; the two tests of that read exist only in this closure.
for case_name in \
  implicit_pdf_ocr_reads_the_270_degree_scan_a_second_time_without_a_cached_model \
  implicit_pdf_ocr_keeps_the_270_degree_scan_whole_with_a_cached_model; do
  run_exact "$direct_features,quality" ocr_auto_rotate "$case_name"
done
# Only the second read of a poor scan finds the number this test expects.
run_exact "$direct_features,quality" ocr_multitable_orientation_2497 \
  a_number_that_only_the_sideways_read_finds_prints_beside_the_recovered_tables

# The cached model is ready and the hub gets no request, and an upright page is recognized once.
# These unit tests read the model from XBERG_ORIENTATION_TEST_MODEL.
for control in a_cached_model_is_ready_with_no_hub_request only_a_turned_page_is_recognized_a_second_time; do
  control=extractors::pdf::ocr::orientation_retry::tests::first_use::$control
  cargo test --locked -p xberg --lib --no-default-features --features "$direct_features" \
    -- --exact "$control" --include-ignored --color never 2>&1 | tee "$log" || failed=1
  if ! grep -qF "test $control ... ok" "$log" ||
    ! grep -qF 'test result: ok. 1 passed; 0 failed; 0 ignored;' "$log"; then
    echo "Expected the cached-model test $control to pass" >&2
    failed=1
  fi
  executed=$((executed + 1))
done
test "$executed" -eq 15
test "$failed" -eq 0

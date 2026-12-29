#!/usr/bin/env bash
# The tests outside the live preset targets that return early under XBERG_SKIP_LIVE_HF, which the broad
# test cells set. A skipped test still reports `ok`, so they count only here, without the variable. ~keep
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."
unset XBERG_SKIP_LIVE_HF

log="$(mktemp)"
trap 'rm -f "$log"' EXIT

required=(
  page_rasters_are_released_after_routing_without_a_configured_reader
  page_rasters_are_kept_after_routing_for_a_region_reader
  only_the_markdown_pass_prunes_unread_page_rasters
  mixed_pdf_without_the_table_model_returns_one_table_model_warning
  force_ocr_pdf_without_the_table_model_returns_one_table_model_warning
  image_without_the_table_model_returns_one_table_model_warning
  chunk_sparse_embedding_matches_direct_producer_call
  chunk_late_interaction_matches_direct_producer_call
)

cargo test --locked -p xberg --no-fail-fast \
  --features pdf,ocr,layout-detection,liter-llm,tokio-runtime,ocr-tesseract-bundled-eng --lib -- \
  page_rasters_are_ only_the_markdown_pass_prunes mixed_pdf_table_model_warning:: 2>&1 | tee -a "$log"
cargo test --locked -p xberg --no-fail-fast \
  --features chunking,sparse-embeddings,late-interaction,tokio-runtime,ort-bundled \
  --test issue_268_chunk_vector_wiring 2>&1 | tee -a "$log"

missing=0
for name in "${required[@]}"; do
  if ! grep -qE "^test ([A-Za-z0-9_]+::)*${name}( - should panic)? \.\.\. ok$" "$log"; then
    echo "::error::required test did not pass: $name" >&2
    missing=1
  fi
done
[ "$missing" -eq 0 ] || exit 1
echo "${#required[@]} required tests passed"

#!/usr/bin/env bash
set -euo pipefail

case "${1:-}" in
candle-accelerate)
  backend=xberg_candle_ocr
  mode=accelerate
  candle_mode=accelerate
  ;;
candle-mkl)
  backend=xberg_candle_ocr
  mode=mkl
  candle_mode=mkl
  ;;
sceptre-ocr-candle-metal)
  backend=sceptre
  mode=candle-metal
  candle_mode=metal
  ;;
sceptre-ocr-candle-cuda)
  backend=sceptre
  mode=candle-cuda
  candle_mode=cuda
  ;;
*)
  printf 'Unknown acceleration feature: %s\n' "${1:-}" >&2; exit 2
  ;;
esac

receipt="$(mktemp)"
trap 'rm -f "$receipt"' EXIT
if ! cargo build --locked -p xberg --lib --no-default-features --features "$1" \
  --message-format=json-render-diagnostics >"$receipt"; then
  jq -r 'select(.reason == "compiler-message") | .message.rendered // empty' "$receipt" >&2
  exit 1
fi

# intel-mkl-src can ignore a failed static package fetch. Require the actual
# link directives, even if Cargo reports that the Rust crate compiled. ~keep
summary="$(jq -s --arg requested "$1" --arg backend "$backend" --arg mode "$mode" --arg candle_mode "$candle_mode" '
  # The workspace xberg target explicitly uses crate-type rlib; Cargo puts
  # that same value in target.kind. Dependencies can use the implicit lib.
  def library_artifacts($name):
    .[] | select(.reason == "compiler-artifact" and .target.name == $name
      and any(.target.kind[]; . == "lib" or . == "rlib")
      and any(.filenames[]; endswith(".rlib")));
  def artifact($name; $feature):
    any(library_artifacts($name); (.features | index($feature)) != null);
  def xberg_features:
    [library_artifacts("xberg") | .features[]] | unique;
  def mkl_receipts:
    [.[] | select(.reason == "build-script-executed" and (.package_id | contains("#intel-mkl-src@")))
      | [.linked_libs[] | split("=") | last] | unique];
  def mkl_required: ["mkl_core", "mkl_intel_lp64", "mkl_intel_thread", "iomp5"];
  def success: [.[] | select(.reason == "build-finished") | .success] == [true];
  mkl_receipts as $mkl
  | {requested: $requested, xberg_features: xberg_features, backend: $backend, backend_feature: $mode,
      candle_feature: $candle_mode, build_finished: success, xberg_rlib: artifact("xberg"; $requested),
      backend_rlib: artifact($backend; $mode), candle_core_rlib: artifact("candle_core"; $candle_mode),
      mkl_libraries: ($mkl | flatten | unique),
      mkl_link_directives: ($requested != "candle-mkl"
        or any($mkl[]; ((mkl_required - .) | length) == 0))}
' "$receipt")"
printf '%s\n' "$summary"
if ! jq -e '.build_finished and .xberg_rlib and .backend_rlib and .candle_core_rlib and .mkl_link_directives' \
  <<<"$summary" >/dev/null; then
  printf 'Missing acceleration build or link evidence for %s\n' "$1" >&2
  exit 1
fi

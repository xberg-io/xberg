#!/usr/bin/env bash
set -euo pipefail

case "${1:-}" in
candle-accelerate)
  backend=xberg_candle_ocr
  mode=accelerate
  ;;
candle-mkl)
  backend=xberg_candle_ocr
  mode=mkl
  ;;
sceptre-ocr-candle-metal)
  backend=sceptre
  mode=candle-metal
  ;;
sceptre-ocr-candle-cuda)
  backend=sceptre
  mode=candle-cuda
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
jq -se --arg requested "$1" --arg backend "$backend" --arg mode "$mode" '
  def artifact($name; $feature):
    any(.[]; .reason == "compiler-artifact" and .target.name == $name
      and (.target.kind | index("lib")) != null and (.features | index($feature)) != null);
  def xberg_features:
    [.[] | select(.reason == "compiler-artifact" and .target.name == "xberg"
      and (.target.kind | index("lib")) != null) | .features] | add | unique;
  def mkl_libraries:
    [.[] | select(.reason == "build-script-executed" and (.package_id | contains("#intel-mkl-src@")))
      | .linked_libs[] | split("=") | last] | unique;
  if (any(.[]; .reason == "build-finished" and .success == true)
      and artifact("xberg"; $requested) and artifact($backend; $mode)
      and ($requested != "candle-mkl"
        or ((["mkl_core", "mkl_intel_lp64", "mkl_intel_thread", "iomp5"] - mkl_libraries) | length == 0)))
  then {requested: $requested, xberg_features: xberg_features, backend: $backend, backend_feature: $mode,
      mkl_libraries: mkl_libraries}
  else error("Missing acceleration build or link evidence for " + $requested)
  end
' "$receipt"

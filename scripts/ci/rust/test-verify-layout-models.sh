#!/usr/bin/env bash
# Negative controls for the layout model check of the pdf-regression-pages-ocr suite. The
# models are large, so the controls use small files and a stub `cargo`: the check must fail
# before any build starts, and must pass a file whose digest matches.
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
failures=0

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  failures=$((failures + 1))
}

mkdir -p "$work/bin"
printf '#!/usr/bin/env bash\necho CARGO-REACHED >&2\nexit 99\n' >"$work/bin/cargo"
chmod +x "$work/bin/cargo"

# The suite with a staged directory and the stub cargo: prints the suite's stderr, returns its status.
run_suite() {
  PATH="$work/bin:$PATH" XBERG_STAGED_LAYOUT_DIR="$1" bash scripts/ci/rust/run-focused-pr-tests.sh \
    pdf-regression-pages-ocr 2>&1
}

expect_suite_refusal() {
  local label="$1" dir="$2" needle="$3" output status
  output="$(run_suite "$dir")"
  status=$?
  if [ "$status" -ne 1 ]; then
    fail "$label: expected exit 1, got $status"
  fi
  if grep -Fq CARGO-REACHED <<<"$output"; then
    fail "$label: the suite reached cargo with a bad model directory"
  fi
  if ! grep -Fq -- "$needle" <<<"$output"; then
    fail "$label: output does not contain: $needle"
  fi
}

# One model only: the setup action accepts a partial cache.
mkdir -p "$work/partial/rtdetr"
printf 'one model only' >"$work/partial/rtdetr/model.onnx"
expect_suite_refusal "partial cache" "$work/partial" "tatr/tatr.onnx"

# Both files present with the wrong bytes: an exact cache hit skips the action's checksum step.
mkdir -p "$work/corrupt/rtdetr" "$work/corrupt/tatr"
printf 'corrupt' >"$work/corrupt/rtdetr/model.onnx"
printf 'corrupt' >"$work/corrupt/tatr/tatr.onnx"
expect_suite_refusal "corrupt cache" "$work/corrupt" "digest mismatch"

# The helper itself: a matching digest passes, a wrong one and a missing file fail.
# shellcheck source=scripts/ci/rust/verify-layout-models.sh
if ! source scripts/ci/rust/verify-layout-models.sh; then
  fail "scripts/ci/rust/verify-layout-models.sh cannot be sourced"
else
  printf 'a' >"$work/a.bin"
  hash_a=ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb
  verify_model_digest "$work/a.bin" "$hash_a" 2>/dev/null || fail "a matching digest was refused"
  verify_model_digest "$work/a.bin" "$RTDETR_SHA256" 2>/dev/null && fail "a wrong digest was accepted"
  verify_model_digest "$work/absent.bin" "$hash_a" 2>/dev/null && fail "a missing file was accepted"
  # Both failures of a bad directory are named, not only the first.
  messages="$(verify_layout_models "$work/corrupt" 2>&1)"
  for name in rtdetr/model.onnx tatr/tatr.onnx; do
    grep -Fq "$name" <<<"$messages" || fail "a corrupt directory does not name $name"
  done
  # The pinned digests are the ones the setup action verifies.
  for pinned in "$RTDETR_SHA256" "$TATR_SHA256"; do
    grep -Fq "$pinned" .github/actions/setup-layout-models/action.yml ||
      fail "the setup action does not pin digest $pinned"
  done
fi

if [ "$failures" -ne 0 ]; then
  printf '%s layout model control(s) failed\n' "$failures" >&2
  exit 1
fi
printf 'layout model controls passed\n'

#!/usr/bin/env bash
# Digest check for the two layout models the pdf-regression-pages-ocr suite reads. Source this file.
#
# The setup-layout-models action verifies a digest only after a download. On an exact cache hit it
# skips the check, and it accepts a cache that holds one model. The suite checks the copy it reads.
# The digests below are the ones the action pins in .github/actions/setup-layout-models/action.yml;
# test-verify-layout-models.sh fails when the two differ.

RTDETR_SHA256=3bf2fb0ee6df87435b7ae47f0f3930ec3dc97ec56fd824acc6d57bc7a6b89ef2
TATR_SHA256=c11f4033da75e9c4d41c403ef356e89caa0a37a7d111b55461e7d5ba856bb6b6

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

# Returns 1 and names the file when it is missing or its digest differs from the expected one.
verify_model_digest() {
  local file="$1" expected="$2" actual
  if [ ! -f "$file" ]; then
    printf 'Layout model missing: %s\n' "$file" >&2
    return 1
  fi
  actual="$(sha256_of "$file")"
  if [ "$actual" != "$expected" ]; then
    printf 'Layout model digest mismatch: %s\n  expected %s\n  actual   %s\n' "$file" "$expected" "$actual" >&2
    return 1
  fi
}

# Checks both models under `$1` and reports every failure, not only the first.
verify_layout_models() {
  local dir="$1" status=0
  verify_model_digest "$dir/rtdetr/model.onnx" "$RTDETR_SHA256" || status=1
  verify_model_digest "$dir/tatr/tatr.onnx" "$TATR_SHA256" || status=1
  return "$status"
}

#!/usr/bin/env bash
set -euo pipefail

# Homebrew cannot install a pinned formula version, so these are floors, not exact pins: a newer
# Homebrew release passes and anything below the Tesseract 5.5.4 security patch fails. ~keep
TESSERACT_FLOOR=5.5.4
LEPTONICA_FLOOR=1.87.0

# True when the dotted numeric version $1 is at least $2.
version_at_least() {
  local have="$1" want="$2" index
  local -a have_parts want_parts
  [[ "$have" =~ ^[0-9]+(\.[0-9]+)*$ ]] || return 1
  IFS=. read -r -a have_parts <<<"$have"
  IFS=. read -r -a want_parts <<<"$want"
  for index in "${!want_parts[@]}"; do
    local part="${have_parts[index]:-0}"
    ((10#$part > 10#${want_parts[index]})) && return 0
    ((10#$part < 10#${want_parts[index]})) && return 1
  done
  return 0
}

verify_ocr_macos() {
  local tess_prefix lept_prefix output cli_version lept_version
  tess_prefix="$(brew --prefix tesseract)"
  lept_prefix="$(brew --prefix leptonica)"
  export PKG_CONFIG_PATH="$tess_prefix/lib/pkgconfig:$lept_prefix/lib/pkgconfig:${PKG_CONFIG_PATH:-}"
  version_at_least "$(pkg-config --modversion tesseract)" "$TESSERACT_FLOOR" || {
    echo "Expected Tesseract pkg-config ${TESSERACT_FLOOR} or newer" >&2
    return 1
  }
  version_at_least "$(pkg-config --modversion lept)" "$LEPTONICA_FLOOR" || {
    echo "Expected Leptonica pkg-config ${LEPTONICA_FLOOR} or newer" >&2
    return 1
  }
  output="$(tesseract --version 2>&1)"
  cli_version="$(sed -n 's/^tesseract \([0-9][0-9.]*\)$/\1/p' <<<"$output" | head -n 1)"
  version_at_least "$cli_version" "$TESSERACT_FLOOR" || {
    echo "Expected actual Tesseract CLI ${TESSERACT_FLOOR} or newer" >&2
    return 1
  }
  lept_version="$(sed -n 's/.*leptonica-\([0-9][0-9.]*[0-9]\).*/\1/p' <<<"$output" | head -n 1)"
  version_at_least "$lept_version" "$LEPTONICA_FLOOR" || {
    echo "Expected actual Leptonica runtime ${LEPTONICA_FLOOR} or newer" >&2
    return 1
  }
  printf '%s\n' "$output"
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  verify_ocr_macos
fi

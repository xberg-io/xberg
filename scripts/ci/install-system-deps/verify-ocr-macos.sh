#!/usr/bin/env bash
set -euo pipefail

# Homebrew cannot install a pinned formula version, so each library must fall in a
# [floor, next minor) range instead of matching one release: a Homebrew patch release
# passes, while an older release or a new minor fails until the floors are reviewed.
# The floors are the versions the bundled build and the Linux CI pin. ~keep
TESSERACT_FLOOR=5.5.4
TESSERACT_BELOW=5.6
LEPTONICA_FLOOR=1.87.0
LEPTONICA_BELOW=1.88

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

# True when $1 is in [$2, $3).
version_in_range() {
  version_at_least "$1" "$2" && ! version_at_least "$1" "$3"
}

verify_ocr_macos() {
  local tess_prefix lept_prefix output tess_pc lept_pc tess_cli lept_cli
  tess_prefix="$(brew --prefix tesseract)"
  lept_prefix="$(brew --prefix leptonica)"
  export PKG_CONFIG_PATH="$tess_prefix/lib/pkgconfig:$lept_prefix/lib/pkgconfig:${PKG_CONFIG_PATH:-}"
  tess_pc="$(pkg-config --modversion tesseract)"
  version_in_range "$tess_pc" "$TESSERACT_FLOOR" "$TESSERACT_BELOW" || {
    echo "Expected Tesseract pkg-config ${TESSERACT_FLOOR} up to below ${TESSERACT_BELOW}, got ${tess_pc}" >&2
    return 1
  }
  lept_pc="$(pkg-config --modversion lept)"
  version_in_range "$lept_pc" "$LEPTONICA_FLOOR" "$LEPTONICA_BELOW" || {
    echo "Expected Leptonica pkg-config ${LEPTONICA_FLOOR} up to below ${LEPTONICA_BELOW}, got ${lept_pc}" >&2
    return 1
  }
  output="$(tesseract --version 2>&1)"
  tess_cli="$(sed -n 's/^tesseract \([0-9][0-9.]*\)$/\1/p' <<<"$output" | head -n 1)"
  [ "$tess_cli" = "$tess_pc" ] || {
    echo "Expected actual Tesseract CLI ${tess_pc} to match its pkg-config, got ${tess_cli:-none}" >&2
    return 1
  }
  lept_cli="$(sed -n 's/^ *leptonica-\([0-9][0-9.]*[0-9]\)$/\1/p' <<<"$output" | head -n 1)"
  [ "$lept_cli" = "$lept_pc" ] || {
    echo "Expected actual Leptonica runtime ${lept_pc} to match its pkg-config, got ${lept_cli:-none}" >&2
    return 1
  }
  printf '%s\n' "$output"
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  verify_ocr_macos
fi

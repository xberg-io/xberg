#!/usr/bin/env bash
# Stage the pinned English and orientation Tesseract data for the corpus baseline and print the folder.
# Usage: corpus-baseline-tessdata.sh <folder>. The OCR text of the baseline depends on these exact bytes.
set -euo pipefail

dest="${1:?usage: corpus-baseline-tessdata.sh <folder>}"
revision=87416418657359cb625c412a48b6e1d6d41c29bd
mkdir -p "$dest"

# Linux has sha256sum; macOS has shasum.
check_sha256() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum --check
  else
    shasum -a 256 --check
  fi
}

fetch() {
  local name="$1" sha="$2"
  curl --fail --silent --show-error --location --retry 3 --max-time 120 \
    "https://raw.githubusercontent.com/tesseract-ocr/tessdata_fast/$revision/$name.traineddata" \
    --output "$dest/$name.traineddata"
  printf '%s  %s\n' "$sha" "$dest/$name.traineddata" | check_sha256 >&2
}

fetch eng 7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2
fetch osd 9cf5d576fcc47564f11265841e5ca839001e7e6f38ff7f7aacf46d15a96b00ff
echo "$dest"

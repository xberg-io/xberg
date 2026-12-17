#!/bin/sh
# Download the tessdata_fast Fraktur model (deu_latf) into ./deu_latf.traineddata, verified
# against a pinned SHA-256.
#
# Usage: fetch_fast_fraktur.sh <tessdata_fast revision> <sha256>
#
# The revision and digest are the ones in crates/xberg/src/ocr/tessdata_download/pins.rs.
set -eu

revision="$1"
sha256="$2"

case "$revision" in *[!0-9a-f]* | '')
  echo "Invalid tessdata_fast revision: $revision" >&2
  exit 1
  ;;
esac
[ "${#revision}" -eq 40 ]
case "$sha256" in *[!0-9a-f]* | '')
  echo "Invalid SHA-256: $sha256" >&2
  exit 1
  ;;
esac
[ "${#sha256}" -eq 64 ]

curl -fsSL --retry 5 --retry-delay 2 --retry-max-time 300 --retry-all-errors -o deu_latf.traineddata \
  "https://raw.githubusercontent.com/tesseract-ocr/tessdata_fast/${revision}/deu_latf.traineddata"
echo "${sha256}  deu_latf.traineddata" | sha256sum --strict -c -
chmod 0444 deu_latf.traineddata
touch -h -d @0 deu_latf.traineddata

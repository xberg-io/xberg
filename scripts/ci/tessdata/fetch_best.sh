#!/bin/sh
# Download the tessdata_best models of the best images into ./models and ./license, verified
# against the pinned SHA-256 manifests.
#
# Usage: fetch_best.sh <dir holding the revision and both manifests> [extra languages]
#
# The base set is tessdata_best.sha256. Extra languages (comma or space separated, the
# XBERG_TESSDATA_LANGS build argument) must be pinned in tessdata_best.all.sha256, which
# generate_best_manifest.py derives from pins.rs; an unpinned name fails the build.
set -eu

dir="$1"
extra="$(printf '%s' "${2:-}" | tr ',' ' ')"

revision="$(cat "$dir/tessdata_best.revision")"
case "$revision" in *[!0-9a-f]* | '')
  echo "Invalid tessdata_best revision: $revision" >&2
  exit 1
  ;;
esac
[ "${#revision}" -eq 40 ]

cp "$dir/tessdata_best.sha256" manifest.sha256
for lang in $extra; do
  case "$lang" in *[!a-z0-9_]* | '')
    echo "Invalid tessdata language: $lang" >&2
    exit 1
    ;;
  esac
  if grep -q "  ${lang}\.traineddata\$" manifest.sha256; then
    continue
  fi
  line="$(grep "  ${lang}\.traineddata\$" "$dir/tessdata_best.all.sha256" || true)"
  if [ -z "$line" ]; then
    echo "tessdata language '$lang' is not pinned in tessdata_best.all.sha256" >&2
    exit 1
  fi
  printf '%s\n' "$line" >>manifest.sha256
done

while read -r _ name; do
  # Upstream dropped frk from tessdata_best and ships the Fraktur model as deu_latf.
  source_name="$name"
  [ "$name" = "frk.traineddata" ] && source_name="deu_latf.traineddata"
  curl -fsSL --retry 5 --retry-delay 2 --retry-max-time 300 --retry-all-errors -o "$name" \
    "https://raw.githubusercontent.com/tesseract-ocr/tessdata_best/${revision}/${source_name}"
done <manifest.sha256
sha256sum --strict -c manifest.sha256

mkdir models license
mv ./*.traineddata models/
mv LICENSE license/
# xberg resolves frk to the deu_latf model but opens frk.traineddata by name, so a Fraktur pack
# also answers to frk without a second copy of the model.
if [ -e models/deu_latf.traineddata ] && [ ! -e models/frk.traineddata ]; then
  ln -s deu_latf.traineddata models/frk.traineddata
fi
chown -R root:root models license
chmod 0755 models license
chmod 0444 models/* license/LICENSE
find models license -exec touch -h -d @0 {} +

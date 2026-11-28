#!/usr/bin/env bash
# Download the pinned OmniDocBench annotations and original PDF pages, then verify them.
#
# Usage: download_omnidocbench.sh [--write-manifest | --verify-only] [TARGET_DIR]
#
# OmniDocBench.json comes from the pinned dataset revision; ori_pdfs/ from the pinned PDF revision
# (v1.5 removed ori_pdfs/ from the Hub). Both pins live in data/omnidocbench-upstream.json.
#
#   (no flag)         hf download (re-fetches any missing or locally changed file), then verify
#                     every file against data/omnidocbench-sha256.json.
#   --write-manifest  hf download, check every file against the pinned Hub tree, then (re)write
#                     data/omnidocbench-sha256.json.
#   --verify-only     no network: verify TARGET_DIR against data/omnidocbench-sha256.json, failing
#                     on any missing, extra or changed file.
# The bytes are reference-only (dataset card: research use, not commercial): keep TARGET_DIR out of git.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
UPSTREAM="${SCRIPT_DIR}/data/omnidocbench-upstream.json"
MANIFEST_TOOL="${SCRIPT_DIR}/omnidocbench_manifest.py"
HF_CLI="${HF_CLI:-hf}"

write_manifest=0
verify_only=0
target_dir=""
for arg in "$@"; do
  case "$arg" in
  --write-manifest) write_manifest=1 ;;
  --verify-only) verify_only=1 ;;
  -*)
    echo "unknown option: $arg" >&2
    exit 2
    ;;
  *)
    if [ -n "$target_dir" ]; then
      echo "only one TARGET_DIR may be given" >&2
      exit 2
    fi
    target_dir="$arg"
    ;;
  esac
done
target_dir="${target_dir:-${SCRIPT_DIR}/../datasets/omnidocbench}"

if [ "$write_manifest" -eq 1 ] && [ "$verify_only" -eq 1 ]; then
  echo "--write-manifest and --verify-only are mutually exclusive" >&2
  exit 2
fi

if [ "$verify_only" -eq 1 ]; then
  exec python3 "$MANIFEST_TOOL" verify "$target_dir"
fi

if ! command -v "$HF_CLI" >/dev/null 2>&1; then
  echo "ERROR: '$HF_CLI' not found; install huggingface_hub >= 1.0 (provides 'hf') or set HF_CLI." >&2
  exit 1
fi

pin() {
  python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["sources"]["omnidocbench-v1"][sys.argv[2]])' \
    "$UPSTREAM" "$1"
}
repo="$(pin dataset)"
dataset_revision="$(pin dataset_revision)"
pdf_revision="$(pin pdf_revision)"

mkdir -p "$target_dir"

echo "Downloading OmniDocBench.json at ${dataset_revision}..."
"$HF_CLI" download "$repo" OmniDocBench.json \
  --repo-type dataset --revision "$dataset_revision" --local-dir "$target_dir"

echo "Downloading ori_pdfs/ at ${pdf_revision}..."
"$HF_CLI" download "$repo" \
  --repo-type dataset --revision "$pdf_revision" --include "ori_pdfs/*" --local-dir "$target_dir"

if [ "$write_manifest" -eq 1 ]; then
  python3 "$MANIFEST_TOOL" write "$target_dir"
else
  python3 "$MANIFEST_TOOL" verify "$target_dir"
fi

echo "OmniDocBench downloaded and verified in: $target_dir"

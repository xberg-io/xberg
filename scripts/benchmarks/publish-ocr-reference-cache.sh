#!/usr/bin/env bash
# Publish the materialized OmniDocBench reference cache to the private benchmark bucket.
#
# The cache is gitignored: pages and ground truth stay in
# test_documents/.reference-ocr-cache/omnidocbench and are pinned by the committed lock at
# tools/benchmark-harness/scripts/data/omnidocbench-reference-lock.json. The object is
# content-addressed by that lock's digest, so materialize with
# tools/benchmark-harness/scripts/download_omnidocbench.sh + import_omnidocbench.py --select first.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
source "${REPO_ROOT}/scripts/lib/common.sh"
validate_repo_root "$REPO_ROOT" || exit 1

BUCKET="${GCP_BENCHMARK_BUCKET:-xberg-benchmark-corpus}"
TEST_DOCS="${REPO_ROOT}/test_documents"
OCR_CACHE="${TEST_DOCS}/.reference-ocr-cache"
OCR_LOCK="${REPO_ROOT}/tools/benchmark-harness/scripts/data/omnidocbench-reference-lock.json"
OCR_MANIFEST="${REPO_ROOT}/tools/benchmark-harness/scripts/reference_cache_manifest.py"
PREFIX="gs://${BUCKET}/reference-ocr-cache/omnidocbench/v1"
LOCK_DIR="${TEST_DOCS}/.reference-ocr-cache.lock"

WORK_DIR=""
LOCK_HELD=false

cleanup() {
  local exit_code=$?
  if [ -n "$WORK_DIR" ]; then
    rm -rf "$WORK_DIR"
  fi
  if [ "$LOCK_HELD" = true ]; then
    rmdir "$LOCK_DIR" 2>/dev/null || true
  fi
  return "$exit_code"
}
trap cleanup EXIT

if [ ! -d "${OCR_CACHE}/omnidocbench" ]; then
  echo "::error::${OCR_CACHE}/omnidocbench is absent; materialize it with download_omnidocbench.sh + import_omnidocbench.py --select." >&2
  exit 1
fi

if ! mkdir "$LOCK_DIR"; then
  echo "::error::The OmniDocBench reference cache is locked by another publish operation." >&2
  exit 1
fi
LOCK_HELD=true

WORK_DIR="$(mktemp -d -t omnidocbench-publish-XXXXXX)"
TARBALL="${WORK_DIR}/omnidocbench.tar.zst"
RAW_TAR="${WORK_DIR}/omnidocbench.tar"

KEY="$(python3 "$OCR_MANIFEST" digest --manifest "$OCR_LOCK")"
OBJECT="${PREFIX}/${KEY}.tar.zst"
MANIFEST_OBJECT="${PREFIX}/${KEY}.lock.json"

python3 "$OCR_MANIFEST" verify --manifest "$OCR_LOCK" --cache-root "$OCR_CACHE"
echo "Packaging OmniDocBench reference cache ${KEY:0:12}..."
COPYFILE_DISABLE=1 tar -C "$TEST_DOCS" -cf "$RAW_TAR" \
  --exclude='.reference-ocr-cache/omnidocbench/corpus.lock.fragment.json' \
  .reference-ocr-cache/omnidocbench
python3 "$OCR_MANIFEST" verify-archive --manifest "$OCR_LOCK" --archive "$RAW_TAR"
zstd -19 -T0 -f "$RAW_TAR" -o "$TARBALL"

echo "Uploading $(du -h "$TARBALL" | cut -f1) → ${OBJECT}"
gcloud storage cp "$TARBALL" "$OBJECT" --if-generation-match=0
gcloud storage cp "$OCR_LOCK" "$MANIFEST_OBJECT" --if-generation-match=0
echo "✓ Published OmniDocBench reference cache ${KEY:0:12} (manifest: ${MANIFEST_OBJECT})."

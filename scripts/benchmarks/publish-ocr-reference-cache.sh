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

# MD5 of a local path or a gs:// object, hex, or empty with a nonzero status when unreadable.
# `--skip-crc32c` keeps this working where google-crc32c is not installed.
object_md5() {
  gcloud storage hash "$1" --skip-crc32c --hex 2>/dev/null | sed -n 's/^md5_hash: //p'
}

# Publish one content-addressed object. A retry after a partial upload (the archive landed, the
# lock did not) must resume instead of wedging at `--if-generation-match=0`, so an existing object
# whose digest matches the source counts as published while one that differs is a conflict and is
# never overwritten.
publish_immutable() {
  local source="$1" destination="$2" existing expected error_output
  if error_output="$(gcloud storage cp "$source" "$destination" --if-generation-match=0 2>&1)"; then
    return 0
  fi
  existing="$(object_md5 "$destination")" || existing=""
  if [ -z "$existing" ]; then
    echo "::error::Failed to publish ${destination}." >&2
    echo "$error_output" >&2
    return 1
  fi
  expected="$(object_md5 "$source")"
  if [ "$existing" != "$expected" ]; then
    echo "::error::${destination} already exists with different content; refusing to overwrite an immutable object." >&2
    return 1
  fi
  echo "${destination} already holds the expected content; continuing."
}

python3 "$OCR_MANIFEST" verify --manifest "$OCR_LOCK" --cache-root "$OCR_CACHE"
echo "Packaging OmniDocBench reference cache ${KEY:0:12}..."
# Byte-reproducible: fixed member order, ownership and mtime, so a re-materialized cache with the
# same content rebuilds the same object and a publication retry can verify the existing upload.
python3 "$OCR_MANIFEST" create-archive --manifest "$OCR_LOCK" --cache-root "$OCR_CACHE" --archive "$RAW_TAR"
python3 "$OCR_MANIFEST" verify-archive --manifest "$OCR_LOCK" --archive "$RAW_TAR"
zstd -19 -T0 -f "$RAW_TAR" -o "$TARBALL"

echo "Uploading $(du -h "$TARBALL" | cut -f1) → ${OBJECT}"
publish_immutable "$TARBALL" "$OBJECT"
publish_immutable "$OCR_LOCK" "$MANIFEST_OBJECT"
echo "✓ Published OmniDocBench reference cache ${KEY:0:12} (manifest: ${MANIFEST_OBJECT})."

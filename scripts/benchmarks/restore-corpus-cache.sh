#!/usr/bin/env bash
# Restore the license-restricted reference benchmark corpus slice.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
source "${REPO_ROOT}/scripts/lib/common.sh"
validate_repo_root "$REPO_ROOT" || exit 1

BUCKET="${GCP_BENCHMARK_BUCKET:-xberg-benchmark-corpus}"
TEST_DOCS="${REPO_ROOT}/test_documents"
CACHE="${TEST_DOCS}/.corpus-cache"
MANIFEST="${TEST_DOCS}/ground_truth/corpus_manifest.json"
CACHE_MANIFEST="${REPO_ROOT}/tools/benchmark-harness/scripts/corpus_cache_manifest.py"
OCR_CACHE="${TEST_DOCS}/.reference-ocr-cache"
OCR_LOCK="${REPO_ROOT}/tools/benchmark-harness/scripts/data/omnidocbench-reference-lock.json"
OCR_MANIFEST="${REPO_ROOT}/tools/benchmark-harness/scripts/reference_cache_manifest.py"
OCR_PREFIX="gs://${BUCKET}/reference-ocr-cache/omnidocbench/v1"
LEGACY_HISTORY_DEPTH=50
LOCK_DIR="${TEST_DOCS}/.corpus-cache.lock"

WORK_DIR=""
NEW_CACHE=""
OCR_WORK=""
OCR_STAGING=""
LOCK_HELD=false

cleanup() {
  local exit_code=$?
  if [ -n "$WORK_DIR" ]; then
    rm -rf "$WORK_DIR"
  fi
  if [ -n "$NEW_CACHE" ]; then
    rm -rf "$NEW_CACHE"
  fi
  if [ -n "$OCR_WORK" ]; then
    rm -rf "$OCR_WORK"
  fi
  if [ -n "$OCR_STAGING" ]; then
    rm -rf "$OCR_STAGING"
  fi
  if [ "$LOCK_HELD" = true ]; then
    rmdir "$LOCK_DIR" 2>/dev/null || true
  fi
  return "$exit_code"
}
trap cleanup EXIT

WORK_DIR="$(mktemp -d "${TEST_DOCS}/.corpus-cache-restore-XXXXXX")"
NEW_CACHE="$(mktemp -d "${TEST_DOCS}/.corpus-cache-new-XXXXXX")"
TARBALL="${WORK_DIR}/corpus-cache.tar.zst"
RAW_TAR="${WORK_DIR}/corpus-cache.tar"
SNAPSHOT_MANIFEST="${WORK_DIR}/corpus_manifest.json"

if ! mkdir "$LOCK_DIR"; then
  echo "::error::Corpus cache is locked by another publish or restore operation." >&2
  exit 1
fi
LOCK_HELD=true

cp "$MANIFEST" "$SNAPSHOT_MANIFEST"
CACHE_KEY="$(python3 "$CACHE_MANIFEST" digest --manifest "$SNAPSHOT_MANIFEST")"
CONTENT_OBJECT="gs://${BUCKET}/corpus-cache/v2/${CACHE_KEY}.tar.zst"

object_exists() {
  local object="$1"
  local error_output
  if error_output="$(gcloud storage objects describe "$object" 2>&1)"; then
    return 0
  fi
  case "$error_output" in
  *404* | *"No URLs matched"*) return 1 ;;
  *)
    echo "::error::Failed to inspect corpus cache object ${object}." >&2
    echo "$error_output" >&2
    return 2
    ;;
  esac
}

legacy_object() {
  local revision revision_manifest revision_key object object_status
  revision_manifest="${WORK_DIR}/legacy-manifest.json"

  if [ "$(git -C "$TEST_DOCS" rev-parse --is-shallow-repository)" = true ]; then
    if ! git -C "$TEST_DOCS" fetch --quiet --no-tags --deepen="$LEGACY_HISTORY_DEPTH" origin main; then
      echo "::error::Failed to deepen test_documents history for legacy corpus cache lookup." >&2
      return 2
    fi
  fi

  while read -r revision; do
    if ! git -C "$TEST_DOCS" show "${revision}:ground_truth/corpus_manifest.json" >"$revision_manifest" 2>/dev/null; then
      continue
    fi
    if ! revision_key="$(python3 "$CACHE_MANIFEST" digest --manifest "$revision_manifest" 2>/dev/null)"; then
      continue
    fi
    if [ "$revision_key" != "$CACHE_KEY" ]; then
      continue
    fi
    object="gs://${BUCKET}/corpus-cache/${revision}.tar.zst"
    if object_exists "$object"; then
      echo "$object"
      return 0
    else
      object_status=$?
      if [ "$object_status" -eq 2 ]; then
        return 2
      fi
    fi
  done < <(git -C "$TEST_DOCS" rev-list --first-parent --max-count="$LEGACY_HISTORY_DEPTH" HEAD)
  return 1
}

if object_exists "$CONTENT_OBJECT"; then
  OBJECT="$CONTENT_OBJECT"
  LEGACY_OBJECT=false
else
  object_status=$?
  if [ "$object_status" -eq 2 ]; then
    exit 1
  fi
  if OBJECT="$(legacy_object)"; then
    LEGACY_OBJECT=true
    echo "Using verified-compatible legacy corpus object ${OBJECT}."
  else
    object_status=$?
    if [ "$object_status" -eq 2 ]; then
      exit 1
    fi
    echo "::error::No reference corpus cache found for content digest ${CACHE_KEY}." >&2
    echo "::error::A maintainer must run 'scripts/benchmarks/publish-corpus-cache.sh' after materializing the reference corpus." >&2
    exit 1
  fi
fi

echo "Restoring reference corpus ${CACHE_KEY:0:12} from ${OBJECT}..."
gcloud storage cp "$OBJECT" "$TARBALL"
mkdir -p "${WORK_DIR}/extract"
zstd -dc "$TARBALL" >"$RAW_TAR"
# ~keep Bash 3.2 rejects empty-array expansion under nounset; keep the command vector nonempty.
EXTRACTION_ARGS=(extract-archive
  --manifest "$SNAPSHOT_MANIFEST"
  --archive "$RAW_TAR"
  --destination "${WORK_DIR}/extract")
if [ "$LEGACY_OBJECT" = true ]; then
  EXTRACTION_ARGS+=(--allow-legacy-appledouble)
fi
python3 "$CACHE_MANIFEST" "${EXTRACTION_ARGS[@]}"
RESTORED_CACHE="${WORK_DIR}/extract/.corpus-cache"
python3 "$CACHE_MANIFEST" verify --manifest "$SNAPSHOT_MANIFEST" --cache-root "$RESTORED_CACHE"

if [ -d "$CACHE" ]; then
  cp -a "${CACHE}/." "$NEW_CACHE/"
  rm -rf "${NEW_CACHE}/pdf" "${NEW_CACHE}/ground_truth"
fi
mv "${RESTORED_CACHE}/pdf" "${NEW_CACHE}/pdf"
mv "${RESTORED_CACHE}/ground_truth" "${NEW_CACHE}/ground_truth"

if [ "$(python3 "$CACHE_MANIFEST" digest --manifest "$MANIFEST")" != "$CACHE_KEY" ]; then
  echo "::error::Corpus manifest changed during restore; retry with a stable checkout." >&2
  exit 1
fi
python3 "$CACHE_MANIFEST" atomic-swap --current "$CACHE" --replacement "$NEW_CACHE"

# The OmniDocBench cohorts pin their own content-addressed object: 150 pages and their ground
# truth, keyed by the committed reference lock rather than the corpus manifest, so the existing
# corpus key is untouched. Missing objects fail closed, exactly like the corpus cache. ~keep
if [ ! -f "$OCR_LOCK" ]; then
  echo "No OmniDocBench reference lock in this checkout; skipping its reference cache."
else
  OCR_KEY="$(python3 "$OCR_MANIFEST" digest --manifest "$OCR_LOCK")"
  OCR_OBJECT="${OCR_PREFIX}/${OCR_KEY}.tar.zst"
  if object_exists "$OCR_OBJECT"; then
    :
  else
    object_status=$?
    if [ "$object_status" -eq 1 ]; then
      echo "::error::No OmniDocBench reference cache found for lock digest ${OCR_KEY}." >&2
      echo "::error::A maintainer must run 'scripts/benchmarks/publish-ocr-reference-cache.sh' after materializing the corpus." >&2
    fi
    exit 1
  fi

  echo "Restoring OmniDocBench reference cache ${OCR_KEY:0:12} from ${OCR_OBJECT}..."
  mkdir -p "$OCR_CACHE"
  OCR_WORK="$(mktemp -d "${OCR_CACHE}/.omnidocbench-restore-XXXXXX")"
  gcloud storage cp "$OCR_OBJECT" "${OCR_WORK}/omnidocbench.tar.zst"
  zstd -dc "${OCR_WORK}/omnidocbench.tar.zst" >"${OCR_WORK}/omnidocbench.tar"
  python3 "$OCR_MANIFEST" extract-archive \
    --manifest "$OCR_LOCK" \
    --archive "${OCR_WORK}/omnidocbench.tar" \
    --destination "${OCR_WORK}/extract"
  python3 "$OCR_MANIFEST" verify \
    --manifest "$OCR_LOCK" \
    --cache-root "${OCR_WORK}/extract/.reference-ocr-cache"
  OCR_STAGING="$(mktemp -d "${OCR_CACHE}/.omnidocbench-new-XXXXXX")"
  rmdir "$OCR_STAGING"
  mv "${OCR_WORK}/extract/.reference-ocr-cache/omnidocbench" "$OCR_STAGING"
  python3 "$OCR_MANIFEST" atomic-swap --current "${OCR_CACHE}/omnidocbench" --replacement "$OCR_STAGING"
  rm -rf "$OCR_STAGING"
  OCR_STAGING=""
  python3 "$OCR_MANIFEST" verify --manifest "$OCR_LOCK" --cache-root "$OCR_CACHE"
  ocr_page_count="$(find "${OCR_CACHE}/omnidocbench/pdf" -type f 2>/dev/null | wc -l | tr -d ' ')"
  echo "✓ Restored ${ocr_page_count} OmniDocBench pages + their ground truth."
fi

pdf_count="$(find "${CACHE}/pdf" -type f 2>/dev/null | wc -l | tr -d ' ')"
gt_count="$(find "${CACHE}/ground_truth/pdf" -type f 2>/dev/null | wc -l | tr -d ' ')"
echo "✓ Restored ${pdf_count} reference PDFs + ${gt_count} ground-truth files."

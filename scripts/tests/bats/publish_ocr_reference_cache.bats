#!/usr/bin/env bats

# Contracts for publish-ocr-reference-cache.sh's content-addressed uploads.
#
# The script publishes two immutable objects (the archive and its lock). A retry after a run that
# uploaded the archive but not the lock must resume, it must never overwrite an object that already
# holds different bytes, and the archive itself must rebuild byte-identically from the same cache
# content -- otherwise a re-materialized cache changes the object's MD5 and wedges the retry.
# Both behaviours live behind `publish_immutable` and `create-archive`, so the whole script is
# exercised against a stubbed gcloud rather than reimplementing its upload logic here.

setup_file() {
	bats_load_library xberg-bats
	# The rebuild check runs the real archive writer and the real compressor; only the transfer
	# and the digest probe are stubbed.
	xberg_capture_real python3 zstd
}

setup() {
	bats_load_library xberg-bats
	xberg_setup
	REPOSITORY_ROOT="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd -P)"
	FAKE_ROOT="$XBERG_WORK/repo"
	DIGEST=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
	PREFIX="gs://xberg-benchmark-corpus/reference-ocr-cache/omnidocbench/v1"
	ARCHIVE_OBJECT="$PREFIX/$DIGEST.tar.zst"
	LOCK_OBJECT="$PREFIX/$DIGEST.lock.json"

	mkdir -p "$FAKE_ROOT/scripts/benchmarks" "$FAKE_ROOT/scripts/lib"
	mkdir -p "$FAKE_ROOT/test_documents/.reference-ocr-cache/omnidocbench"
	mkdir -p "$FAKE_ROOT/tools/benchmark-harness/scripts/data"
	cp "$REPOSITORY_ROOT/scripts/lib/common.sh" "$FAKE_ROOT/scripts/lib/common.sh"
	cp "$REPOSITORY_ROOT/scripts/benchmarks/publish-ocr-reference-cache.sh" \
		"$FAKE_ROOT/scripts/benchmarks/publish-ocr-reference-cache.sh"
	: >"$FAKE_ROOT/Cargo.toml"
	: >"$FAKE_ROOT/tools/benchmark-harness/scripts/data/omnidocbench-reference-lock.json"
	: >"$FAKE_ROOT/tools/benchmark-harness/scripts/reference_cache_manifest.py"

	# Packaging and hashing are not what these tests are about: the script only needs a digest and
	# a successful verification before it reaches the uploads.
	xberg_stub zstd 'for last; do :; done; : >"$last"'
	xberg_stub du 'printf "1.0M\t%s\n" "$2"'
	xberg_stub python3 "case \"\${2:-}\" in" "digest) printf '%s\n' '$DIGEST' ;;" "esac" 'exit 0'
	xberg_stub gcloud \
		'case "$2" in' \
		'cp)' \
		'  printf "%s\n" "$*" >>"$XBERG_TRACE"' \
		'  if [ -n "${XBERG_CAPTURE:-}" ]; then' \
		'    mkdir -p "$XBERG_CAPTURE"' \
		'    case "$4" in *.tar.zst) cp "$3" "$XBERG_CAPTURE/$(basename "$4")" ;; esac' \
		'  fi' \
		'  case " ${XBERG_EXISTING_OBJECTS:-} " in' \
		'  *" $4 "*) printf "ERROR: HTTPError 412: condition not met\n" >&2; exit 1 ;;' \
		'  esac' \
		'  exit 0 ;;' \
		'hash)' \
		'  case "$3" in' \
		'  gs://*) printf "digest_format: hex\nmd5_hash: %s\nurl: %s\n" "${XBERG_REMOTE_MD5:-}" "$3" ;;' \
		'  *) printf "digest_format: hex\nmd5_hash: %s\nurl: %s\n" "${XBERG_LOCAL_MD5:-}" "$3" ;;' \
		'  esac' \
		'  exit 0 ;;' \
		'esac' \
		'exit 0'
}

publish() {
	export XBERG_LOCAL_MD5="$1" XBERG_REMOTE_MD5="$2" XBERG_EXISTING_OBJECTS="$3"
	run bash "$FAKE_ROOT/scripts/benchmarks/publish-ocr-reference-cache.sh"
}

# Give the fake root a real cache, a real lock over it and the real manifest module, so the
# archive-building path runs unmodified.
materialize_cache() {
	mkdir -p "$FAKE_ROOT/test_documents/.reference-ocr-cache/omnidocbench/pdf"
	mkdir -p "$FAKE_ROOT/test_documents/.reference-ocr-cache/omnidocbench/ground_truth"
	printf 'page one\n' >"$FAKE_ROOT/test_documents/.reference-ocr-cache/omnidocbench/pdf/a.pdf"
	printf 'page two\n' >"$FAKE_ROOT/test_documents/.reference-ocr-cache/omnidocbench/pdf/b.pdf"
	printf 'ground truth\n' >"$FAKE_ROOT/test_documents/.reference-ocr-cache/omnidocbench/ground_truth/a.txt"
	cp "$REPOSITORY_ROOT/tools/benchmark-harness/scripts/reference_cache_manifest.py" \
		"$FAKE_ROOT/tools/benchmark-harness/scripts/reference_cache_manifest.py"
	cp "$REPOSITORY_ROOT/tools/benchmark-harness/scripts/corpus_cache_manifest.py" \
		"$FAKE_ROOT/tools/benchmark-harness/scripts/corpus_cache_manifest.py"
	"$XBERG_REAL_PYTHON3" - "$FAKE_ROOT" <<'PY'
import hashlib
import json
import sys
from pathlib import Path

root = Path(sys.argv[1])
cache = root / "test_documents/.reference-ocr-cache"
objects = {}
for path in sorted(cache.rglob("*")):
    if path.is_file():
        objects[path.relative_to(cache).as_posix()] = {
            "size": path.stat().st_size,
            "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
        }
lock = root / "tools/benchmark-harness/scripts/data/omnidocbench-reference-lock.json"
lock.write_text(json.dumps({"schema": 1, "objects": objects}, indent=2), encoding="utf-8")
PY
	# Only the digest probe stays stubbed: verification and archiving use the real module.
	xberg_stub python3 "if [ \"\${2:-}\" = digest ]; then printf '%s\n' '$DIGEST'; exit 0; fi" \
		'exec "$XBERG_REAL_PYTHON3" "$@"'
	xberg_stub zstd 'exec "$XBERG_REAL_ZSTD" "$@"'
}

@test "publish should upload both immutable objects on a fresh run" {
	publish aaaa aaaa ""

	xberg_assert_status 0
	xberg_assert_output_contains 'Published OmniDocBench reference cache'
	[ "$(wc -l <"$XBERG_TRACE" | tr -d '[:space:]')" = 2 ]
	[ "$(grep -c -- '--if-generation-match=0' "$XBERG_TRACE")" = 2 ]
}

@test "publish should resume when the archive matches and only the lock is missing" {
	publish aaaa aaaa "$ARCHIVE_OBJECT"

	xberg_assert_status 0
	xberg_assert_output_contains 'already holds the expected content; continuing.'
	[ "$(wc -l <"$XBERG_TRACE" | tr -d '[:space:]')" = 2 ]
	# The second upload is the lock: the archive's upload was the one that hit the precondition.
	[[ "$(sed -n '2p' "$XBERG_TRACE")" == *"$LOCK_OBJECT"* ]]
}

@test "publish should refuse to overwrite an object whose content differs" {
	publish aaaa bbbb "$ARCHIVE_OBJECT"

	xberg_assert_status 1
	xberg_assert_output_contains 'already exists with different content'
	[ "$(wc -l <"$XBERG_TRACE" | tr -d '[:space:]')" = 1 ]
	[[ "$(sed -n '1p' "$XBERG_TRACE")" == *"$ARCHIVE_OBJECT"* ]]
}

@test "publish should fail when the upload failed and no existing object can be read" {
	publish aaaa "" "$ARCHIVE_OBJECT"

	xberg_assert_status 1
	xberg_assert_output_contains 'Failed to publish'
	[ "$(wc -l <"$XBERG_TRACE" | tr -d '[:space:]')" = 1 ]
}

@test "publish should rebuild a byte-identical archive after re-materialization" {
	materialize_cache
	cache="$FAKE_ROOT/test_documents/.reference-ocr-cache/omnidocbench"
	first="$BATS_TEST_TMPDIR/first"
	second="$BATS_TEST_TMPDIR/second"

	XBERG_CAPTURE="$first" publish aaaa aaaa ""
	xberg_assert_status 0

	# Re-materialize: same bytes, new mtimes, files re-created in a different order. The object
	# name is pinned by the lock, so only the archive bytes can drift -- exactly the retry case.
	touch -t 202401020304 "$cache/pdf/a.pdf" "$cache/pdf/b.pdf" "$cache/ground_truth/a.txt"
	rm "$cache/ground_truth/a.txt" "$cache/pdf/b.pdf"
	printf 'ground truth\n' >"$cache/ground_truth/a.txt"
	printf 'page two\n' >"$cache/pdf/b.pdf"
	touch -t 202506070809 "$cache/ground_truth/a.txt"
	touch -t 202506070809 "$cache/pdf/b.pdf"

	XBERG_CAPTURE="$second" publish aaaa aaaa ""
	xberg_assert_status 0

	# A green here must mean real archives were compared, not two empty stubs.
	first_archive="$first/$DIGEST.tar.zst"
	second_archive="$second/$DIGEST.tar.zst"
	[ -s "$first_archive" ]
	[ -s "$second_archive" ]
	cmp "$first_archive" "$second_archive"
	"$XBERG_REAL_ZSTD" -dc "$second_archive" >"$BATS_TEST_TMPDIR/rebuilt.tar"
	tar -tf "$BATS_TEST_TMPDIR/rebuilt.tar" | sort >"$BATS_TEST_TMPDIR/members"
	xberg_assert_file "$BATS_TEST_TMPDIR/members" "\
.reference-ocr-cache/
.reference-ocr-cache/omnidocbench/
.reference-ocr-cache/omnidocbench/ground_truth/
.reference-ocr-cache/omnidocbench/ground_truth/a.txt
.reference-ocr-cache/omnidocbench/pdf/
.reference-ocr-cache/omnidocbench/pdf/a.pdf
.reference-ocr-cache/omnidocbench/pdf/b.pdf"
	[ "$(tar -xOf "$BATS_TEST_TMPDIR/rebuilt.tar" .reference-ocr-cache/omnidocbench/pdf/b.pdf)" = "page two" ]
}

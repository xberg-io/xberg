#!/usr/bin/env bats

# Contracts for publish-ocr-reference-cache.sh's content-addressed uploads.
#
# The script publishes two immutable objects (the archive and its lock). A retry after a run that
# uploaded the archive but not the lock must resume, and it must never overwrite an object that
# already holds different bytes. Both behaviours live in `publish_immutable`, so the whole script
# is exercised against a stubbed gcloud rather than reimplementing its upload logic here.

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

	# The packaging tools are not what this suite tests: the script only needs them to produce and
	# size a tarball before it reaches the uploads.
	xberg_stub tar 'exit 0'
	xberg_stub zstd 'for last; do :; done; : >"$last"'
	xberg_stub du 'printf "1.0M\t%s\n" "$2"'
	xberg_stub python3 "case \"\${2:-}\" in" "digest) printf '%s\n' '$DIGEST' ;;" "esac" 'exit 0'
	xberg_stub gcloud \
		'case "$2" in' \
		'cp)' \
		'  printf "%s\n" "$*" >>"$XBERG_TRACE"' \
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

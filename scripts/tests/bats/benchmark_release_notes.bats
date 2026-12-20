#!/usr/bin/env bats

setup() {
	bats_load_library xberg-bats
	xberg_setup
	REPOSITORY_ROOT="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd -P)"
	export RUN_ID=1 RUN_URL=https://example.invalid/run/1 SOURCE_SHA=abc123
	export AGGREGATES_DIR="$BATS_TEST_TMPDIR/aggregates"
	mkdir -p "$AGGREGATES_DIR/cohort"
}

write_frameworks() {
	printf '{"run_provenance":[{"provenance":{"frameworks":%s}}]}\n' "$1" >"$AGGREGATES_DIR/cohort/aggregated.json"
}

@test "release notes should reject the unknown version sentinel" {
	write_frameworks '[{"name":"xberg-rust","version":"1.0.0"},{"name":"markitdown","version":"unknown"}]'
	run bash "$REPOSITORY_ROOT/scripts/benchmarks/release-notes.sh"
	xberg_assert_status 1
	xberg_assert_output_contains 'empty or unknown version for: markitdown'
}

@test "release notes should reject an empty or missing version" {
	write_frameworks '[{"name":"unstructured","version":"  "},{"name":"pymupdf4llm"}]'
	run bash "$REPOSITORY_ROOT/scripts/benchmarks/release-notes.sh"
	xberg_assert_status 1
	xberg_assert_output_contains 'empty or unknown version for: pymupdf4llm, unstructured'
}

@test "release notes should list real framework versions" {
	[ "$(uname -s)" = Linux ] || skip "release-notes.sh samples Linux hardware"
	write_frameworks '[{"name":"markitdown","version":"0.1.5"}]'
	run bash "$REPOSITORY_ROOT/scripts/benchmarks/release-notes.sh"
	xberg_assert_status 0
	xberg_assert_output_contains '- markitdown 0.1.5'
}

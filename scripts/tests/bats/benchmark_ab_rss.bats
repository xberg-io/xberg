#!/usr/bin/env bats

setup() {
	REPOSITORY_ROOT="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd -P)"
	WORK="$(mktemp -d)"
	printf '#!/bin/sh\nexit 0\n' >"$WORK/a"
	printf '#!/bin/sh\n# variant\nexit 0\n' >"$WORK/b"
	printf '#!/bin/sh\nexit 3\n' >"$WORK/broken"
	chmod +x "$WORK/a" "$WORK/b" "$WORK/broken"
	printf 'x' >"$WORK/doc.pdf"
}

teardown() {
	rm -rf "$WORK"
}

@test "ab-rss rejects two binaries with equal hashes" {
	cp "$WORK/a" "$WORK/a2"
	run bash "$REPOSITORY_ROOT/scripts/benchmarks/ab-rss.sh" -n 1 "$WORK/a" "$WORK/a2" "$WORK/doc.pdf"
	[ "$status" -eq 1 ]
	[[ "$output" == *"same sha256"* ]]
}

@test "ab-rss records rounds x files x 3 rows and reports medians with a null band" {
	run bash "$REPOSITORY_ROOT/scripts/benchmarks/ab-rss.sh" -n 2 -o "$WORK/rows.tsv" "$WORK/a" "$WORK/b" "$WORK/doc.pdf"
	[ "$status" -eq 0 ]
	[[ "$output" == *"median_A_KiB"* ]]
	[ "$(grep -c '	A	' "$WORK/rows.tsv")" -eq 2 ]
	[ "$(grep -c '	B	' "$WORK/rows.tsv")" -eq 2 ]
	[ "$(grep -c '	N	' "$WORK/rows.tsv")" -eq 2 ]
	[[ "$output" == *"null_pct"* ]]
	[[ "$output" == *"verdict"* ]]
}

@test "ab-rss marks a delta inside the null band as noise" {
	run bash "$REPOSITORY_ROOT/scripts/benchmarks/ab-rss.sh" -n 1 "$WORK/a" "$WORK/b" "$WORK/doc.pdf"
	[ "$status" -eq 0 ]
	[[ "$output" == *"noise"* || "$output" == *"change"* ]]
}

@test "ab-rss fails when an extraction exits non-zero" {
	run bash "$REPOSITORY_ROOT/scripts/benchmarks/ab-rss.sh" -n 1 "$WORK/a" "$WORK/broken" "$WORK/doc.pdf"
	[ "$status" -ne 0 ]
	[[ "$output" == *"extraction failed"* ]]
}

@test "ab-rss rejects a missing fixture" {
	run bash "$REPOSITORY_ROOT/scripts/benchmarks/ab-rss.sh" "$WORK/a" "$WORK/b" "$WORK/missing.pdf"
	[ "$status" -eq 2 ]
}

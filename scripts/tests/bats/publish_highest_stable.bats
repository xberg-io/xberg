#!/usr/bin/env bats

setup() {
	bats_load_library xberg-bats
	xberg_setup
	REPOSITORY_ROOT="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd -P)"
	cd "$XBERG_WORK"
	export GITHUB_OUTPUT="$BATS_TEST_TMPDIR/output" GITHUB_REPOSITORY=owner/repo
	export TAGS_FILE="$BATS_TEST_TMPDIR/tags"
	printf 'v1.5.5\nv2.0.0\nv1.10.0\npackages/go/v9.9.9\n' >"$TAGS_FILE"
	unset GH_FAILURE
	xberg_stub gh 'cat "$TAGS_FILE"' 'exit "${GH_FAILURE:-0}"'
}

check() {
	: >"$GITHUB_OUTPUT"
	VERSION="$1" run bash "$REPOSITORY_ROOT/scripts/publish/check-highest-stable.sh"
}

@test "highest stable check should accept the newest release and a newer one not yet public" {
	for version in 2.0.0 v2.0.1 2.10.0 2.0.0-dryrun-abc1234; do
		check "$version"
		xberg_assert_status 0
		[ "$(cat "$GITHUB_OUTPUT")" = 'highest=true' ]
	done
}

@test "highest stable check should refuse maintenance releases and prereleases" {
	for version in 1.5.6 1.99.0 2.1.0-rc.1; do
		check "$version"
		xberg_assert_status 0
		[ "$(cat "$GITHUB_OUTPUT")" = 'highest=false' ]
	done
}

@test "highest stable check should accept the first stable release" {
	: >"$TAGS_FILE"
	check 2.0.0
	xberg_assert_status 0
	[ "$(cat "$GITHUB_OUTPUT")" = 'highest=true' ]
}

@test "highest stable check should fail when the releases cannot be listed" {
	export GH_FAILURE=1
	check 2.0.0
	[ "$status" -ne 0 ]
	[ ! -s "$GITHUB_OUTPUT" ]
}

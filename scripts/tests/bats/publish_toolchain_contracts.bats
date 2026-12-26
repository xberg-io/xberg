#!/usr/bin/env bats

setup() {
	bats_load_library xberg-bats
	xberg_setup
	REPOSITORY_ROOT="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd -P)"
	cd "$XBERG_WORK"
}

@test "Ruby Bundler setup should request the pinned version without fallback on success" {
	xberg_stub_trace gem
	xberg_stub_trace bundler
	run bash "$REPOSITORY_ROOT/scripts/ci/ruby/install-bundler.sh"
	xberg_assert_status 0
	xberg_assert_trace 'gem install bundler -v 4.0.3 --no-document
bundler --version'
}

@test "Ruby Bundler setup should fall back only after the pinned install fails" {
	xberg_stub gem \
		'printf "gem %s\n" "$*" >>"$XBERG_TRACE"' \
		'case "$*" in *"-v 4.0.3"*) exit 7 ;; esac'
	xberg_stub_trace bundler
	run bash "$REPOSITORY_ROOT/scripts/ci/ruby/install-bundler.sh"
	xberg_assert_status 0
	xberg_assert_trace 'gem install bundler -v 4.0.3 --no-document
gem install bundler --no-document
bundler --version'
}

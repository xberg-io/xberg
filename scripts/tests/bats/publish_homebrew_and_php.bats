#!/usr/bin/env bats

setup() {
	bats_load_library xberg-bats
	xberg_setup
	REPOSITORY_ROOT="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd -P)"
	cd "$XBERG_WORK" || return
	export TAP_DIR="$XBERG_WORK/tap" TAG=v1.4.0 VERSION=1.4.0
	export CHECKOUT_SHA=1111111111111111111111111111111111111111
	unset DRY_RUN MOVED_TAG CORRUPT_ASSET UPLOAD_STATUS EXISTING_ASSET
	mkdir -p tap/Formula source
	printf 'source bytes\n' >source/README
	tar -czf source.tar.gz -C source README
	printf 'class Xberg < Formula\n  url "old-url"\n  sha256 "old-sha"\n  depends_on "rust" => :build\n  depends_on "libheif"\n  bottle do\n    root_url "old-bottle"\n  end\nend\n' >tap/Formula/xberg.rb
	cp tap/Formula/xberg.rb original.rb
	TEMPLATE="$REPOSITORY_ROOT/scripts/publish/xberg.rb.tmpl"
	xberg_stub git 'printf "git %s\n" "$*" >>"$XBERG_TRACE"; printf "%s\n" "$CHECKOUT_SHA"'
	xberg_stub curl 'printf "curl %s\n" "$*" >>"$XBERG_TRACE"' 'while [ "$1" != -o ]; do shift; done; cp "$XBERG_WORK/source.tar.gz" "$2"'
	xberg_stub gh \
		'printf "gh %s\n" "$*" >>"$XBERG_TRACE"' \
		'case "$1 $2" in' \
		'api*) if [ -f "$XBERG_WORK/api-seen" ] && [ "${MOVED_TAG:-false}" = true ]; then printf "2222222222222222222222222222222222222222\n"; else printf "1111111111111111111111111111111111111111\n"; fi; touch "$XBERG_WORK/api-seen" ;;' \
		'"release view") if [ "${EXISTING_ASSET:-false}" = true ]; then printf "xberg-%s.tar.gz\n" "$VERSION"; fi ;;' \
		'"release upload") [ "${UPLOAD_STATUS:-0}" = 0 ] || exit "$UPLOAD_STATUS"; cp "$4" "$XBERG_WORK/published.tar.gz" ;;' \
		'"release download") while [ "$1" != --dir ]; do shift; done; cp "$XBERG_WORK/published.tar.gz" "$2/xberg-$VERSION.tar.gz"; if [ "${CORRUPT_ASSET:-false}" = true ]; then printf corrupt >"$2/xberg-$VERSION.tar.gz"; fi ;;' \
		'*) exit 97 ;; esac'
}

@test "Homebrew update should render the repository template with the url and published sha256" {
	run "$BASH" "$REPOSITORY_ROOT/scripts/publish/update-homebrew-formula.sh"
	xberg_assert_status 0
	TEMPLATE="$TEMPLATE" python3 - <<'PY'
from pathlib import Path
import hashlib,os
template=Path(os.environ['TEMPLATE']).read_text()
assert template.count('${url}')==1 and template.count('${sha256}')==1
url='https://github.com/xberg-io/xberg/releases/download/v1.4.0/xberg-1.4.0.tar.gz'
digest=hashlib.sha256(Path('source.tar.gz').read_bytes()).hexdigest()
assert Path('tap/Formula/xberg.rb').read_text()==template.replace('${url}',url).replace('${sha256}',digest)
PY
	[ "$(grep -c '^gh api ' "$XBERG_TRACE")" -eq 2 ]
	[ "$(grep -c '^gh release upload ' "$XBERG_TRACE")" -eq 1 ]
	[ "$(grep -c '^gh release download ' "$XBERG_TRACE")" -eq 1 ]
}

@test "Homebrew formula should keep a user-set ONNX Runtime path and default to the formula library" {
	run "$BASH" "$REPOSITORY_ROOT/scripts/publish/update-homebrew-formula.sh"
	xberg_assert_status 0
	grep -qxF '      ORT_DYLIB_PATH: "${ORT_DYLIB_PATH:-#{Formula["onnxruntime"].opt_lib}/#{shared_library("libonnxruntime")}}"' \
		tap/Formula/xberg.rb
}

@test "Homebrew update should reuse an existing source asset instead of replacing its bytes" {
	export EXISTING_ASSET=true
	printf 'previously published bytes\n' >published.tar.gz
	run "$BASH" "$REPOSITORY_ROOT/scripts/publish/update-homebrew-formula.sh"
	xberg_assert_status 0
	[ "$(grep -c '^gh release upload ' "$XBERG_TRACE")" -eq 0 ]
	[ "$(grep -c '^curl ' "$XBERG_TRACE")" -eq 0 ]
	grep -qF "sha256 \"$(shasum -a 256 published.tar.gz | awk '{print $1}')\"" tap/Formula/xberg.rb
}

@test "Homebrew dry run should leave formula bytes unchanged without external commands" {
	run env DRY_RUN=true "$BASH" "$REPOSITORY_ROOT/scripts/publish/update-homebrew-formula.sh"
	xberg_assert_status 0
	cmp original.rb tap/Formula/xberg.rb
	xberg_assert_trace_empty
}

@test "Homebrew update should reject a published asset whose bytes differ from the upload" {
	export CORRUPT_ASSET=true
	run "$BASH" "$REPOSITORY_ROOT/scripts/publish/update-homebrew-formula.sh"
	xberg_assert_status 1
	xberg_assert_output_contains 'differs from uploaded'
	cmp original.rb tap/Formula/xberg.rb
}

@test "Homebrew update should reject tag movement before writing the formula" {
	export MOVED_TAG=true
	run "$BASH" "$REPOSITORY_ROOT/scripts/publish/update-homebrew-formula.sh"
	xberg_assert_status 1
	xberg_assert_output_contains 'moved during the formula update'
	cmp original.rb tap/Formula/xberg.rb
}

@test "Homebrew update should reject a checkout that differs from the resolved release tag" {
	export CHECKOUT_SHA=2222222222222222222222222222222222222222
	run "$BASH" "$REPOSITORY_ROOT/scripts/publish/update-homebrew-formula.sh"
	xberg_assert_status 1
	xberg_assert_output_contains 'but this run checked out'
	cmp original.rb tap/Formula/xberg.rb
	[ "$(wc -l <"$XBERG_TRACE" | tr -d '[:space:]')" -eq 2 ]
}

@test "Homebrew update should propagate failed uploads without changing the formula" {
	export UPLOAD_STATUS=9
	run "$BASH" "$REPOSITORY_ROOT/scripts/publish/update-homebrew-formula.sh"
	xberg_assert_status 9
	cmp original.rb tap/Formula/xberg.rb
}

@test "Homebrew update should reject a template without a placeholder before publishing anything" {
	mkdir publish
	cp "$REPOSITORY_ROOT/scripts/publish/update-homebrew-formula.sh" publish/
	for missing in url sha256; do
		grep -vF "\${$missing}" "$TEMPLATE" >publish/xberg.rb.tmpl
		run "$BASH" publish/update-homebrew-formula.sh
		xberg_assert_status 1
		xberg_assert_output_contains "has no \${$missing} placeholder"
		cmp original.rb tap/Formula/xberg.rb
		xberg_assert_trace_empty
	done
}

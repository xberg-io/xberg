#!/usr/bin/env bash
# Installs a built platform gem into an empty GEM_HOME and runs a real
# extraction. For an `extension` matrix leg, which builds no gem, the staged
# extension directory is loaded over the package's Ruby sources instead.
#
# Usage: smoke-test-ruby-gem.sh <gem|dir-with-one-platform-gem|extension-stage-dir> [image|host]
# The default is `host`, with the Ruby that built the leg. An image must carry
# the same Ruby minor version. XBERG_SOURCE_ROOT names the checkout whose
# packages/ruby/lib is used for an extension directory.
set -euo pipefail

die() {
  echo "smoke-test-ruby-gem: $*" >&2
  exit 1
}

native_path() {
  if command -v cygpath >/dev/null 2>&1; then cygpath -m "$1"; else printf '%s\n' "$1"; fi
}

artifact="${1:?usage: smoke-test-ruby-gem.sh <gem|dir> [image|host]}"
image="${2:-host}"
script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
repo="$(cd "${XBERG_SOURCE_ROOT:-$script_dir/../..}" && pwd -P)"
fixture="$script_dir/fixtures/musl-python-smoke.pdf"
probe="$script_dir/smoke_test_ruby_gem.rb"
[ -f "$fixture" ] || die "smoke-test fixture missing: $fixture"
[ -f "$probe" ] || die "smoke-test program missing: $probe"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/input"
if [ -f "$artifact" ]; then
  cp "$artifact" "$work/input/xberg.gem"
elif [ -d "$artifact/lib/xberg_rb" ]; then
  [ -f "$repo/packages/ruby/lib/xberg.rb" ] || die "Ruby package sources missing under $repo"
  cp -R "$repo/packages/ruby/lib" "$work/input/lib"
  cp -R "$artifact/lib/xberg_rb" "$work/input/lib/"
elif [ -d "$artifact" ]; then
  shopt -s nullglob
  # The linux-x86_64 release leg keeps the source gem beside its platform gem. ~keep
  gems=("$artifact"/*-linux*.gem "$artifact"/*-darwin*.gem "$artifact"/*-mingw*.gem)
  [ "${#gems[@]}" = 1 ] || die "expected exactly one platform gem under $artifact, found ${#gems[@]}"
  cp "${gems[0]}" "$work/input/xberg.gem"
else
  die "artifact not found: $artifact"
fi
cp "$probe" "$fixture" "$work/input/"

# shellcheck disable=SC2016 # expanded by the inner shell
run='
  export GEM_HOME="$WORK/gems" GEM_PATH="$WORK/gems"
  if [ -f "$INPUT/xberg.gem" ]; then
    gem install --no-document "$INPUT/xberg.gem"
    ruby "$INPUT/smoke_test_ruby_gem.rb" "$INPUT/musl-python-smoke.pdf" "XBERG MUSL SMOKE 490"
  else
    gem install --no-document sorbet-runtime
    ruby -I "$INPUT/lib" "$INPUT/smoke_test_ruby_gem.rb" "$INPUT/musl-python-smoke.pdf" "XBERG MUSL SMOKE 490"
  fi
'

if [ "$image" = host ]; then
  WORK="$(native_path "$work")" INPUT="$(native_path "$work/input")" bash -euc "$run"
  exit 0
fi

docker run --rm -e WORK=/tmp -e INPUT=/input -v "$work/input:/input:ro" "$image" sh -euc "$run"

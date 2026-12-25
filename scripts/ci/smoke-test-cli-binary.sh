#!/usr/bin/env bash
# Unpacks a CLI release archive, checks the reported version and runs a real
# extraction, in a clean container or on the host.
#
# Usage: smoke-test-cli-binary.sh <archive.tar.gz> <version> [image|host]
# The default image is debian:12-slim.
set -euo pipefail

die() {
  echo "smoke-test-cli-binary: $*" >&2
  exit 1
}

usage="usage: smoke-test-cli-binary.sh <archive.tar.gz> <version> [image|host]"
archive="${1:?$usage}"
version="${2:?$usage}"
version="${version#v}"
image="${3:-debian:12-slim}"
[ -f "$archive" ] || die "archive not found: $archive"
script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
fixture="$script_dir/fixtures/musl-python-smoke.pdf"
[ -f "$fixture" ] || die "smoke-test fixture missing: $fixture"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
tar -xzf "$archive" -C "$work"
binary="$(find "$work" -type f \( -name xberg -o -name xberg.exe \) | head -n1)"
[ -n "$binary" ] || die "no xberg binary in $archive"
stage="$(dirname "$binary")"
cp "$fixture" "$stage/smoke-fixture.pdf"

# shellcheck disable=SC2016 # expanded by the inner shell
run='
  cd "$STAGE"
  reported="$("./$BINARY" --version)"
  [ "$reported" = "xberg $VERSION" ] || {
    echo "expected xberg $VERSION, the binary reports $reported" >&2
    exit 1
  }
  "./$BINARY" extract smoke-fixture.pdf >extracted.txt
  grep -F "XBERG MUSL SMOKE 490" extracted.txt
'

if [ "$image" = host ]; then
  STAGE="$stage" BINARY="$(basename "$binary")" VERSION="$version" sh -euc "$run"
  exit 0
fi

docker run --rm \
  -v "$stage:/cli:ro" \
  -e "BINARY=$(basename "$binary")" \
  -e "VERSION=$version" \
  "$image" sh -euc "cp -R /cli /tmp/cli; STAGE=/tmp/cli; $run"

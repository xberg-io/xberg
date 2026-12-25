#!/usr/bin/env bash
# Loads a staged Dart server native (with its vendored libraries) and runs a real
# extraction, in a clean container or on the host.
#
# Usage: smoke-test-dart-native.sh <native-dir> [image|host]
# The default image is the Debian-based dart:stable; pass `host` for macOS and
# Windows (Dart SDK on PATH). XBERG_SOURCE_ROOT names the checkout whose
# packages/dart is compiled, when it is not the one holding this script.
set -euo pipefail

die() {
  echo "smoke-test-dart-native: $*" >&2
  exit 1
}

native_path() {
  if command -v cygpath >/dev/null 2>&1; then cygpath -m "$1"; else printf '%s\n' "$1"; fi
}

native_dir="${1:?usage: smoke-test-dart-native.sh <native-dir> [image|host]}"
image="${2:-dart:stable}"
[ -d "$native_dir" ] || die "native directory not found: $native_dir"
native_dir="$(cd "$native_dir" && pwd -P)"
library="$(find "$native_dir" -maxdepth 1 \( -name 'libxberg_dart.so' -o -name 'libxberg_dart.dylib' -o -name 'xberg_dart.dll' \) | head -n1)"
[ -n "$library" ] || die "no xberg_dart library found under $native_dir"

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
repo="$(cd "${XBERG_SOURCE_ROOT:-$script_dir/../..}" && pwd -P)"
fixture="$script_dir/fixtures/musl-python-smoke.pdf"
probe="$script_dir/smoke_test_dart_native.dart"
[ -f "$fixture" ] || die "smoke-test fixture missing: $fixture"
[ -f "$probe" ] || die "smoke-test program missing: $probe"
[ -f "$repo/packages/dart/pubspec.yaml" ] || die "Dart package missing under $repo"

if [ "$image" = host ]; then
  work="$(mktemp -d)"
  trap 'rm -rf "$work"' EXIT
  cp -R "$repo/packages/dart" "$work/package"
  mkdir -p "$work/package/bin"
  cp "$probe" "$work/package/bin/"
  cd "$work/package"
  dart pub get
  dart run bin/smoke_test_dart_native.dart "$(native_path "$library")" "$(native_path "$fixture")" "XBERG MUSL SMOKE 490"
  exit 0
fi

docker run --rm \
  -v "$repo/packages/dart:/package:ro" \
  -v "$native_dir:/native:ro" \
  -v "$probe:/smoke/smoke_test_dart_native.dart:ro" \
  -v "$fixture:/fixture.pdf:ro" \
  -e "LIBRARY_NAME=$(basename "$library")" \
  "$image" sh -euc '
    cp -R /package /tmp/package
    mkdir -p /tmp/package/bin
    cp /smoke/smoke_test_dart_native.dart /tmp/package/bin/
    cd /tmp/package
    dart pub get
    dart run bin/smoke_test_dart_native.dart "/native/$LIBRARY_NAME" /fixture.pdf "XBERG MUSL SMOKE 490"
  '

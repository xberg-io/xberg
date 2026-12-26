#!/usr/bin/env bash
# Unpacks a C FFI or Go release archive and runs a real extraction through its
# shared library, in a clean container or on the host.
#
# Usage: smoke-test-ffi.sh <archive.tar.gz|unpacked-dir> [image|host]
# The default image is Debian 12; pass alpine:3.24.3 for a musl archive and
# `host` for macOS and Windows.
set -euo pipefail

die() {
  echo "smoke-test-ffi: $*" >&2
  exit 1
}

native_path() {
  if command -v cygpath >/dev/null 2>&1; then cygpath -m "$1"; else printf '%s\n' "$1"; fi
}

artifact="${1:?usage: smoke-test-ffi.sh <archive.tar.gz|unpacked-dir> [image|host]}"
image="${2:-python:3.13-slim-bookworm}"
script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
fixture="$script_dir/fixtures/musl-python-smoke.pdf"
probe="$script_dir/smoke_test_ffi.py"
[ -f "$fixture" ] || die "smoke-test fixture missing: $fixture"
[ -f "$probe" ] || die "smoke-test program missing: $probe"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
if [ -d "$artifact" ]; then
  stage="$(cd "$artifact" && pwd -P)"
elif [ -f "$artifact" ]; then
  tar -xzf "$artifact" -C "$work"
  stage="$work"
else
  die "artifact not found: $artifact"
fi

if [ "$image" = host ]; then
  python="$(command -v python3 || command -v python)" || die "python is required"
  "$python" "$(native_path "$probe")" "$(native_path "$stage")" "$(native_path "$fixture")" "XBERG MUSL SMOKE 490"
  exit 0
fi

# The vendored ONNX Runtime of a musl closure needs the libstdc++ of the Alpine release it was built on. ~keep
docker run --rm \
  -v "$stage:/stage:ro" \
  -v "$probe:/smoke/smoke_test_ffi.py:ro" \
  -v "$fixture:/fixture.pdf:ro" \
  "$image" sh -euc '
    if command -v apk >/dev/null; then
      apk add --no-cache python3 >/dev/null
      apk add --no-cache --upgrade libstdc++ >/dev/null
    fi
    python3 /smoke/smoke_test_ffi.py /stage /fixture.pdf "XBERG MUSL SMOKE 490"
  '

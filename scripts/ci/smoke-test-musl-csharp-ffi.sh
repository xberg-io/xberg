#!/usr/bin/env bash
# Builds a small standalone .NET program against the staged xberg-ffi native
# closure and runs a real extraction against a known fixture inside a clean
# container (Alpine by default) or on the host, asserting the exact expected text
# comes back. See scripts/ci/fixtures/csharp-smoke/Program.cs for why a
# P/Invoke-resolves check is not sufficient here (same rationale as
# xberg-io/xberg#490 for the Python wheel).
#
# Usage: smoke-test-musl-csharp-ffi.sh <native-dir> [image|host]
# A musl library must run in a musl image, never on the glibc runner. Pass
# mcr.microsoft.com/dotnet/sdk:10.0 for a glibc library, and `host` for macOS
# and Windows (.NET 10 SDK on PATH). XBERG_SOURCE_ROOT names the checkout whose
# packages/csharp is compiled, when it is not the one holding this script.
set -euo pipefail

log() { echo "smoke-test-musl-csharp-ffi: $*" >&2; }
die() {
  log "$*"
  exit 1
}

NATIVE_DIR="${1:?usage: $0 <dir-containing-libxberg_ffi.so-and-vendored-.so-closure>}"
[ -d "$NATIVE_DIR" ] || die "native asset directory not found: $NATIVE_DIR"
# `docker -v` rejects a relative source as a volume NAME ("includes invalid
# characters for a local volume name"), so this must be absolute before the
# mount below. Matches smoke-test-musl-python-wheel.sh, which already does it. ~keep
NATIVE_DIR="$(cd "$NATIVE_DIR" && pwd)"

IMAGE="${2:-mcr.microsoft.com/dotnet/sdk:10.0-alpine}"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${XBERG_SOURCE_ROOT:-$SCRIPT_DIR/../..}" && pwd)"
FIXTURE="$SCRIPT_DIR/fixtures/musl-python-smoke.pdf"
SMOKE_DIR="$SCRIPT_DIR/fixtures/csharp-smoke"
EXPECTED_TEXT="XBERG MUSL SMOKE 490"

[ -f "$FIXTURE" ] || die "smoke-test fixture missing: $FIXTURE"
[ -f "$SMOKE_DIR/Smoke.csproj" ] || die "smoke-test project missing: $SMOKE_DIR/Smoke.csproj"
# Git Bash on Windows hands native programs POSIX paths they cannot open. ~keep
native_path() {
  if command -v cygpath >/dev/null 2>&1; then cygpath -m "$1"; else printf '%s\n' "$1"; fi
}

if [ "$IMAGE" = host ]; then
  library="$(find "$NATIVE_DIR" -maxdepth 1 \( -name 'libxberg_ffi.so' -o -name 'libxberg_ffi.dylib' -o -name 'xberg_ffi.dll' \) | head -n1)"
  [ -n "$library" ] || die "no xberg_ffi library found under $NATIVE_DIR"
  work="$(mktemp -d)"
  trap 'rm -rf "$work"' EXIT
  # The smoke project references ../../../../packages/csharp, so mirror that layout. ~keep
  mkdir -p "$work/packages" "$work/scripts/ci/fixtures"
  cp -R "$REPO_ROOT/packages/csharp" "$work/packages/"
  cp -R "$SMOKE_DIR" "$work/scripts/ci/fixtures/"
  dotnet build -c Release "$(native_path "$work/scripts/ci/fixtures/csharp-smoke/Smoke.csproj")" -o "$(native_path "$work/out")"
  find "$NATIVE_DIR" -maxdepth 1 -type f -exec cp {} "$work/out/" \;
  dotnet exec "$(native_path "$work/out/Smoke.dll")" "$(native_path "$FIXTURE")" "$EXPECTED_TEXT"
  exit 0
fi

find "$NATIVE_DIR" -maxdepth 1 -name 'libxberg_ffi.so' | grep -q . || die "no libxberg_ffi.so found under $NATIVE_DIR"

# mcr.microsoft.com/dotnet/sdk is Microsoft's official musl-libc SDK image
# (Alpine-based), so this is the same musl libc family the library was
# cross-compiled for.
docker run --rm \
  -v "$REPO_ROOT/packages/csharp:/repo/packages/csharp:ro" \
  -v "$NATIVE_DIR:/native:ro" \
  -v "$SMOKE_DIR:/smoke:ro" \
  -v "$FIXTURE:/fixture.pdf:ro" \
  -e EXPECTED_TEXT="$EXPECTED_TEXT" \
  "$IMAGE" sh -euc '
    mkdir -p /work/packages /work/scripts/ci/fixtures/csharp-smoke
    cp -r /repo/packages/csharp /work/packages/
    cp /smoke/Smoke.csproj /smoke/Program.cs /work/scripts/ci/fixtures/csharp-smoke/
    dotnet build -c Release /work/scripts/ci/fixtures/csharp-smoke/Smoke.csproj -o /out
    cp /native/*.so* /out/
    dotnet exec /out/Smoke.dll /fixture.pdf "${EXPECTED_TEXT}"
  '

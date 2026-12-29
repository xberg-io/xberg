#!/usr/bin/env bash
# Run on Linux or macOS with a .NET 10 SDK and a host C compiler.
set -euo pipefail

case "$(uname -s)" in
  Darwin) stub_library=libxberg_ffi.dylib; link_mode=-dynamiclib ;;
  Linux) stub_library=libxberg_ffi.so; link_mode=-shared ;;
  *) echo "This ABI mismatch smoke requires Linux or macOS" >&2; exit 2 ;;
esac

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/packages" "$work/scripts/ci/fixtures"
cp -R "$repo_root/packages/csharp" "$work/packages/"
cp -R "$repo_root/scripts/ci/fixtures/csharp-smoke" "$work/scripts/ci/fixtures/"

dotnet build -c Release "$work/scripts/ci/fixtures/csharp-smoke/Smoke.csproj" -o "$work/out"

# The managed assembly probes its own directory. Keep the stub isolated from
# release artifacts, and run in a new process so NativeMethods initializes here.
"${CC:-cc}" "$link_mode" -fPIC -x c -o "$work/out/$stub_library" - <<'C'
#include <stdint.h>

uint32_t xberg_abi_version(void) {
    return 2;
}
C

dotnet exec "$work/out/Smoke.dll" --expect-abi-mismatch

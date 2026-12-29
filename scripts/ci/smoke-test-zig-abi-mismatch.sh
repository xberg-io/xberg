#!/usr/bin/env bash
# Exercise the generated Zig binding against a test-only native ABI-2 stub.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
cp "$root/packages/zig/test/abi_mismatch/"* "$scratch/"

cd "$scratch"
zig build -j1 \
  -Dsource="$root/packages/zig/src/xberg.zig" \
  -Dinclude="$root/crates/xberg-ffi/include"
./zig-out/bin/checked

ulimit -c 0
if ./zig-out/bin/automatic >automatic.log 2>&1; then
  echo "Zig wrapper accepted the wrong ABI" >&2
  exit 1
fi
if ! grep -Fq "native library ABI version 2, bindings expect 1" automatic.log; then
  echo "Zig wrapper did not report both ABI versions" >&2
  exit 1
fi
echo "Zig wrapper rejected ABI 2 and reported expected ABI 1"

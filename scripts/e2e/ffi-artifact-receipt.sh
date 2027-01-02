#!/usr/bin/env bash
set -euo pipefail

mode=$1
cd -- "$2"
source_sha=$3
target=$4
receipt=target/release/xberg-e2e-ffi.receipt
required=(target/release/libxberg_ffi.so target/release/xberg crates/xberg-ffi/include/xberg.h)

for artifact in "${required[@]}"; do
  if [[ ! -s "$artifact" ]]; then
    printf 'Missing or empty E2E FFI artifact %s\n' "$artifact" >&2
    exit 1
  fi
done

digests=$(sha256sum -- "${required[@]}")
expected=$(printf 'source=%s\ntarget=%s\n%s\n' "$source_sha" "$target" "$digests")
case "$mode" in
write)
  printf '%s\n' "$expected" >"$receipt"
  ;;
verify)
  if [[ ! -f "$receipt" ]] || [[ $(cat -- "$receipt") != "$expected" ]]; then
    printf 'E2E FFI receipt mismatch for %s at %s\n' "$target" "$source_sha" >&2
    exit 1
  fi
  printf 'Verified %s E2E FFI artifacts for %s at %s\n' "${#required[@]}" "$target" "$source_sha"
  ;;
*)
  printf 'Unknown E2E FFI receipt mode %s\n' "$mode" >&2
  exit 2
  ;;
esac

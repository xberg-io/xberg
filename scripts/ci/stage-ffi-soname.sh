#!/usr/bin/env bash
# Keep the ELF loader name beside the unversioned link name in a Linux FFI archive.
set -euo pipefail

if [[ "${1:-}" == "--artifact" ]]; then
  library="${2:?expected the built FFI shared library}"
  header="${3:?expected the FFI header from the same build}"
else
  stage="${1:?expected a staged FFI package directory}"
  header="$stage/include/xberg.h"
  library="$stage/lib/libxberg_ffi.so"
fi

library_dir="$(dirname -- "$library")"
library_name="$(basename -- "$library")"

abi_version="$(awk '$1 == "#define" && $2 == "XBERG_ABI_VERSION" { print $3 }' "$header")"
# Older tags used the unversioned name.
if [[ -z "$abi_version" ]]; then
  exit 0
fi
if [[ ! "$abi_version" =~ ^[0-9]+$ ]]; then
  echo "Invalid XBERG_ABI_VERSION in staged header: $abi_version" >&2
  exit 1
fi

expected="$library_name.$abi_version"
soname="$(LC_ALL=C readelf -d "$library" | sed -n 's/.*(SONAME).*\[\([^]]*\)\].*/\1/p')"
if [[ "$soname" != "$expected" ]]; then
  echo "Expected FFI SONAME $expected, found ${soname:-none}" >&2
  exit 1
fi

alias_path="$library_dir/$expected"
if [[ -d "$alias_path" && ! -L "$alias_path" ]]; then
  echo "FFI SONAME alias path is a directory: $alias_path" >&2
  exit 1
fi

ln -sfn "$library_name" "$alias_path"

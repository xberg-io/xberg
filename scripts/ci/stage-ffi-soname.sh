#!/usr/bin/env bash
# Keep the ELF loader name beside the unversioned link name in a Linux FFI archive.
set -euo pipefail

stage="${1:?expected a staged FFI package directory}"
header="$stage/include/xberg.h"
library_dir="$stage/lib"
library_name=libxberg_ffi.so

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
soname="$(LC_ALL=C readelf -d "$library_dir/$library_name" | sed -n 's/.*(SONAME).*\[\([^]]*\)\].*/\1/p')"
if [[ "$soname" != "$expected" ]]; then
  echo "Expected FFI SONAME $expected, found ${soname:-none}" >&2
  exit 1
fi

ln -sfn "$library_name" "$library_dir/$expected"

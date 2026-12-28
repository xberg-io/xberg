#!/usr/bin/env bash
# Keep the ELF loader name beside the unversioned link name in a Linux FFI archive.
set -euo pipefail

mode=archive
if [[ "${1:-}" == "--artifact" || "${1:-}" == "--private-staged" ]]; then
  mode="$1"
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
if [[ -d "$alias_path" ]]; then
  echo "FFI SONAME alias path is a directory: $alias_path" >&2
  exit 1
fi

if [[ "$mode" == archive ]]; then
  # Archive staging owns the whole directory and ships both names together.
  ln -sfn "$library_name" "$alias_path"
  exit 0
fi

# A Cargo build can replace the unversioned file before this helper is called.
# Keep each loader name independent of that mutable output across ABI upgrades.
for previous in "$library_dir/$library_name".*; do
  [[ -L "$previous" && "$previous" != "$alias_path" ]] || continue
  target="$(readlink "$previous")"
  if [[ "$target" == "$library_name" || "$target" == "./$library_name" ]]; then
    echo "Older FFI alias $previous points to mutable $library_name; use a clean directory and restore the matching older runtime" >&2
    exit 1
  fi
done

temporary="$(mktemp -d "$library_dir/.soname.XXXXXX")"
trap 'rm -rf "$temporary"' EXIT
if [[ "$mode" == --private-staged ]]; then
  # Only for a private staging file that will be renamed, never modified.
  ln "$library" "$temporary/$expected"
else
  cp -p "$library" "$temporary/$expected"
fi
mv -f "$temporary/$expected" "$alias_path"

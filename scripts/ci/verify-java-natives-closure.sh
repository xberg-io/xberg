#!/usr/bin/env bash
# Fails when a shared library in the Java jar names a library in NEEDED that is neither beside it nor
# supplied by the host. Reads every *.so and *.so.* file, so the libraries that the bundled ONNX Runtime
# needs in turn are checked as well as those of libxberg_ffi.so, and a versioned soname counts only as the
# exact file name that NEEDED gives.
# Usage: verify-java-natives-closure.sh <jar-or-natives-dir> [classifier...]
#   The first argument is the jar to publish, or a directory that holds one directory per classifier.
#   Each classifier named after it must hold at least one shared library.
set -euo pipefail

log() { echo "verify-java-natives-closure: $*" >&2; }
die() {
  log "$*"
  exit 1
}

# The C library and its loader come from the host on both flavours. libstdc++ and libgcc_s come from the host
# on glibc only: a musl host ships neither, so a musl jar must carry them. vendor-native-closure.sh draws the
# same line. ~keep
is_host_library() {
  local soname="$1" musl="$2"
  case "$soname" in
  ld-linux* | ld-musl* | libc.so* | libc.musl-* | libm.so* | libdl.so* | librt.so* | \
    libpthread.so* | libresolv.so*) return 0 ;;
  libstdc++.so* | libgcc_s.so*) [ "$musl" -eq 0 ] ;;
  *) return 1 ;;
  esac
}

SCRATCH=""
trap '[ -z "$SCRATCH" ] || rm -rf "$SCRATCH"' EXIT

# Sets root to the directory that holds one directory per classifier. A jar is unpacked to a scratch
# directory, so the check reads the bytes that ship and not the tree the jar was built from.
select_root() {
  local source="$1"
  case "$source" in
  *.jar)
    [ -f "$source" ] || die "jar not found: $source"
    SCRATCH="$(mktemp -d)"
    unzip -q "$source" 'natives/*' -d "$SCRATCH" || die "$source holds no natives directory"
    root="$SCRATCH/natives"
    ;;
  *)
    [ -d "$source" ] || die "natives directory not found: $source"
    root="$source"
    ;;
  esac
}

main() {
  [ $# -ge 1 ] || die "usage: $(basename "$0") <jar-or-natives-dir> [classifier...]"
  local source="$1" lib dir dynamic needed soname musl checked=0 failures=0 classifier
  root=""
  shift
  select_root "$source"

  for classifier in "$@"; do
    [ -n "$(find "$root/$classifier" -type f \( -name '*.so' -o -name '*.so.*' \) 2>/dev/null | head -n 1)" ] ||
      die "classifier $classifier holds no shared library in $source"
  done

  while IFS= read -r lib; do
    checked=$((checked + 1))
    dir="$(dirname "$lib")"
    if ! dynamic="$(readelf -d "$lib" 2>&1)"; then
      die "$lib is not a readable ELF library: $dynamic"
    fi
    needed="$(printf '%s\n' "$dynamic" | sed -n 's/.*Shared library: \[\(.*\)\].*/\1/p')"
    musl=0
    case "$needed" in
    *libc.musl-* | *ld-musl-*) musl=1 ;;
    esac
    while IFS= read -r soname; do
      [ -n "$soname" ] || continue
      if is_host_library "$soname" "$musl"; then
        continue
      elif [ -s "$dir/$soname" ]; then
        log "OK $lib -> $soname beside it"
      else
        log "MISSING $soname: $lib needs it and it is not beside it in $dir"
        failures=$((failures + 1))
      fi
    done <<<"$needed"
  done < <(find "$root" -type f \( -name '*.so' -o -name '*.so.*' \) | sort)

  [ "$checked" -gt 0 ] || die "no shared library found under $source"
  [ "$failures" -eq 0 ] || die "missing libraries: $failures"
  log "shared libraries checked: $checked; each has every library it needs beside it or on the host"
}

main "$@"

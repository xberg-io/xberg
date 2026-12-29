#!/usr/bin/env bash
# Takes a built xberg-ffi shared library into a clean container (Alpine by
# default) or onto the host, compiles the io.xberg Java sources against it with a real
# JDK, and runs a real extraction against a known fixture, asserting the
# exact expected text comes back. See scripts/ci/fixtures/java-smoke/Smoke.java
# for why loading the library is not sufficient on its own here (same
# rationale as xberg-io/xberg#490 for the Python wheel).
#
# Usage: smoke-test-musl-java-ffi.sh <native-dir> [image|host]
#        smoke-test-musl-java-ffi.sh --expect-abi-mismatch
# The ABI mismatch smoke runs on Linux or macOS with JDK 25, Maven and a host C
# compiler. It builds only a test stub.
# A musl library must run in a musl image, never on the glibc runner. Pass
# maven:3.9-eclipse-temurin-25 for a glibc library, and `host` for macOS and
# Windows (JDK 25 and Maven on PATH). XBERG_SOURCE_ROOT names the checkout whose
# packages/java is compiled, when it is not the one holding this script.
set -euo pipefail

log() { echo "smoke-test-musl-java-ffi: $*" >&2; }
die() {
  log "$*"
  exit 1
}

ABI_MISMATCH=false
if [ "${1:-}" = --expect-abi-mismatch ]; then
  [ "$#" -eq 1 ] || die "usage: $0 --expect-abi-mismatch"
  case "$(uname -s)" in
    Darwin) STUB_LIBRARY=libxberg_ffi.dylib; STUB_LINK_MODE=-dynamiclib ;;
    Linux) STUB_LIBRARY=libxberg_ffi.so; STUB_LINK_MODE=-shared ;;
    *) die "ABI mismatch smoke requires Linux or macOS" ;;
  esac
  ABI_MISMATCH=true
  IMAGE=host
else
  BUILD_OUTPUT_DIR="${1:?usage: $0 <build-output-dir-containing-libxberg_ffi.so> [image|host]}"
  [ -d "$BUILD_OUTPUT_DIR" ] || die "build-output directory not found: $BUILD_OUTPUT_DIR"
  # docker -v must receive an absolute path, not a volume name.
  BUILD_OUTPUT_DIR="$(cd "$BUILD_OUTPUT_DIR" && pwd)"
  IMAGE="${2:-alpine:3.24.3}"
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${XBERG_SOURCE_ROOT:-$SCRIPT_DIR/../..}" && pwd)"
FIXTURE="$SCRIPT_DIR/fixtures/musl-python-smoke.pdf"
JAVA_SRC_DIR="$REPO_ROOT/packages/java/io/xberg"
SMOKE_JAVA="$SCRIPT_DIR/fixtures/java-smoke/Smoke.java"
POM="$REPO_ROOT/packages/java/pom.xml"
EXPECTED_TEXT="XBERG MUSL SMOKE 490"

[ "$ABI_MISMATCH" = true ] || [ -f "$FIXTURE" ] || die "smoke-test fixture missing: $FIXTURE"
[ -d "$JAVA_SRC_DIR" ] || die "io.xberg Java sources missing: $JAVA_SRC_DIR"
[ -f "$SMOKE_JAVA" ] || die "smoke-test program missing: $SMOKE_JAVA"
[ -f "$POM" ] || die "packages/java/pom.xml missing: $POM"

# Git Bash on Windows hands native programs POSIX paths they cannot open. ~keep
native_path() {
  if command -v cygpath >/dev/null 2>&1; then cygpath -m "$1"; else printf '%s\n' "$1"; fi
}

# Other native symbols are present for Java's loader precheck. A successful
# mismatch test must exit from class initialization before any can be called.
build_abi_mismatch_stub() {
  local source="$1" library="$2"
  {
    printf '#include <stdint.h>\n#include <stdlib.h>\n'
    printf 'uint32_t xberg_abi_version(void) { return 2; }\n'
    awk '
      /String\[\] REQUIRED_SYMBOLS = [{]/ { inside = 1; next }
      inside && /^[[:space:]]*[}];[[:space:]]*$/ { closed = 1; exit }
      inside {
        if ($0 !~ /^[[:space:]]*"xberg_[a-zA-Z0-9_]+"[,]?[[:space:]]*$/) exit 1
        symbol = $0
        sub(/^[[:space:]]*"/, "", symbol)
        sub(/".*$/, "", symbol)
        if (symbol != "xberg_abi_version") printf "void %s(void) { abort(); }\n", symbol
        count++
      }
      END { if (!closed || !count) exit 1 }
    ' "$JAVA_SRC_DIR/NativeLib.java"
  } > "$source"
  "${CC:-cc}" "$STUB_LINK_MODE" -fPIC -o "$library" "$source"
}

if [ "$IMAGE" = host ]; then
  if [ "$ABI_MISMATCH" = false ]; then
    library="$(find "$BUILD_OUTPUT_DIR" -maxdepth 1 \( -name 'libxberg_ffi.so' -o -name 'libxberg_ffi.dylib' -o -name 'xberg_ffi.dll' \) | head -n1)"
    [ -n "$library" ] || die "no xberg_ffi library found under $BUILD_OUTPUT_DIR"
  fi
  separator=:
  case "$(uname -s)" in MINGW* | MSYS* | CYGWIN*) separator=';' ;; esac
  work="$(mktemp -d)"
  trap 'rm -rf "$work"' EXIT
  mkdir "$work/out"
  mvn -q -f "$(native_path "$POM")" -DincludeScope=compile \
    dependency:build-classpath "-Dmdep.outputFile=$(native_path "$work/cp.txt")"
  CP="$(cat "$work/cp.txt")"
  out="$(native_path "$work/out")"
  javac --release 25 --enable-preview -cp "$CP" -d "$out" \
    "$(native_path "$JAVA_SRC_DIR")"/*.java "$(native_path "$SMOKE_JAVA")"
  if [ "$ABI_MISMATCH" = true ]; then
    library="$work/$STUB_LIBRARY"
    build_abi_mismatch_stub "$work/abi-mismatch.c" "$library"
    java --enable-preview --enable-native-access=ALL-UNNAMED \
      "-Dxberg_ffi.library.path=$library" -cp "$out$separator$CP" Smoke --expect-abi-mismatch
  else
    XBERG_FFI_LIB_PATH="$(native_path "$library")" java --enable-preview --enable-native-access=ALL-UNNAMED \
      -cp "$out$separator$CP" Smoke "$(native_path "$FIXTURE")" "$EXPECTED_TEXT"
  fi
  exit 0
fi

find "$BUILD_OUTPUT_DIR" -maxdepth 1 -name 'libxberg_ffi.so' | grep -q . || die "no libxberg_ffi.so found under $BUILD_OUTPUT_DIR"

# alpine:3.24.3 matches docker/Dockerfile.musl-ffi's build image, so this is the
# same musl libc family the library was cross-compiled for. maven resolves
# io.xberg's compile-scope dependencies (jackson, jspecify) from Maven
# Central inside the container -- normal network access for a CI runner, not
# for this script's author.
#
# The whole directory is mounted (not just libxberg_ffi.so) so the vendored
# ONNX Runtime / image-codec closure Dockerfile.musl-ffi bundles beside it is
# present for the musl loader to resolve via libxberg_ffi.so's $ORIGIN
# RUNPATH -- mounting only the .so file left every bundled dependency behind
# and made a missing-transitive-library failure look like a generic
# "FFI call failed" with no library name attached (xberg #1280).
docker run --rm \
  -v "$REPO_ROOT/packages/java:/repo/packages/java:ro" \
  -v "$SMOKE_JAVA:/smoke/Smoke.java:ro" \
  -v "$BUILD_OUTPUT_DIR:/native:ro" \
  -v "$FIXTURE:/fixture.pdf:ro" \
  -e EXPECTED_TEXT="$EXPECTED_TEXT" \
  -e XBERG_FFI_LIB_PATH="/native/libxberg_ffi.so" \
  "$IMAGE" sh -euc '
    if command -v apk >/dev/null; then
    apk add --no-cache openjdk25-jdk maven
    fi
    mvn -q -f /repo/packages/java/pom.xml -DincludeScope=compile \
      dependency:build-classpath -Dmdep.outputFile=/tmp/cp.txt
    CP="$(cat /tmp/cp.txt)"
    mkdir -p /tmp/out
    javac --release 25 --enable-preview -cp "$CP" -d /tmp/out \
      /repo/packages/java/io/xberg/*.java /smoke/Smoke.java
    java --enable-preview --enable-native-access=ALL-UNNAMED \
      -cp "/tmp/out:$CP" Smoke /fixture.pdf "${EXPECTED_TEXT}"
  '

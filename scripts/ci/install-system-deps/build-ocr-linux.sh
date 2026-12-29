#!/usr/bin/env bash
set -euo pipefail

OCR_PREFIX="${OCR_PREFIX:-/usr/local}"
OCR_BUILD_JOBS="${OCR_BUILD_JOBS:-${CMAKE_BUILD_PARALLEL_LEVEL:-1}}"
OCR_TESSDATA_DIR="${OCR_TESSDATA_DIR:-/usr/share/tesseract-ocr/5/tessdata}"
export PKG_CONFIG_PATH="$OCR_PREFIX/lib/pkgconfig:${PKG_CONFIG_PATH:-}"
export LD_LIBRARY_PATH="$OCR_PREFIX/lib:${LD_LIBRARY_PATH:-}"

ocr_privileged() {
  if [ "$EUID" -eq 0 ]; then "$@"; else sudo "$@"; fi
}

ocr_versions_match() {
  local output
  [ "$(pkg-config --modversion tesseract 2>/dev/null)" = 5.5.6 ] || return 1
  [ "$(pkg-config --modversion lept 2>/dev/null)" = 1.87.0 ] || return 1
  [ -x "$OCR_PREFIX/bin/tesseract" ] || return 1
  output="$("$OCR_PREFIX/bin/tesseract" --version 2>&1)" || return 1
  grep -qx 'tesseract 5\.5\.6' <<<"$output" &&
    grep -q 'leptonica-1\.87\.0\([^0-9.]\|$\)' <<<"$output"
}

ocr_assert_versions() {
  if ! ocr_versions_match; then
    echo '::error::expected Tesseract 5.5.6 and Leptonica 1.87.0 CLI/pkg-config runtimes' >&2
    return 1
  fi
  "$OCR_PREFIX/bin/tesseract" --version
  pkg-config --modversion tesseract lept
}

# The patch build.rs applies to the same source. Docker copies it next to this script. ~keep
ocr_layout_patch() {
  local script_dir
  script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
  if [ -f "$script_dir/layout-regressions.diff" ]; then
    printf '%s\n' "$script_dir/layout-regressions.diff"
  else
    printf '%s\n' "$script_dir/../../../crates/xberg-tesseract/patches/layout-regressions.diff"
  fi
}

ocr_build_source() {
  local name="$1" version="$2" url="$3" digest="$4"
  shift 4
  local archive="$work_dir/$name.tar.gz"
  local curl_retry_options=(--retry 8 --retry-max-time 300)
  # The manylinux_2_28 image ships curl 7.61, which lacks --retry-all-errors.
  if curl --retry-all-errors --version >/dev/null 2>&1; then
    curl_retry_options+=(--retry-all-errors)
  fi
  curl "${curl_retry_options[@]}" --max-time 300 -fsSL -o "$archive" "$url"
  printf '%s  %s\n' "$digest" "$archive" | sha256sum -c -
  tar -xzf "$archive" -C "$work_dir"
  if [ "$name" = tesseract ]; then
    patch -d "$work_dir/$name-$version" -p1 --batch --forward --fuzz=0 <"$(ocr_layout_patch)"
  fi
  cmake -S "$work_dir/$name-$version" -B "$work_dir/$name-build" \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$OCR_PREFIX" \
    -DCMAKE_INSTALL_LIBDIR=lib -DBUILD_SHARED_LIBS=ON "$@"
  cmake --build "$work_dir/$name-build" --parallel "$OCR_BUILD_JOBS"
  ocr_privileged cmake --install "$work_dir/$name-build"
}

ocr_verify_runtime() {
  local script_dir
  script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
  ocr_assert_versions
  python3 "$script_dir/verify-ocr-linux.py" "$OCR_PREFIX"
  [ -s "$OCR_TESSDATA_DIR/eng.traineddata" ] || {
    echo 'Missing existing English tessdata' >&2
    return 1
  }
  "$OCR_PREFIX/bin/tesseract" --tessdata-dir "$OCR_TESSDATA_DIR" --list-langs >"$work_dir/languages"
  grep -qx eng "$work_dir/languages"
  cat "$work_dir/languages"
  bash "$script_dir/verify-ocr-fixture.sh" "$OCR_PREFIX/bin/tesseract" "$OCR_TESSDATA_DIR"
}

ocr_install_licenses() {
  local destination="$OCR_PREFIX/share/licenses/xberg-system-ocr"
  ocr_privileged install -d "$destination/tesseract-5.5.6" "$destination/leptonica-1.87.0"
  ocr_privileged install -m 644 "$work_dir/tesseract-5.5.6/LICENSE" "$work_dir/tesseract-5.5.6/AUTHORS" "$destination/tesseract-5.5.6/"
  ocr_privileged install -m 644 "$work_dir/leptonica-1.87.0/leptonica-license.txt" "$destination/leptonica-1.87.0/"
  ocr_privileged install -m 644 "$(ocr_layout_patch)" "$destination/tesseract-5.5.6/layout-regressions.diff"
}

ocr_main() {
  [[ "$OCR_BUILD_JOBS" =~ ^[1-9][0-9]*$ ]] || {
    echo 'OCR_BUILD_JOBS must be positive' >&2
    return 1
  }
  work_dir="$(mktemp -d)"
  [ -n "$work_dir" ] && [ -d "$work_dir" ] || return 1
  trap 'rm -rf "$work_dir"' EXIT
  # An installed 5.5.6 built without the current patch is rebuilt. ~keep
  if ! ocr_versions_match ||
    ! cmp -s "$(ocr_layout_patch)" "$OCR_PREFIX/share/licenses/xberg-system-ocr/tesseract-5.5.6/layout-regressions.diff" ||
    [ ! -s "$OCR_PREFIX/share/licenses/xberg-system-ocr/tesseract-5.5.6/LICENSE" ] ||
    [ ! -s "$OCR_PREFIX/share/licenses/xberg-system-ocr/tesseract-5.5.6/AUTHORS" ] ||
    [ ! -s "$OCR_PREFIX/share/licenses/xberg-system-ocr/leptonica-1.87.0/leptonica-license.txt" ]; then
    ocr_build_source leptonica 1.87.0 \
      https://github.com/DanBloomberg/leptonica/releases/download/1.87.0/leptonica-1.87.0.tar.gz \
      c73363397f96eb1295602bf44d708a994ad42046c791bf03ea0505d829bdb6a7 \
      -DBUILD_PROG=OFF -DSW_BUILD=OFF -DSTRICT_CONF=ON
    ocr_build_source tesseract 5.5.6 \
      https://github.com/tesseract-ocr/tesseract/archive/refs/tags/5.5.6.tar.gz \
      0344a7f4dee60cb59aa3898537db71e704657e7ed5d1ab3d4abf21f15c8a6cdd \
      -DLeptonica_DIR="$OCR_PREFIX/lib/cmake/leptonica" \
      -DTESSDATA_PREFIX="$(dirname "$OCR_TESSDATA_DIR")" \
      -DBUILD_TRAINING_TOOLS=OFF -DBUILD_TESTS=OFF -DOPENMP_BUILD=ON
    ocr_install_licenses
  fi
  ocr_privileged install -d /etc/ld.so.conf.d
  printf '%s\n' "$OCR_PREFIX/lib" | ocr_privileged tee /etc/ld.so.conf.d/xberg-system-ocr.conf >/dev/null
  ocr_privileged ldconfig
  ocr_verify_runtime
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then ocr_main; fi

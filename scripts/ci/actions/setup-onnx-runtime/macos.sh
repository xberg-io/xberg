#!/usr/bin/env bash
set -euo pipefail

ort_version="${1:?ort-version required}"
dest_dir="${2:-crates/xberg-node}"
arch_id="${3:-}"
strategy="${4:-system}"
add_macos_rpath="${5-true}"

case "$add_macos_rpath" in
true | false) ;;
*)
  echo "add-macos-rpath must be true or false" >&2
  exit 2
  ;;
esac

extract_dir="$RUNNER_TEMP/onnxruntime"

if [ -z "$arch_id" ]; then
  arch="$(uname -m)"
  if [ "$arch" = "arm64" ]; then
    arch_id="arm64"
  else
    arch_id="$arch"
  fi
fi

case "$arch_id" in
arm64)
  ort_arch="arm64"
  nuget_rid="osx-arm64"
  ;;
x64 | x86_64)
  echo "::error::Intel macOS (x86_64) is not supported; xberg-io ships Apple Silicon (arm64) builds only" >&2
  exit 1
  ;;
*)
  echo "Unsupported macOS arch-id: $arch_id" >&2
  exit 1
  ;;
esac
echo "Using macOS ONNX Runtime arch: $ort_arch"

if [[ ! "$ort_version" =~ ^[A-Za-z0-9]([A-Za-z0-9._-]*[A-Za-z0-9])?$ ]]; then
  echo "Invalid ONNX Runtime version: $ort_version" >&2
  exit 1
fi

ort_root="$extract_dir/onnxruntime-osx-${ort_arch}-${ort_version}"

if [ ! -d "$ort_root" ]; then
  echo "Cache miss: Downloading ONNX Runtime ${ort_version} for macOS ${ort_arch}"
  script_dir="$(CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
  # A custom version needs a trusted manifest with its NuGet package and PyPI wheel digests. ~keep
  checksums="${ORT_CHECKSUMS_FILE:-$script_dir/checksums.sha256}"
  bash "$script_dir/stage-runtime.sh" "$ort_version" "$nuget_rid" "$ort_root" "$checksums"
else
  # The extracted-tree cache does not retain the package for re-verification. ~keep
  echo "Cache hit: Using cached ONNX Runtime ${ort_version}"
fi

if [ ! -d "$ort_root/lib" ]; then
  echo "ERROR: ONNX Runtime lib directory missing at $ort_root/lib" >&2
  echo "Available directories:" >&2
  ls -la "$extract_dir" >&2 || true
  exit 1
fi

if ! ls "$ort_root/lib"/libonnxruntime*.dylib 1>/dev/null 2>&1; then
  echo "ERROR: No ONNX Runtime libraries found in $ort_root/lib" >&2
  echo "Directory contents:" >&2
  ls -la "$ort_root/lib" >&2 || true
  exit 1
fi

dest="$GITHUB_WORKSPACE/$dest_dir"
mkdir -p "$dest"
cp -f "$ort_root/lib/"libonnxruntime*.dylib "$dest/"

if [ -n "${RUSTFLAGS:-}" ]; then
  rustflags="$RUSTFLAGS -L $ort_root/lib"
else
  rustflags="-L $ort_root/lib"
fi
if [ "$add_macos_rpath" = "true" ]; then
  rustflags="$rustflags -C link-arg=-Wl,-rpath,@loader_path"
fi

if [ "$strategy" = "bundled" ]; then
  echo "Using bundled ORT strategy — letting ort-sys download-binaries handle static linking"
  {
    echo "DYLD_LIBRARY_PATH=$ort_root/lib:$dest:${DYLD_LIBRARY_PATH:-}"
    echo "DYLD_FALLBACK_LIBRARY_PATH=$ort_root/lib:$dest:${DYLD_FALLBACK_LIBRARY_PATH:-}"
    echo "LIBRARY_PATH=$ort_root/lib:$dest:${LIBRARY_PATH:-}"
  } >>"$GITHUB_ENV"
else
  {
    ort_lib=$(find "$ort_root/lib" -name "libonnxruntime*.dylib" -print -quit)
    echo "ORT_LIB_LOCATION=$ort_root/lib"
    echo "ORT_PREFER_DYNAMIC_LINK=1"
    echo "ORT_SKIP_DOWNLOAD=1"
    echo "ORT_STRATEGY=system"
    echo "ORT_DYLIB_PATH=$ort_root/lib/${ort_lib##*/}"
    echo "DYLD_LIBRARY_PATH=$ort_root/lib:$dest:${DYLD_LIBRARY_PATH:-}"
    echo "DYLD_FALLBACK_LIBRARY_PATH=$ort_root/lib:$dest:${DYLD_FALLBACK_LIBRARY_PATH:-}"
    echo "LIBRARY_PATH=$ort_root/lib:$dest:${LIBRARY_PATH:-}"
    echo "RUSTFLAGS=$rustflags"
  } >>"$GITHUB_ENV"
fi

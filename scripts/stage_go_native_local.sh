#!/usr/bin/env bash

set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
artifact="${1:-}"
if [[ -n "$artifact" && "$artifact" != /* ]]; then
  artifact="$PWD/$artifact"
fi
cd "$repo_root"

case "$(uname -s)" in
Darwin)
  ext=dylib
  case "$(uname -m)" in
  arm64 | aarch64) plat=macos-arm64 ;;
  *)
    echo "Intel macOS (x86_64) is not supported; xberg-io ships Apple Silicon (arm64) builds only" >&2
    exit 1
    ;;
  esac
  ;;
Linux)
  ext=so
  case "$(uname -m)" in
  aarch64 | arm64) plat=linux-aarch64 ;;
  *) plat=linux-x86_64 ;;
  esac
  ;;
MINGW* | MSYS* | CYGWIN*)
  ext=dll
  plat=windows-x86_64
  ;;
*)
  echo "Unsupported platform: $(uname -s)" >&2
  exit 1
  ;;
esac

src="target/release/libxberg_ffi.${ext}"
if [ "$ext" = "dll" ]; then
  src="target/release/xberg_ffi.${ext}"
fi
src="${artifact:-$src}"

if [ ! -f "$src" ]; then
  echo "ERROR: $src not found. Run: cargo build --release -p xberg-ffi" >&2
  exit 1
fi

dst_dir="packages/go/.lib/${plat}"
mkdir -p "$dst_dir"
cp -f "$src" "$dst_dir/"
if [ "$ext" = "so" ]; then
  bash scripts/ci/stage-ffi-soname.sh --artifact \
    "$dst_dir/$(basename "$src")" crates/xberg-ffi/include/xberg.h
fi

echo "Staged $(basename "$src") -> $dst_dir/"

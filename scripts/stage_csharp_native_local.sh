#!/usr/bin/env bash

set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo_root"

case "$(uname -s)" in
Darwin)
  ext=dylib
  case "$(uname -m)" in
  arm64 | aarch64) rid=osx-arm64 ;;
  *)
    echo "Intel macOS (x86_64) is not supported; xberg-io ships Apple Silicon (arm64) builds only" >&2
    exit 1
    ;;
  esac
  ;;
Linux)
  ext=so
  case "$(uname -m)" in
  aarch64 | arm64) rid=linux-arm64 ;;
  *) rid=linux-x64 ;;
  esac
  ;;
MINGW* | MSYS* | CYGWIN*)
  ext=dll
  rid=win-x64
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

if [ ! -f "$src" ]; then
  echo "ERROR: $src not found. Run: cargo build --release -p xberg-ffi" >&2
  exit 1
fi

dst_dir="packages/csharp/Xberg/runtimes/${rid}/native"
mkdir -p "$dst_dir"
cp -f "$src" "$dst_dir/"

echo "Staged $(basename "$src") -> $dst_dir/"

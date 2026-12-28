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
if [ "$ext" = "so" ]; then
  # Validate the candidate before replacing the library used by the loader.
  stage="$(mktemp -d "$dst_dir/.stage.XXXXXX")"
  trap 'rm -rf "$stage"' EXIT
  cp -f "$src" "$stage/libxberg_ffi.so"
  # Both staged names share a private inode. Neither published name follows the
  # other if publication is interrupted between the two renames.
  bash scripts/ci/stage-ffi-soname.sh --private-staged "$stage/libxberg_ffi.so" crates/xberg-ffi/include/xberg.h

  # Match cmd/setup's exclusive flock on the destination directory inode.
  exec 9<"$dst_dir"
  flock --exclusive --timeout 30 9 || {
    status=$?
    echo "ERROR: could not lock $dst_dir for native publication" >&2
    exit "$status"
  }

  for old_alias in "$dst_dir"/libxberg_ffi.so.*; do
    [[ -L "$old_alias" ]] || continue
    alias_name="${old_alias##*/}"
    [[ "$alias_name" =~ ^libxberg_ffi\.so\.[0-9]+$ ]] || continue
    target="$(readlink "$old_alias")"
    if [[ ( "$target" == libxberg_ffi.so || "$target" == ./libxberg_ffi.so ) &&
      ! -f "$stage/$alias_name" ]]; then
      echo "ERROR: staging would retarget $old_alias to a different FFI ABI; use a clean staging directory" >&2
      exit 1
    fi
  done

  live="$dst_dir/libxberg_ffi.so"
  [[ ! -d "$live" ]] || { echo "ERROR: $live is a directory" >&2; exit 1; }
  changed_alias=""
  saved_alias=""
  for alias in "$stage"/libxberg_ffi.so.*; do
    [[ -f "$alias" ]] || continue
    live_alias="$dst_dir/$(basename "$alias")"
    [[ ! -d "$live_alias" ]] || { echo "ERROR: $live_alias is a directory" >&2; exit 1; }
    if [[ -e "$live_alias" || -L "$live_alias" ]]; then
      saved_alias="$stage/previous-alias"
      cp -a "$live_alias" "$saved_alias"
    fi
    mv -f "$alias" "$live_alias"
    changed_alias="$live_alias"
  done
  # The library rename is atomic. Restore the previous alias if it fails.
  if mv -f "$stage/libxberg_ffi.so" "$live"; then
    :
  else
    status=$?
    if [[ -n "$changed_alias" ]]; then
      if [[ -n "$saved_alias" ]]; then
        if ! mv -f "$saved_alias" "$changed_alias"; then
          trap - EXIT
          echo "ERROR: could not restore $changed_alias; its backup remains at $saved_alias" >&2
        fi
      else
        rm -f "$changed_alias"
      fi
    fi
    exit "$status"
  fi
else
  cp -f "$src" "$dst_dir/"
fi

echo "Staged $(basename "$src") -> $dst_dir/"

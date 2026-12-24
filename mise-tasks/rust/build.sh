#!/usr/bin/env bash
#MISE description="Build all Rust crates with the BUILD_PROFILE profile (dev, release or ci)"
#USAGE arg "[profile]" env="BUILD_PROFILE" default="release" help="dev, release, or ci (release with debug info)"
# shellcheck disable=SC2154 # usage_* are set by mise from the #USAGE lines
set -euo pipefail

# Windows builds xberg-candle-ocr and skips the benchmark harness instead. ~keep
excludes=(--exclude xberg-php --exclude xberg-node --exclude xberg-wasm)
case "$(uname -s)" in
MINGW* | MSYS* | CYGWIN*) excludes+=(--exclude benchmark-harness) ;;
*) excludes+=(--exclude xberg-candle-ocr) ;;
esac

case "$usage_profile" in
dev) profile=() ;;
release) profile=(--release) ;;
ci)
  profile=(--release)
  export RUSTFLAGS="-C debuginfo=2"
  ;;
*)
  echo "profile must be dev, release or ci, got: $usage_profile" >&2
  exit 2
  ;;
esac

cargo build --locked ${profile[@]+"${profile[@]}"} --workspace --all-features "${excludes[@]}"

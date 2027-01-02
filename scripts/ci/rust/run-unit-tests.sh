#!/usr/bin/env bash

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="${REPO_ROOT:-$(cd "$SCRIPT_DIR/../../.." && pwd)}"

source "$REPO_ROOT/scripts/lib/common.sh"
source "$REPO_ROOT/scripts/lib/tessdata.sh"
source "$SCRIPT_DIR/test-shards.sh"

validate_repo_root "$REPO_ROOT" || exit 1

cd "$REPO_ROOT"

echo "=== Running Rust unit tests ==="

setup_tessdata

# The suite is too long for one hosted-runner job, so CI runs it as shards (ci-rust.yaml `rust-tests`).
# XBERG_TEST_PHASES picks which parts this invocation runs and XBERG_TEST_SHARD ("<index>/<count>")
# picks its slice of the xberg integration-test targets. Unset, everything runs, as before.
#   lib          xberg --lib and --benches, then the JPEG recovery model tests
#   integration  xberg --test targets, this shard's slice only
#   workspace    the remaining workspace crates, tesseract exit tests, candle-ocr, gliner
# The slices come from test-shards.sh; check-test-shards.sh proves they cover every target once. ~keep
XBERG_TEST_PHASES="${XBERG_TEST_PHASES:-lib,integration,workspace}"
XBERG_TEST_SHARD="${XBERG_TEST_SHARD:-0/1}"
validate_test_shard "$XBERG_TEST_SHARD" || exit 1
phase_re='(lib|integration|workspace)'
if ! [[ "$XBERG_TEST_PHASES" =~ ^${phase_re}(,${phase_re})*$ ]]; then
  echo "XBERG_TEST_PHASES must be comma-separated lib, integration or workspace with no spaces or empty entries, got '$XBERG_TEST_PHASES'" >&2
  exit 1
fi
has_phase() {
  case ",$XBERG_TEST_PHASES," in
  *",$1,"*) return 0 ;;
  *) return 1 ;;
  esac
}

echo "Test environment configuration:"
echo "  XBERG_TEST_PHASES: $XBERG_TEST_PHASES"
echo "  XBERG_TEST_SHARD: $XBERG_TEST_SHARD"
echo "  TESSDATA_PREFIX: ${TESSDATA_PREFIX:-not set}"
echo "  RUST_BACKTRACE: ${RUST_BACKTRACE:-not set}"
echo "  CARGO_TERM_COLOR: ${CARGO_TERM_COLOR:-not set}"

echo "Workspace information:"
echo "  Repository: $REPO_ROOT"
echo "  Excluded packages: xberg-e2e-generator, xberg-py, xberg-node, xberg-gliner, xberg-cli, xberg-wasm, benchmark-harness"
echo "  Tested with curated (non --all-features) feature lists: xberg-candle-ocr, xberg-gliner"

if [ ! -d "$TESSDATA_PREFIX" ]; then
  echo "WARNING: TESSDATA_PREFIX directory not found: $TESSDATA_PREFIX"
  echo "Attempting to create it..."
  mkdir -p "$TESSDATA_PREFIX"
  ensure_tessdata "$TESSDATA_PREFIX"
fi

echo "Verifying Tesseract data files..."
for lang in eng osd; do
  langfile="$TESSDATA_PREFIX/${lang}.traineddata"
  if [ -f "$langfile" ]; then
    size=$(stat -f%z "$langfile" 2>/dev/null || stat -c%s "$langfile" 2>/dev/null || echo "unknown")
    echo "  ✓ ${lang}.traineddata (${size} bytes)"
  else
    echo "  WARNING: Missing ${lang}.traineddata"
  fi
done

if [ -n "${XBERG_PDFIUM_PREBUILT:-}" ]; then
  export LD_LIBRARY_PATH="${XBERG_PDFIUM_PREBUILT}/lib:${LD_LIBRARY_PATH:-}"
  export DYLD_LIBRARY_PATH="${XBERG_PDFIUM_PREBUILT}/lib:${DYLD_LIBRARY_PATH:-}"
  export DYLD_FALLBACK_LIBRARY_PATH="${XBERG_PDFIUM_PREBUILT}/lib:${DYLD_FALLBACK_LIBRARY_PATH:-}"
  echo "Library path configuration:"
  echo "  LD_LIBRARY_PATH: $LD_LIBRARY_PATH"
  echo "  DYLD_LIBRARY_PATH: $DYLD_LIBRARY_PATH"
  echo "  DYLD_FALLBACK_LIBRARY_PATH: $DYLD_FALLBACK_LIBRARY_PATH"
fi

# Live HF preset tests (*_live: embedding/reranker/sparse/late-interaction) download
# models and run ONNX inference over the network. They are flaky and have a dedicated
# retry job (`live-hf` in ci-rust.yaml) that invokes cargo directly and is unaffected
# by this variable. Skip them in the plain unit-test legs so a network hiccup or a
# backend crash (e.g. the macOS ORT SIGSEGV in embedding_preset_live) does not fail the
# unit tests. ~keep
export XBERG_SKIP_LIVE_HF=1

# libtest spawns every test thread with no `.stack_size()`, so std's 2 MiB
# DEFAULT_MIN_STACK_SIZE applies -- the 8 MiB main-thread figure never does, and
# `#[tokio::test]` is current_thread so `block_on` runs on that same 2 MiB thread.
# The extraction future sits within a few percent of that budget and overflows on
# some runs, aborting with an uncatchable SIGABRT that names no test
# (`benchmark_harness::batch_diagnostic::tests::diagnostic_uses_equivalent_public_extraction_paths`).
# Every CI workflow already sets this at workflow level (ci-rust.yaml, ci-e2e,
# ci-gpu, ci-integrations, benchmarks, profiling); this script is the single choke
# point behind `mise run rust:test` locally and was the only place missing it, so the
# failure reproduced only on developer machines. 16 MiB matches every other stack
# budget in the repo (core/runtime.rs, xberg-cli, xberg-node, xberg-py, the elixir
# NIF, html/stack_management.rs). ~keep
export RUST_MIN_STACK="${RUST_MIN_STACK:-16777216}"

# Every cargo invocation below runs with --no-fail-fast so one failing test binary
# reports alongside the others instead of hiding them. Without it, cargo stops at the
# first failing binary, so a run surfaces exactly one problem per CI cycle. That cost
# three round-trips on 2026-09-02:
# fixing a font test revealed an identical bug in a second binary, and fixing a pipeline
# test revealed a native-library floor mismatch that had never had a chance to run. ~keep
# ~keep The xberg leg links ~380 integration-test binaries, each carrying the statically
# linked native stack of the selected feature set. Both Linux runners have exhausted disk
# space while linking these binaries.
# Build and run the targets in chunks and delete each chunk's executables once it has run, so
# the peak is bounded by one chunk. The free space after every chunk is printed, which turns
# the next failure of this kind into a measurement. macOS chunks too: its runner lost contact
# while linking the single invocation's binaries. Windows keeps the single invocation.
run_xberg_tests_in_chunks() {
  local features="$1"
  local chunk_size="${XBERG_TEST_CHUNK_SIZE:-40}"
  local metadata target_dir deps build_out name stem status=0 rc=0 target_metadata_file="" chunk_targets_file="" chunk_log=""
  local receipt_json receipt_selected receipt_observed receipt_passed receipt_failed receipt_ignored receipt_measured
  local selected_targets=0 observed_targets=0 integration_passed=0 integration_failed=0 integration_ignored=0 integration_measured=0
  local require_target_receipts=0
  local -a tests=() chunk=() args=()

  if [ "${XBERG_REQUIRE_TEST_TARGET_RECEIPTS:-0}" = "1" ] && has_phase integration; then
    require_target_receipts=1
  fi

  metadata="$(cargo metadata --no-deps --format-version 1)" || return 90
  target_dir="$(printf '%s' "$metadata" | jq -r '.target_directory')"
  if [ -z "$target_dir" ]; then
    echo "ERROR: cargo metadata reported no target directory" >&2
    return 90
  fi
  deps="$target_dir/debug/deps"
  # Cargo 1.100 links each test executable into debug/build/<package>/<hash>/out; earlier
  # releases linked it into debug/deps. Pruning only the old directory deleted nothing and
  # the runners filled up again, so search both and fail a chunk that pruned nothing. ~keep
  build_out="$target_dir/debug/build/xberg"
  while IFS= read -r name; do
    [ -n "$name" ] && tests+=("$name")
  done < <(printf '%s' "$metadata" | jq -r '.packages[] | select(.name == "xberg") | .targets[] | select(.kind | index("test")) | .name')
  if [ "${#tests[@]}" -eq 0 ]; then
    echo "ERROR: no integration-test targets found for xberg; refusing to run an empty suite" >&2
    return 91
  fi
  echo "xberg integration-test targets: ${#tests[@]} (chunks of ${chunk_size})"
  if has_phase integration; then
    local -a slice=()
    while IFS= read -r name; do
      [ -n "$name" ] && slice+=("$name")
    done < <(printf '%s\n' "${tests[@]}" | select_test_shard "$XBERG_TEST_SHARD")
    if [ "${#slice[@]}" -eq 0 ]; then
      echo "ERROR: shard $XBERG_TEST_SHARD selects no integration-test targets; refusing to run an empty shard" >&2
      return 93
    fi
    tests=("${slice[@]}")
    echo "xberg integration-test targets in shard $XBERG_TEST_SHARD: ${#tests[@]}"
    selected_targets="${#tests[@]}"
  else
    tests=()
  fi

  if [ "$require_target_receipts" -eq 1 ]; then
    target_metadata_file="$(mktemp)" || return 90
    chunk_targets_file="$(mktemp)" || {
      rm -f "$target_metadata_file"; return 90
    }
    chunk_log="$(mktemp)" || {
      rm -f "$target_metadata_file" "$chunk_targets_file"; return 90
    }
    if ! printf '%s' "$metadata" | jq -r '
      .packages[] | select(.name == "xberg") | .manifest_path as $manifest |
      .targets[] | select(.kind | index("test")) | [.name, .src_path, $manifest] | @tsv
    ' >"$target_metadata_file"; then
      echo "ERROR: unable to map xberg integration targets to source paths" >&2
      rm -f "$target_metadata_file" "$chunk_targets_file" "$chunk_log"
      return 90
    fi
  fi

  prune_test_binaries() {
    local pruned=0 found
    for name in "$@"; do
      stem="${name//-/_}"
      if [ -d "$deps" ]; then
        found="$(find "$deps" -maxdepth 1 -type f -name "${stem}-[0-9a-f]*" ! -name '*.*' -print -delete | wc -l)"
        pruned=$((pruned + found))
      fi
      if [ -d "$build_out" ]; then
        found="$(find "$build_out" -mindepth 3 -maxdepth 3 -type f -path '*/out/*' -name "${stem}-[0-9a-f]*" ! -name '*.*' -print -delete | wc -l)"
        pruned=$((pruned + found))
      fi
    done
    echo "pruned test executables: ${pruned}"
    [ "$pruned" -gt 0 ]
  }

  if has_phase lib; then
    RUST_BACKTRACE=full cargo test --locked --no-fail-fast -p xberg --features "$features" \
      --lib --benches --verbose || status=$?
    df -h "$target_dir" | tail -1 | sed 's/^/disk after lib+benches: /'
  fi

  local i=0
  while [ "$i" -lt "${#tests[@]}" ]; do
    chunk=("${tests[@]:i:chunk_size}")
    args=()
    for name in "${chunk[@]}"; do args+=(--test "$name"); done
    if [ "$require_target_receipts" -eq 1 ]; then
      printf '%s\n' "${chunk[@]}" >"$chunk_targets_file"
      : >"$chunk_log"
    fi
    rc=0
    if [ "$require_target_receipts" -eq 1 ]; then
      RUST_BACKTRACE=full cargo test --locked --no-fail-fast -p xberg --features "$features" \
        "${args[@]}" --color never 2>&1 | tee "$chunk_log" || rc=$?
      if receipt_json="$(python3 "$SCRIPT_DIR/verify_test_target_receipts.py" \
        --target-metadata "$target_metadata_file" --selected-targets "$chunk_targets_file" --cargo-log "$chunk_log")"; then
        receipt_selected="$(jq -r '.selected_targets' <<<"$receipt_json")"
        receipt_observed="$(jq -r '.observed_targets' <<<"$receipt_json")"
        receipt_passed="$(jq -r '.passed' <<<"$receipt_json")"
        receipt_failed="$(jq -r '.failed' <<<"$receipt_json")"
        receipt_ignored="$(jq -r '.ignored' <<<"$receipt_json")"
        receipt_measured="$(jq -r '.measured' <<<"$receipt_json")"
        if [ "$receipt_selected" -ne "${#chunk[@]}" ] || [ "$receipt_observed" -ne "${#chunk[@]}" ]; then
          echo "ERROR: shard $XBERG_TEST_SHARD receipt does not match the selected chunk" >&2
          status=95
        fi
        observed_targets=$((observed_targets + receipt_observed))
        integration_passed=$((integration_passed + receipt_passed))
        integration_failed=$((integration_failed + receipt_failed))
        integration_ignored=$((integration_ignored + receipt_ignored))
        integration_measured=$((integration_measured + receipt_measured))
        echo "xberg test target receipt in shard $XBERG_TEST_SHARD: selected=$receipt_selected observed=$receipt_observed passed=$receipt_passed failed=$receipt_failed ignored=$receipt_ignored measured=$receipt_measured"
      else
        status=95
      fi
    else
      RUST_BACKTRACE=full cargo test --locked --no-fail-fast -p xberg --features "$features" \
        "${args[@]}" --verbose || rc=$?
    fi
    [ "$rc" -eq 0 ] || status=$rc
    if ! prune_test_binaries "${chunk[@]}" && [ "$rc" -eq 0 ]; then
      echo "ERROR: no test executables found to prune for: ${chunk[*]}" >&2
      status=92
    fi
    df -h "$target_dir" | tail -1 | sed "s/^/disk after tests $((i + 1))-$((i + ${#chunk[@]})): /"
    i=$((i + chunk_size))
  done
  if [ "$require_target_receipts" -eq 1 ]; then
    echo "xberg integration-test receipt in shard $XBERG_TEST_SHARD: selected=$selected_targets observed=$observed_targets passed=$integration_passed failed=$integration_failed ignored=$integration_ignored measured=$integration_measured"
    if [ "$observed_targets" -ne "$selected_targets" ]; then
      echo "ERROR: shard $XBERG_TEST_SHARD completed $observed_targets of $selected_targets selected integration-test targets" >&2
      status=95
    fi
    # A target compiled to a zero-case harness still has a real Running/result pair. Require
    # at least one executed case for the hosted shard as a whole, without changing local runs.
    if [ "$((integration_passed + integration_failed + integration_measured))" -eq 0 ]; then
      echo "ERROR: shard $XBERG_TEST_SHARD completed no integration-test cases" >&2
      status=94
    fi
    rm -f "$target_metadata_file" "$chunk_targets_file" "$chunk_log"
  fi
  return "$status"
}

echo "=== Starting cargo test ==="

# NOTE: We intentionally avoid `--all-features` for the `xberg` crate because
TEST_LOG="/tmp/cargo-test-$$.log"

# ~keep The whole `{ ... } | tee` pipeline is the `if` condition, where `set -e`
# ~keep is suspended (bash suppresses errexit for every command in an `if` test),
# ~keep so the block's status is the LAST leg's. A step that is no test needs `|| exit` to stop
# ~keep the block and surface its own failure; pipefail carries it past `tee`.
# ~keep A test leg records its failure in `red` instead, so a red leg does not hide the
# ~keep tests of the legs after it, and the block exits with `red` once all of them ran.
if ! {
  red=0
  # ~keep `--all-targets` runs --lib --bins --tests --examples --benches but excludes
  # ~keep `--doc`. Doctests are covered by the separate "Run doctests" step in
  # ~keep .github/workflows/ci-rust.yaml, which uses the same feature set selected
  # ~keep below (including the aarch64 substitution) so it reuses these artifacts.
  echo "=== cargo test -p xberg --features full ==="
  # `full` now includes candle-vlm-ocr; candle's gemm-f16 matmul backend carries
  # aarch64 inline asm requiring the fullfp16 target feature, which this runner's
  # rustc baseline lacks ("instruction requires: fullfp16"). On Linux aarch64 test
  # `full-no-candle` (== full minus candle) so the crate still covers
  # everything except the un-buildable candle backends. Matches the candle drop in
  # the gliner leg below; Apple Silicon has fullfp16 and keeps candle. ~keep
  # `formula-recognition` is excluded from `full` (ORT-dependent, opt-in), so add
  # it here explicitly: its weight-free unit tests (preprocessing, decode helpers,
  # cache manifest) have no other CI leg. The end-to-end test that needs the
  # ~180 MB model download stays `#[ignore]`d. ~keep
  # The optional local NLI tests use pinned toy graphs and require no model downloads. ~keep
  # The public OEM regression fixtures require bundled LSTM-only English tessdata. ~keep
  xberg_test_features=full,api-compat,formula-recognition,classification-onnx,ocr-tesseract-bundled-eng
  if [ "$(uname -s)" = "Linux" ] && [ "$(uname -m)" = "aarch64" ]; then
    echo "Linux aarch64: using full-no-candle (full pulls candle -> gemm-f16 needs fullfp16)"
    xberg_test_features=full-no-candle,api-compat,formula-recognition,classification-onnx,ocr-tesseract-bundled-eng
  fi
  if has_phase lib || has_phase integration; then
    if [ "$(uname -s)" = "Linux" ] || [ "$(uname -s)" = "Darwin" ]; then
      run_xberg_tests_in_chunks "$xberg_test_features" || red=1
    else
      RUST_BACKTRACE=full cargo test --locked --no-fail-fast -p xberg --features "$xberg_test_features" --all-targets --verbose || red=1
    fi
  fi

  # Reuse the warm library before cleanup; every model test must be collected and executed. ~keep
  if has_phase lib; then
    bash "$SCRIPT_DIR/run-jpeg-recovery-tests.sh" "$xberg_test_features" || red=1
  fi

  # The workspace phase is last in this block, so a shard without it ends here. `exit` leaves only
  # the pipeline's subshell: its status reaches the `if !` below. ~keep
  has_phase workspace || exit "$red"

  # This leg links hundreds of integration-test binaries and benches. Keeping those completed
  # package outputs beside the different all-features workspace closure exhausted 109 GiB of
  # free space on ubuntu-latest. Remove only xberg's outputs; dependencies stay warm, and the
  # next leg must rebuild xberg with its own feature closure anyway. ~keep
  if has_phase lib || has_phase integration; then
    cargo clean -p xberg || exit
  fi

  echo "=== cargo test --workspace (all features, excluding xberg) ==="
  extra_excludes=()
  # xberg-candle-ocr: --all-features turns on cuda and metal together, and they are
  # mutually platform-hostile -- metal pulls objc2-metal (Apple-only, fails on Linux
  # with "objc2 only works on Apple platforms") and cuda pulls cudarc (needs nvcc,
  # absent on macOS). It cannot be --all-features-built on any CI runner. Its
  # model-specific code (gated behind per-model features, none on by default, so this
  # exclude was previously hiding all of it) is tested separately below with an
  # explicit feature list that leaves cuda/metal/mkl/accelerate off. Device-accelerated
  # inference against real weights runs in the dedicated ci-gpu.yaml job
  # (workflow_dispatch), not here. ~keep
  extra_excludes+=(--exclude xberg-candle-ocr)
  # xberg-gliner: --all-features would turn on both ort-bundled and ort-dynamic;
  # tested separately below with an explicit feature list. ~keep
  extra_excludes+=(--exclude xberg-gliner)
  # xberg-cli: --all-features adds pdfium and both ORT linking modes; the `cli` feature test leg runs it. ~keep
  extra_excludes+=(--exclude xberg-cli)
  extra_excludes+=(--exclude benchmark-harness)
  # xberg-wasm: a cdylib whose tests are all cfg(target_arch = "wasm32"), so a native
  # run covers nothing; they run under Node in the ci-e2e wasm leg. Excluding it also
  # keeps candle out of this build: its xberg dependency is not target-gated, so
  # wasm-target's ner-candle-wasm would pull gemm-f16 in on aarch64 (no fullfp16),
  # past the --exclude xberg-gliner guard above. Matches every rust:build profile. ~keep
  extra_excludes+=(--exclude xberg-wasm)
  # The same fullfp16 wall as xberg-gliner and xberg-wasm above, reached by a third
  # route: under --all-features these four binding crates pull candle -> gemm-f16,
  # whose aarch64 inline asm needs a target feature this runner's baseline lacks.
  # The set is measured, not guessed -- `cargo tree -p <crate> --all-features
  # --target aarch64-unknown-linux-gnu -i gemm-f16` names exactly these four and no
  # others. Note that check must read cargo tree's OUTPUT: `-i` prints "nothing to
  # print" and still exits 0, so an exit-code test reports every crate as a hit.
  # Subtracting the candle-* features instead does not work -- each crate's xberg
  # dependency turns them on directly, past its own feature table. These crates are
  # compiled and exercised on the x86_64 and macOS legs and across ci-e2e. ~keep
  if [ "$(uname -s)" = "Linux" ] && [ "$(uname -m)" = "aarch64" ]; then
    echo "Linux aarch64: excluding the candle-bearing binding crates (gemm-f16 needs fullfp16)"
    extra_excludes+=(--exclude xberg-ffi)
    extra_excludes+=(--exclude xberg-php)
    extra_excludes+=(--exclude xberg-dart)
    extra_excludes+=(--exclude xberg-swift)
  fi
  RUST_BACKTRACE=full cargo test --locked --no-fail-fast \
    --workspace \
    --exclude xberg \
    --exclude xberg-e2e-generator \
    --exclude xberg-py \
    --exclude xberg-node \
    ${extra_excludes[@]+"${extra_excludes[@]}"} \
    --all-features \
    --all-targets \
    --verbose || red=1

  echo "=== cargo test -p xberg-tesseract exit cleanup tests (count check) ==="
  bash "$SCRIPT_DIR/run-tesseract-exit-tests.sh" || red=1

  echo "=== cargo test -p xberg-candle-ocr (explicit features, no device accel) ==="
  # Curated feature list, the same shape as the xberg-gliner leg below: every
  # per-model feature (trocr, paddleocr-vl, glm-ocr, deepseek-ocr) but none of
  # cuda/metal/mkl/accelerate, so the build stays CPU-only and portable across
  # runners. --all-targets also compiles the crate's tests/*.rs integration
  # files; every test in them is #[ignore]d behind a real model-weight download,
  # so they add zero network calls here and only run with --ignored. Linux
  # aarch64 drops the crate entirely: candle -> gemm-f16 needs the fullfp16
  # target feature that runner's baseline lacks, same wall as xberg-gliner and
  # the doctest step in ci-rust.yaml. ~keep
  if [ "$(uname -s)" = "Linux" ] && [ "$(uname -m)" = "aarch64" ]; then
    echo "Skipping xberg-candle-ocr tests on Linux aarch64 (gemm-f16 needs fullfp16)"
  else
    RUST_BACKTRACE=full cargo test --locked --no-fail-fast -p xberg-candle-ocr \
      --features trocr,paddleocr-vl,glm-ocr,deepseek-ocr \
      --all-targets --verbose || red=1
  fi

  echo "=== cargo test -p xberg-gliner (explicit features) ==="
  # --all-features would turn on both ort-bundled and ort-dynamic, so xberg-gliner
  # gets an explicit feature list instead: the default ONNX
  # features everywhere, plus candle where it can build. Only Linux aarch64
  # drops candle: gemm-f16 (candle's matmul backend) carries aarch64 inline
  # asm that requires the fullfp16 target feature, which that runner's
  # baseline lacks ("instruction requires: fullfp16"). Apple Silicon
  # includes fullfp16 and runs the candle tests. ~keep
  gliner_features=(--features "candle,ort-dynamic")
  if [ "$(uname -s)" = "Linux" ] && [ "$(uname -m)" = "aarch64" ]; then
    echo "Dropping the candle feature on Linux aarch64 (gemm-f16 needs fullfp16)"
    gliner_features=(--features ort-dynamic)
  fi
  RUST_BACKTRACE=full cargo test --locked --no-fail-fast -p xberg-gliner \
    ${gliner_features[@]+"${gliner_features[@]}"} \
    --all-targets --verbose || red=1

  exit "$red"
} 2>&1 | tee "$TEST_LOG"; then
  echo "=== Test execution failed ==="
  echo "Failed tests and build errors:"
  grep -aE '^test .* FAILED$|^error(\[|:)' "$TEST_LOG" | sort -u | head -n 200 || true
  echo "Last 50 lines of test output:"
  tail -n 50 "$TEST_LOG"
  echo ""
  echo "Collecting diagnostic information..."
  echo "Disk space:"
  df -h . || du -h . 2>/dev/null | head -1
  echo "Cargo environment:"
  cargo --version
  rustc --version
  rm -f "$TEST_LOG"
  exit 1
fi

rm -f "$TEST_LOG"

echo "=== Tests complete ==="

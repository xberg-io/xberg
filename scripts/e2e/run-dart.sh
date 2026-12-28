#!/usr/bin/env bash
# Run the generated Dart suite, optionally collecting managed Xberg line coverage.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../e2e/dart"
for dir in docx html json pdf text xlsx images; do
  test -L "$dir" || ln -sf "../../test_documents/$dir" "$dir"
done

native_dir="$PWD/../../target/release"
export DYLD_FALLBACK_LIBRARY_PATH="$native_dir"
export LD_LIBRARY_PATH="$native_dir"
export FRB_DART_LOAD_EXTERNAL_LIBRARY_NATIVE_LIB_DIR="$native_dir"
dart pub get

args=(--concurrency=1)
if [[ -n "${XBERG_DART_BINDING_COVERAGE:-}" ]]; then
  args+=("--coverage-path=$XBERG_DART_BINDING_COVERAGE" '--coverage-package=^xberg$')
fi
exec dart test "${args[@]}"

#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$root/e2e/dart"
for dir in docx html json pdf text xlsx images; do
  test -L "$dir" || ln -sf "../../test_documents/$dir" "$dir"
done
export DYLD_FALLBACK_LIBRARY_PATH="$PWD/../../target/release"
export LD_LIBRARY_PATH="$PWD/../../target/release"
export FRB_DART_LOAD_EXTERNAL_LIBRARY_NATIVE_LIB_DIR="$PWD/../../target/release"
dart pub get
report_args=()
if [[ -n ${XBERG_E2E_TEST_REPORT:-} ]]; then
  report_args=(--file-reporter "json:$XBERG_E2E_TEST_REPORT")
fi
exec dart test --concurrency=1 "${report_args[@]}"

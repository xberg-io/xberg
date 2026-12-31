#!/usr/bin/env bash
set -euo pipefail

report=${1:?Dart JSON report path required}
mise run dart:setup
(
  cd packages/dart
  dart pub get
)
cargo build --release -p xberg-dart
bash scripts/e2e/build-mock-server.sh
cd e2e/dart
for dir in docx html json pdf text xlsx images; do
  test -L "$dir" || ln -sf "../../test_documents/$dir" "$dir"
done
export DYLD_FALLBACK_LIBRARY_PATH="$PWD/../../target/release"
export LD_LIBRARY_PATH="$PWD/../../target/release"
export FRB_DART_LOAD_EXTERNAL_LIBRARY_NATIVE_LIB_DIR="$PWD/../../target/release"
dart pub get
dart test --concurrency=1 --file-reporter "json:$report"

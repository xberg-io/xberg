#!/usr/bin/env bash
# Build the FFI library and run the Zig suite against the actual Cargo artifact.
set -euo pipefail

suite="${1:-}"
if [[ "$suite" != package && "$suite" != e2e ]]; then
  echo "usage: $0 package|e2e" >&2
  exit 2
fi

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo_root"
# This wrapper stages the final Cargo artifact below. A build-hook alias would
# conflict with the independent runtime snapshot installed by that staging.
unset ALEF_FFI_ARTIFACT_DIR
library="$(cargo build --release -p xberg-ffi --message-format=json-render-diagnostics | python3 -c '
import json
import sys
from pathlib import Path

shared_names = {"libxberg_ffi.so", "libxberg_ffi.dylib", "xberg_ffi.dll"}
artifacts = {
    Path(filename)
    for line in sys.stdin
    if (event := json.loads(line)).get("reason") == "compiler-artifact"
    and event["target"]["name"] == "xberg_ffi"
    and "cdylib" in event["target"]["crate_types"]
    for filename in event["filenames"]
    if Path(filename).name in shared_names
}
if len(artifacts) != 1:
    sys.exit(f"Expected exactly one xberg-ffi shared library from Cargo, found {sorted(artifacts)}")
print(next(iter(artifacts)).absolute().as_posix())
')"
ffi_path="$(dirname -- "$library")"
ffi_include="$repo_root/crates/xberg-ffi/include"
if [[ "$(uname -s)" == Linux && "$library" == *.so ]]; then
  bash scripts/ci/stage-ffi-soname.sh --artifact "$library" "$ffi_include/xberg.h"
  export LD_LIBRARY_PATH="$ffi_path${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi

if [[ "$suite" == package ]]; then
  cd packages/zig
  exec zig build test "-Dffi_path=$ffi_path" "-Dffi_include_path=$ffi_include"
fi

cd e2e/zig
# Generated E2E cases open their fixture inputs relative to this directory.
for dir in docx html json pdf text xlsx images; do
  test -L "$dir" || ln -sf "../../test_documents/$dir" "$dir"
done
exec bash "$repo_root/scripts/e2e/run-with-mock-server.sh" \
  zig build test "-Dffi_path=$ffi_path" "-Dffi_include_path=$ffi_include"

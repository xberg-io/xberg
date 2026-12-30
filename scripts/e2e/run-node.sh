#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$root/e2e/node"

if [[ -n ${XBERG_E2E_TEST_REPORT:-} ]]; then
  exec pnpm test --reporter=default --reporter=json --outputFile.json="$XBERG_E2E_TEST_REPORT"
fi
exec pnpm test

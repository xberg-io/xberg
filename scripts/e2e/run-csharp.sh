#!/usr/bin/env bash
set -euo pipefail

report=${XBERG_E2E_TEST_REPORT:-}
if [[ -z $report ]]; then
  exec dotnet test e2e/csharp
fi

exec dotnet test e2e/csharp --logger "trx;LogFileName=$(basename "$report")" --results-directory "$(dirname "$report")"

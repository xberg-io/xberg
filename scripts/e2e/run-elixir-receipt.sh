#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$root/e2e/elixir"
for dir in docx html json pdf text xlsx images; do
  test -L "$dir" || ln -sf "../../test_documents/$dir" "$dir"
done
export XBERG_BUILD=1
if [[ -z ${XBERG_ELIXIR_E2E_REPORT:-} ]]; then
  exec mix test
fi

exec elixir -r "$root/scripts/e2e/elixir_receipt_formatter.exs" -S mix test \
  --formatter ExUnit.CLIFormatter --formatter Xberg.E2EReceiptFormatter

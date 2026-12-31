#!/usr/bin/env bash
set -euo pipefail

export XBERG_ELIXIR_E2E_REPORT=${1:?Elixir receipt path required}
root=$PWD
bash scripts/e2e/build-mock-server.sh
(
  cd packages/elixir
  XBERG_BUILD=1 mix deps.get
  XBERG_BUILD=1 mix compile
)
cd e2e/elixir
XBERG_BUILD=1 mix deps.get
for dir in docx html json pdf text xlsx images; do
  test -L "$dir" || ln -sf "../../test_documents/$dir" "$dir"
done
XBERG_BUILD=1 elixir -r "$root/scripts/e2e/elixir_receipt_formatter.exs" -S mix test \
  --formatter ExUnit.CLIFormatter --formatter Xberg.E2EReceiptFormatter

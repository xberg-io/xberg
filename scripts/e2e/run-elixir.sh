#!/usr/bin/env bash
# Run the generated Elixir suite, optionally collecting managed Xberg line coverage.
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo/e2e/elixir"
for dir in docx html json pdf text xlsx images; do
  test -L "$dir" || ln -sf "../../test_documents/$dir" "$dir"
done

export XBERG_BUILD=1
if [[ -n "${XBERG_ELIXIR_BINDING_COVERAGE:-}" ]]; then
  export MIX_ENV=test
  exec elixir "$repo/scripts/e2e/elixir-binding-coverage.exs"
fi
exec mix test

#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$root/e2e/python"

clear_test=tests/test_renderer_management.py::test_renderers_clear

# Clearing the process-global registry would leave later renderer tests empty. ~keep
suite_status=0
uv run --no-sync python -m pytest tests/ ../../packages/python/tests/test_ocr_callback_exceptions.py \
  -q --deselect="$clear_test" || suite_status=$?

clear_status=0
clear_output=$(uv run --no-sync python -m pytest "$clear_test" -v --color=no 2>&1) ||
  clear_status=$?
printf '%s\n' "$clear_output"

if ((clear_status == 0)) && ! awk -v node="$clear_test" '
  /^(collecting \.\.\. )?collected 1 item\r?$/ { collections++ }
  $1 == node && $2 == "PASSED" { passes++ }
  END { exit !(collections == 1 && passes == 1) }
' <<<"$clear_output"; then
  printf '%s\n' 'Expected exactly one collected and passing isolated Python renderer clear test.' >&2
  clear_status=1
fi

if ((suite_status != 0)); then
  exit "$suite_status"
fi
exit "$clear_status"

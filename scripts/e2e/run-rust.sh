#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$root/e2e/rust"

# Clearing the process-global registry would leave the renderer list test empty. ~keep
suite_status=0
# Alef relays the streams separately; keep Cargo headers and libtest receipts ordered. ~keep
cargo test -- --exact --skip test_renderers_clear 2>&1 || suite_status=$?

clear_status=0
clear_output=$(cargo test --test renderer_management_test test_renderers_clear -- --exact --color never 2>&1) ||
  clear_status=$?
printf '%s\n' "$clear_output"

if ((clear_status == 0)) && ! awk '
  /^test test_renderers_clear \.\.\. ok\r?$/ { passes++ }
  /^test result: ok\. 1 passed; 0 failed;/ { summaries++ }
  END { exit !(passes == 1 && summaries == 1) }
' <<<"$clear_output"; then
  printf '%s\n' 'Expected exactly one passing isolated Rust renderer clear test.' >&2
  clear_status=1
fi

if ((suite_status != 0)); then
  exit "$suite_status"
fi
exit "$clear_status"

#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin"
cat >"$work/bin/cargo" <<'STUB'
#!/usr/bin/env bash
set -eu
names=(
  regression_pages_match_their_markdown_snapshots
  tax_band_values_appear_only_in_the_table_on_the_six_irs_pages
  input_checks::write_mode_refuses_a_missing_page_before_writing
  input_checks::a_new_native_test
)
if [[ " $* " == *' --list '* ]]; then
  case "$CASE" in
  absent) names[0]=unrelated ;;
  duplicate) names[3]="${names[0]}" ;;
  empty) names=() ;;
  esac
  printf '%s\n' list >>"$CALLS"
  if [[ "${#names[@]}" -ne 0 ]]; then
    printf '%s: test\n' "${names[@]}"
  fi
  printf '%s tests, 0 benchmarks\n' "${#names[@]}"
  exit 0
fi
printf '%s\n' run >>"$CALLS"
printf 'running 4 tests\n'
case "$CASE" in
stray) names[3]=uncollected ;;
esac
for name in "${names[@]}"; do
  result=ok
  annotation=
  if [[ "$name" == input_checks::write_mode_refuses_a_missing_page_before_writing ]]; then
    annotation=' - should panic'
  fi
  if [[ "$name" == "${names[0]}" && "$CASE" == red ]] ||
    [[ -n "$annotation" && "$CASE" == panic-red ]]; then
    result=FAILED
  fi
  printf 'test %s%s ... %s\n' "$name" "$annotation" "$result"
done
if [[ "$CASE" == red || "$CASE" == panic-red ]]; then
  printf 'test result: FAILED. 3 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n'
  exit 101
fi
printf 'test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n'
STUB
chmod +x "$work/bin/cargo"

check() {
  local scenario="$1" expected_status="$2" expected_calls="$3" evidence="$4"
  local status=0 output
  : >"$work/calls"
  output="$(PATH="$work/bin:$PATH" CASE="$scenario" CALLS="$work/calls" \
    bash scripts/ci/rust/run-focused-pr-tests.sh pdf-regression-pages 2>&1)" || status=$?
  if [[ "$status" -ne "$expected_status" ]] ||
    [[ "$(wc -l <"$work/calls" | tr -d '[:space:]')" != "$expected_calls" ]] ||
    ! grep -Fq "$evidence" <<<"$output"; then
    printf 'Unexpected inventory control result: %s (status %s)\n%s\n' "$scenario" "$status" "$output" >&2
    exit 1
  fi
}

check green 0 2 'Focused pdf-regression-pages suite passed 4 exact tests'
check red 101 2 'Regression page inventory: 4 collected, 3 passed, 1 failed'
check panic-red 101 2 'Regression page inventory: 4 collected, 3 passed, 1 failed'
check absent 1 1 'Required regression page test not collected'
check duplicate 1 1 'Invalid or duplicate regression page test inventory'
check empty 1 1 'Invalid or duplicate regression page test inventory'
check stray 1 2 'Regression page execution did not match the collected test inventory'
printf 'Regression page inventory controls passed (7 scenarios)\n'

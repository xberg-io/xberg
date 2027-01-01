#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 2 || $1 != --coverprofile ]]; then
  printf 'usage: %s --coverprofile <path-or-empty>\n' "$0" >&2
  exit 2
fi

profile=$2
if [[ -n $profile && $profile != /* ]]; then
  profile="$PWD/$profile"
fi
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo_root/e2e/go"

run_suite() {
  local report=${XBERG_E2E_TEST_REPORT:-}
  local -a args=(./... -count=1 -skip '^Test_RenderersClear$' "$@")
  if [[ -z $report ]]; then
    go test "${args[@]}"
  else
    local outcome=0
    go test -json "${args[@]}" >"$report" || outcome=$?
    if ((outcome != 0)); then
      cat "$report"
    fi
    return "$outcome"
  fi
}

# Clearing renderers changes the process-global registry for all subsequent tests.
if [[ -z $profile ]]; then
  status=0
  run_suite || status=$?
  go test ./... -count=1 -run '^Test_RenderersClear$' || {
    rc=$?
    ((status != 0)) || status=$rc
  }
  exit "$status"
fi

scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
coverpkg=github.com/xberg-io/xberg/packages/go/v2
status=0
run_suite -coverpkg="$coverpkg" -coverprofile="$scratch/suite" || status=$?
go test ./... -count=1 -run '^Test_RenderersClear$' \
  -coverpkg="$coverpkg" -coverprofile="$scratch/clear" || {
    rc=$?
    ((status != 0)) || status=$rc
  }

if [[ ! -s $scratch/suite || ! -s $scratch/clear ]]; then
  echo "Missing Go coverage profile from an E2E process" >&2
  exit 1
fi
python3 - "$scratch/suite" "$scratch/clear" "$scratch/merged" <<'PY'
import re
import sys

pattern = re.compile(r"(.+:\d+\.\d+,\d+\.\d+) (\d+) (\d+)")


def read_profile(path):
    with open(path, encoding="utf-8") as source:
        mode = source.readline().strip()
        if mode not in {"mode: set", "mode: count", "mode: atomic"}:
            raise SystemExit(f"Invalid Go coverage mode: {mode}")
        blocks = {}
        for line in source:
            match = pattern.fullmatch(line.strip())
            if not match:
                raise SystemExit("Invalid Go coverage block")
            location, statements, count = match.groups()
            statements, count = int(statements), int(count)
            if mode == "mode: set" and count > 1:
                raise SystemExit("Invalid set-mode coverage count")
            previous = blocks.get(location)
            if previous is not None:
                if previous[0] != statements:
                    raise SystemExit("Inconsistent Go coverage block size")
                count = previous[1] | count if mode == "mode: set" else previous[1] + count
            blocks[location] = (statements, count)
        if not blocks:
            raise SystemExit("Empty Go coverage profile")
        return mode, blocks


mode, suite = read_profile(sys.argv[1])
other_mode, clear = read_profile(sys.argv[2])
if mode != other_mode or suite.keys() != clear.keys():
    raise SystemExit("Go coverage modes or block ranges differ")
with open(sys.argv[3], "w", encoding="utf-8") as output:
    print(mode, file=output)
    for location, (statements, count) in sorted(suite.items()):
        other_statements, other_count = clear[location]
        if statements != other_statements:
            raise SystemExit("Go coverage block sizes differ")
        count = count | other_count if mode == "mode: set" else count + other_count
        print(f"{location} {statements} {count}", file=output)
PY
mv "$scratch/merged" "$profile"
exit "$status"

#!/usr/bin/env bash
# Proves the shard partition of the xberg integration-test targets: for each shard count given,
# every shard is non-empty, no target lands in two shards and the union is the full target list.
# Reads `cargo metadata` only; nothing is compiled.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="${REPO_ROOT:-$(cd "$SCRIPT_DIR/../../.." && pwd)}"
# shellcheck source=scripts/ci/rust/test-shards.sh
source "$SCRIPT_DIR/test-shards.sh"

if [ "$#" -eq 0 ]; then
  echo "usage: check-test-shards.sh <shard-count>..." >&2
  exit 2
fi

cd "$REPO_ROOT"
all="$(cargo metadata --no-deps --format-version 1 |
  jq -r '.packages[] | select(.name == "xberg") | .targets[] | select(.kind | index("test")) | .name' |
  LC_ALL=C sort -u)"
total="$(printf '%s\n' "$all" | awk 'NF { n++ } END { print n + 0 }')"
if [ "$total" -eq 0 ]; then
  echo "ERROR: no integration-test targets found for xberg" >&2
  exit 1
fi
echo "xberg integration-test targets: $total"

for count in "$@"; do
  merged=""
  sum=0
  i=0
  while [ "$i" -lt "$count" ]; do
    part="$(printf '%s\n' "$all" | select_test_shard "$i/$count")"
    size="$(printf '%s' "$part" | awk 'NF { n++ } END { print n + 0 }')"
    echo "shard $i/$count: $size targets"
    if [ "$size" -eq 0 ]; then
      echo "ERROR: shard $i/$count selects no integration-test targets" >&2
      exit 1
    fi
    sum=$((sum + size))
    merged="$merged$part"$'\n'
    i=$((i + 1))
  done
  if [ "$sum" -ne "$total" ]; then
    echo "ERROR: $count shards select $sum targets, expected $total" >&2
    exit 1
  fi
  if [ "$(printf '%s' "$merged" | LC_ALL=C sort -u | awk 'NF' | diff - <(printf '%s\n' "$all") | wc -l | tr -d ' ')" -ne 0 ]; then
    echo "ERROR: the union of $count shards differs from the full target list or repeats a target" >&2
    exit 1
  fi
  echo "ok: $count shards cover all $total targets exactly once"
done

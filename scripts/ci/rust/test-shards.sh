#!/usr/bin/env bash
# Shared selection logic for the sharded Rust unit-test legs (run-unit-tests.sh) and the
# coverage check (check-test-shards.sh). Both must use the same function, otherwise the
# exact-cover proof would describe a different partition than the one CI executes.

# Succeeds when the "<index>/<count>" spec is valid, setting nothing; prints the reason otherwise.
validate_test_shard() {
  local spec="$1"
  if ! [[ "$spec" =~ ^([0-9]+)/([1-9][0-9]*)$ ]]; then
    echo "XBERG_TEST_SHARD must be <index>/<count> with count >= 1, got '$spec'" >&2
    return 1
  fi
  if [ "${BASH_REMATCH[1]}" -ge "${BASH_REMATCH[2]}" ]; then
    echo "XBERG_TEST_SHARD index must be below the count, got '$spec'" >&2
    return 1
  fi
}

# Reads target names on stdin, one per line, and prints shard <index> of <count>: the names at
# positions index, index+count, ... of the C-locale sorted, de-duplicated list. Round-robin keeps
# the shards balanced because the slow binaries (pdf_*, ocr_*) are not clustered by name.
select_test_shard() {
  local spec="$1"
  validate_test_shard "$spec" || return 1
  LC_ALL=C sort -u | awk -v index_="${spec%/*}" -v count="${spec#*/}" '(NR - 1) % count == index_'
}

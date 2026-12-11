#!/usr/bin/env bash
# Interleaved A/B peak-RSS comparison of two xberg binaries on a list of fixtures.
#
# usage: ab-rss.sh [-n ROUNDS] [-o OUT.tsv] A_BINARY B_BINARY FILE [FILE...]
#
# Runs one discarded warmup per binary and file, then ROUNDS (default 5) rounds of A,B (B,A on
# even rounds) for every file, and prints the median peak RSS in KiB per side. Peak RSS is the
# `Maximum resident set size` of `/usr/bin/time -l` (macOS, bytes) or `-v` (GNU, KiB).
# Equal binary hashes void the comparison; set AB_RSS_ALLOW_SAME_BINARY=1 to run A against A and
# measure the noise band. Peak RSS of a file-backed mapping depends on which file the binary runs
# from, so two byte-identical copies read apart (#4075). Every run therefore also measures a byte copy
# of A (side N) and reports its delta against A as null_pct; a delta within the null band is marked
# noise instead of a change. Build each side with its own CARGO_TARGET_DIR and compile nothing else
# while this runs.
set -euo pipefail

rounds=5
out=""
while getopts "n:o:" opt; do
  case "$opt" in
  n) rounds="$OPTARG" ;;
  o) out="$OPTARG" ;;
  *)
    echo "usage: $0 [-n ROUNDS] [-o OUT.tsv] A_BINARY B_BINARY FILE [FILE...]" >&2
    exit 2
    ;;
  esac
done
shift $((OPTIND - 1))

if [ "$#" -lt 3 ]; then
  echo "usage: $0 [-n ROUNDS] [-o OUT.tsv] A_BINARY B_BINARY FILE [FILE...]" >&2
  exit 2
fi
case "$rounds" in '' | *[!0-9]* | 0)
  echo "ROUNDS must be a positive integer: $rounds" >&2
  exit 2
  ;;
esac

bin_a="$1"
bin_b="$2"
shift 2

for bin in "$bin_a" "$bin_b"; do
  [ -x "$bin" ] || {
    echo "not an executable file: $bin" >&2
    exit 2
  }
done
for file in "$@"; do
  [ -f "$file" ] || {
    echo "fixture does not exist: $file" >&2
    exit 2
  }
done

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

hash_a="$(sha256 "$bin_a")"
hash_b="$(sha256 "$bin_b")"
if [ "$hash_a" = "$hash_b" ]; then
  echo "A and B have the same sha256 ($hash_a); the A/B is void." >&2
  [ "${AB_RSS_ALLOW_SAME_BINARY:-}" = "1" ] || exit 1
  echo "AB_RSS_ALLOW_SAME_BINARY=1: continuing as a noise-band run" >&2
fi

if /usr/bin/time -l true >/dev/null 2>&1; then
  time_mode=bsd
elif /usr/bin/time -v true >/dev/null 2>&1; then
  time_mode=gnu
else
  echo "/usr/bin/time supports neither -l nor -v" >&2
  exit 2
fi

# Prints peak RSS in KiB for one extraction, or fails when it cannot be parsed or the extraction fails.
peak_kib() {
  local bin="$1" file="$2" log stdout_file status rss
  log="$(mktemp)"
  stdout_file="$(mktemp)"
  status=0
  if [ "$time_mode" = bsd ]; then
    /usr/bin/time -l "$bin" extract --no-cache true "$file" >"$stdout_file" 2>"$log" || status=$?
    rss="$(awk '/maximum resident set size/ { print int($1 / 1024) }' "$log")"
  else
    /usr/bin/time -v "$bin" extract --no-cache true "$file" >"$stdout_file" 2>"$log" || status=$?
    rss="$(awk -F': ' '/Maximum resident set size/ { print $2 }' "$log")"
  fi
  if [ "$status" -ne 0 ]; then
    echo "extraction failed (exit $status): $bin $file" >&2
    tail -n 5 "$log" >&2
    rm -f "$log" "$stdout_file"
    return 1
  fi
  if [ ! -s "$stdout_file" ]; then
    echo "extraction produced no output (exit 0): $bin $file" >&2
    rm -f "$log" "$stdout_file"
    return 1
  fi
  rm -f "$log" "$stdout_file"
  case "$rss" in '' | *[!0-9]*)
    echo "could not parse peak RSS for $bin $file" >&2
    return 1
    ;;
  esac
  echo "$rss"
}

median() {
  sort -n | awk '{ v[NR] = $1 } END { if (NR == 0) exit 1; print (NR % 2) ? v[(NR + 1) / 2] : int((v[NR / 2] + v[NR / 2 + 1]) / 2) }'
}

# One malloc arena per process on both allocators: MallocMaxMagazines is libmalloc (macOS) only,
# MALLOC_ARENA_MAX is its glibc counterpart.
export MallocMaxMagazines=1 MALLOC_ARENA_MAX=1
rows="$(mktemp)"
null_dir="$(mktemp -d)"
trap 'rm -rf "$rows" "$null_dir"' EXIT
bin_n="$null_dir/null_copy"
cp "$bin_a" "$bin_n"

for file in "$@"; do
  peak_kib "$bin_a" "$file" >/dev/null
  peak_kib "$bin_b" "$file" >/dev/null
  peak_kib "$bin_n" "$file" >/dev/null
done

for round in $(seq 1 "$rounds"); do
  for file in "$@"; do
    if [ $((round % 2)) -eq 1 ]; then
      a="$(peak_kib "$bin_a" "$file")"
      b="$(peak_kib "$bin_b" "$file")"
      n="$(peak_kib "$bin_n" "$file")"
    else
      n="$(peak_kib "$bin_n" "$file")"
      b="$(peak_kib "$bin_b" "$file")"
      a="$(peak_kib "$bin_a" "$file")"
    fi
    printf '%s\t%s\tA\t%s\n%s\t%s\tB\t%s\n%s\t%s\tN\t%s\n' \
      "$file" "$round" "$a" "$file" "$round" "$b" "$file" "$round" "$n" >>"$rows"
  done
done

expected=$(($# * rounds * 3))
actual="$(wc -l <"$rows" | tr -d ' ')"
[ "$actual" -eq "$expected" ] || {
  echo "expected $expected measurements, recorded $actual" >&2
  exit 1
}

[ -z "$out" ] || {
  printf 'file\tround\tside\tpeak_kib\n' >"$out"
  cat "$rows" >>"$out"
}

printf 'A=%s\nB=%s\nrounds=%s\n' "$hash_a" "$hash_b" "$rounds"
printf '%-60s %12s %12s %9s %9s  %s\n' file median_A_KiB median_B_KiB delta_pct null_pct verdict
for file in "$@"; do
  ma="$(FILE="$file" awk -F'\t' '$1 == ENVIRON["FILE"] && $3 == "A" { print $4 }' "$rows" | median)"
  mb="$(FILE="$file" awk -F'\t' '$1 == ENVIRON["FILE"] && $3 == "B" { print $4 }' "$rows" | median)"
  mn="$(FILE="$file" awk -F'\t' '$1 == ENVIRON["FILE"] && $3 == "N" { print $4 }' "$rows" | median)"
  delta="$(awk -v a="$ma" -v b="$mb" 'BEGIN { printf "%+.1f", (b - a) * 100 / a }')"
  null="$(awk -v a="$ma" -v n="$mn" 'BEGIN { printf "%+.1f", (n - a) * 100 / a }')"
  verdict="$(awk -v d="$delta" -v n="$null" 'BEGIN { if (d < 0) d = -d; if (n < 0) n = -n; print (d <= n) ? "noise" : "change" }')"
  printf '%-60s %12s %12s %9s %9s  %s\n' "$file" "$ma" "$mb" "$delta" "$null" "$verdict"
done

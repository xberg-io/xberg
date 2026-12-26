#!/usr/bin/env bash
# Measure `xberg serve` resident memory and throughput under concurrent /v2/extract requests, to
# compare allocator settings (glibc default, MALLOC_ARENA_MAX=N, jemalloc via LD_PRELOAD).
#
# usage: allocator-serve-bench.sh <label> [NAME=VALUE ...]
#   <label>       names the run in the output and the per-run cache and log files
#   NAME=VALUE    environment for the server process, e.g. MALLOC_ARENA_MAX=2 or
#                 LD_PRELOAD=/usr/local/lib/libjemalloc.so MALLOC_CONF=background_thread:true
#
# Environment:
#   XBERG_BIN   server binary (default: xberg on PATH)
#   CORPUS_DIR  directory of documents posted to /v2/extract (required)
#   PORT        listen port (default 8000)
#   ROUNDS      passes over the corpus (default 4)
#   PAR         concurrent requests (default 8)
#   WORK_DIR    scratch directory for the cache and server log (default: a new temp directory)
#
# Prints RSS, peak RSS (VmHWM) and thread count after each round and after 10 idle seconds,
# plus the success and failure counts and the wall time of the request phase. Linux only
# (reads /proc). Run each configuration on the same corpus and host; compare idle RSS, peak
# RSS and wall time.
set -euo pipefail

if [ $# -lt 1 ]; then
  echo "usage: $0 <label> [NAME=VALUE ...]" >&2
  exit 2
fi
label=$1
shift

XBERG_BIN="${XBERG_BIN:-xberg}"
PORT="${PORT:-8000}"
ROUNDS="${ROUNDS:-4}"
PAR="${PAR:-8}"
: "${CORPUS_DIR:?CORPUS_DIR must name a directory of documents}"
WORK_DIR="${WORK_DIR:-$(mktemp -d)}"

if [ -z "$(ls -A "$CORPUS_DIR")" ]; then
  echo "error: $CORPUS_DIR is empty" >&2
  exit 1
fi
mkdir -p "$WORK_DIR"

env "$@" XBERG_CACHE_DIR="$WORK_DIR/cache-$label" "$XBERG_BIN" serve -H 127.0.0.1 -p "$PORT" \
  >"$WORK_DIR/server-$label.log" 2>&1 &
pid=$!
trap 'kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true' EXIT

for _ in $(seq 1 100); do
  curl -sf "http://127.0.0.1:$PORT/health" >/dev/null && break
  sleep 0.2
done
curl -sf "http://127.0.0.1:$PORT/health" >/dev/null || {
  echo "error: server did not become healthy; see $WORK_DIR/server-$label.log" >&2
  exit 1
}

rss() {
  awk '/VmRSS/{r=$2} /VmHWM/{h=$2} /Threads/{t=$2} END{printf "rss_mb=%.0f hwm_mb=%.0f threads=%d", r/1024, h/1024, t}' "/proc/$pid/status"
}

echo "$label start $(rss)"
start=$(date +%s.%N)
ok=0
fail=0
for round in $(seq 1 "$ROUNDS"); do
  codes=$(find "$CORPUS_DIR" -maxdepth 1 -type f -print0 |
    xargs -0 -P "$PAR" -I{} curl -s -o /dev/null -w '%{http_code}\n' \
      -F "files=@{}" -F 'config={"use_cache":false}' "http://127.0.0.1:$PORT/v2/extract")
  ok=$((ok + $(echo "$codes" | grep -c '^200$' || true)))
  fail=$((fail + $(echo "$codes" | grep -vc '^200$' || true)))
  echo "$label round$round $(rss)"
done
end=$(date +%s.%N)
sleep 10
echo "$label idle10s $(rss) ok=$ok fail=$fail wall_s=$(echo "$end - $start" | bc)"

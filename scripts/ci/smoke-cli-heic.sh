#!/usr/bin/env bash
# Decode synthetic 64x64 HEIC and AVIF fixtures with a staged CLI release binary,
# and verify a truncated HEIC is rejected, proving pure-Rust heifer support is compiled
# in and works in the shipped artifact without any external codec library.
set -euo pipefail

stage="${1:?usage: smoke-cli-heic.sh <staged-cli-directory>}"

log() { echo "smoke-cli-heic: $*" >&2; }
die() {
  log "$*"
  exit 1
}

[ -d "$stage" ] || die "no staged CLI directory at $stage"
stage="$(cd -- "$stage" && pwd)"
if [ -x "$stage/xberg" ]; then
  xberg="$stage/xberg"
elif [ -x "$stage/xberg.exe" ]; then
  xberg="$stage/xberg.exe"
else
  die "no executable xberg binary in $stage"
fi

if command -v python3 >/dev/null 2>&1; then
  py=python3
elif command -v python >/dev/null 2>&1; then
  py=python
else
  die "python3 or python is required"
fi

workdir="$(mktemp -d)"
[ -n "$workdir" ] && [ -d "$workdir" ] || exit 90
trap 'rm -rf "$workdir"' EXIT

"$py" - "$workdir" <<'PY' || die "failed to materialize synthetic HEIC/AVIF smoke fixtures"
import base64
import hashlib
import pathlib
import sys

out = pathlib.Path(sys.argv[1])
fixtures = {
    "synthetic.heic": (
        "4fc4171ff78864c8d0bfdd52af01eb8f30020a636132c037a4ac9c172cfb85cc",
        "AAAAHGZ0eXBoZWljAAAAAG1pZjFoZWljbWlhZgAAAT9tZXRhAAAAAAAAACFoZGxyAAAAAAAAAABw"
        "aWN0AAAAAAAAAAAAAAAAAAAAACJpbG9jAAAAAERAAAEAAQAAAAABYwABAAAAAAAAAIEAAAAjaWlu"
        "ZgAAAAAAAQAAABVpbmZlAgAAAAABAABodmMxAAAAAA5waXRtAAAAAAABAAAAv2lwcnAAAAChaXBj"
        "bwAAAHVodmNDAQNwAAAAkAAAAAAAHvAA/P34+AAADwNgAAEAGEABDAH//wNwAAADAJAAAAMAAAMA"
        "HroCQGEAAQAoQgEBA3AAAAMAkAAAAwAAAwAeoCCBBZbqSSmubAgAAAMAyAAAAwAIQGIAAQAHRAHB"
        "crAiQAAAABRpc3BlAAAAAAAAAEAAAABAAAAAEHBpeGkAAAAAAwgICAAAABZpcG1hAAAAAAAAAAEA"
        "AQOBAgMAAACJbWRhdAAAAH0oAa8E+O3qDxiIn5lOBrNoIfnW8X9OxZ/FeGfTj6Kf27SKDCWFRft/"
        "kzYxatp+FjGdrNeoNgJsDob2S0VmQHcOcic97oS4/gynweYEpIgolcphZOSUOXj//0WUk+ho32pW"
        "b1tkjTfxpx4Q9AH+CJ29BF/83gwWyjO1XDe/wA==",
    ),
    "synthetic.avif": (
        "43b824636e65ec008ad692dff3c3f0391aca73d554ec598c274dd217cf3e1239",
        "AAAAHGZ0eXBhdmlmAAAAAG1pZjFhdmlmbWlhZgAAANZtZXRhAAAAAAAAACFoZGxyAAAAAAAAAABw"
        "aWN0AAAAAAAAAAAAAAAAAAAAACJpbG9jAAAAAERAAAEAAQAAAAAA+gABAAAAAAAAAEMAAAAjaWlu"
        "ZgAAAAAAAQAAABVpbmZlAgAAAAABAABhdjAxAAAAAA5waXRtAAAAAAABAAAAVmlwcnAAAAA4aXBj"
        "bwAAAAxhdjFDgQAMAAAAABRpc3BlAAAAAAAAAEAAAABAAAAAEHBpeGkAAAAAAwgICAAAABZpcG1h"
        "AAAAAAAAAAEAAQOBAgMAAABLbWRhdBIACgYYFX/9oQgyNxPHh4ZlAYYYfhUAAADCEPeSAl1aM8xc"
        "sQiHGbOPGGBKDEnuOfPlWlqfToze2cihQM+GNhqH9kA=",
    ),
}
for name, (expected_sha, b64) in fixtures.items():
    data = base64.b64decode(b64)
    assert hashlib.sha256(data).hexdigest() == expected_sha, name
    (out / name).write_bytes(data)
(out / "truncated.heic").write_bytes(base64.b64decode(fixtures["synthetic.heic"][1])[:256])
PY

run_xberg() {
  local label="$1"
  local target="$2"
  env -u DYLD_LIBRARY_PATH -u DYLD_FALLBACK_LIBRARY_PATH -u LD_LIBRARY_PATH \
    XBERG_CACHE_DIR="$workdir/$label-cache" \
    "$xberg" extract "$target" --ocr false --format json
}

for name in synthetic.heic synthetic.avif; do
  run_xberg "$name" "$workdir/$name" >"$workdir/$name.json" 2>"$workdir/$name.err" || {
    cat "$workdir/$name.err" >&2
    die "staged CLI could not decode $name"
  }
  "$py" - "$workdir/$name.json" <<'PY' || die "staged CLI did not report a 64x64 HEIF image"
import json
import sys

with open(sys.argv[1], encoding="utf-8") as handle:
    fmt = json.load(handle)["result"]["metadata"]["format"]
if fmt.get("format") != "HEIF" or fmt.get("width") != 64 or fmt.get("height") != 64:
    raise SystemExit(f"unexpected image metadata: {fmt}")
PY
done

if run_xberg truncated "$workdir/truncated.heic" >"$workdir/truncated.out" 2>&1; then
  die "truncated HEIC unexpectedly succeeded"
fi
log "decoded 64x64 HEIC and AVIF cleanly with $(basename "$xberg")"

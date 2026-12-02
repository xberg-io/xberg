#!/usr/bin/env bash
# Load the macOS PHP extension from a release archive with the job's PHP and decode
# embedded synthetic 64x64 HEIC and AVIF fixtures through heifer, so a build whose
# image support is missing or broken fails before upload. `php -n` ignores every ini,
# so no Homebrew-configured module can stand in for the archived binary.
set -euo pipefail

archive="${1:?usage: smoke-php-macos-extension.sh <php-archive.tgz>}"

log() { echo "smoke-php-macos-extension: $*" >&2; }
die() {
  log "$*"
  exit 1
}

[ -f "$archive" ] || die "archive does not exist: $archive"
command -v php >/dev/null 2>&1 || die "php is required"
command -v python3 >/dev/null 2>&1 || die "python3 is required"

workdir="$(mktemp -d)"
[ -n "$workdir" ] && [ -d "$workdir" ] || exit 90
trap 'rm -rf "$workdir"' EXIT

mkdir "$workdir/ext" "$workdir/fixtures"
tar -xzf "$archive" -C "$workdir/ext"
extension="$workdir/ext/xberg.so"
[ -f "$extension" ] || die "xberg.so is not at the archive root"

php -n -d "extension=$extension" -r 'exit(extension_loaded("xberg") ? 0 : 1);' ||
  die "PHP did not load the archived xberg.so"

python3 - "$workdir/fixtures" <<'PY' || die "failed to materialize synthetic HEIC/AVIF smoke fixtures"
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

cat >"$workdir/probe.php" <<'PHP'
<?php
[, $heic, $avif, $truncated] = $argv;
foreach ([$heic, $avif] as $path) {
    $output = \Xberg\XbergApi::extract(\Xberg\ExtractInput::fromUri($path), \Xberg\ExtractionConfig::default());
    $results = $output->getResults();
    if (count($results) !== 1 || count($output->getErrors()) !== 0 || $results[0]->getMimeType() !== 'image/png') {
        fwrite(STDERR, basename($path) . " was not decoded to an image\n");
        exit(1);
    }
    echo basename($path), " decoded\n";
}
try {
    \Xberg\XbergApi::extract(\Xberg\ExtractInput::fromUri($truncated), \Xberg\ExtractionConfig::default());
    fwrite(STDERR, "a truncated HEIC unexpectedly decoded\n");
    exit(1);
} catch (\Xberg\ParsingError $error) {
    if (!str_contains($error->getMessage(), 'Failed to decode')) {
        fwrite(STDERR, 'unexpected failure: ' . $error->getMessage() . "\n");
        exit(1);
    }
    echo "truncated HEIC rejected\n";
}
PHP

php -n -d "extension=$extension" "$workdir/probe.php" \
  "$workdir/fixtures/synthetic.heic" \
  "$workdir/fixtures/synthetic.avif" \
  "$workdir/fixtures/truncated.heic" ||
  die "the archived extension did not decode HEIC and AVIF"
log "loaded xberg.so with $(php -n -r 'echo PHP_VERSION;') and decoded HEIC and AVIF"

#!/usr/bin/env bash
# Block until the npm CLI wrapper and every platform package it lists resolve at the exact version.
#
# Usage: wait_npm_packages.sh <version>
# Env:   NPM_WAIT_ATTEMPTS (default 30), NPM_WAIT_SECONDS (default 10), NPM_BIN (default npm)
#
# The platform packages come from the published wrapper's own optionalDependencies, so the gate
# checks what an install would actually resolve, and it fails when that list is empty.
set -euo pipefail

version="${1:?usage: wait_npm_packages.sh <version>}"
attempts="${NPM_WAIT_ATTEMPTS:-30}"
pause="${NPM_WAIT_SECONDS:-10}"
npm_bin="${NPM_BIN:-npm}"
wrapper="@xberg-io/xberg-cli"

resolves() {
  [ "$("$npm_bin" view "$1@$version" version 2>/dev/null || true)" = "$version" ]
}

wait_for() {
  local spec="$1" attempt
  for ((attempt = 1; attempt <= attempts; attempt++)); do
    resolves "$spec" && return 0
    sleep "$pause"
  done
  echo "::error::$spec@$version does not resolve on npm after $attempts attempts" >&2
  return 1
}

wait_for "$wrapper"

deps=""
for ((attempt = 1; attempt <= attempts; attempt++)); do
  deps="$("$npm_bin" view "$wrapper@$version" optionalDependencies --json 2>/dev/null || true)"
  [ -n "$deps" ] && [ "$deps" != "{}" ] && break
  sleep "$pause"
done
names="$(printf '%s' "$deps" | node -e '
  let raw = "";
  process.stdin.on("data", (c) => (raw += c)).on("end", () => {
    const deps = raw.trim() ? JSON.parse(raw) : {};
    for (const [name, version] of Object.entries(deps)) console.log(`${name} ${version}`);
  });')"
[ -n "$names" ] || {
  echo "::error::$wrapper@$version lists no platform packages" >&2; exit 1
}

while read -r name pinned; do
  [ "$pinned" = "$version" ] || {
    echo "::error::$wrapper@$version pins $name at $pinned" >&2; exit 1
  }
  wait_for "$name"
  echo "$name@$version resolves"
done <<<"$names"
echo "$wrapper@$version and its platform packages resolve"

#!/usr/bin/env bash
# Installs a built Node native binding (.node file) into a clean container
# (Alpine by default) or onto the host and runs a real extraction against a known
# fixture, asserting the exact expected text comes back. See
# scripts/ci/smoke_test_node_binding.js for why a require()-only check is not
# sufficient here (same rationale as xberg-io/xberg#490 for the Python wheel).
#
# Usage: smoke-test-musl-node-binding.sh <platform-dir> [repo-root] [image|host]
# A musl binding must run in a musl image, never on the glibc runner. Pass a
# Debian image with Node (node:22-bookworm-slim) for a glibc binding, and `host`
# for macOS and Windows.
set -euo pipefail

log() { echo "smoke-test-musl-node-binding: $*" >&2; }
die() {
  log "$*"
  exit 1
}

STAGED_DIR="${1:?usage: $0 <staged-platform-dir-containing-.node-and-.so-files>}"
[ -d "$STAGED_DIR" ] || die "staged platform directory not found: $STAGED_DIR"
IMAGE="${3:-alpine:3.24.3}"
# `docker -v` rejects a relative source as a volume NAME ("includes invalid
# characters for a local volume name"), so this must be absolute before the
# mount below. Matches smoke-test-musl-python-wheel.sh, which already does it. ~keep
STAGED_DIR="$(cd "$STAGED_DIR" && pwd -P)"

REPO_ROOT="$(cd "${2:-$(dirname "${BASH_SOURCE[0]}")/../..}" && pwd -P)"
FIXTURE="$REPO_ROOT/scripts/ci/fixtures/musl-python-smoke.pdf"
PACKAGE_DIR="$REPO_ROOT/crates/xberg-node"
SMOKE_SCRIPT="$REPO_ROOT/scripts/ci/smoke_test_node_binding.js"
EXPECTED_TEXT="XBERG MUSL SMOKE 490"

[ -f "$FIXTURE" ] || die "smoke-test fixture missing: $FIXTURE"
[ -f "$PACKAGE_DIR/index.js" ] || die "napi-rs index.js missing: $PACKAGE_DIR/index.js"
[ -f "$PACKAGE_DIR/binding.cjs" ] || die "napi-rs binding.cjs missing: $PACKAGE_DIR/binding.cjs"
[ -f "$SMOKE_SCRIPT" ] || die "smoke-test script missing: $SMOKE_SCRIPT"

NODE_FILE="$(find "$STAGED_DIR" -maxdepth 1 -name '*.node' | head -n1)"
[ -n "$NODE_FILE" ] || die "no .node file found under $STAGED_DIR"

# Git Bash on Windows hands native programs POSIX paths they cannot open. ~keep
native_path() {
  if command -v cygpath >/dev/null 2>&1; then cygpath -m "$1"; else printf '%s\n' "$1"; fi
}

if [ "$IMAGE" = host ]; then
  work="$(mktemp -d)"
  trap 'rm -rf "$work"' EXIT
  cd "$work"
  archive="$(npm pack "$(native_path "$PACKAGE_DIR")" --ignore-scripts --silent)"
  platform_archive="$(npm pack "$(native_path "$STAGED_DIR")" --ignore-scripts --silent)"
  npm install --offline --ignore-scripts --no-audit --no-fund --no-save "./$archive" "./$platform_archive"
  node --input-type=module -e 'import { extract } from "@xberg-io/xberg"; if (typeof extract !== "function") process.exit(1)'
  entry="$(node -p 'require.resolve("@xberg-io/xberg")')"
  node "$(native_path "$SMOKE_SCRIPT")" "$entry" "$(native_path "$FIXTURE")" "$EXPECTED_TEXT"
  exit 0
fi

# alpine:3.24.3 matches docker/Dockerfile.musl-node's build image, so this is
# the same musl libc family the binding was cross-compiled for.
docker run --rm \
  -v "$STAGED_DIR:/native:ro" \
  -v "$FIXTURE:/fixture.pdf:ro" \
  -v "$PACKAGE_DIR:/package:ro" \
  -v "$SMOKE_SCRIPT:/smoke/smoke_test_node_binding.js:ro" \
  -e EXPECTED_TEXT="$EXPECTED_TEXT" \
  "$IMAGE" sh -euc '
    if command -v apk >/dev/null; then
    apk add --no-cache nodejs npm >/dev/null
    # Node links libstdc++ itself, so the copy already mapped wins over the $ORIGIN one
    # beside the .node. It has to be as new as the one docker/Dockerfile.musl-node built
    # against, which is the latest in the same Alpine release. ~keep
    apk add --no-cache --upgrade libstdc++ >/dev/null
    fi
    mkdir -p /smoke
    cd /smoke
    archive="$(npm pack /package --ignore-scripts --silent)"
    platform_archive="$(npm pack /native --ignore-scripts --silent)"
    npm install --offline --ignore-scripts --no-audit --no-fund --no-save "./$archive" "./$platform_archive"
    node --input-type=module -e "import { extract } from \"@xberg-io/xberg\"; if (typeof extract !== \"function\") process.exit(1)"
    entry="$(node -p "require.resolve(\"@xberg-io/xberg\")")"
    node /smoke/smoke_test_node_binding.js "$entry" /fixture.pdf "${EXPECTED_TEXT}"
  '

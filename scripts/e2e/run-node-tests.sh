#!/usr/bin/env bash

set -euo pipefail

if [[ -z "${XBERG_NODE_BINDING_COVERAGE_DIR:-}" ]]; then
  exec pnpm test
fi

# Vitest starts in e2e/node. The workspace-linked binding lives outside that
# root, and the include glob also gives unexecuted wrapper files a denominator.
exec pnpm test \
  --coverage.enabled \
  --coverage.provider=v8 \
  --coverage.allowExternal \
  --coverage.excludeAfterRemap \
  --coverage.include='../../crates/xberg-node/*.{cjs,js,mjs}' \
  --coverage.reportOnFailure \
  --coverage.reporter=json-summary \
  --coverage.reporter=lcovonly \
  --coverage.reportsDirectory="$XBERG_NODE_BINDING_COVERAGE_DIR"

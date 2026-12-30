#!/usr/bin/env bash
set -euo pipefail

unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS
if [[ "$#" == 0 ]]; then
  bash scripts/e2e/build-mock-server.sh
  wasm-pack build crates/xberg-wasm --release --target nodejs --out-dir pkg/nodejs
  node crates/xberg-wasm/scripts/fix-wasi-imports.mjs
  (cd e2e/wasm && pnpm --config.minimumReleaseAge=0 install --ignore-workspace)
elif [[ "$#" != 1 || "$1" != --installed ]]; then
  echo "Usage: $0 [--installed]" >&2
  exit 2
fi

reports=$(mktemp -d "${TMPDIR:-/tmp}/xberg-wasm-e2e.XXXXXX")
trap 'rm -rf "$reports"' EXIT
coverage=${XBERG_WASM_BINDING_COVERAGE:-${NODE_V8_COVERAGE:-}}
status=0
# Clearing empties a global registry. The ONNX-backed embedding fixture is
# covered by the WASM capability check because ONNX is unavailable on WASM.
for lane in normal clear; do
  if [[ "$lane" == normal ]]; then
    pattern='^(?!.*(renderers_clear|embed_texts):)'
  else
    pattern='renderers_clear:'
  fi
  lane_status=0
  (cd e2e/wasm && NODE_V8_COVERAGE="$coverage" pnpm --config.minimumReleaseAge=0 test \
    --testNamePattern="$pattern" --reporter=default --reporter=json \
    --outputFile.json="$reports/$lane.json") || lane_status=$?
  if [[ "$lane_status" != 0 ]]; then status="$lane_status"; fi
done

(cd e2e/wasm && NODE_V8_COVERAGE="$coverage" node ../../scripts/ci/wasm/check-embedding-capability.cjs \
  ../../fixtures/contract/embed_texts.json) || status=1

node --input-type=module - "$reports" <<'JS' || status=1
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

const counts = {};
for (const lane of ['normal', 'clear']) {
  const report = JSON.parse(readFileSync(join(process.argv[2], lane + '.json'), 'utf8'));
  const assertions = report.testResults.flatMap(suite => suite.assertionResults);
  const titles = assertions
    .filter(test => test.status === 'passed').map(test => test.title.split(':', 1)[0]);
  counts[lane] = [titles.filter(title => title === 'renderers_clear').length,
    titles.filter(title => title === 'renderers_list').length, titles.length];
  if (lane === 'normal') {
    if (process.env.XBERG_REQUIRE_WASM_CORPUS_CASE === '1') {
      const corpus = assertions.filter(test => test.title.split(':', 1)[0] === 'api_extract_uri');
      if (corpus.length !== 1 || corpus[0].status !== 'passed') {
        throw new Error('WASM corpus-backed api_extract_uri case did not pass exactly once');
      }
      console.log('WASM corpus-backed api_extract_uri case passed');
    }
    const nativeEmbedding = assertions.filter(test => test.title.split(':', 1)[0] === 'embed_texts');
    if (nativeEmbedding.length !== 1 || !['pending', 'skipped'].includes(nativeEmbedding[0].status)) {
      throw new Error('WASM native embedding fixture was not excluded exactly once');
    }
  }
}
if (counts.normal[0] !== 0 || counts.normal[1] !== 1 || counts.normal[2] <= 1 ||
    counts.clear[0] !== 1 || counts.clear[1] !== 0 || counts.clear[2] !== 1) {
  console.error('WASM renderer isolation did not exercise both expected tests');
  process.exitCode = 1;
}
JS
exit "$status"

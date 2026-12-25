#!/usr/bin/env bash
#MISE description="Test every Node integration against a locally built Node binding"
#USAGE flag "--binding-dir <dir>" env="BINDING_DIR" required=#true help="Directory holding the locally built Node binding"
# shellcheck disable=SC2154 # usage_* are set by mise from the #USAGE lines
set -euo pipefail

# shellcheck source=mise-tasks/integrations/.lib/packages.sh
. "$MISE_CONFIG_ROOT/mise-tasks/integrations/.lib/packages.sh"
binding_dir="$usage_binding_dir"
npm pkg delete optionalDependencies --prefix "$binding_dir"
# `npm test --if-present` is a SILENT no-op for a package without a test script, so a missing one fails. ~keep
tested=0
for package in "${node_test_packages[@]}"; do
  (
    cd "integrations/node/${package}"
    npm pkg set "dependencies.@xberg-io/xberg=file:${binding_dir}"
    npm install --no-audit --no-fund
    npm run lint --if-present
    npm run build --if-present
    if node -e 'process.exit((require("./package.json").scripts||{}).test?0:1)'; then
      npm test
    else
      echo "error: ${package} declares no test script -- its tests would be skipped silently" >&2
      exit 1
    fi
  )
  tested=$((tested + 1))
done
expected="${#node_test_packages[@]}"
if [ "${tested}" -ne "${expected}" ]; then
  echo "error: iterated ${tested} node packages but expected ${expected}" >&2
  exit 1
fi

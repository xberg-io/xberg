#!/usr/bin/env bash
#MISE description="Install the wasm-pack version pinned in mise.toml"
set -euo pipefail

# shellcheck source=mise-tasks/.lib/cargo-install-pinned.sh
. "$MISE_CONFIG_ROOT/mise-tasks/.lib/cargo-install-pinned.sh"
version="$(mise current github:rustwasm/wasm-pack)"
cargo_install_pinned wasm-pack wasm-pack "${version:?mise.toml pins no wasm-pack}"

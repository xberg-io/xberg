#!/usr/bin/env bash
#   ./scripts/install-system-pdfium-macos.sh                    # uses defaults: version=scripts/pdfium-version, prefix=/usr/local
#   PDFIUM_VERSION=7763 PDFIUM_CHECKSUMS_FILE=/path/to/trusted.sha256 ./scripts/install-system-pdfium-macos.sh

set -euo pipefail

# The version must equal the binding set compiled into xberg-pdfium-render
# (`crates/xberg-pdfium-render/src/lib.rs` includes `bindgen/pdfium_7678.rs`, the only one in
# the tree). Bump it only together with a regenerated binding set at the same version, and
# verify by loading the library and resolving symbols -- never by the download alone, which
# succeeds regardless. ~keep
SCRIPT_DIR="$(CDPATH="" cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
readonly SCRIPT_DIR
readonly PDFIUM_VERSION="${PDFIUM_VERSION:-$(tr -d '[:space:]' <"$SCRIPT_DIR/pdfium-version")}"
readonly PREFIX="${PREFIX:-/usr/local}"
readonly VERIFY_ARCHIVE="$SCRIPT_DIR/ci/actions/setup-onnx-runtime/verify-archive.sh"
readonly CHECKSUMS="${PDFIUM_CHECKSUMS_FILE:-$SCRIPT_DIR/pdfium-runtime-checksums.sha256}"

readonly RED='\033[0;31m'
readonly GREEN='\033[0;32m'
readonly YELLOW='\033[1;33m'
readonly NC='\033[0m'

log_info() {
  echo -e "${GREEN}[INFO]${NC} $*" >&2
}

log_warn() {
  echo -e "${YELLOW}[WARN]${NC} $*" >&2
}

log_error() {
  echo -e "${RED}[ERROR]${NC} $*" >&2
}

verify_platform() {
  local platform
  platform="$(uname -s)"
  if [[ "$platform" != "Darwin" ]]; then
    log_error "This script is for macOS only. Detected: $platform"
    exit 1
  fi
  log_info "Platform: macOS"
}

detect_arch() {
  local arch
  arch="$(uname -m)"
  case "$arch" in
  x86_64 | amd64)
    log_error "Intel macOS (x86_64) is not supported; xberg-io ships Apple Silicon (arm64) builds only"
    exit 1
    ;;
  arm64 | aarch64)
    echo "arm64"
    ;;
  *)
    log_error "Unsupported architecture: $arch"
    exit 1
    ;;
  esac
}

download_pdfium() {
  local version="$1"
  local arch="$2"
  local tmpdir="${3:?tmpdir required}"

  if [[ ! "$version" =~ ^[0-9]+$ ]]; then
    log_error "Invalid PDFium Chromium revision: $version"
    return 1
  fi

  local asset="pdfium-mac-${arch}.tgz"
  local url="https://github.com/bblanchon/pdfium-binaries/releases/download/chromium/${version}/${asset}"
  local archive="$tmpdir/${version}-${asset}"
  local extract_dir="$tmpdir/pdfium-extract"

  bash "$VERIFY_ARCHIVE" "$archive" "$CHECKSUMS" --known || return

  log_info "Downloading PDFium v${version} (${arch})..."
  log_info "URL: $url"

  if ! curl -fsSL -o "$archive" "$url"; then
    log_error "Failed to download PDFium from $url"
    log_error "Possible reasons:"
    log_error "  - Invalid version number (check https://github.com/bblanchon/pdfium-binaries/releases)"
    log_error "  - Network connectivity issue"
    log_error "  - Architecture not available for this version"
    exit 1
  fi

  bash "$VERIFY_ARCHIVE" "$archive" "$CHECKSUMS" >&2 || return

  mkdir -p "$extract_dir"
  if ! tar -xzf "$archive" -C "$extract_dir"; then
    log_error "Failed to extract PDFium archive"
    exit 1
  fi

  echo "$extract_dir"
}

setup_directories() {
  local prefix="$1"
  log_info "Setting up directories in $prefix..."

  local sudo_prefix=""
  if [[ "$EUID" -ne 0 ]]; then
    sudo_prefix="sudo"
  fi

  $sudo_prefix mkdir -p "$prefix/lib/pkgconfig"
  $sudo_prefix mkdir -p "$prefix/include/pdfium"
}

install_library() {
  local src_dir="$1"
  local prefix="$2"
  local lib_src="$src_dir/lib"

  if [[ ! -d "$lib_src" ]]; then
    log_error "PDFium lib directory not found in archive"
    log_error "Expected: $lib_src"
    exit 1
  fi

  log_info "Installing PDFium library to $prefix/lib/..."

  local sudo_prefix=""
  if [[ "$EUID" -ne 0 ]]; then
    sudo_prefix="sudo"
  fi

  local installed=0
  for lib_file in "$lib_src"/*.dylib*; do
    if [[ -f "$lib_file" ]]; then
      log_info "  Installing $(basename "$lib_file")"
      $sudo_prefix cp "$lib_file" "$prefix/lib/"
      $sudo_prefix chmod 0755 "$prefix/lib/$(basename "$lib_file")"
      installed=$((installed + 1))
    fi
  done

  if [[ "$installed" -eq 0 ]]; then
    log_error "No PDFium shared libraries found in archive"
    exit 1
  fi

  log_info "Library installation complete"
}

install_headers() {
  local src_dir="$1"
  local prefix="$2"
  local headers_src="$src_dir/include"

  if [[ ! -d "$headers_src" ]]; then
    log_error "PDFium include directory not found in archive"
    log_error "Expected: $headers_src"
    exit 1
  fi

  log_info "Installing PDFium headers to $prefix/include/pdfium/..."

  local sudo_prefix=""
  if [[ "$EUID" -ne 0 ]]; then
    sudo_prefix="sudo"
  fi

  $sudo_prefix cp -r "$headers_src"/* "$prefix/include/pdfium/"

  log_info "Header installation complete"
}

create_pkgconfig() {
  local prefix="$1"
  local version="$2"
  local pkgconfig_path="$prefix/lib/pkgconfig/pdfium.pc"

  log_info "Creating pkg-config file at $pkgconfig_path..."

  local pkgconfig_content="prefix=$prefix
exec_prefix=\${prefix}
libdir=\${exec_prefix}/lib
includedir=\${prefix}/include/pdfium

Name: PDFium
Description: PDF rendering library
Version: $version
Libs: -L\${libdir} -lpdfium
Cflags: -I\${includedir}
"

  local sudo_prefix=""
  if [[ "$EUID" -ne 0 ]]; then
    sudo_prefix="sudo"
  fi

  echo "$pkgconfig_content" | $sudo_prefix tee "$pkgconfig_path" >/dev/null
  $sudo_prefix chmod 0644 "$pkgconfig_path"

  log_info "pkg-config file created"
}

verify_installation() {
  local prefix="$1"
  local version="$2"

  log_info "Verifying installation..."

  if [[ ! -f "$prefix/lib/libpdfium.dylib" ]]; then
    log_warn "libpdfium.dylib not found at $prefix/lib/"
    log_warn "This might be normal if PDFium uses a different naming scheme"
  else
    log_info "✓ libpdfium.dylib found"
  fi

  if [[ ! -d "$prefix/include/pdfium" ]] || [[ -z "$(find "$prefix/include/pdfium" -type f 2>/dev/null | head -1)" ]]; then
    log_warn "PDFium headers not found in $prefix/include/pdfium/"
  else
    log_info "✓ PDFium headers found"
  fi

  if [[ ! -f "$prefix/lib/pkgconfig/pdfium.pc" ]]; then
    log_error "pkg-config file not found at $prefix/lib/pkgconfig/pdfium.pc"
    return 1
  fi
  log_info "✓ pkg-config file found"

  if command -v pkg-config &>/dev/null; then
    log_info "Verifying with pkg-config..."
    if PKG_CONFIG_PATH="$prefix/lib/pkgconfig:${PKG_CONFIG_PATH:-}" pkg-config --modversion pdfium 2>/dev/null; then
      log_info "✓ pkg-config verification successful"
    else
      log_warn "pkg-config could not find pdfium. You may need to set PKG_CONFIG_PATH:"
      log_warn "  export PKG_CONFIG_PATH=$prefix/lib/pkgconfig:\$PKG_CONFIG_PATH"
    fi
  else
    log_warn "pkg-config not found. Install it with: brew install pkg-config"
  fi
}

print_summary() {
  local prefix="$1"
  local version="$2"
  local arch="$3"

  echo
  log_info "Installation complete!"
  echo
  echo "PDFium Details:"
  echo "  Version: $version"
  echo "  Architecture: $arch"
  echo "  Prefix: $prefix"
  echo
  echo "Files installed:"
  echo "  Library: $prefix/lib/libpdfium.dylib"
  echo "  Headers: $prefix/include/pdfium/"
  echo "  pkg-config: $prefix/lib/pkgconfig/pdfium.pc"
  echo
  echo "To use PDFium with pkg-config, set:"
  echo "  export PKG_CONFIG_PATH=$prefix/lib/pkgconfig:\$PKG_CONFIG_PATH"
  echo
  echo "Or add to your shell profile (~/.zshrc, ~/.bash_profile, etc.):"
  echo "  echo 'export PKG_CONFIG_PATH=$prefix/lib/pkgconfig:\$PKG_CONFIG_PATH' >> ~/.zshrc"
  echo
}

main() (
  log_info "PDFium System Installation Script for macOS"
  log_info "============================================"
  echo

  verify_platform

  local arch
  arch="$(detect_arch)"
  log_info "Architecture: $arch"

  local tmpdir
  tmpdir="$(mktemp -d)"
  trap '[[ -n "${tmpdir-}" ]] && rm -rf "${tmpdir-}"' EXIT

  local extract_dir
  extract_dir="$(download_pdfium "$PDFIUM_VERSION" "$arch" "$tmpdir")"

  setup_directories "$PREFIX"

  install_library "$extract_dir" "$PREFIX"
  install_headers "$extract_dir" "$PREFIX"
  create_pkgconfig "$PREFIX" "$PDFIUM_VERSION"

  verify_installation "$PREFIX" "$PDFIUM_VERSION"

  print_summary "$PREFIX" "$PDFIUM_VERSION" "$arch"
)

main "$@"

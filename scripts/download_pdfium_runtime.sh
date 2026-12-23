#!/usr/bin/env bash
set -euo pipefail

# The pin is the build whose bindings Cargo.toml selects for `pdfium-render` (its `pdfium_<build>`
# feature), not the newest one: the constraint is the BINDINGS, not the binary. A library that lacks
# a bound symbol fails at run time, and a symbol whose signature or struct layout changed is not
# detected at all. Bump the pin only together with that feature, and verify by loading the library,
# never by the download alone (`mise run pdfium:test`). ~keep
root_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# The pin lives in scripts/pdfium-version; override with PDFIUM_VERSION or the first argument.
version="${PDFIUM_VERSION:-${1:-$(tr -d '[:space:]' <"$root_dir/scripts/pdfium-version")}}"
dest_release="$root_dir/target/release"
dest_debug="$root_dir/target/debug"

platform="$(uname -s)"
case "$platform" in
Linux*) platform_id="linux" ;;
Darwin*) platform_id="mac" ;;
MINGW* | MSYS* | CYGWIN*) platform_id="win" ;;
*)
  echo "Unsupported platform: $platform" >&2
  exit 1
  ;;
esac

arch="$(uname -m)"
case "$arch" in
x86_64 | amd64) arch_id="x64" ;;
arm64 | aarch64) arch_id="arm64" ;;
*)
  echo "Unsupported architecture: $arch" >&2
  exit 1
  ;;
esac

if [[ ! "$version" =~ ^[0-9]+$ ]]; then
  echo "Invalid PDFium Chromium revision: $version" >&2
  exit 1
fi

asset="pdfium-${platform_id}-${arch_id}.tgz"
archive_name="${version}-${asset}"
verify_archive="$root_dir/scripts/ci/actions/setup-onnx-runtime/verify-archive.sh"
# Supply a trusted manifest with a matching revision and asset for a custom version. ~keep
checksums="${PDFIUM_CHECKSUMS_FILE:-$root_dir/scripts/pdfium-runtime-checksums.sha256}"
bash "$verify_archive" "$archive_name" "$checksums" --known

tmpdir="$(mktemp -d)"
trap 'rm -rf "$tmpdir"' EXIT
archive="$tmpdir/$archive_name"
echo "Downloading Pdfium ${version} for ${platform_id}/${arch_id}..."
curl -fsSL -o "$archive" "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium/${version}/${asset}"
bash "$verify_archive" "$archive" "$checksums"
mkdir -p "$tmpdir/extracted"
tar -xzf "$archive" -C "$tmpdir/extracted"

src_lib="$tmpdir/extracted/lib"
if [[ ! -d "$src_lib" ]]; then
  echo "Pdfium archive did not contain lib directory" >&2
  exit 1
fi

mkdir -p "$dest_release" "$dest_debug"
cp -a "$src_lib/." "$dest_release/"
cp -a "$src_lib/." "$dest_debug/"

echo "Pdfium runtime staged to:"
echo "  $dest_release"
echo "  $dest_debug"

rm -rf "$tmpdir"

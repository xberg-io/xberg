#!/usr/bin/env bash
# Loads the archived Windows PHP extension with the job's PHP and runs a real
# extraction against a known fixture.
#
# Usage: smoke-test-php-windows.sh <php-archive.zip|.tgz>
set -euo pipefail

die() {
  echo "smoke-test-php-windows: $*" >&2
  exit 1
}

native_path() {
  if command -v cygpath >/dev/null 2>&1; then cygpath -m "$1"; else printf '%s\n' "$1"; fi
}

archive="${1:?usage: smoke-test-php-windows.sh <php-archive.zip|.tgz>}"
[ -f "$archive" ] || die "archive does not exist: $archive"
script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
fixture="$script_dir/fixtures/musl-python-smoke.pdf"
[ -f "$fixture" ] || die "smoke-test fixture missing: $fixture"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
python -c 'import shutil, sys; shutil.unpack_archive(sys.argv[1], sys.argv[2], "zip" if sys.argv[1].endswith(".zip") else "gztar")' \
  "$(native_path "$archive")" "$(native_path "$work")"
extension="$(find "$work" -type f -name xberg.dll | head -n1)"
[ -n "$extension" ] || die "no xberg.dll in $archive"

# The vendored DLLs ship beside the extension. ~keep
PATH="$(dirname "$extension"):$PATH" php -n -d "extension=$(native_path "$extension")" \
  "$(native_path "$script_dir/smoke_test_php_extension.php")" "$(native_path "$fixture")" "XBERG MUSL SMOKE 490"

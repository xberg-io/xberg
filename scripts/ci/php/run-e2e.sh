#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
cd "$root/e2e/php"

receipt_args=()
if [[ -n ${XBERG_E2E_TEST_REPORT:-} ]]; then
  receipt_args=(--log-junit "$XBERG_E2E_TEST_REPORT")
fi
if [[ ${XBERG_PHP_COVERAGE:-} != 1 ]]; then
  exec php run_tests.php "${receipt_args[@]}"
fi

ini_dir=$(mktemp -d)
cleanup_ini() {
  find "$ini_dir" -maxdepth 1 -type f -name '*.ini' -delete
  rmdir "$ini_dir"
}
trap cleanup_ini EXIT

# The generated runner accepts one scan directory when building its isolated
# PHP configuration. Copy PHP's actual scanned ini files in their load order.
XBERG_PHP_INI_DIRECTORY="$ini_dir" php <<'PHP'
<?php
$directory = getenv('XBERG_PHP_INI_DIRECTORY');
$scanned = php_ini_scanned_files();
if ($scanned !== false) {
    foreach (preg_split('/,\s*\n/', trim($scanned), -1, PREG_SPLIT_NO_EMPTY) as $index => $source) {
        $destination = sprintf('%s/%06d.ini', $directory, $index);
        if (!copy(trim($source), $destination)) {
            exit(1);
        }
    }
}
PHP
printf 'pcov.directory="%s"\npcov.enabled=1\n' "$root/crates/xberg-php/src" >"$ini_dir/coverage.ini"
export PHP_INI_SCAN_DIR="$ini_dir"
php -r 'if (!extension_loaded("pcov")) { fwrite(STDERR, "PCOV is required for PHP coverage.\n"); exit(1); }'

mkdir -p coverage
report="$PWD/coverage/clover.xml"
probe_report="$PWD/coverage/clover-unverified.xml"
for path in "$report" "$probe_report"; do
  if [[ -f "$path" ]]; then
    unlink "$path"
  fi
done

test_outcome=0
php run_tests.php --configuration phpunit-coverage.xml --coverage-clover "$probe_report" "${receipt_args[@]}" || test_outcome=$?
coverage_outcome=0
if [[ -f "$probe_report" ]] || ((test_outcome == 0)); then
  if python3 "$root/scripts/ci/php/verify-coverage.py" "$probe_report" "$root/crates/xberg-php/src/Xberg.php"; then
    mv "$probe_report" "$report"
  else
    coverage_outcome=$?
  fi
fi
if ((test_outcome != 0)); then
  exit "$test_outcome"
fi
exit "$coverage_outcome"

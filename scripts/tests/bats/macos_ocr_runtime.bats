setup() {
	bats_load_library xberg-bats
	xberg_setup
	REPO_ROOT="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd -P)"
	SCRIPT="$REPO_ROOT/scripts/ci/install-system-deps/verify-ocr-macos.sh"
	xberg_stub brew 'printf "/selected/%s\n" "$2"'
	xberg_stub pkg-config 'case "$2" in tesseract) echo "${MOCK_TESS_PC:-5.5.5}" ;; lept) echo "${MOCK_LEPT_PC:-1.87.0}" ;; esac'
	xberg_stub tesseract 'printf "tesseract %s\n leptonica-%s\n" "${MOCK_TESS_CLI:-5.5.5}" "${MOCK_LEPT_CLI:-1.87.0}"; exit "${MOCK_CLI_EXIT:-0}"'
}

verify() {
	run bash -euo pipefail -c 'source "$1"; verify_ocr_macos' _ "$SCRIPT"
}

@test "macOS OCR verification should_accept_the_floor_cli_and_metadata" {
	verify
	xberg_assert_status 0
	xberg_assert_output_contains 'leptonica-1.87.0'
}

@test "macOS OCR verification should_accept_a_newer_homebrew_patch_release" {
	export MOCK_TESS_PC=5.5.6 MOCK_TESS_CLI=5.5.6
	verify
	xberg_assert_status 0
	xberg_assert_output_contains 'tesseract 5.5.6'
}

@test "macOS OCR verification should_accept_a_newer_leptonica_patch_release" {
	export MOCK_LEPT_PC=1.87.1 MOCK_LEPT_CLI=1.87.1
	verify
	xberg_assert_status 0
	xberg_assert_output_contains 'leptonica-1.87.1'
}

@test "macOS OCR verification should_reject_a_new_tesseract_minor_or_major" {
	export MOCK_TESS_PC=5.6.0 MOCK_TESS_CLI=5.6.0
	verify
	xberg_assert_status 1
	xberg_assert_output_contains 'Expected Tesseract pkg-config 5.5.5 up to below 5.6, got 5.6.0'
	export MOCK_TESS_PC=6.0.0 MOCK_TESS_CLI=6.0.0
	verify
	xberg_assert_status 1
	xberg_assert_output_contains 'got 6.0.0'
}

@test "macOS OCR verification should_reject_a_new_leptonica_minor" {
	export MOCK_LEPT_PC=1.88.0 MOCK_LEPT_CLI=1.88.0
	verify
	xberg_assert_status 1
	xberg_assert_output_contains 'Expected Leptonica pkg-config 1.87.0 up to below 1.88, got 1.88.0'
}

@test "macOS OCR verification should_reject_a_cli_that_differs_from_its_metadata" {
	export MOCK_TESS_CLI=5.5.0
	verify
	xberg_assert_status 1
	xberg_assert_output_contains 'Expected actual Tesseract CLI 5.5.5 to match its pkg-config, got 5.5.0'
	export MOCK_TESS_CLI=5.5.6
	verify
	xberg_assert_status 1
	xberg_assert_output_contains 'got 5.5.6'
}

@test "macOS OCR verification should_reject_stale_linked_leptonica" {
	export MOCK_LEPT_CLI=1.86.0
	verify
	xberg_assert_status 1
	xberg_assert_output_contains 'Expected actual Leptonica runtime 1.87.0 to match its pkg-config, got 1.86.0'
}

@test "macOS OCR verification should_reject_stale_metadata_and_native_failure" {
	export MOCK_LEPT_PC=1.82.0
	verify
	xberg_assert_status 1
	xberg_assert_output_contains 'Expected Leptonica pkg-config 1.87.0 up to below 1.88, got 1.82.0'
	unset MOCK_LEPT_PC
	export MOCK_CLI_EXIT=7
	verify
	xberg_assert_status 7
}

@test "macOS OCR verification should_reject_a_release_below_the_floor" {
	export MOCK_TESS_PC=5.5.4 MOCK_TESS_CLI=5.5.4
	verify
	xberg_assert_status 1
	xberg_assert_output_contains 'Expected Tesseract pkg-config 5.5.5 up to below 5.6, got 5.5.4'
}

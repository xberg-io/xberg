#!/usr/bin/env bats

setup() {
	bats_load_library xberg-bats
	xberg_setup
	REPOSITORY_ROOT="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd -P)"
	mkdir -p "$XBERG_WORK/scripts/ci" "$XBERG_WORK/target/release" "$XBERG_WORK/crates/xberg-ffi/include"
	cp "$REPOSITORY_ROOT/scripts/stage_csharp_native_local.sh" "$REPOSITORY_ROOT/scripts/stage_go_native_local.sh" "$XBERG_WORK/scripts/"
	cp "$REPOSITORY_ROOT/scripts/ci/stage-ffi-soname.sh" "$XBERG_WORK/scripts/ci/"
	printf '#define XBERG_ABI_VERSION 1\n' >"$XBERG_WORK/crates/xberg-ffi/include/xberg.h"
	xberg_stub readelf '[[ "$1" == -d && "${2##*/}" == libxberg_ffi.so && -s "$2" ]] || exit 98' \
		'printf "0x000000000000000e (SONAME) Library soname: [%s]\n" "${STAGING_SONAME:-libxberg_ffi.so.1}"'
	if [[ "$(uname -s)" != Linux ]]; then
		xberg_stub flock '[[ "$*" == "--exclusive --timeout 30 9" ]] && : <&9'
	fi
	export STAGING_SYSTEM=Linux STAGING_ARCH=x86_64
	xberg_stub uname 'case "$1" in -s) printf "%s\n" "$STAGING_SYSTEM" ;; -m) printf "%s\n" "$STAGING_ARCH" ;; *) exit 97 ;; esac'
}

assert_staging() {
	local system="$1" arch="$2" filename="$3" csharp="$4" go="$5"
	export STAGING_SYSTEM="$system" STAGING_ARCH="$arch"
	local csharp_file="$XBERG_WORK/packages/csharp/Xberg/runtimes/$csharp/native/$filename"
	local go_file="$XBERG_WORK/packages/go/.lib/$go/$filename"
	local payload="$system $arch $filename"
	rm -f "$csharp_file" "$go_file"
	[ ! -e "$csharp_file" ]
	[ ! -e "$go_file" ]
	printf '%s csharp\n' "$payload" >"$XBERG_WORK/target/release/$filename"
	run bash "$XBERG_WORK/scripts/stage_csharp_native_local.sh"
	xberg_assert_status 0
	xberg_assert_file "$csharp_file" "$payload csharp"
	printf '%s go\n' "$payload" >"$XBERG_WORK/target/release/$filename"
	run bash "$XBERG_WORK/scripts/stage_go_native_local.sh"
	xberg_assert_status 0
	xberg_assert_file "$go_file" "$payload go"
	if [[ "$system" == Linux ]]; then
		local alias="$go_file.1"
		[ ! -L "$alias" ]
		[ "$alias" -ef "$go_file" ]
		xberg_assert_file "$alias" "$payload go"
	fi
}

@test "local native staging should preserve Linux x64 artifacts in both package layouts" {
	assert_staging Linux x86_64 libxberg_ffi.so linux-x64 linux-x86_64
}

@test "SONAME staging rejects a real directory at the loader alias path" {
	local library="$XBERG_WORK/target/release/libxberg_ffi.so"
	local header="$XBERG_WORK/crates/xberg-ffi/include/xberg.h"
	printf 'native fixture\n' >"$library"
	mkdir "$library.1"

	run bash "$XBERG_WORK/scripts/ci/stage-ffi-soname.sh" --artifact "$library" "$header"
	xberg_assert_status 1
	xberg_assert_output_contains 'FFI SONAME alias path is a directory'
	[ -d "$library.1" ]
	[ ! -L "$library.1/libxberg_ffi.so" ]
}

@test "direct SONAME staging retains older runtimes across a rebuild" {
  local library="$XBERG_WORK/target/release/libxberg_ffi.so"
  local header="$XBERG_WORK/crates/xberg-ffi/include/xberg.h"
  printf 'first ABI\n' >"$library"
  run bash "$XBERG_WORK/scripts/ci/stage-ffi-soname.sh" --artifact "$library" "$header"
  xberg_assert_status 0
  [ ! -L "$library.1" ]
  [ ! "$library.1" -ef "$library" ]

  # Cargo can replace the unversioned output before staging runs again.
  printf 'second ABI\n' >"$library"
  printf '#define XBERG_ABI_VERSION 2\n' >"$header"
  export STAGING_SONAME=libxberg_ffi.so.2
  xberg_assert_file "$library.1" "first ABI"
  run bash "$XBERG_WORK/scripts/ci/stage-ffi-soname.sh" --artifact "$library" "$header"
  xberg_assert_status 0
  xberg_assert_file "$library.1" "first ABI"
  xberg_assert_file "$library.2" "second ABI"
}

@test "direct SONAME staging rejects a legacy alias to mutable Cargo output" {
  local library="$XBERG_WORK/target/release/libxberg_ffi.so"
  local header="$XBERG_WORK/crates/xberg-ffi/include/xberg.h"
  printf 'second ABI\n' >"$library"
  ln -s libxberg_ffi.so "$library.1"
  printf '#define XBERG_ABI_VERSION 2\n' >"$header"
  export STAGING_SONAME=libxberg_ffi.so.2
  run bash "$XBERG_WORK/scripts/ci/stage-ffi-soname.sh" --artifact "$library" "$header"
  xberg_assert_status 1
  xberg_assert_output_contains 'points to mutable'
  [ "$(readlink "$library.1")" = libxberg_ffi.so ]
  [ ! -e "$library.2" ]
}

@test "local Go staging rejects a Linux library whose SONAME disagrees with the header" {
	export STAGING_SONAME=libxberg_ffi.so.2
	printf 'native fixture\n' >"$XBERG_WORK/target/release/libxberg_ffi.so"
	run bash "$XBERG_WORK/scripts/stage_go_native_local.sh"
	xberg_assert_status 1
	xberg_assert_output_contains 'Expected FFI SONAME libxberg_ffi.so.1, found libxberg_ffi.so.2'
	[ ! -L "$XBERG_WORK/packages/go/.lib/linux-x86_64/libxberg_ffi.so.1" ]
}

@test "local Go staging preserves the installed library and alias when the candidate SONAME is wrong" {
	local dir="$XBERG_WORK/packages/go/.lib/linux-x86_64"
	mkdir -p "$dir"
	printf 'prior library\n' >"$dir/libxberg_ffi.so"
	ln -s libxberg_ffi.so "$dir/libxberg_ffi.so.1"
	printf 'candidate\n' >"$XBERG_WORK/target/release/libxberg_ffi.so"
	export STAGING_SONAME=libxberg_ffi.so.2

	run bash "$XBERG_WORK/scripts/stage_go_native_local.sh"
	xberg_assert_status 1
	xberg_assert_output_contains 'Expected FFI SONAME libxberg_ffi.so.1, found libxberg_ffi.so.2'
	xberg_assert_file "$dir/libxberg_ffi.so" "prior library"
	[ "$(readlink "$dir/libxberg_ffi.so.1")" = libxberg_ffi.so ]
	xberg_assert_file "$dir/libxberg_ffi.so.1" "prior library"
}

@test "local Go staging upgrades a matching legacy symlink to an independent runtime" {
  local dir="$XBERG_WORK/packages/go/.lib/linux-x86_64"
  mkdir -p "$dir"
  printf 'prior library\n' >"$dir/libxberg_ffi.so"
  ln -s libxberg_ffi.so "$dir/libxberg_ffi.so.1"
  printf 'candidate\n' >"$XBERG_WORK/target/release/libxberg_ffi.so"
  run bash "$XBERG_WORK/scripts/stage_go_native_local.sh"
  xberg_assert_status 0
  [ ! -L "$dir/libxberg_ffi.so.1" ]
  [[ "$dir/libxberg_ffi.so.1" -ef "$dir/libxberg_ffi.so" ]]
  xberg_assert_file "$dir/libxberg_ffi.so.1" 'candidate'
}

@test "local Go staging refuses to retarget an older loader alias" {
	local dir="$XBERG_WORK/packages/go/.lib/linux-x86_64"
	mkdir -p "$dir"
	printf 'prior library\n' >"$dir/libxberg_ffi.so"
	ln -s libxberg_ffi.so "$dir/libxberg_ffi.so.1"
	printf 'candidate\n' >"$XBERG_WORK/target/release/libxberg_ffi.so"
	printf '#define XBERG_ABI_VERSION 2\n' >"$XBERG_WORK/crates/xberg-ffi/include/xberg.h"
	export STAGING_SONAME=libxberg_ffi.so.2

	run bash "$XBERG_WORK/scripts/stage_go_native_local.sh"
	xberg_assert_status 1
	xberg_assert_output_contains 'would retarget'
	xberg_assert_file "$dir/libxberg_ffi.so.1" "prior library"
	[ ! -L "$dir/libxberg_ffi.so.2" ]
}

@test "local Go staging holds the destination directory lock during publication" {
	local real_flock
	real_flock="$(command -v flock)" || skip "requires Linux flock"
	[[ "$real_flock" != "$XBERG_STUB_BIN/"* ]] || skip "requires Linux flock"
	export STAGING_REAL_FLOCK="$real_flock"
	export STAGING_DEST="$XBERG_WORK/packages/go/.lib/linux-x86_64"
	printf 'candidate\n' >"$XBERG_WORK/target/release/libxberg_ffi.so"
	xberg_stub mv \
		'if [[ "$PWD/$3" == "$STAGING_DEST/libxberg_ffi.so" || "$PWD/$3" == "$STAGING_DEST/libxberg_ffi.so.1" ]] && "$STAGING_REAL_FLOCK" --nonblock "$STAGING_DEST" true; then exit 96; fi' \
		'exec /bin/mv "$@"'

	run bash "$XBERG_WORK/scripts/stage_go_native_local.sh"
	xberg_assert_status 0
	"$real_flock" --nonblock "$STAGING_DEST" true
}

@test "local Go staging reports publication lock failures without publishing" {
	printf 'candidate\n' >"$XBERG_WORK/target/release/libxberg_ffi.so"
	xberg_stub_exit flock 9
	run bash "$XBERG_WORK/scripts/stage_go_native_local.sh"
	xberg_assert_status 9
	xberg_assert_output_contains 'could not lock'
	[ ! -e "$XBERG_WORK/packages/go/.lib/linux-x86_64/libxberg_ffi.so" ]
}

@test "local Go staging preserves the installation when an individual publication rename fails" {
	local dir="$XBERG_WORK/packages/go/.lib/linux-x86_64"
	mkdir -p "$dir"
	printf 'prior library\n' >"$dir/libxberg_ffi.so"
	printf 'prior runtime\n' >"$dir/old-runtime.so"
	ln -s old-runtime.so "$dir/libxberg_ffi.so.1"
	printf 'candidate\n' >"$XBERG_WORK/target/release/libxberg_ffi.so"
	export STAGING_DEST="$dir"
	xberg_stub mv \
		'if [[ "$STAGING_FAIL_RENAME" == library && "$PWD/$3" == "$STAGING_DEST/libxberg_ffi.so" ]] || [[ "$STAGING_FAIL_RENAME" == alias && "$PWD/$3" == "$STAGING_DEST/libxberg_ffi.so.1" ]]; then exit 9; fi' \
		'exec /bin/mv "$@"'

	for STAGING_FAIL_RENAME in alias library; do
		export STAGING_FAIL_RENAME
		run bash "$XBERG_WORK/scripts/stage_go_native_local.sh"
		xberg_assert_status 9
		[[ "$output" != *Staged* ]]
		xberg_assert_file "$dir/libxberg_ffi.so" "prior library"
		[ "$(readlink "$dir/libxberg_ffi.so.1")" = old-runtime.so ]
		xberg_assert_file "$dir/libxberg_ffi.so.1" "prior runtime"
	done
}

@test "local Go staging publishes an independent runtime before replacing the linker name" {
  local dir="$XBERG_WORK/packages/go/.lib/linux-x86_64"
  mkdir -p "$dir"
  printf 'old ABI\n' >"$dir/libxberg_ffi.so"
  printf 'old ABI\n' >"$dir/libxberg_ffi.so.1"
  printf 'new ABI\n' >"$XBERG_WORK/target/release/libxberg_ffi.so"
  printf '#define XBERG_ABI_VERSION 2\n' >"$XBERG_WORK/crates/xberg-ffi/include/xberg.h"
  export STAGING_SONAME=libxberg_ffi.so.2 STAGING_DEST="$dir"
  xberg_stub mv \
    'if [[ "$PWD/$3" == "$STAGING_DEST/libxberg_ffi.so" ]]; then' \
    '  [[ "$(cat "$STAGING_DEST/libxberg_ffi.so.2")" == "new ABI" ]] || exit 96' \
    '  [[ ! "$STAGING_DEST/libxberg_ffi.so.2" -ef "$STAGING_DEST/libxberg_ffi.so" ]] || exit 96' \
    '  exit 9' \
    'fi' \
    'exec /bin/mv "$@"'

  run bash "$XBERG_WORK/scripts/stage_go_native_local.sh"
  xberg_assert_status 9
  xberg_assert_file "$dir/libxberg_ffi.so" "old ABI"
  xberg_assert_file "$dir/libxberg_ffi.so.1" "old ABI"
  [ ! -e "$dir/libxberg_ffi.so.2" ]
}

@test "Zig package tests use the shared library directory reported by Cargo" {
	mkdir -p "$XBERG_WORK/scripts/e2e" "$XBERG_WORK/packages/zig" "$XBERG_WORK/build products/custom"
	cp "$REPOSITORY_ROOT/scripts/e2e/run-zig-tests.sh" "$XBERG_WORK/scripts/e2e/"
	export ZIG_FFI_DIR="$XBERG_WORK/build products/custom"
	export ALEF_FFI_ARTIFACT_DIR="$ZIG_FFI_DIR"
	printf 'shared library fixture\n' >"$ZIG_FFI_DIR/libxberg_ffi.so"
	export ZIG_CARGO_MESSAGE
	ZIG_CARGO_MESSAGE="$(python3 -c 'import json, sys; print(json.dumps({"reason":"compiler-artifact","target":{"name":"xberg_ffi","crate_types":["cdylib"]},"filenames":[sys.argv[1]]}))' "$ZIG_FFI_DIR/libxberg_ffi.so")"
	xberg_stub cargo '[[ "$*" == "build --release -p xberg-ffi --message-format=json-render-diagnostics" ]] || exit 98' \
		'[[ -z "${ALEF_FFI_ARTIFACT_DIR+x}" ]] || exit 98' \
		'printf "%s\n" "$ZIG_CARGO_MESSAGE"'
	xberg_stub zig '[[ "$PWD" == "$XBERG_WORK/packages/zig" && "$1" == build && "$2" == test ]] || exit 98' \
		'[[ "$3" == "-Dffi_path=$ZIG_FFI_DIR" && "$4" == "-Dffi_include_path=$XBERG_WORK/crates/xberg-ffi/include" ]] || exit 98' \
		'[[ "${LD_LIBRARY_PATH%%:*}" == "$ZIG_FFI_DIR" && -f "$ZIG_FFI_DIR/libxberg_ffi.so.1" ]] || exit 98'
	run bash "$XBERG_WORK/scripts/e2e/run-zig-tests.sh" package
	xberg_assert_status 0
	[ ! -L "$ZIG_FFI_DIR/libxberg_ffi.so.1" ]
	[ ! "$ZIG_FFI_DIR/libxberg_ffi.so.1" -ef "$ZIG_FFI_DIR/libxberg_ffi.so" ]
	xberg_assert_file "$ZIG_FFI_DIR/libxberg_ffi.so.1" "shared library fixture"
	# A subsequent build must not ask the build hook to replace this snapshot.
	run bash "$XBERG_WORK/scripts/e2e/run-zig-tests.sh" package
	xberg_assert_status 0
	xberg_assert_file "$ZIG_FFI_DIR/libxberg_ffi.so.1" "shared library fixture"
}

@test "local native staging should normalize both Linux ARM architecture names" {
	assert_staging Linux aarch64 libxberg_ffi.so linux-arm64 linux-aarch64
	assert_staging Linux arm64 libxberg_ffi.so linux-arm64 linux-aarch64
}

@test "local native staging should reject Intel macOS in both package layouts" {
	export STAGING_SYSTEM=Darwin STAGING_ARCH=x86_64
	printf 'ffi\n' >"$XBERG_WORK/target/release/libxberg_ffi.dylib"
	for script in stage_csharp_native_local.sh stage_go_native_local.sh; do
		run bash "$XBERG_WORK/scripts/$script"
		xberg_assert_status 1
		xberg_assert_output_contains 'Intel macOS (x86_64) is not supported'
	done
	[ ! -e "$XBERG_WORK/packages" ]
}

@test "local native staging should normalize both macOS ARM architecture names" {
	assert_staging Darwin arm64 libxberg_ffi.dylib osx-arm64 macos-arm64
	assert_staging Darwin aarch64 libxberg_ffi.dylib osx-arm64 macos-arm64
}

@test "local native staging should use the unprefixed Windows DLL for every supported shell" {
	assert_staging MINGW64_NT x86_64 xberg_ffi.dll win-x64 windows-x86_64
	assert_staging MSYS_NT x86_64 xberg_ffi.dll win-x64 windows-x86_64
	assert_staging CYGWIN_NT x86_64 xberg_ffi.dll win-x64 windows-x86_64
}

@test "local native staging should reject unsupported systems before creating package directories" {
	export STAGING_SYSTEM=FreeBSD
	run bash "$XBERG_WORK/scripts/stage_csharp_native_local.sh"
	xberg_assert_status 1
	xberg_assert_output_contains 'Unsupported platform: FreeBSD'
	run bash "$XBERG_WORK/scripts/stage_go_native_local.sh"
	xberg_assert_status 1
	xberg_assert_output_contains 'Unsupported platform: FreeBSD'
	[ ! -e "$XBERG_WORK/packages" ]
}

@test "local native staging should reject missing built libraries before creating package directories" {
	run bash "$XBERG_WORK/scripts/stage_csharp_native_local.sh"
	xberg_assert_status 1
	xberg_assert_output_contains 'target/release/libxberg_ffi.so not found'
	run bash "$XBERG_WORK/scripts/stage_go_native_local.sh"
	xberg_assert_status 1
	xberg_assert_output_contains 'target/release/libxberg_ffi.so not found'
	[ ! -e "$XBERG_WORK/packages" ]
}

@test "local native staging should propagate failed artifact copies in both package layouts" {
	printf 'native fixture\n' >"$XBERG_WORK/target/release/libxberg_ffi.so"
	xberg_stub_exit cp 9
	run bash "$XBERG_WORK/scripts/stage_csharp_native_local.sh"
	xberg_assert_status 9
	[[ "$output" != *Staged* ]]
	run bash "$XBERG_WORK/scripts/stage_go_native_local.sh"
	xberg_assert_status 9
	[[ "$output" != *Staged* ]]
}

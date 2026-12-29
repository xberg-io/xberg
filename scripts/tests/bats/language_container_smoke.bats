#!/usr/bin/env bats

setup() {
	[ -z "${XBERG_EXPECTED_BASH_MAJOR_MINOR:-}" ] || [[ "$BASH_VERSION" == "$XBERG_EXPECTED_BASH_MAJOR_MINOR".* ]]
	bats_load_library xberg-bats
	xberg_setup
	export XBERG_WORK="$(cd "$XBERG_WORK" && pwd -P)"
	REPOSITORY_ROOT="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd -P)"
	export FIXTURE_ROOT="$XBERG_WORK/fixture repository"
	mkdir -p "$FIXTURE_ROOT/scripts/ci/fixtures/csharp-smoke" "$FIXTURE_ROOT/scripts/ci/fixtures/java-smoke" \
		"$FIXTURE_ROOT/packages/java/io/xberg" "$FIXTURE_ROOT/packages/elixir/lib/xberg" "$FIXTURE_ROOT/crates/xberg-node" \
		"$XBERG_WORK/native"
	cp "$REPOSITORY_ROOT"/scripts/ci/smoke-test-*.sh "$REPOSITORY_ROOT/scripts/ci/smoke_test_php_extension.php" \
		"$REPOSITORY_ROOT/scripts/ci/smoke_test_ffi.py" "$REPOSITORY_ROOT/scripts/ci/smoke_test_dart_native.dart" \
		"$REPOSITORY_ROOT/scripts/ci/smoke_test_ruby_gem.rb" "$FIXTURE_ROOT/scripts/ci/"
	for file in scripts/ci/fixtures/musl-python-smoke.pdf scripts/ci/fixtures/csharp-smoke/Smoke.csproj \
		scripts/ci/fixtures/java-smoke/Smoke.java packages/java/pom.xml packages/elixir/lib/xberg/native.ex \
		scripts/ci/smoke_test_elixir_nif.exs scripts/ci/smoke_test_node_binding.js scripts/ci/smoke_test_python_wheel.py crates/xberg-node/index.js \
		crates/xberg-node/binding.cjs; do
		printf 'fixture bytes\n' >"$FIXTURE_ROOT/$file"
	done
	printf 'native bytes\n' >"$XBERG_WORK/native/libxberg_ffi.so"
	cp "$REPOSITORY_ROOT/packages/elixir/mix.lock" "$FIXTURE_ROOT/packages/elixir/"
	printf 'nif bytes\n' >"$XBERG_WORK/nif.tar.gz"
	printf 'checksum bytes\n' >"$XBERG_WORK/nif.tar.gz.sha256"
	printf 'node bytes\n' >"$XBERG_WORK/native/xberg.node"
	printf 'wheel bytes\n' >"$XBERG_WORK/xberg.whl"
	printf 'php bytes\n' >"$XBERG_WORK/xberg.tgz"
	unset DOCKER_STATUS
	xberg_stub docker 'printf "%s\n" "$@" >"$XBERG_TRACE"' 'exit "${DOCKER_STATUS:-0}"'
	cd "$XBERG_WORK" || return
}

run_native_smoke() {
	if [ "$1" = elixir-nif ]; then
		run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-musl-elixir-nif.sh" nif.tar.gz nif.tar.gz.sha256
	else
		run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-musl-$1.sh" native
	fi
}

assert_container() {
	[ "$(grep -c '^run$' "$XBERG_TRACE")" -eq 1 ]
	grep -Fxq "$1" "$XBERG_TRACE"
	grep -Fxq 'EXPECTED_TEXT=XBERG MUSL SMOKE 490' "$XBERG_TRACE"
	grep -Fxq "$FIXTURE_ROOT/scripts/ci/fixtures/musl-python-smoke.pdf:/fixture.pdf:ro" "$XBERG_TRACE"
	grep -Fq "$2" "$XBERG_TRACE"
}

@test "musl Csharp smoke should mount the absolute closure and execute the extraction fixture" {
	run_native_smoke csharp-ffi
	xberg_assert_status 0
	assert_container mcr.microsoft.com/dotnet/sdk:10.0-alpine 'dotnet exec /out/Smoke.dll /fixture.pdf'
	grep -Fxq "$XBERG_WORK/native:/native:ro" "$XBERG_TRACE"
	grep -Fxq "$FIXTURE_ROOT/packages/csharp:/repo/packages/csharp:ro" "$XBERG_TRACE"
	! grep -Fxq "$FIXTURE_ROOT:/repo:ro" "$XBERG_TRACE" || return 1
	grep -Fq 'dotnet build -c Release' "$XBERG_TRACE"
}

@test "musl Elixir smoke should mount the staged archive, checksum, and generated package" {
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-musl-elixir-nif.sh" nif.tar.gz nif.tar.gz.sha256
	xberg_assert_status 0
	assert_container alpine:3.24.3 '/smoke/smoke_test_elixir_nif.exs /fixture.pdf'
	grep -Fxq "$XBERG_WORK/nif.tar.gz:/staged/nif.tar.gz:ro" "$XBERG_TRACE"
	grep -Fxq "$XBERG_WORK/nif.tar.gz.sha256:/staged/checksum:ro" "$XBERG_TRACE"
	grep -Fxq "$FIXTURE_ROOT/packages/elixir:/package:ro" "$XBERG_TRACE"
	grep -Fq 'RUSTLER_PRECOMPILED_GLOBAL_CACHE_PATH=' "$XBERG_TRACE"
	grep -Fq 'apk add --no-cache --upgrade libstdc++' "$XBERG_TRACE"
}

@test "musl Java smoke should compile actual package sources and invoke the extraction program" {
	run_native_smoke java-ffi
	xberg_assert_status 0
	assert_container alpine:3.24.3 'Smoke /fixture.pdf'
	grep -Fxq "$XBERG_WORK/native:/native:ro" "$XBERG_TRACE"
	grep -Fxq 'XBERG_FFI_LIB_PATH=/native/libxberg_ffi.so' "$XBERG_TRACE"
	grep -Fq 'javac --release 25 --enable-preview' "$XBERG_TRACE"
	grep -Fq 'dependency:build-classpath' "$XBERG_TRACE"
}

@test "musl Node smoke should select the actual addon and run extraction rather than only require" {
	run_native_smoke node-binding
	xberg_assert_status 0
	assert_container alpine:3.24.3 'node /smoke/smoke_test_node_binding.js "$entry" /fixture.pdf'
	! grep -Fq 'NAPI_RS_NATIVE_LIBRARY_PATH' "$XBERG_TRACE" || return 1
	grep -Fq 'npm pack /native --ignore-scripts' "$XBERG_TRACE"
	grep -Fxq "$FIXTURE_ROOT/crates/xberg-node:/package:ro" "$XBERG_TRACE"
	grep -Fxq "$XBERG_WORK/native:/native:ro" "$XBERG_TRACE"
	grep -Fq 'apk add --no-cache --upgrade libstdc++' "$XBERG_TRACE"
}

@test "musl Python smoke should mount the selected wheel and invoke the extraction script" {
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-musl-python-wheel.sh" xberg.whl
	xberg_assert_status 0
	assert_container alpine:3.24.3 '/venv/bin/python3 /smoke_test_python_wheel.py /fixture.pdf'
	grep -Fxq "$XBERG_WORK/xberg.whl:/wheel/xberg.whl:ro" "$XBERG_TRACE"
	grep -Fxq 'WHEEL_NAME=xberg.whl' "$XBERG_TRACE"
	grep -Fq '/venv/bin/pip install --no-cache-dir --quiet "/wheel/${WHEEL_NAME}"' "$XBERG_TRACE"
}

@test "Debian PHP smoke should preserve its requested version and validate the unpacked native closure" {
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-php-debian12.sh" xberg.tgz 8.5
	xberg_assert_status 0
	grep -Fxq 'php:8.5-cli-bookworm' "$XBERG_TRACE"
	grep -Fxq "$XBERG_WORK/xberg.tgz:/tmp/xberg.tgz:ro" "$XBERG_TRACE"
	grep -Fq '[ "$extension_count" = 1 ]' "$XBERG_TRACE"
	grep -Fq 'ldd_report="$(ldd "$extension" 2>&1)"' "$XBERG_TRACE"
	grep -Fq '"$extension_dir"/libonnxruntime.so*)' "$XBERG_TRACE"
	grep -Fq 'exit "$status"' "$XBERG_TRACE"
	grep -Fq 'php -n -d "extension=$extension" --ri xberg' "$XBERG_TRACE"
}

@test "container smoke wrappers should propagate actual container failures for all six runtimes" {
	export DOCKER_STATUS=23
	for variant in csharp-ffi elixir-nif java-ffi node-binding; do
		run_native_smoke "$variant"
		xberg_assert_status 23
		grep -Fxq 'run' "$XBERG_TRACE"
	done
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-musl-python-wheel.sh" xberg.whl
	xberg_assert_status 23
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-php-debian12.sh" xberg.tgz 8.5
	xberg_assert_status 23
}

@test "native container smoke wrappers should reject an empty artifact directory before Docker" {
	mkdir empty
	for variant in csharp-ffi java-ffi node-binding; do
		run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-musl-$variant.sh" empty
		xberg_assert_status 1
		xberg_assert_output_contains 'found under'
		xberg_assert_trace_empty
	done
}

@test "container smoke wrappers should reject absent artifacts before Docker" {
	for variant in csharp-ffi java-ffi node-binding python-wheel; do
		run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-musl-$variant.sh" absent
		xberg_assert_status 1
		xberg_assert_output_contains 'not found'
		xberg_assert_trace_empty
	done
	rm nif.tar.gz.sha256
	run_native_smoke elixir-nif
	xberg_assert_status 1
	xberg_assert_output_contains 'checksum not found'
	xberg_assert_trace_empty
	rm nif.tar.gz
	run_native_smoke elixir-nif
	xberg_assert_status 1
	xberg_assert_output_contains 'archive not found'
	xberg_assert_trace_empty

	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-php-debian12.sh" absent 8.5
	xberg_assert_status 1
	xberg_assert_output_contains 'artifact does not exist'
	xberg_assert_trace_empty
}

@test "musl smoke wrappers should reject a missing extraction fixture before Docker" {
	rm "$FIXTURE_ROOT/scripts/ci/fixtures/musl-python-smoke.pdf"
	for variant in csharp-ffi elixir-nif java-ffi node-binding; do
		run_native_smoke "$variant"
		xberg_assert_status 1
		xberg_assert_output_contains 'smoke-test fixture missing'
		xberg_assert_trace_empty
	done
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-musl-python-wheel.sh" xberg.whl
	xberg_assert_status 1
	xberg_assert_output_contains 'smoke-test fixture missing'
	xberg_assert_trace_empty
}

@test "Elixir smoke should reject absent generated exports before a misleading load failure" {
	rm "$FIXTURE_ROOT/packages/elixir/lib/xberg/native.ex"
	run_native_smoke elixir-nif
	xberg_assert_status 1
	xberg_assert_output_contains 'generated Xberg.Native module missing'
	xberg_assert_trace_empty
}

@test "Java smoke should reject a missing Maven manifest before invoking Docker" {
	rm "$FIXTURE_ROOT/packages/java/pom.xml"
	run_native_smoke java-ffi
	xberg_assert_status 1
	xberg_assert_output_contains 'packages/java/pom.xml missing'
	xberg_assert_trace_empty
}

@test "Node smoke should reject a missing native loader before invoking Docker" {
	rm "$FIXTURE_ROOT/crates/xberg-node/index.js"
	run_native_smoke node-binding
	xberg_assert_status 1
	xberg_assert_output_contains 'napi-rs index.js missing'
	xberg_assert_trace_empty
}

@test "Node smoke should reject a missing CommonJS binding before invoking Docker" {
	rm "$FIXTURE_ROOT/crates/xberg-node/binding.cjs"
	run_native_smoke node-binding
	xberg_assert_status 1
	xberg_assert_output_contains 'napi-rs binding.cjs missing'
	xberg_assert_trace_empty
}

@test "Debian PHP smoke should run a real extraction after loading the extension" {
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-php-debian12.sh" xberg.tgz 8.5
	xberg_assert_status 0
	grep -Fxq "$FIXTURE_ROOT/scripts/ci/smoke_test_php_extension.php:/tmp/smoke.php:ro" "$XBERG_TRACE"
	grep -Fxq "$FIXTURE_ROOT/scripts/ci/fixtures/musl-python-smoke.pdf:/tmp/fixture.pdf:ro" "$XBERG_TRACE"
	grep -Fq 'php -n -d "extension=$extension" /tmp/smoke.php /tmp/fixture.pdf "XBERG MUSL SMOKE 490"' "$XBERG_TRACE"
}

@test "native smoke wrappers should run in the requested glibc image" {
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-musl-node-binding.sh" native "$FIXTURE_ROOT" node:22-bookworm-slim
	xberg_assert_status 0
	grep -Fxq 'node:22-bookworm-slim' "$XBERG_TRACE"
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-musl-java-ffi.sh" native maven:3.9-eclipse-temurin-25
	xberg_assert_status 0
	grep -Fxq 'maven:3.9-eclipse-temurin-25' "$XBERG_TRACE"
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-musl-csharp-ffi.sh" native mcr.microsoft.com/dotnet/sdk:10.0
	xberg_assert_status 0
	grep -Fxq 'mcr.microsoft.com/dotnet/sdk:10.0' "$XBERG_TRACE"
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-musl-elixir-nif.sh" nif.tar.gz nif.tar.gz.sha256 elixir:1.17-otp-27-slim
	xberg_assert_status 0
	grep -Fxq 'elixir:1.17-otp-27-slim' "$XBERG_TRACE"
}

@test "FFI smoke should unpack the archive and probe it in Debian" {
	mkdir -p stage/xberg-ffi/lib
	printf 'library bytes\n' >stage/xberg-ffi/lib/libxberg_ffi.so
	tar -czf ffi.tar.gz -C stage xberg-ffi
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-ffi.sh" ffi.tar.gz
	xberg_assert_status 0
	grep -Fxq 'python:3.13-slim-bookworm' "$XBERG_TRACE"
	grep -Fxq "$FIXTURE_ROOT/scripts/ci/smoke_test_ffi.py:/smoke/smoke_test_ffi.py:ro" "$XBERG_TRACE"
	grep -Fq 'python3 /smoke/smoke_test_ffi.py /stage /fixture.pdf "XBERG MUSL SMOKE 490"' "$XBERG_TRACE"
}

@test "Dart native smoke should mount the package and the staged library" {
	mkdir -p "$FIXTURE_ROOT/packages/dart"
	printf 'name: xberg\n' >"$FIXTURE_ROOT/packages/dart/pubspec.yaml"
	printf 'library bytes\n' >native/libxberg_dart.so
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-dart-native.sh" native
	xberg_assert_status 0
	grep -Fxq 'dart:stable' "$XBERG_TRACE"
	grep -Fxq "$FIXTURE_ROOT/packages/dart:/package:ro" "$XBERG_TRACE"
	grep -Fxq "$XBERG_WORK/native:/native:ro" "$XBERG_TRACE"
	grep -Fxq 'LIBRARY_NAME=libxberg_dart.so' "$XBERG_TRACE"
}

@test "Dart native smoke should reject a directory without the library before Docker" {
	mkdir empty
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-dart-native.sh" empty
	xberg_assert_status 1
	xberg_assert_output_contains 'no xberg_dart library found under'
	xberg_assert_trace_empty
}

make_cli_archive() {
	mkdir -p cli/xberg-cli
	{
		printf '#!/bin/sh\n'
		printf 'if [ "$1" = --version ]; then echo "xberg 2.0.0"; else echo "%s"; fi\n' "$1"
	} >cli/xberg-cli/xberg
	chmod +x cli/xberg-cli/xberg
	tar -czf cli.tar.gz -C cli xberg-cli
}

@test "CLI binary smoke should pass only when the binary extracts the expected text" {
	make_cli_archive 'XBERG MUSL SMOKE 490'
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-cli-binary.sh" cli.tar.gz v2.0.0 host
	xberg_assert_status 0
	make_cli_archive 'other text'
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-cli-binary.sh" cli.tar.gz 2.0.0 host
	xberg_assert_status 1
}

@test "CLI binary smoke should reject another reported version" {
	make_cli_archive 'XBERG MUSL SMOKE 490'
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-cli-binary.sh" cli.tar.gz 2.0.1 host
	xberg_assert_status 1
	xberg_assert_output_contains 'expected xberg 2.0.1, the binary reports xberg 2.0.0'
}

@test "CLI binary smoke should default to a clean Debian container" {
	make_cli_archive 'XBERG MUSL SMOKE 490'
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-cli-binary.sh" cli.tar.gz 2.0.0
	xberg_assert_status 0
	grep -Fxq 'debian:12-slim' "$XBERG_TRACE"
	grep -Fxq 'VERSION=2.0.0' "$XBERG_TRACE"
}

# Records one line per call, each argument bracketed, so a test can assert the exact argv.
stub_argv() {
	local name="$1"
	shift
	xberg_stub "$name" \
		"{ printf '%s' '$name'; [ \"\$#\" -eq 0 ] || printf ' <%s>' \"\$@\"; printf '\\n'; } >>\"\$XBERG_TRACE\"" "$@"
}

# The host branches delete their scratch directory on exit; a fixed one makes their argv exact.
stub_scratch() {
	export SCRATCH="$XBERG_WORK/scratch"
	xberg_stub mktemp 'mkdir "$SCRATCH" && printf "%s\n" "$SCRATCH"'
	SMOKE_PDF="$FIXTURE_ROOT/scripts/ci/fixtures/musl-python-smoke.pdf"
	SMOKE_TEXT='XBERG MUSL SMOKE 490'
}

make_host_native() {
	mkdir host-native
	local name
	for name in "$@"; do
		printf 'library bytes\n' >"host-native/$name"
	done
}

@test "Node host smoke should pack both packages, install them offline and extract through the installed entry" {
	stub_scratch
	stub_argv npm \
		'if [ "$1" = pack ]; then' \
		'	case "$2" in */xberg-node) echo xberg-package.tgz ;; *) echo xberg-platform.tgz ;; esac' \
		'fi'
	stub_argv node 'if [ "$1" = -p ]; then echo /installed/index.js; fi'
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-musl-node-binding.sh" native "$FIXTURE_ROOT" host
	xberg_assert_status 0
	xberg_assert_trace \
		"npm <pack> <$FIXTURE_ROOT/crates/xberg-node> <--ignore-scripts> <--silent>" \
		"npm <pack> <$XBERG_WORK/native> <--ignore-scripts> <--silent>" \
		'npm <install> <--offline> <--ignore-scripts> <--no-audit> <--no-fund> <--no-save> <./xberg-package.tgz> <./xberg-platform.tgz>' \
		'node <--input-type=module> <-e> <import { extract } from "@xberg-io/xberg"; if (typeof extract !== "function") process.exit(1)>' \
		'node <-p> <require.resolve("@xberg-io/xberg")>' \
		"node <$FIXTURE_ROOT/scripts/ci/smoke_test_node_binding.js> </installed/index.js> <$SMOKE_PDF> <$SMOKE_TEXT>"
}

assert_java_host() {
	local system="$1" library="$2" separator="$3"
	stub_scratch
	make_host_native "$library"
	printf 'class Xberg {}\n' >"$FIXTURE_ROOT/packages/java/io/xberg/Xberg.java"
	xberg_stub uname "echo $system"
	stub_argv mvn \
		'for argument in "$@"; do' \
		'	case "$argument" in -Dmdep.outputFile=*) printf /m2/dep.jar >"${argument#*=}" ;; esac' \
		'done'
	stub_argv javac
	stub_argv java 'printf "XBERG_FFI_LIB_PATH=%s\n" "$XBERG_FFI_LIB_PATH" >>"$XBERG_TRACE"'
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-musl-java-ffi.sh" host-native host
	xberg_assert_status 0
	xberg_assert_trace \
		"mvn <-q> <-f> <$FIXTURE_ROOT/packages/java/pom.xml> <-DincludeScope=compile> <dependency:build-classpath> <-Dmdep.outputFile=$SCRATCH/cp.txt>" \
		"javac <--release> <25> <--enable-preview> <-cp> </m2/dep.jar> <-d> <$SCRATCH/out> <$FIXTURE_ROOT/packages/java/io/xberg/Xberg.java> <$FIXTURE_ROOT/scripts/ci/fixtures/java-smoke/Smoke.java>" \
		"java <--enable-preview> <--enable-native-access=ALL-UNNAMED> <-cp> <$SCRATCH/out$separator/m2/dep.jar> <Smoke> <$SMOKE_PDF> <$SMOKE_TEXT>" \
		"XBERG_FFI_LIB_PATH=$XBERG_WORK/host-native/$library"
}

@test "Java host smoke should join the classpath with a colon on macOS" {
	assert_java_host Darwin libxberg_ffi.dylib :
}

@test "Java host smoke should join the classpath with a semicolon on Windows" {
	assert_java_host MINGW64_NT-10.0 xberg_ffi.dll ';'
}

@test "Csharp host smoke should mirror the package layout and copy the native closure beside the assembly" {
	stub_scratch
	make_host_native libxberg_ffi.dylib libonnxruntime.dylib
	mkdir -p "$FIXTURE_ROOT/packages/csharp/Xberg"
	printf 'project bytes\n' >"$FIXTURE_ROOT/packages/csharp/Xberg/Xberg.csproj"
	printf 'program bytes\n' >"$FIXTURE_ROOT/scripts/ci/fixtures/csharp-smoke/Program.cs"
	stub_argv dotnet \
		'if [ "$1" = build ]; then' \
		'	project_dir="$(dirname "$4")"' \
		'	[ -f "$project_dir/Program.cs" ] || exit 40' \
		'	[ -f "$project_dir/../../../../packages/csharp/Xberg/Xberg.csproj" ] || exit 41' \
		'	mkdir -p "$6"' \
		'else' \
		'	for file in "$(dirname "$2")"/*; do printf "output %s\n" "${file##*/}" >>"$XBERG_TRACE"; done' \
		'fi'
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-musl-csharp-ffi.sh" host-native host
	xberg_assert_status 0
	xberg_assert_trace \
		"dotnet <build> <-c> <Release> <$SCRATCH/scripts/ci/fixtures/csharp-smoke/Smoke.csproj> <-o> <$SCRATCH/out>" \
		"dotnet <exec> <$SCRATCH/out/Smoke.dll> <$SMOKE_PDF> <$SMOKE_TEXT>" \
		'output libonnxruntime.dylib' \
		'output libxberg_ffi.dylib'
}

stub_elixir_host() {
	stub_scratch
	printf 'mix bytes\n' >"$FIXTURE_ROOT/packages/elixir/mix.exs"
	printf '  "rustler_precompiled": {:hex, :rustler_precompiled, "9.9.9", "%064d", [:mix], [], "hexpm", "%064d"},\n' \
		1 2 >"$FIXTURE_ROOT/packages/elixir/mix.lock"
	stub_argv curl 'printf "hex bytes\n" >"${!#}"'
	stub_argv sha256sum 'printf "stdin %s\n" "$(cat)" >>"$XBERG_TRACE"'
	# The reading end traces after its input closes, which keeps the pipeline's trace ordered.
	xberg_stub tar \
		'[ "$1" != -xzf ] || cat >/dev/null' \
		'{ printf tar; printf " <%s>" "$@"; printf "\n"; } >>"$XBERG_TRACE"'
	stub_argv elixir \
		'{' \
		'	printf "MIX_ENV=%s\n" "$MIX_ENV"' \
		'	printf "CACHE=%s\n" "$RUSTLER_PRECOMPILED_GLOBAL_CACHE_PATH"' \
		'	printf "XBERG_PACKAGE_DIR=%s\n" "$XBERG_PACKAGE_DIR"' \
		'	cat checksum-Elixir.Xberg.Native.exs' \
		'	ls "$RUSTLER_PRECOMPILED_GLOBAL_CACHE_PATH"' \
		'} >>"$XBERG_TRACE"'
}

run_elixir_host() {
	printf 'feed  %s\n' "$1" >nif.tar.gz.sha256
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-musl-elixir-nif.sh" nif.tar.gz nif.tar.gz.sha256 host
}

@test "Elixir host smoke should verify the locked loader and load the cached archive" {
	stub_elixir_host
	local name loader="$XBERG_WORK/scratch/loader/lib/rustler_precompiled"
	for name in nif.tar.gz '*nif.tar.gz'; do
		rm -f "$XBERG_TRACE"
		run_elixir_host "$name"
		xberg_assert_status 0
		xberg_assert_trace \
			"curl <--fail> <--silent> <--show-error> <--location> <--retry> <3> <https://repo.hex.pm/tarballs/rustler_precompiled-9.9.9.tar> <-o> <$SCRATCH/loader/hex.tar>" \
			'sha256sum <-c> <->' \
			"stdin $(printf '%064d' 2)  $SCRATCH/loader/hex.tar" \
			"tar <-xf> <$SCRATCH/loader/hex.tar> <-O> <contents.tar.gz>" \
			"tar <-xzf> <-> <-C> <$SCRATCH/loader>" \
			"elixir <-r> <$loader/config/available_targets.ex> <-r> <$loader/config.ex> <-r> <$loader.ex> <$FIXTURE_ROOT/scripts/ci/smoke_test_elixir_nif.exs> <$SMOKE_PDF> <$SMOKE_TEXT>" \
			'MIX_ENV=prod' \
			"CACHE=$SCRATCH/cache" \
			"XBERG_PACKAGE_DIR=$FIXTURE_ROOT/packages/elixir" \
			'%{' \
			'  "nif.tar.gz" => "sha256:feed"' \
			'}' \
			'nif.tar.gz'
	done
}

@test "Elixir host smoke should reject a checksum that names another file" {
	stub_elixir_host
	local name
	for name in other.tar.gz '*other.tar.gz'; do
		rm -f "$XBERG_TRACE"
		run_elixir_host "$name"
		xberg_assert_status 1
		xberg_assert_output_contains 'checksum names other.tar.gz, not nif.tar.gz'
		! grep -q '^elixir' "$XBERG_TRACE" || return 1
	done
}

@test "Dart host smoke should run the probe from a copy of the package against the staged library" {
	stub_scratch
	make_host_native libxberg_dart.dylib
	mkdir -p "$FIXTURE_ROOT/packages/dart"
	printf 'name: xberg\n' >"$FIXTURE_ROOT/packages/dart/pubspec.yaml"
	stub_argv dart \
		'[ -f pubspec.yaml ] && [ -f bin/smoke_test_dart_native.dart ] || exit 40' \
		'printf "cwd %s\n" "$PWD" >>"$XBERG_TRACE"'
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-dart-native.sh" host-native host
	xberg_assert_status 0
	xberg_assert_trace \
		'dart <pub> <get>' \
		"cwd $SCRATCH/package" \
		"dart <run> <bin/smoke_test_dart_native.dart> <$XBERG_WORK/host-native/libxberg_dart.dylib> <$SMOKE_PDF> <$SMOKE_TEXT>" \
		"cwd $SCRATCH/package"
}

@test "FFI host smoke should probe the unpacked archive with the host Python" {
	stub_scratch
	mkdir -p stage/xberg-ffi/lib
	printf 'library bytes\n' >stage/xberg-ffi/lib/libxberg_ffi.so
	tar -czf ffi.tar.gz -C stage xberg-ffi
	stub_argv python3 '[ -f "$2/xberg-ffi/lib/libxberg_ffi.so" ] || exit 40'
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-ffi.sh" ffi.tar.gz host
	xberg_assert_status 0
	xberg_assert_trace \
		"python3 <$FIXTURE_ROOT/scripts/ci/smoke_test_ffi.py> <$SCRATCH> <$SMOKE_PDF> <$SMOKE_TEXT>"
}

stub_ruby_host() {
	stub_scratch
	stub_argv gem \
		'printf "GEM_HOME=%s\n" "$GEM_HOME" >>"$XBERG_TRACE"' \
		'case "$3" in *.gem) cat "$3" >>"$XBERG_TRACE" ;; esac'
	stub_argv ruby 'if [ "$1" = -I ]; then (cd "$2" && find . -type f | LC_ALL=C sort) >>"$XBERG_TRACE"; fi'
}

assert_ruby_gem_install() {
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-ruby-gem.sh" "$1"
	xberg_assert_status 0
	xberg_assert_trace \
		"gem <install> <--no-document> <$SCRATCH/input/xberg.gem>" \
		"GEM_HOME=$SCRATCH/gems" \
		'platform gem bytes' \
		"ruby <$SCRATCH/input/smoke_test_ruby_gem.rb> <$SCRATCH/input/musl-python-smoke.pdf> <$SMOKE_TEXT>"
}

@test "Ruby host smoke should install a gem file and extract with it" {
	stub_ruby_host
	printf 'platform gem bytes\n' >xberg-2.0.0-arm64-darwin.gem
	assert_ruby_gem_install xberg-2.0.0-arm64-darwin.gem
}

@test "Ruby host smoke should pick the platform gem over the retained source gem" {
	stub_ruby_host
	local platform
	for platform in x86_64-linux aarch64-linux arm64-darwin x64-mingw-ucrt; do
		rm -rf gems "$XBERG_TRACE"
		mkdir gems
		printf 'source gem bytes\n' >gems/xberg-2.0.0.gem
		printf 'platform gem bytes\n' >"gems/xberg-2.0.0-$platform.gem"
		assert_ruby_gem_install gems
	done
}

@test "Ruby host smoke should load a staged extension over the package sources" {
	stub_ruby_host
	mkdir -p "$FIXTURE_ROOT/packages/ruby/lib/xberg" stage/lib/xberg_rb/3.4.0
	printf 'ruby bytes\n' >"$FIXTURE_ROOT/packages/ruby/lib/xberg.rb"
	printf 'ruby bytes\n' >"$FIXTURE_ROOT/packages/ruby/lib/xberg/version.rb"
	printf 'extension bytes\n' >stage/lib/xberg_rb/3.4.0/xberg_rb.so
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-ruby-gem.sh" stage
	xberg_assert_status 0
	xberg_assert_trace \
		'gem <install> <--no-document> <sorbet-runtime>' \
		"GEM_HOME=$SCRATCH/gems" \
		"ruby <-I> <$SCRATCH/input/lib> <$SCRATCH/input/smoke_test_ruby_gem.rb> <$SCRATCH/input/musl-python-smoke.pdf> <$SMOKE_TEXT>" \
		'./xberg.rb' \
		'./xberg/version.rb' \
		'./xberg_rb/3.4.0/xberg_rb.so'
}

@test "Ruby gem smoke should refuse an ambiguous gem directory" {
	mkdir gems
	printf 'gem bytes\n' >gems/xberg-2.0.0-x86_64-linux.gem
	printf 'gem bytes\n' >gems/xberg-2.0.0-aarch64-linux.gem
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-ruby-gem.sh" gems
	xberg_assert_status 1
	xberg_assert_output_contains 'expected exactly one platform gem under gems, found 2'
}

@test "Ruby gem smoke should refuse a directory holding only the source gem" {
	mkdir gems
	printf 'gem bytes\n' >gems/xberg-2.0.0.gem
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-ruby-gem.sh" gems
	xberg_assert_status 1
	xberg_assert_output_contains 'expected exactly one platform gem under gems, found 0'
}

make_php_zip() {
	mkdir -p zip/php_xberg
	printf 'dll bytes\n' >"zip/php_xberg/$1"
	(cd zip && python3 -m zipfile -c ../php.zip php_xberg)
}

@test "Windows PHP smoke should load the unpacked extension with its directory first on PATH" {
	stub_scratch
	make_php_zip xberg.dll
	xberg_stub python 'exec python3 "$@"'
	stub_argv php 'printf "PATH0=%s\n" "${PATH%%:*}" >>"$XBERG_TRACE"'
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-php-windows.sh" php.zip
	xberg_assert_status 0
	xberg_assert_trace \
		"php <-n> <-d> <extension=$SCRATCH/php_xberg/xberg.dll> <$FIXTURE_ROOT/scripts/ci/smoke_test_php_extension.php> <$SMOKE_PDF> <$SMOKE_TEXT>" \
		"PATH0=$SCRATCH/php_xberg"
}

@test "Windows PHP smoke should reject an archive without the extension before running PHP" {
	stub_scratch
	make_php_zip other.dll
	xberg_stub python 'exec python3 "$@"'
	stub_argv php
	run "$BASH" "$FIXTURE_ROOT/scripts/ci/smoke-test-php-windows.sh" php.zip
	xberg_assert_status 1
	xberg_assert_output_contains 'no xberg.dll in php.zip'
	xberg_assert_trace_empty
}

# Stands in for the wasm-pack web bundle: `extract` returns the input text, or `FAKE_CONTENT`.
make_wasm_bundle() {
	mkdir pkg
	printf '{"type":"module"}\n' >pkg/package.json
	printf 'wasm bytes\n' >pkg/xberg_wasm_bg.wasm
	cat >pkg/xberg_wasm.js <<-'EOF'
		let initialised = "";
		export default async function init({ module_or_path }) {
		  initialised = new TextDecoder().decode(module_or_path);
		}
		export const WasmExtractInput = { fromBytes: (bytes, mimeType) => ({ bytes, mimeType }) };
		export const WasmOcrConfig = { default: () => ({}) };
		export const WasmExtractionConfig = { default: () => ({}) };
		export async function extract({ bytes, mimeType }, config) {
		  if (initialised !== "wasm bytes\n") throw new Error("bundle not initialized");
		  if (mimeType === "text/plain") {
		    return { results: [{ content: process.env.FAKE_CONTENT ?? new TextDecoder().decode(bytes) }] };
		  }
		  const { enabled, backend, language } = config?.ocr ?? {};
		  if (mimeType !== "image/png" || new TextDecoder().decode(bytes) !== "fixture" ||
		      enabled !== true || backend !== "tesseract" || language?.join(",") !== "eng") {
		    throw new Error("bad OCR call");
		  }
		  if (process.env.FAKE_OCR_FETCH) {
		    await fetch("https://example.invalid/eng.traineddata").catch(() => {});
		  }
		  return { results: [{ content: process.env.FAKE_OCR_CONTENT ?? "Helloworl" }] };
		}
	EOF
}

@test "WASM smoke should initialise the module bytes and pass only on the expected content" {
	make_wasm_bundle
	run node "$REPOSITORY_ROOT/scripts/ci/smoke_test_wasm.mjs" pkg
	xberg_assert_status 0
	xberg_assert_output 'SMOKE TEST PASSED: found "XBERG WASM SMOKE 490" in extracted content'
	FAKE_CONTENT='other text' run node "$REPOSITORY_ROOT/scripts/ci/smoke_test_wasm.mjs" pkg
	xberg_assert_status 1
	xberg_assert_output 'SMOKE TEST FAILED: "XBERG WASM SMOKE 490" not found in "other text"'
}

@test "WASM bundled OCR smoke should reject wrong text or a model fetch" {
	make_wasm_bundle
	printf fixture >page.png
	run node "$REPOSITORY_ROOT/scripts/ci/smoke_test_wasm.mjs" pkg page.png
	xberg_assert_status 0
	xberg_assert_output_contains 'BUNDLED OCR SMOKE PASSED'
	FAKE_OCR_CONTENT='other text' run node "$REPOSITORY_ROOT/scripts/ci/smoke_test_wasm.mjs" pkg page.png
	xberg_assert_status 1
	xberg_assert_output_contains 'BUNDLED OCR SMOKE FAILED'
	FAKE_OCR_FETCH=1 run node "$REPOSITORY_ROOT/scripts/ci/smoke_test_wasm.mjs" pkg page.png
	xberg_assert_status 1
	xberg_assert_output_contains '1 fetch attempts'
}

@test "WASM smoke should reject a call without a bundle directory" {
	run node "$REPOSITORY_ROOT/scripts/ci/smoke_test_wasm.mjs"
	xberg_assert_status 2
	xberg_assert_output 'usage: smoke_test_wasm.mjs <pkg/web directory> [OCR PNG fixture]'
}

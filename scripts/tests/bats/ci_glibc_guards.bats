#!/usr/bin/env bats

setup() {
	bats_load_library xberg-bats
	xberg_setup
	REPOSITORY_ROOT="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd -P)"
	cd "$XBERG_WORK"
	export SYMBOLS_FILE="$BATS_TEST_TMPDIR/symbols"
	printf '00000000 DF *UND* 0 (GLIBC_2.28) memcpy\n' >"$SYMBOLS_FILE"
	unset OBJDUMP_FAILURE
	xberg_stub objdump \
		'printf "%s\n" "$*" >>"$XBERG_TRACE"' \
		'cat "$SYMBOLS_FILE"' \
		'exit "${OBJDUMP_FAILURE:-0}"'
	mkdir -p native crates/xberg-node/artifacts
	printf 'ffi\n' >native/libxberg_ffi.so
	printf 'ort\n' >native/libonnxruntime.so.1
	printf 'node\n' >crates/xberg-node/artifacts/xberg-node.linux-x64-gnu.node
}

@test "artifact glibc guard should inspect every native library in a genuine archive" {
	tar -czf native.tar.gz native
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-glibc-floor.sh" native.tar.gz
	xberg_assert_status 0
	xberg_assert_output_contains 'artifact passes the glibc floor gate'
	[ "$(wc -l <"$XBERG_TRACE" | tr -d '[:space:]')" -eq 2 ]
	xberg_assert_output_contains 'OK libxberg_ffi.so'
	xberg_assert_output_contains 'OK libonnxruntime.so.1'
}

@test "artifact glibc guard should reject a too-new symbol and honor an explicit floor" {
	printf '00000000 DF *UND* 0 (GLIBC_2.34) close_range\n' >"$SYMBOLS_FILE"
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-glibc-floor.sh" native
	xberg_assert_status 1
	xberg_assert_output_contains 'requires glibc 2.34 > floor 2.28'
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-glibc-floor.sh" native 2.34
	xberg_assert_status 0
	xberg_assert_output_contains 'artifact passes the glibc floor gate'
}

@test "artifact glibc guard should reject newer unversioned libc helpers and absent ORT" {
	printf '00000000 DF *UND* 0 __libc_single_threaded\n' >"$SYMBOLS_FILE"
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-glibc-floor.sh" native
	xberg_assert_status 1
	xberg_assert_output_contains 'references too-new symbols: __libc_single_threaded'
	printf '00000000 DF *UND* 0 (GLIBC_2.17) memcpy\n' >"$SYMBOLS_FILE"
	rm native/libonnxruntime.so.1
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-glibc-floor.sh" native
	xberg_assert_status 1
	xberg_assert_output_contains 'has no libonnxruntime.so bundled in the artifact'
}

@test "artifact glibc guard should reject an empty tree and an unreadable native library" {
	mkdir empty
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-glibc-floor.sh" empty
	xberg_assert_status 1
	xberg_assert_output_contains 'no native library found under'
	xberg_assert_trace_empty
	export OBJDUMP_FAILURE=8
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-glibc-floor.sh" native
	xberg_assert_status 1
	xberg_assert_output_contains 'is not a readable native library'
}

@test "Node glibc guard should inspect the selected architecture and skip other targets" {
	run env TARGET=x86_64-unknown-linux-gnu bash "$REPOSITORY_ROOT/scripts/publish/node/verify-glibc-floor.sh"
	xberg_assert_status 0
	xberg_assert_trace '-T crates/xberg-node/artifacts/xberg-node.linux-x64-gnu.node'
	xberg_assert_output_contains 'Symbol audit PASSED'
	rm "$XBERG_TRACE"
	run env TARGET=aarch64-apple-darwin bash "$REPOSITORY_ROOT/scripts/publish/node/verify-glibc-floor.sh"
	xberg_assert_status 0
	xberg_assert_output_contains 'not a linux-gnu prebuild'
	xberg_assert_trace_empty
}

@test "Node glibc guard should reject empty symbol output instead of a zero-work pass" {
	: >"$SYMBOLS_FILE"
	run env TARGET=x86_64-unknown-linux-gnu bash "$REPOSITORY_ROOT/scripts/publish/node/verify-glibc-floor.sh"
	xberg_assert_status 1
	xberg_assert_output_contains 'no GLIBC_* version symbols found'
}

@test "Node glibc guard should reject newer GLIBC GLIBCXX and C23 references independently" {
	for symbol in GLIBC_2.34 GLIBCXX_3.4.26 __isoc23_strtol; do
		printf '00000000 DF *UND* 0 (GLIBC_2.17) memcpy\n00000000 DF *UND* 0 %s\n' "$symbol" >"$SYMBOLS_FILE"
		run env TARGET=x86_64-unknown-linux-gnu bash "$REPOSITORY_ROOT/scripts/publish/node/verify-glibc-floor.sh"
		xberg_assert_status 1
		xberg_assert_output_contains "$symbol"
		xberg_assert_output_contains 'refusing to package and publish'
	done
}

@test "Node glibc guard should reject an absent selected prebuild before symbol inspection" {
	run env TARGET=aarch64-unknown-linux-gnu bash "$REPOSITORY_ROOT/scripts/publish/node/verify-glibc-floor.sh"
	xberg_assert_status 1
	xberg_assert_output_contains 'xberg-node.linux-arm64-gnu.node not found'
	xberg_assert_trace_empty
}

# A stub readelf prints the NEEDED lines that sit in "needed/<classifier>/<library>" and fails for a
# library with a "needed/<classifier>/<library>.unreadable" marker, so each case states what the library
# links against. The lists sit outside the natives directory, so the guard does not take them for libraries.
stub_java_natives_readelf() {
	xberg_stub readelf \
		'printf "readelf %s\n" "$*" >>"$XBERG_TRACE"' \
		'list="needed/${2#natives/}"' \
		'[ ! -e "$list.unreadable" ] || { printf "readelf: Error: Not an ELF file\n"; exit 1; }' \
		'[ -f "$list" ] || exit 0' \
		'while IFS= read -r soname; do' \
		'printf " 0x0000000000000001 (NEEDED)             Shared library: [%s]\n" "$soname"' \
		'done <"$list"'
}

make_java_native() {
	local classifier="$1"
	shift
	mkdir -p "natives/$classifier" "needed/$classifier"
	printf 'ffi\n' >"natives/$classifier/libxberg_ffi.so"
	printf '%s\n' "$@" >"needed/$classifier/libxberg_ffi.so"
}

@test "Java natives guard should pass when each library has every library it needs beside it" {
	stub_java_natives_readelf
	make_java_native linux-x86_64 libonnxruntime.so.1 libm.so.6
	printf 'ort\n' >natives/linux-x86_64/libonnxruntime.so.1
	make_java_native linux-musl-x86_64 libonnxruntime.so.1
	printf 'ort\n' >natives/linux-musl-x86_64/libonnxruntime.so.1
	make_java_native macos-arm64
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" natives
	xberg_assert_status 0
	xberg_assert_output_contains 'shared libraries checked: 5; each has every library it needs'
	xberg_assert_output_contains 'OK natives/linux-x86_64/libxberg_ffi.so -> libonnxruntime.so.1 beside it'
}

@test "Java natives guard should reject a jar layout that holds only the library" {
	stub_java_natives_readelf
	make_java_native linux-x86_64 libonnxruntime.so.1
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" natives
	xberg_assert_status 1
	xberg_assert_output_contains 'MISSING libonnxruntime.so.1: natives/linux-x86_64/libxberg_ffi.so needs it'
	xberg_assert_output_contains 'missing libraries: 1'
}

@test "Java natives guard should name only the classifier that lacks its runtime" {
	stub_java_natives_readelf
	make_java_native linux-x86_64 libonnxruntime.so.1
	printf 'ort\n' >natives/linux-x86_64/libonnxruntime.so.1
	make_java_native linux-musl-aarch64 libonnxruntime.so.1
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" natives
	xberg_assert_status 1
	xberg_assert_output_contains 'MISSING libonnxruntime.so.1: natives/linux-musl-aarch64/libxberg_ffi.so'
	[[ "$output" != *'MISSING libonnxruntime.so.1: natives/linux-x86_64'* ]]
}

@test "Java natives guard should reject an unversioned runtime when the library needs the versioned soname" {
	stub_java_natives_readelf
	make_java_native linux-x86_64 libonnxruntime.so.1
	printf 'ort\n' >natives/linux-x86_64/libonnxruntime.so
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" natives
	xberg_assert_status 1
	xberg_assert_output_contains 'MISSING libonnxruntime.so.1'
}

@test "Java natives guard should reject an empty runtime file" {
	stub_java_natives_readelf
	make_java_native linux-x86_64 libonnxruntime.so.1
	: >natives/linux-x86_64/libonnxruntime.so.1
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" natives
	xberg_assert_status 1
	xberg_assert_output_contains 'MISSING libonnxruntime.so.1'
}

# Writes a non-empty library beside libxberg_ffi.so; the rest of the arguments are its NEEDED entries.
make_java_closure_file() {
	local classifier="$1" name="$2"
	shift 2
	printf 'lib\n' >"natives/$classifier/$name"
	printf '%s\n' "$@" >"needed/$classifier/$name"
}

@test "Java natives guard should read the libraries that the bundled runtime needs" {
	stub_java_natives_readelf
	make_java_native linux-musl-x86_64 libonnxruntime.so.1 libc.musl-x86_64.so.1
	make_java_closure_file linux-musl-x86_64 libonnxruntime.so.1 libre2.so.11 libc.musl-x86_64.so.1
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" natives
	xberg_assert_status 1
	xberg_assert_output_contains 'MISSING libre2.so.11: natives/linux-musl-x86_64/libonnxruntime.so.1 needs it'
	xberg_assert_output_contains 'missing libraries: 1'
	make_java_closure_file linux-musl-x86_64 libre2.so.11 libc.musl-x86_64.so.1
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" natives
	xberg_assert_status 0
	xberg_assert_output_contains 'shared libraries checked: 3'
}

@test "Java natives guard should follow the closure through every bundled library" {
	stub_java_natives_readelf
	make_java_native linux-musl-aarch64 libonnxruntime.so.1 libc.musl-aarch64.so.1
	make_java_closure_file linux-musl-aarch64 libonnxruntime.so.1 libabsl_base.so.1 libc.musl-aarch64.so.1
	make_java_closure_file linux-musl-aarch64 libabsl_base.so.1 libabsl_raw.so.1
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" natives
	xberg_assert_status 1
	xberg_assert_output_contains 'MISSING libabsl_raw.so.1: natives/linux-musl-aarch64/libabsl_base.so.1'
	[[ "$output" != *'MISSING libabsl_base'* ]]
}

@test "Java natives guard should take libstdc++ and libgcc_s from a glibc host but not from a musl host" {
	stub_java_natives_readelf
	make_java_native linux-x86_64 libonnxruntime.so.1
	make_java_closure_file linux-x86_64 libonnxruntime.so.1 libstdc++.so.6 libgcc_s.so.1 libc.so.6 libm.so.6
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" natives
	xberg_assert_status 0
	make_java_native linux-musl-x86_64 libonnxruntime.so.1 libc.musl-x86_64.so.1
	make_java_closure_file linux-musl-x86_64 libonnxruntime.so.1 libstdc++.so.6 libgcc_s.so.1 libc.musl-x86_64.so.1
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" natives
	xberg_assert_status 1
	xberg_assert_output_contains 'MISSING libstdc++.so.6: natives/linux-musl-x86_64/libonnxruntime.so.1'
	xberg_assert_output_contains 'MISSING libgcc_s.so.1: natives/linux-musl-x86_64/libonnxruntime.so.1'
	[[ "$output" != *'MISSING libstdc++.so.6: natives/linux-x86_64'* ]]
}

java_musl_stage_step() {
	awk '
		/^  java-natives-musl:$/ { job = 1; next }
		/^  [a-z][a-z0-9-]*:$/ { job = 0 }
		job && /^      - name: Stage native lib for Java classifier layout$/ { step = 1; next }
		step && /^      - / { step = 0 }
		step && /^        run: \|$/ { run = 1; next }
		step && run && /^          / { sub(/^          /, ""); print }
	' "$REPOSITORY_ROOT/.github/workflows/publish.yaml"
}

@test "musl Java staging should ship the whole closure the Dockerfile builds beside the library" {
	java_musl_stage_step >stage.sh
	[ -s stage.sh ]
	mkdir build-output
	printf 'ffi\n' >build-output/libxberg_ffi.so
	printf 'ort\n' >build-output/libonnxruntime.so.1
	printf 'pb\n' >build-output/libprotobuf-lite.so.30
	printf 'notes\n' >build-output/BUILDINFO
	run env CLASSIFIER=linux-musl-x86_64 bash stage.sh
	xberg_assert_status 0
	local staged expected
	staged="$(ls dist/java-natives/linux-musl-x86_64 | paste -sd, -)"
	expected="libonnxruntime.so.1,libprotobuf-lite.so.30,libxberg_ffi.so"
	[ "$staged" = "$expected" ]
}

@test "musl Java staging should fail when the build produced no library" {
	java_musl_stage_step >stage.sh
	mkdir build-output
	printf 'ort\n' >build-output/libonnxruntime.so.1
	run env CLASSIFIER=linux-musl-x86_64 bash stage.sh
	xberg_assert_status 1
	[ ! -e dist/java-natives/linux-musl-x86_64/libonnxruntime.so.1 ]
}

@test "Java natives guard should reject a tree without libraries and an unreadable library" {
	stub_java_natives_readelf
	mkdir empty
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" empty
	xberg_assert_status 1
	xberg_assert_output_contains 'no shared library found under empty'
	make_java_native linux-x86_64 libonnxruntime.so.1
	: >needed/linux-x86_64/libxberg_ffi.so.unreadable
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" natives
	xberg_assert_status 1
	xberg_assert_output_contains 'is not a readable ELF library'
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" absent
	xberg_assert_status 1
	xberg_assert_output_contains 'natives directory not found: absent'
}

# Builds real shared libraries, so readelf reads genuine NEEDED entries: libxberg_ffi.so needs
# libmid.so.1, and libmid.so.1 needs libbase.so.2. The runtime is two levels below the library.
make_java_elf_chain() {
	local dir="$1"
	mkdir -p "$dir" elf
	printf 'int base_value(void) { return 1; }\n' >elf/base.c
	printf 'int base_value(void);\nint mid_value(void) { return base_value(); }\n' >elf/mid.c
	printf 'int mid_value(void);\nint ffi_value(void) { return mid_value(); }\n' >elf/ffi.c
	cc -shared -fPIC -o "$dir/libbase.so.2" -Wl,-soname,libbase.so.2 elf/base.c
	cc -shared -fPIC -o "$dir/libmid.so.1" -Wl,-soname,libmid.so.1 elf/mid.c \
		-Wl,--no-as-needed -L"$dir" -l:libbase.so.2
	cc -shared -fPIC -o "$dir/libxberg_ffi.so" elf/ffi.c \
		-Wl,--no-as-needed -L"$dir" -l:libmid.so.1 -Wl,-rpath,'$ORIGIN'
}

@test "Java natives guard should name a versioned library that is missing two levels down" {
	[ "$(uname -s)" = Linux ] || skip 'requires an ELF linker'
	command -v cc >/dev/null
	make_java_elf_chain natives/linux-musl-x86_64
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" natives
	xberg_assert_status 0
	xberg_assert_output_contains 'shared libraries checked: 3'
	mv natives/linux-musl-x86_64/libbase.so.2 elf/omitted
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" natives
	xberg_assert_status 1
	xberg_assert_output_contains 'MISSING libbase.so.2: natives/linux-musl-x86_64/libmid.so.1 needs it'
	[[ "$output" != *'MISSING libmid.so.1'* ]]
	cp natives/linux-musl-x86_64/libmid.so.1 natives/linux-musl-x86_64/libbase.so
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" natives
	xberg_assert_status 1
	xberg_assert_output_contains 'MISSING libbase.so.2'
}

@test "Java natives guard should read the finished jar and require each classifier it is given" {
	[ "$(uname -s)" = Linux ] || skip 'requires an ELF linker'
	command -v cc >/dev/null
	make_java_elf_chain natives/linux-x86_64
	make_java_elf_chain natives/linux-musl-x86_64
	python3 -m zipfile -c xberg.jar natives
	mkdir scratch
	run env TMPDIR="$PWD/scratch" bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" \
		xberg.jar linux-x86_64 linux-musl-x86_64
	xberg_assert_status 0
	xberg_assert_output_contains 'shared libraries checked: 6'
	[ -z "$(ls scratch)" ]
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" xberg.jar linux-x86_64 linux-aarch64
	xberg_assert_status 1
	xberg_assert_output_contains 'classifier linux-aarch64 holds no shared library in xberg.jar'
	mv natives/linux-musl-x86_64/libbase.so.2 elf/omitted
	python3 -m zipfile -c omitted.jar natives
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" omitted.jar linux-x86_64 linux-musl-x86_64
	xberg_assert_status 1
	xberg_assert_output_contains 'MISSING libbase.so.2'
	[ "$(printf '%s\n' "$output" | grep -c 'MISSING .*/linux-x86_64/')" -eq 0 ]
	run bash "$REPOSITORY_ROOT/scripts/ci/verify-java-natives-closure.sh" absent.jar linux-x86_64
	xberg_assert_status 1
	xberg_assert_output_contains 'jar not found: absent.jar'
}

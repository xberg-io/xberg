#!/usr/bin/env bats

setup() {
	bats_load_library xberg-bats
	xberg_setup
	REPOSITORY_ROOT="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd -P)"
	STAGER="$REPOSITORY_ROOT/scripts/ci/gpu/stage-cuda13-runtime.sh"
	DRIVER_CHECK="$REPOSITORY_ROOT/scripts/ci/gpu/check-cuda13-driver.sh"
	export RUNNER_TEMP="$BATS_TEST_TMPDIR/runner"
	mkdir -p "$RUNNER_TEMP"
}

# nvidia-smi answers a bare call with NVIDIA_SMI_STATUS and the driver query with one line per
# entry of NVIDIA_DRIVERS (space-separated).
stub_nvidia_smi() {
	export NVIDIA_DRIVERS="$1" NVIDIA_SMI_STATUS="${2:-0}"
	xberg_stub nvidia-smi \
		'[ "$#" -gt 0 ] || exit "$NVIDIA_SMI_STATUS"' \
		'case "$*" in *query-gpu=driver_version\ *) for d in $NVIDIA_DRIVERS; do printf "%s\n" "$d"; done ;; *query-gpu=name,driver_version*) for d in $NVIDIA_DRIVERS; do printf "NVIDIA L4, %s, 23034 MiB\n" "$d"; done ;; *) exit 98 ;; esac'
}

@test "CUDA 13 driver check should accept driver 580 and newer on every GPU" {
	stub_nvidia_smi "580.65.06 620.12"
	run bash "$DRIVER_CHECK"
	xberg_assert_status 0
	xberg_assert_output_contains 'NVIDIA L4, 580.65.06, 23034 MiB'
	xberg_assert_output_contains 'NVIDIA driver supports CUDA 13 (minimum 580)'
}

@test "CUDA 13 driver check should name a driver too old for CUDA 13" {
	stub_nvidia_smi "620.12 575.57.08"
	run bash "$DRIVER_CHECK"
	xberg_assert_status 1
	xberg_assert_output_contains '::error::NVIDIA driver 575.57.08 cannot run CUDA 13, which ONNX Runtime 1.32.0 needs; install driver 580 or newer'
}

@test "CUDA 13 driver check should fail without a working nvidia-smi or a driver version" {
	stub_nvidia_smi "580.65.06" 9
	run bash "$DRIVER_CHECK"
	xberg_assert_status 1
	xberg_assert_output_contains '::error::nvidia-smi failed: no NVIDIA GPU or driver detected'

	stub_nvidia_smi ""
	run bash "$DRIVER_CHECK"
	xberg_assert_status 1
	xberg_assert_output_contains '::error::nvidia-smi reported no driver version'

	stub_nvidia_smi "unknown"
	run bash "$DRIVER_CHECK"
	xberg_assert_status 1
	xberg_assert_output_contains '::error::NVIDIA driver unknown cannot run CUDA 13'
}

# Builds two wheel fixtures with the real layouts (nvidia/cu13/lib, nvidia/cudnn/lib), a manifest
# pinning them, and a curl that serves them; CUDA_FIXTURE_MODE=tamper serves altered bytes.
prepare_wheels() {
	export CUDA_FIXTURES="$BATS_TEST_TMPDIR/fixtures" CUDA_FIXTURE_MODE=ok
	MANIFEST="$BATS_TEST_TMPDIR/cuda.sha256"
	mkdir -p "$CUDA_FIXTURES"
	python3 - "$CUDA_FIXTURES" "${1:-}" <<'PYTHON'
import sys
import zipfile
from pathlib import Path

root, omit = Path(sys.argv[1]), sys.argv[2]
cuda = ["libcudart.so.13", "libcublas.so.13", "libcublasLt.so.13", "libcurand.so.10", "libcufft.so.12",
        "libnvJitLink.so.13", "libnvrtc.so.13", "libnvrtc-builtins.so.13.5"]
with zipfile.ZipFile(root / "nvidia_cuda-13.5.37-py3-none-manylinux_2_27_x86_64.whl", "w") as archive:
    for name in cuda:
        if name != omit:
            archive.writestr(f"nvidia/cu13/lib/{name}", f"{name}\n")
    archive.writestr("nvidia/cu13/lib/libcudart_static.a", "static\n")
    archive.writestr("nvidia/cu13/include/cuda_runtime.h", "header\n")
with zipfile.ZipFile(root / "nvidia_cudnn_cu13-9.28.1.4-py3-none-manylinux_2_27_x86_64.whl", "w") as archive:
    archive.writestr("nvidia/cudnn/lib/libcudnn.so.9", "libcudnn.so.9\n")
    archive.writestr("nvidia/cudnn/lib/libcudnn_ops.so.9", "libcudnn_ops.so.9\n")
PYTHON
	{
		printf '# comment rows are ignored\n'
		for wheel in "$CUDA_FIXTURES"/*.whl; do
			sum="$(shasum -a 256 "$wheel")"
			printf '%s %s https://files.pythonhosted.org/packages/aa/bb/%s\n' "${sum%% *}" "${wheel##*/}" "${wheel##*/}"
		done
	} >"$MANIFEST"
	xberg_stub curl \
		'printf "%s\n" "$*" >>"$XBERG_TRACE"' \
		'while [ "$#" -gt 0 ]; do if [ "$1" = -o ]; then out="$2"; fi; url="$1"; shift; done' \
		'if [ "$CUDA_FIXTURE_MODE" = tamper ]; then printf "tampered\n" >"$out"; else cp "$CUDA_FIXTURES/${url##*/}" "$out"; fi'
}

@test "CUDA 13 stager should stage every pinned shared library flat and nothing else" {
	prepare_wheels
	run bash "$STAGER" "$MANIFEST" "$RUNNER_TEMP/cuda13/lib" "$RUNNER_TEMP/wheels"
	xberg_assert_status 0
	xberg_assert_output_contains 'nvidia_cudnn_cu13-9.28.1.4-py3-none-manylinux_2_27_x86_64.whl: SHA-256 verified'
	xberg_assert_output_contains "Staged 10 CUDA 13 libraries in $RUNNER_TEMP/cuda13/lib"
	xberg_assert_file "$RUNNER_TEMP/cuda13/lib/libcudnn.so.9" 'libcudnn.so.9'
	xberg_assert_file "$RUNNER_TEMP/cuda13/lib/libcublasLt.so.13" 'libcublasLt.so.13'
	run ls "$RUNNER_TEMP/cuda13/lib"
	[ "${#lines[@]}" -eq 10 ]
	[ ! -e "$RUNNER_TEMP/cuda13/lib/libcudart_static.a" ]
	[ "$(grep -c files.pythonhosted.org "$XBERG_TRACE")" -eq 2 ]
	[ -z "$(ls "$RUNNER_TEMP" | grep cuda13-stage || true)" ]
}

@test "CUDA 13 stager should reuse a restored wheel only while it matches its pin" {
	prepare_wheels
	mkdir -p "$RUNNER_TEMP/wheels"
	cp "$CUDA_FIXTURES"/nvidia_cuda-*.whl "$RUNNER_TEMP/wheels/"
	printf 'stale\n' >"$RUNNER_TEMP/wheels/nvidia_cudnn_cu13-9.28.1.4-py3-none-manylinux_2_27_x86_64.whl"
	run bash "$STAGER" "$MANIFEST" "$RUNNER_TEMP/cuda13/lib" "$RUNNER_TEMP/wheels"
	xberg_assert_status 0
	[ "$(grep -c files.pythonhosted.org "$XBERG_TRACE")" -eq 1 ]
	grep -q nvidia_cudnn_cu13 "$XBERG_TRACE"
	xberg_assert_file "$RUNNER_TEMP/cuda13/lib/libcudnn_ops.so.9" 'libcudnn_ops.so.9'
}

@test "CUDA 13 stager should fail on a tampered download and keep the previous libraries" {
	prepare_wheels
	mkdir -p "$RUNNER_TEMP/cuda13/lib"
	printf 'previous\n' >"$RUNNER_TEMP/cuda13/lib/marker"
	export CUDA_FIXTURE_MODE=tamper
	run bash "$STAGER" "$MANIFEST" "$RUNNER_TEMP/cuda13/lib" "$RUNNER_TEMP/wheels"
	xberg_assert_status 1
	xberg_assert_output_contains 'SHA-256 mismatch for nvidia_cuda-13.5.37-py3-none-manylinux_2_27_x86_64.whl'
	xberg_assert_file "$RUNNER_TEMP/cuda13/lib/marker" 'previous'
}

@test "CUDA 13 stager should refuse wheels that lack a library the CUDA provider loads" {
	prepare_wheels libcublasLt.so.13
	run bash "$STAGER" "$MANIFEST" "$RUNNER_TEMP/cuda13/lib" "$RUNNER_TEMP/wheels"
	xberg_assert_status 1
	xberg_assert_output_contains 'Pinned CUDA wheels lack libcublasLt.so.13'
	[ ! -e "$RUNNER_TEMP/cuda13/lib" ]
}

@test "CUDA 13 stager should refuse a wheel pinned outside PyPI before any download" {
	prepare_wheels
	sed -i.bak '2s#https://files.pythonhosted.org/packages/aa/bb/#https://example.com/#' "$MANIFEST"
	run bash "$STAGER" "$MANIFEST" "$RUNNER_TEMP/cuda13/lib" "$RUNNER_TEMP/wheels"
	xberg_assert_status 1
	xberg_assert_output_contains 'has an unexpected URL: https://example.com/'
	[ ! -e "$XBERG_TRACE" ]
}

@test "GPU workflow should stage CUDA 13 before the ORT CUDA provider and keep candle on CUDA 12" {
	run python3 - "$REPOSITORY_ROOT" <<'PYTHON'
import re
import sys
from pathlib import Path

root = Path(sys.argv[1])
text = (root / ".github/workflows/ci-gpu.yaml").read_text()

def job(name):
    [body] = re.findall(rf"(?ms)^  {name}:\n(.*?)(?=^  [a-z][a-z0-9-]+:\n|\Z)", text)
    return body

def steps(body):
    return re.split(r"(?m)^      - ", body)[1:]

action = (root / ".github/actions/setup-onnx-runtime/action.yml").read_text()
[default] = re.findall(r'(?m)^  ort-version:\n(?:    [^\n]*\n)*?    default: "([^"]+)"$', action)
assert re.findall(r'(?m)^  ORT_VERSION: "([^"]+)"$', text) == [default] == ["1.32.0"], default

[features] = re.findall(r'(?m)^          features: "([^"]+)"$', job("build"))
features = features.split(",")
assert "cuda" in features and "ort-dynamic" in features, features
assert not any("tensorrt" in feature for feature in features), features

gpu = steps(job("gpu-tests"))
def index(marker):
    found = [i for i, step in enumerate(gpu) if marker in step]
    assert len(found) == 1, (marker, len(found))
    return found[0]
driver = index("run: bash scripts/ci/gpu/check-cuda13-driver.sh")
cache = index("key: cuda13-wheels-${{ hashFiles('scripts/ci/gpu/cuda13-runtime.sha256') }}")
stage = index("bash scripts/ci/gpu/stage-cuda13-runtime.sh scripts/ci/gpu/cuda13-runtime.sha256")
ort = index("uses: xberg-io/actions/setup-onnx-runtime-gpu@v1")
verify = index("libonnxruntime_providers_cuda.so")
tests = index("./gpu-acceleration-test --ignored --nocapture")
assert driver < cache < stage < ort < verify < tests, (driver, cache, stage, ort, verify, tests)
assert 'echo "LD_LIBRARY_PATH=${lib}${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" >>"$GITHUB_ENV"' in gpu[stage]
assert "version: ${{ env.ORT_VERSION }}" in gpu[ort] and "id: ort" in gpu[ort]
assert "ORT_LIB_DIR: ${{ steps.ort.outputs.lib-dir }}" in gpu[verify] and "grep 'not found'" in gpu[verify]
assert "cuda-toolkit" not in job("gpu-tests") and "tensorrt" not in job("gpu-tests").lower()

for name in ("build-candle", "candle-gpu-tests"):
    body = job(name)
    assert "sudo apt-get install -y --no-install-recommends cuda-toolkit-12-6" in body, name
    assert "cuda13" not in body, name

rows = [line.split() for line in (root / "scripts/ci/gpu/cuda13-runtime.sha256").read_text().splitlines()
        if line.strip() and not line.startswith("#")]
assert all(len(row) == 3 and re.fullmatch(r"[0-9a-f]{64}", row[0]) for row in rows), rows
assert all(row[2].startswith("https://files.pythonhosted.org/packages/") and row[2].endswith("/" + row[1]) for row in rows)
projects = sorted(re.sub(r"-[0-9][^-]*-py3-.*$", "", row[1]) for row in rows)
assert projects == sorted(["nvidia_cuda_runtime", "nvidia_cuda_nvrtc", "nvidia_nvjitlink", "nvidia_cublas",
                           "nvidia_curand", "nvidia_cufft", "nvidia_cudnn_cu13"]), projects
assert all("x86_64" in row[1] for row in rows)
print(f"Verified {len(gpu)} gpu-tests steps and {len(rows)} pinned CUDA wheels")
PYTHON
	xberg_assert_status 0
	xberg_assert_output_contains 'pinned CUDA wheels'
}

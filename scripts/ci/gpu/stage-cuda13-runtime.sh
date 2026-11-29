#!/usr/bin/env bash
# Stages the CUDA 13 and cuDNN 9 user-space libraries the ONNX Runtime CUDA execution provider
# loads, from NVIDIA's PyPI wheels pinned by SHA-256, into one lib directory. The wheels need no
# root and leave the self-hosted runner's system CUDA (the candle jobs' 12.x toolkit) untouched;
# every CUDA 13 library carries a distinct SONAME, so the two never resolve to each other. ~keep
set -euo pipefail

manifest="${1:?wheel manifest required}"
lib_dir="${2:?destination lib directory required}"
wheel_dir="${3:?wheel download directory required}"
script_dir="$(CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
verify="$script_dir/../actions/setup-onnx-runtime/verify-archive.sh"
required=(libcudart.so.13 libcublas.so.13 libcublasLt.so.13 libcurand.so.10 libcufft.so.12
  libnvJitLink.so.13 libnvrtc.so.13 libcudnn.so.9)

rows="$(awk '{ sub(/\r$/, "") } NF && $1 !~ /^#/' "$manifest")"
if [ -z "$rows" ]; then
  echo "No pinned CUDA wheels in $manifest" >&2
  exit 1
fi
while read -r _ wheel url; do
  case "$url" in
  "https://files.pythonhosted.org/packages/"*"/$wheel") ;;
  *)
    printf 'Pinned wheel %s has an unexpected URL: %s\n' "$wheel" "$url" >&2
    exit 1
    ;;
  esac
done <<<"$rows"

curl_options=(--proto '=https' --proto-redir '=https' --retry 5 --retry-delay 5 --retry-all-errors)
mkdir -p "$wheel_dir"
work="$(mktemp -d "${RUNNER_TEMP:?RUNNER_TEMP required}/cuda13-stage.XXXXXX")"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/lib"
while read -r _ wheel url; do
  # A restored wheel is reused only when it still matches its pin. ~keep
  if [ ! -f "$wheel_dir/$wheel" ] || ! bash "$verify" "$wheel_dir/$wheel" "$manifest" >/dev/null 2>&1; then
    rm -f "$wheel_dir/$wheel"
    curl "${curl_options[@]}" -fsSL -o "$wheel_dir/$wheel" "$url"
  fi
  bash "$verify" "$wheel_dir/$wheel" "$manifest"
  python3 - "$wheel_dir/$wheel" "$work/lib" <<'PYTHON'
import re
import shutil
import sys
import zipfile
from pathlib import Path

wheel, destination = sys.argv[1], Path(sys.argv[2])
with zipfile.ZipFile(wheel) as archive:
    for member in archive.namelist():
        if re.fullmatch(r"nvidia/[A-Za-z0-9_]+/lib/[A-Za-z0-9_.+-]+\.so(\.[0-9.]+)?", member):
            with archive.open(member) as source, (destination / Path(member).name).open("wb") as target:
                shutil.copyfileobj(source, target, 1 << 20)
PYTHON
done <<<"$rows"

missing=()
for library in "${required[@]}"; do
  [ -f "$work/lib/$library" ] || missing+=("$library")
done
if [ "${#missing[@]}" -ne 0 ]; then
  printf 'Pinned CUDA wheels lack %s\n' "${missing[*]}" >&2
  exit 1
fi
mkdir -p "$(dirname "$lib_dir")"
rm -rf "$lib_dir"
mv "$work/lib" "$lib_dir"
printf 'Staged %s CUDA 13 libraries in %s\n' "$(find "$lib_dir" -type f | wc -l | tr -d '[:space:]')" "$lib_dir"

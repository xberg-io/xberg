#!/usr/bin/env bash
# Fails unless the NVIDIA driver can run CUDA 13, which ONNX Runtime 1.32.0's CUDA build needs.
# NVIDIA CUDA Toolkit release notes, Table 3 "CUDA Toolkit and Minimum Required Driver Version
# for CUDA Minor Version Compatibility": CUDA 13.x needs driver >= 580. ~keep
set -euo pipefail

minimum=580
if ! nvidia-smi >/dev/null; then
  echo "::error::nvidia-smi failed: no NVIDIA GPU or driver detected"
  exit 1
fi
nvidia-smi --query-gpu=name,driver_version,memory.total --format=csv,noheader
drivers="$(nvidia-smi --query-gpu=driver_version --format=csv,noheader)"
if [ -z "$drivers" ]; then
  echo "::error::nvidia-smi reported no driver version"
  exit 1
fi
while read -r driver; do
  major="${driver%%.*}"
  if [[ ! "$major" =~ ^[0-9]+$ ]] || [ "$major" -lt "$minimum" ]; then
    echo "::error::NVIDIA driver ${driver} cannot run CUDA 13, which ONNX Runtime 1.32.0 needs; install driver ${minimum} or newer"
    exit 1
  fi
done <<<"$drivers"
echo "NVIDIA driver supports CUDA 13 (minimum ${minimum})"

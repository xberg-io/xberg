#!/usr/bin/env bash
set -euo pipefail

ready=0
for attempt in $(seq 1 60); do
  state=$(timeout 5s adb get-state 2>/dev/null) || state=
  if [[ "$state" == device ]]; then
    boot=$(timeout 5s adb shell getprop sys.boot_completed 2>/dev/null) || boot=
    boot=${boot//$'\r'/}
    if [[ "$boot" == 1 ]]; then
      ready=1
      break
    fi
  fi
  sleep 2
done
if [[ "$ready" != 1 ]]; then
  echo "android_ffi_boot=failed"
  exit 1
fi
echo "android_ffi_boot=passed"

device_dir=/data/local/tmp/xberg-ffi-smoke
lib="$RUNNER_TEMP/ffi-target/x86_64-linux-android/release/libxberg_ffi.so"
if ! timeout 30s adb shell mkdir -p "$device_dir" >/dev/null 2>&1 ||
  ! timeout 60s adb push "$lib" "$device_dir/" >/dev/null 2>&1 ||
  ! timeout 60s adb push "$RUNNER_TEMP/load-ffi" "$device_dir/" >/dev/null 2>&1 ||
  ! timeout 30s adb shell chmod 755 "$device_dir/load-ffi" >/dev/null 2>&1; then
  echo "android_ffi_staged=failed"
  exit 1
fi
echo "android_ffi_staged=passed"

if ! result=$(timeout 30s adb shell "$device_dir/load-ffi" "$device_dir/libxberg_ffi.so" 2>/dev/null); then
  echo "android_ffi_loader=failed"
  exit 1
fi
result=${result//$'\r'/}
if [[ "$result" != ABI=1 ]]; then
  echo "android_ffi_loader=unexpected"
  exit 1
fi
echo "android_ffi_loader=passed"

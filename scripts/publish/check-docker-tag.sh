#!/usr/bin/env bash

set -euo pipefail

tag="${DOCKER_TAG:?DOCKER_TAG not set}"
label="${SUMMARY_LABEL:-image}"

# Only the registry saying the tag is missing means absent: the caller publishes over anything else. ~keep
exists=false
if error="$(docker manifest inspect "$tag" 2>&1 >/dev/null)"; then
  exists=true
elif ! grep -qiE 'manifest unknown|no such manifest' <<<"$error"; then
  printf '::error::cannot tell whether %s exists: %s\n' "$tag" "$error" >&2
  exit 1
fi

echo "exists=$exists" >>"${GITHUB_OUTPUT:?GITHUB_OUTPUT not set}"

if [ "$exists" = "true" ] && [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  echo "Docker tag $tag already exists; ${label} publish will be skipped." >>"$GITHUB_STEP_SUMMARY"
fi

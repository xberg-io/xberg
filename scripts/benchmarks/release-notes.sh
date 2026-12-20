#!/usr/bin/env bash
# Prints the GitHub Release body for a benchmark run: provenance, hardware and tool versions.
#
# usage: release-notes.sh
# Environment: RUN_ID, RUN_URL, SOURCE_SHA (required); AGGREGATES_DIR (default consolidated-output)
#
# Tool versions come from the run provenance folded into each cohort's aggregated.json, so they
# are the versions the benchmark jobs recorded, not whatever this job happens to have installed.
# Hardware is sampled on the aggregate runner, which is the same GitHub-hosted runner class as
# the benchmark jobs; the benchmark jobs themselves record no hardware.
set -euo pipefail

: "${RUN_ID:?RUN_ID is required}"
: "${RUN_URL:?RUN_URL is required}"
: "${SOURCE_SHA:?SOURCE_SHA is required}"
AGGREGATES_DIR="${AGGREGATES_DIR:-consolidated-output}"

shopt -s nullglob
aggregates=("$AGGREGATES_DIR"/*/aggregated.json)
if [ "${#aggregates[@]}" -eq 0 ]; then
  echo "no aggregated.json under $AGGREGATES_DIR: cannot list tool versions" >&2
  exit 1
fi

# A release note that names no version, or the adapters' "unknown" sentinel, would publish a
# comparison nobody can reproduce, so refuse it rather than print it.
bad_versions="$(jq -rs '
  [.[].run_provenance[]?.provenance.frameworks[]? | select((.version // "" | gsub("^\\s+|\\s+$"; "") | ascii_downcase) as $v | $v == "" or $v == "unknown") | .name]
  | unique | join(", ")
' "${aggregates[@]}")"
if [ -n "$bad_versions" ]; then
  echo "run_provenance has an empty or unknown version for: $bad_versions" >&2
  exit 1
fi

versions="$(jq -rs '
  [.[].run_provenance[]?.provenance.frameworks[]? | {name: (.name | sub("^xberg-.*"; "xberg")), version}]
  | unique_by([.name, .version])
  | map(. as $f | "- " + (if ($f.version | startswith($f.name)) then $f.version else "\($f.name) \($f.version)" end))
  | .[]
' "${aggregates[@]}")"
if [ -z "$versions" ]; then
  echo "aggregated.json carries no framework versions in run_provenance" >&2
  exit 1
fi

cpu_model="$(lscpu 2>/dev/null | awk -F': +' '/^Model name/ { print $2; exit }' || true)"
cores="$(nproc)"
mem_gib="$(awk '/^MemTotal/ { printf "%.0f", $2 / 1048576 }' /proc/meminfo)"
kernel="$(uname -sr)"

cat <<NOTES
Comparative benchmark results from workflow run [${RUN_ID}](${RUN_URL}).

**Commit:** ${SOURCE_SHA}
**Date:** $(date -u +"%Y-%m-%d")
**Hardware:** GitHub-hosted ubuntu-24.04-arm runner (${cpu_model:-unknown CPU}, ${cores} vCPU, ${mem_gib} GiB RAM, ${kernel})

**Tool versions:**
${versions}
NOTES

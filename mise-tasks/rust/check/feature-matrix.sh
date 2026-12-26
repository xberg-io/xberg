#!/usr/bin/env bash
#MISE description="Lint xberg with every feature set of scripts/ci/rust/feature-matrix.txt (--list, --json)"
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
matrix="${XBERG_FEATURE_MATRIX:-$root/scripts/ci/rust/feature-matrix.txt}"

action=run
case "${1:-}" in
"") ;;
--list) action=list ;;
--json) action=json ;;
*)
  echo "usage: feature-matrix.sh [--list | --json]" >&2
  exit 2
  ;;
esac

# Counted apart from the parser below, so a line that the loop loses shows as a mismatch. ~keep
expected="$(grep -cvE '^[[:space:]]*(#|$)' "$matrix" || true)"
if [ "$expected" -eq 0 ]; then
  echo "no feature sets in $matrix" >&2
  exit 1
fi

names=" "
entries=""
failed=""
ran=0
passed=0

while read -r -a fields <&3 || [ "${#fields[@]}" -gt 0 ]; do
  if [ "${#fields[@]}" -eq 0 ] || [[ "${fields[0]}" == \#* ]]; then
    continue
  fi
  features="${fields[0]}"
  [ "$features" != "-" ] || features=""
  name="${features//,/-}"
  [ -n "$name" ] || name=none
  mode=all
  ort=false
  system_deps=false
  for ((index = 1; index < ${#fields[@]}; index++)); do
    token="${fields[index]}"
    case "$token" in
    lib) mode=lib ;;
    ort) ort=true ;;
    system-deps) system_deps=true ;;
    name=*) name="${token#name=}" ;;
    *)
      echo "unknown token '$token' for feature set '${fields[0]}'" >&2
      exit 2
      ;;
    esac
  done
  if ! [[ "$features" =~ ^[a-z0-9,-]*$ && "$name" =~ ^[a-z0-9-]+$ ]]; then
    echo "invalid feature set or leg name: '${fields[0]}' ($name)" >&2
    exit 2
  fi
  if [[ "$names" == *" $name "* ]]; then
    echo "duplicate leg name: $name" >&2
    exit 2
  fi
  names="$names$name "
  ran=$((ran + 1))

  case "$action" in
  list) printf '%s\t%s\t%s\n' "$name" "$mode" "$features" ;;
  json)
    entries="$entries${entries:+,}{\"name\":\"$name\",\"features\":\"$features\",\"mode\":\"$mode\",\"ort\":$ort,\"system_deps\":$system_deps}"
    ;;
  run)
    targets=--all-targets
    [ "$mode" != lib ] || targets=--lib
    echo "==> [$ran/$expected] $name"
    if cargo clippy --locked -p xberg --no-default-features --features "$features" "$targets" -- -D warnings; then
      passed=$((passed + 1))
    else
      failed="$failed $name"
    fi
    ;;
  esac
done 3<"$matrix"

if [ "$ran" -ne "$expected" ]; then
  echo "read $ran feature sets, but $matrix has $expected" >&2
  exit 1
fi

case "$action" in
list) echo "$ran/$expected feature sets" ;;
json) printf '{"include":[%s]}\n' "$entries" ;;
run)
  echo "$passed/$expected feature sets passed"
  if [ -n "$failed" ]; then
    echo "failed:$failed" >&2
    exit 1
  fi
  ;;
esac

#!/usr/bin/env bash
# Without arguments: delete the files matching ASSETS (paths or globs under ASSET_DIR) whose names are
# already on the tag's release, and write all_dropped=true when that leaves nothing to upload. A published
# asset is never replaced, because published checksums name its bytes. An unfinished upload of a wanted name
# was never downloadable and would make GitHub reject the name, so it is deleted. ~keep
# `--check`: write exists=true when the tag's release carries every name in ASSETS.
# Environment: TAG, ASSETS (comma- or newline-separated), GITHUB_REPOSITORY, GITHUB_OUTPUT, GH_TOKEN.
set -euo pipefail

: "${TAG:?}" "${ASSETS:?}" "${GITHUB_REPOSITORY:?}" "${GITHUB_OUTPUT:?}"

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT

# A draft release is never returned by tag, and is listed only to a token with push access. ~keep
gh api --paginate "repos/$GITHUB_REPOSITORY/releases?per_page=100" >"$work/releases.json"
jq -rs --arg tag "$TAG" '
  add // [] | map(select(.tag_name == $tag)) | sort_by(.draft) | .[0].assets // []
  | .[] | [.state // "uploaded", .id // "", .name] | @tsv
' "$work/releases.json" >"$work/assets"
awk -F'\t' '$1 == "uploaded" { print $3 }' "$work/assets" >"$work/present"

printf '%s\n' "$ASSETS" | tr ',' '\n' | sed 's/^[[:space:]]*//; s/[[:space:]]*$//; /^$/d' >"$work/wanted"

present() {
  grep -qxF -- "$1" "$work/present"
}

check() {
  local name exists=true
  if [[ ! -s "$work/wanted" ]]; then
    echo "::error::ASSETS names no file" >&2
    return 1
  fi
  while IFS= read -r name; do
    present "$name" || exists=false
  done <"$work/wanted"
  echo "exists=$exists" >>"$GITHUB_OUTPUT"
}

drop() {
  local pattern file name matched=0 remaining=0
  cd "${ASSET_DIR:-.}"
  shopt -s nullglob
  while IFS= read -r pattern; do
    for file in $pattern; do
      if [[ -f "$file" ]]; then
        echo "$file"
      fi
    done
  done <"$work/wanted" | sort -u >"$work/files"

  local state id
  while IFS=$'\t' read -r state id name; do
    [[ "$state" != uploaded ]] || continue
    while IFS= read -r file; do
      if [[ "${file##*/}" == "$name" ]]; then
        echo "Deleting the unfinished upload of $name"
        gh api --method DELETE "repos/$GITHUB_REPOSITORY/releases/assets/$id"
      fi
    done <"$work/files"
  done <"$work/assets"

  # The sidecar of a kept archive must describe the published bytes, not this run's rebuild. ~keep
  while IFS= read -r file; do
    name="${file##*/}"
    [[ "$name" != *.sha256 ]] || continue
    if present "$name.sha256" && ! present "$name"; then
      echo "::error::$TAG carries $name.sha256 without $name; delete the stray checksum and re-run" >&2
      return 1
    fi
    if present "$name" && ! present "$name.sha256" && grep -qxF -- "$file.sha256" "$work/files"; then
      gh release download "$TAG" --repo "$GITHUB_REPOSITORY" --pattern "$name" --dir "$work/published"
      (cd "$work/published" && sha256sum "$name") >"$file.sha256"
    fi
  done <"$work/files"

  while IFS= read -r file; do
    matched=$((matched + 1))
    if present "${file##*/}"; then
      echo "Keeping the published ${file##*/}"
      rm -- "$file"
    else
      remaining=$((remaining + 1))
    fi
  done <"$work/files"

  if ((matched > 0 && remaining == 0)); then
    echo "all_dropped=true" >>"$GITHUB_OUTPUT"
  else
    echo "all_dropped=false" >>"$GITHUB_OUTPUT"
  fi
}

case "${1:-}" in
--check) check ;;
"") drop ;;
*)
  echo "::error::usage: ${0##*/} [--check]" >&2
  exit 2
  ;;
esac

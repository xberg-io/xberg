#!/usr/bin/env bash
set -euo pipefail

#   TAG=v5.0.0-rc.2 VERSION=5.0.0-rc.2 \

tag="${TAG:?TAG is required (e.g. v5.0.0-rc.2)}"
version="${VERSION:?VERSION is required (e.g. 5.0.0-rc.2)}"
tap_dir="${TAP_DIR:?TAP_DIR is required (path to homebrew-tap checkout)}"
dry_run="${DRY_RUN:-false}"

formula="${tap_dir}/Formula/xberg.rb"
template="$(dirname "${BASH_SOURCE[0]}")/xberg.rb.tmpl"

[[ -f "$formula" ]] || {
  echo "Missing $formula" >&2
  exit 1
}

# Checked before anything is uploaded, so a broken template publishes nothing. ~keep
for placeholder in '${url}' '${sha256}'; do
  grep -qF -- "$placeholder" "$template" || {
    echo "${template} has no ${placeholder} placeholder" >&2
    exit 1
  }
done

github_archive="https://github.com/xberg-io/xberg/archive/${tag}.tar.gz"

# GitHub's auto-generated /archive/<tag>.tar.gz is NOT byte-stable over time: the
# gzip stream can differ between requests for the same ref, so its sha256 changes.
# Hashing it here (formula-update) and re-downloading it later (bottle build,
# `brew install`) yields mismatched checksums and the bottle job fails with
# "Formula reports different checksum". Pin the formula to a release asset whose
# exact bytes we own instead: download the archive once, publish it as a stable
# release asset, and point the formula url/sha at that asset. ~keep
asset_name="xberg-${version}.tar.gz"
tarball_url="https://github.com/xberg-io/xberg/releases/download/${tag}/${asset_name}"

echo "Updating Homebrew formula for xberg ${version} (tag ${tag})"

if [[ "$dry_run" == "true" ]]; then
  echo "[dry-run] target formula: $formula"
  echo "[dry-run] would reuse release asset $asset_name on $tag, or download $github_archive once and upload it"
  echo "[dry-run] would render $template with url $tarball_url and the sha256 of that asset"
  exit 0
fi

workdir="$(mktemp -d)"
trap 'rm -rf "$workdir"' EXIT

# A retried release can delete and recreate the tag (v1.3.10: the tag moved between a
# cancelled run and its retry, leaving the formula pinned to the OLD archive's sha256).
# Resolve the tag's commit before and after, and refuse to pin if it moved or if it is
# not the commit this run checked out. ~keep
tag_commit() { gh api "repos/xberg-io/xberg/commits/${tag}" --jq .sha; }
commit_before="$(tag_commit)"
[[ -n "$commit_before" ]] || {
  echo "Could not resolve tag ${tag}" >&2
  exit 1
}
checked_out="$(git rev-parse HEAD 2>/dev/null || true)"
if [[ -n "$checked_out" && "$commit_before" != "$checked_out" ]]; then
  echo "Tag ${tag} resolves to ${commit_before}, but this run checked out ${checked_out}" >&2
  exit 1
fi

# Once published, the asset's bytes are pinned elsewhere (homebrew-core), so a retried run
# reuses them; replacing the asset would break every pinned sha256. ~keep
local_sha=""
if gh release view "$tag" --repo xberg-io/xberg --json assets --jq '.assets[].name' | grep -qxF "$asset_name"; then
  echo "Reusing existing release asset ${asset_name}"
else
  echo "Fetching source tarball from ${github_archive}..."
  curl -fsSL "$github_archive" -o "${workdir}/${asset_name}"
  local_sha=$(shasum -a 256 "${workdir}/${asset_name}" | awk '{print $1}')

  echo "Publishing stable source tarball as release asset ${asset_name}..."
  gh release upload "$tag" "${workdir}/${asset_name}" --repo xberg-io/xberg
fi

# Pin the sha256 of the asset as it now exists on the release (that is what the formula
# url serves), not of the pre-upload download. ~keep
mkdir "${workdir}/published"
gh release download "$tag" --repo xberg-io/xberg --pattern "$asset_name" --dir "${workdir}/published"
sha256=$(shasum -a 256 "${workdir}/published/${asset_name}" | awk '{print $1}')
if [[ -n "$local_sha" && "$sha256" != "$local_sha" ]]; then
  echo "Published asset sha256 ${sha256} differs from uploaded ${local_sha}" >&2
  exit 1
fi
commit_after="$(tag_commit)"
if [[ "$commit_after" != "$commit_before" ]]; then
  echo "Tag ${tag} moved during the formula update (${commit_before} -> ${commit_after})" >&2
  exit 1
fi

echo "  url:    $tarball_url"
echo "  sha256: $sha256"

# The template has no bottle block: bottles of the previous version would 404 under the new
# release (issue #1247), and homebrew-merge-bottles adds the block once this release's are built. ~keep
python3 - "$template" "$formula" "$tarball_url" "$sha256" <<'PY'
import sys
from pathlib import Path

template_path, formula_path, url, sha256 = sys.argv[1:]
rendered = Path(template_path).read_text().replace("${url}", url).replace("${sha256}", sha256)
Path(formula_path).write_text(rendered)
PY

echo "Updated $formula"

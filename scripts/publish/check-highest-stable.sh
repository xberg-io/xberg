#!/usr/bin/env bash
set -euo pipefail

# Says whether VERSION may move the channels that always name the newest release (Docker floating
# tags, the Homebrew formula, the Scoop manifest): it must be a stable version that no published
# stable release outranks. A failed release listing fails the job rather than guessing. ~keep
version="${VERSION:?VERSION not set}"
version="${version#v}"
version="${version%%-dryrun-*}"
repository="${GITHUB_REPOSITORY:?GITHUB_REPOSITORY not set}"

highest=false
if [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  tags="$(gh api --paginate "repos/$repository/releases?per_page=100" \
    --jq '.[] | select((.draft or .prerelease) | not) | .tag_name')"
  newest="$({
    grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' <<<"$tags" | sed 's/^v//' || true
    echo "$version"
  } | sort -V | tail -n 1)"
  if [ "$newest" = "$version" ]; then
    highest=true
  fi
fi

echo "highest=$highest" >>"${GITHUB_OUTPUT:?GITHUB_OUTPUT not set}"
echo "version $version is the highest stable release: $highest"

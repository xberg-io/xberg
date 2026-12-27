#!/usr/bin/env bats

setup() {
	bats_load_library xberg-bats
	xberg_setup
	REPOSITORY_ROOT="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd -P)"
}

# A push that changes only a file outside the filter does not run the suite that reads it.
@test "CI Scripts should run when any file the Bats suite reads changes" {
	patterns=()
	while IFS= read -r pattern; do
		patterns+=("$pattern")
	done < <(awk '
		/^    paths:$/ { in_paths = 1; next }
		in_paths && !/^      - / { exit }
		in_paths { gsub(/^      - "|"$/, ""); print }
	' "$REPOSITORY_ROOT/.github/workflows/ci-scripts.yaml")
	[ "${#patterns[@]}" -gt 5 ]

	checked=0
	missed=""
	while IFS= read -r reference; do
		# A fixture path the suite creates, or a variable tail, names no tracked file.
		while IFS= read -r file; do
			checked=$((checked + 1))
			for pattern in "${patterns[@]}"; do
				# shellcheck disable=SC2053 # the filter entry is a glob
				[[ $file == $pattern ]] && continue 2
			done
			missed+="$file"$'\n'
		done < <(git -C "$REPOSITORY_ROOT" ls-files -- "$reference")
	done < <(grep -ohE '\$\{?REPOSITORY_ROOT\}?/[A-Za-z0-9_./-]+' "$REPOSITORY_ROOT"/scripts/tests/bats/*.bats |
		sed -E 's/^\$\{?REPOSITORY_ROOT\}?\///' | sort -u)

	[ "$checked" -gt 100 ]
	[ -z "$missed" ] || {
		printf 'not in the CI Scripts path filter:\n%s' "$missed" >&2
		return 1
	}
}

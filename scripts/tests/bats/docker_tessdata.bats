#!/usr/bin/env bats

setup() {
	bats_load_library xberg-bats
	xberg_setup
	REPOSITORY_ROOT="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd -P)"
}

assert_tessdata_contract() {
	local dockerfile="$1"
	grep -Fq 'tessdata is not world-readable' "$dockerfile" || return 1
	grep -Fq '! -perm -0444' "$dockerfile" || return 1
	grep -Fq '/usr/share/tesseract-ocr/*/tessdata' "$dockerfile" || return 1
	if grep -Eq 'chmod[[:space:]]+-R' "$dockerfile"; then
		printf '%s\n' 'a recursive chmod copies the tessdata into a second layer' >&2
		return 1
	fi
	grep -q '^USER 10001:10001$' "$dockerfile" || return 1
	grep -Fq 'chown -R xberg:xberg' "$dockerfile" || return 1
	if grep -Eq 'tesseract-ocr/[45]/tessdata' "$dockerfile"; then
		printf '%s\n' 'tessdata discovery must not depend on a Tesseract major version' >&2
		return 1
	fi
}

@test "core Dockerfile should discover readable tessdata for its nonroot user" {
	assert_tessdata_contract "$REPOSITORY_ROOT/docker/Dockerfile.core"
}

@test "full Dockerfile should discover readable tessdata for its nonroot user" {
	assert_tessdata_contract "$REPOSITORY_ROOT/docker/Dockerfile.full"
}

@test "tessdata contract should reject a hardcoded Tesseract version" {
	cp "$REPOSITORY_ROOT/docker/Dockerfile.core" "$XBERG_WORK/Dockerfile"
	printf '%s\n' 'ENV TESSDATA_PREFIX=/usr/share/tesseract-ocr/5/tessdata' >>"$XBERG_WORK/Dockerfile"
	run assert_tessdata_contract "$XBERG_WORK/Dockerfile"
	xberg_assert_status 1
	xberg_assert_output_contains 'must not depend on a Tesseract major version'
}

@test "tessdata contract should reject a missing readability check" {
	sed '/tessdata is not world-readable/d' "$REPOSITORY_ROOT/docker/Dockerfile.core" >"$XBERG_WORK/Dockerfile"
	run assert_tessdata_contract "$XBERG_WORK/Dockerfile"
	xberg_assert_status 1
}

@test "tessdata contract should reject a recursive chmod that duplicates the layer" {
	cp "$REPOSITORY_ROOT/docker/Dockerfile.core" "$XBERG_WORK/Dockerfile"
	printf '%s\n' 'RUN chmod -R a+rx /usr/share/tesseract-ocr' >>"$XBERG_WORK/Dockerfile"
	run assert_tessdata_contract "$XBERG_WORK/Dockerfile"
	xberg_assert_status 1
	xberg_assert_output_contains 'a recursive chmod copies the tessdata into a second layer'
}

@test "tessdata contract should reject missing discovery paths" {
	sed 's#/usr/share/tesseract-ocr/\*/tessdata#/usr/share/tessdata#' "$REPOSITORY_ROOT/docker/Dockerfile.core" >"$XBERG_WORK/Dockerfile"
	run assert_tessdata_contract "$XBERG_WORK/Dockerfile"
	xberg_assert_status 1
}

# COPY --chmod also applies its mode to the directories COPY creates, including the parents of a
# file destination, so 0444 there leaves the best models unreadable for the nonroot user.
assert_best_copy_contract() {
	local dockerfile="$1" fetch_script="${2:-$REPOSITORY_ROOT/scripts/ci/tessdata/fetch_best.sh}"
	grep -Fxq 'COPY --link --from=tessdata-best /tessdata-best/models/ /usr/share/xberg/tessdata/best/' "$dockerfile" || return 1
	grep -Fxq 'COPY --link --from=tessdata-best /tessdata-best/license/ /usr/local/share/licenses/tessdata_best/' "$dockerfile" || return 1
	grep -Fxq 'RUN sh /opt/tessdata-best/fetch_best.sh /opt/tessdata-best "$XBERG_TESSDATA_LANGS"' "$dockerfile" || return 1
	grep -Fxq 'chmod 0755 models license' "$fetch_script" || return 1
	grep -Fxq 'chmod 0444 models/* license/LICENSE' "$fetch_script" || return 1
	if grep -Eq '^COPY .*--chmod=' "$dockerfile"; then
		printf '%s\n' 'COPY --chmod also sets the mode of the directories it creates' >&2
		return 1
	fi
}

@test "core Dockerfile should copy tessdata_best with traversable directories" {
	assert_best_copy_contract "$REPOSITORY_ROOT/docker/Dockerfile.core"
}

@test "full Dockerfile should copy tessdata_best with traversable directories" {
	assert_best_copy_contract "$REPOSITORY_ROOT/docker/Dockerfile.full"
}

@test "best copy contract should reject a COPY --chmod into the best directory" {
	cp "$REPOSITORY_ROOT/docker/Dockerfile.core" "$XBERG_WORK/Dockerfile"
	printf '%s\n' 'COPY --link --chmod=0444 --from=tessdata-best /tessdata-best/models/*.traineddata /usr/share/xberg/tessdata/best/' >>"$XBERG_WORK/Dockerfile"
	run assert_best_copy_contract "$XBERG_WORK/Dockerfile"
	xberg_assert_status 1
	xberg_assert_output_contains 'COPY --chmod also sets the mode of the directories it creates'
}

@test "best copy contract should reject a COPY --chmod onto a file below a new directory" {
	cp "$REPOSITORY_ROOT/docker/Dockerfile.core" "$XBERG_WORK/Dockerfile"
	printf '%s\n' 'COPY --link --chmod=0444 --from=tessdata-best /tessdata-best/license/LICENSE /usr/local/share/licenses/tessdata_best/LICENSE' >>"$XBERG_WORK/Dockerfile"
	run assert_best_copy_contract "$XBERG_WORK/Dockerfile"
	xberg_assert_status 1
}

@test "best copy contract should reject files left with their download modes" {
	sed '/chmod 0444 models\/\* license\/LICENSE/d' "$REPOSITORY_ROOT/scripts/ci/tessdata/fetch_best.sh" >"$XBERG_WORK/fetch_best.sh"
	run assert_best_copy_contract "$REPOSITORY_ROOT/docker/Dockerfile.core" "$XBERG_WORK/fetch_best.sh"
	xberg_assert_status 1
}

@test "best copy contract should reject directories left untraversable" {
	sed '/chmod 0755 models license/d' "$REPOSITORY_ROOT/scripts/ci/tessdata/fetch_best.sh" >"$XBERG_WORK/fetch_best.sh"
	run assert_best_copy_contract "$REPOSITORY_ROOT/docker/Dockerfile.core" "$XBERG_WORK/fetch_best.sh"
	xberg_assert_status 1
}

@test "best copy contract should reject a Dockerfile that no longer runs the fetch script" {
	sed '/^RUN sh \/opt\/tessdata-best\/fetch_best.sh/d' "$REPOSITORY_ROOT/docker/Dockerfile.core" >"$XBERG_WORK/Dockerfile"
	run assert_best_copy_contract "$XBERG_WORK/Dockerfile"
	xberg_assert_status 1
}

# The fast target installs extra Debian tessdata packages as root and must drop back to the
# nonroot user, validate each code before it reaches apt, and leave no package lists behind.
assert_fast_langs_contract() {
	local dockerfile="$1" fast
	fast="$(sed -n '/^FROM runtime AS fast$/,$p' "$dockerfile")"
	[ -n "$fast" ] || return 1
	grep -Fxq 'ARG XBERG_TESSDATA_FAST_LANGS=""' <<<"$fast" || return 1
	grep -Fq 'tesseract-ocr-$(printf' <<<"$fast" || return 1
	grep -Fq 'invalid tessdata language' <<<"$fast" || return 1
	grep -Fq 'rm -rf /var/lib/apt/lists/*' <<<"$fast" || return 1
	[ "$(tail -n 1 <<<"$fast")" = 'USER 10001:10001' ] || {
		printf '%s\n' 'the fast target must end as the nonroot user' >&2
		return 1
	}
}

@test "core Dockerfile should install extra fast tessdata packages from a build arg" {
	assert_fast_langs_contract "$REPOSITORY_ROOT/docker/Dockerfile.core"
}

@test "full Dockerfile should install extra fast tessdata packages from a build arg" {
	assert_fast_langs_contract "$REPOSITORY_ROOT/docker/Dockerfile.full"
}

@test "fast language contract should reject a target left running as root" {
	sed '$d' "$REPOSITORY_ROOT/docker/Dockerfile.core" >"$XBERG_WORK/Dockerfile"
	run assert_fast_langs_contract "$XBERG_WORK/Dockerfile"
	xberg_assert_status 1
	xberg_assert_output_contains 'the fast target must end as the nonroot user'
}

@test "fast language contract should reject an unvalidated language code" {
	sed '/invalid tessdata language/d' "$REPOSITORY_ROOT/docker/Dockerfile.core" >"$XBERG_WORK/Dockerfile"
	run assert_fast_langs_contract "$XBERG_WORK/Dockerfile"
	xberg_assert_status 1
}

@test "fast language contract should reject a missing build arg" {
	sed '/^ARG XBERG_TESSDATA_FAST_LANGS/d' "$REPOSITORY_ROOT/docker/Dockerfile.full" >"$XBERG_WORK/Dockerfile"
	run assert_fast_langs_contract "$XBERG_WORK/Dockerfile"
	xberg_assert_status 1
}

@test "publish-docker workflow should pass the tessdata build args" {
	local workflow="$REPOSITORY_ROOT/.github/workflows/publish-docker.yaml"
	[ "$(grep -c 'XBERG_TESSDATA_FAST_LANGS=${{ github.event.inputs.tessdata_fast_langs }}' "$workflow")" -eq 4 ]
	[ "$(grep -c 'XBERG_TESSDATA_LANGS=${{ github.event.inputs.tessdata_best_langs }}' "$workflow")" -eq 4 ]
}

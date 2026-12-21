#!/usr/bin/env bats

setup() {
	bats_load_library xberg-bats
	xberg_setup
	REPOSITORY_ROOT="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd -P)"
}

# The models the full image pre-downloads must sit where the runtime looks: the
# read-only store XBERG_MODEL_PATH names. `cache warm --cache-dir` puts the Hugging
# Face models in that directory itself, which no runtime lookup reads while HF_HOME
# points elsewhere, so they would be downloaded again.
assert_model_store_contract() {
	local dockerfile="$1" store warm
	store="$(sed -n 's/^ *XBERG_MODEL_PATH=\([^ ]*\).*/\1/p' "$dockerfile")"
	[ -n "$store" ] || return 1
	grep -Fq "HF_HUB_CACHE=$store " "$dockerfile" || return 1
	warm="$(grep -F 'xberg cache warm' "$dockerfile" | grep -v '^ *#')"
	[ -n "$warm" ] || return 1
	case "$warm" in *--cache-dir*) return 1 ;; esac
}

@test "full Dockerfile should warm its models into the read-only model store" {
	assert_model_store_contract "$REPOSITORY_ROOT/docker/Dockerfile.full"
}

@test "model store contract should reject a warm into another cache" {
	sed 's/cache warm --format json/cache warm --cache-dir \/app\/.xberg --format json/' \
		"$REPOSITORY_ROOT/docker/Dockerfile.full" >"$XBERG_WORK/Dockerfile"
	run assert_model_store_contract "$XBERG_WORK/Dockerfile"
	xberg_assert_status 1
}

@test "model store contract should reject a runtime that does not name the store" {
	sed '/^ *XBERG_MODEL_PATH=/d' "$REPOSITORY_ROOT/docker/Dockerfile.full" >"$XBERG_WORK/Dockerfile"
	run assert_model_store_contract "$XBERG_WORK/Dockerfile"
	xberg_assert_status 1
}

# The Tesseract language data the full image warms must not stay under /app/.xberg where the cache
# volume hides it; it moves into the same read-only store as the other models.
assert_tessdata_store_contract() {
	local dockerfile="$1"
	grep -Fq 'mv /app/.xberg/tessdata/fast /usr/share/xberg/models/tessdata/fast' "$dockerfile" || return 1
	grep -Fq 'test ! -e /app/.xberg/tessdata' "$dockerfile" || return 1
	grep -Fq "chmod 0644" "$dockerfile" || return 1
	grep -Fq 'tessdata/fast -maxdepth 1 -name eng.traineddata' "$dockerfile" || return 1
}

@test "full Dockerfile should move Tesseract tessdata into the read-only model store" {
	assert_tessdata_store_contract "$REPOSITORY_ROOT/docker/Dockerfile.full"
}

@test "tessdata store contract should reject leaving the packs under /app/.xberg" {
	sed '/mv \/app\/\.xberg\/tessdata\/fast/d' "$REPOSITORY_ROOT/docker/Dockerfile.full" >"$XBERG_WORK/Dockerfile"
	run assert_tessdata_store_contract "$XBERG_WORK/Dockerfile"
	xberg_assert_status 1
}

#!/usr/bin/env bats

setup() {
	[ -z "${XBERG_EXPECTED_BASH_MAJOR_MINOR:-}" ] || [[ "$BASH_VERSION" == "$XBERG_EXPECTED_BASH_MAJOR_MINOR".* ]]
	bats_load_library xberg-bats
	xberg_setup
	REPOSITORY_ROOT="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd -P)"
	SCRIPT="$REPOSITORY_ROOT/scripts/ci/drop-existing-release-assets.sh"
	cd "$XBERG_WORK" || return
	mkdir -p bin
	cat >bin/gh <<'GH'
#!/usr/bin/env bash
[ -z "${GH_FAILS:-}" ] || exit 1
case "$1 $2" in
"api --paginate") cat "$XBERG_WORK/releases.json" ;;
"api --method") echo "$3 $4" >>"$XBERG_WORK/deleted" ;;
"release download")
	# release download TAG --repo REPO --pattern NAME --dir DIR
	mkdir -p "$9"
	printf 'published %s' "$7" >"$9/$7"
	;;
*) exit 1 ;;
esac
GH
	chmod +x bin/gh
	export PATH="$XBERG_WORK/bin:$PATH" XBERG_WORK
	export TAG=v1.0.0 GITHUB_REPOSITORY=owner/repo GITHUB_OUTPUT="$XBERG_WORK/output"
	: >"$GITHUB_OUTPUT"
}

releases() {
	cat >"$XBERG_WORK/releases.json"
}

@test "Release asset check should find a draft release on a later page" {
	releases <<'JSON'
[{"tag_name":"v0.9.0","draft":false,"assets":[{"name":"b.tgz","state":"uploaded"}]}]
[{"tag_name":"v1.0.0","draft":true,"assets":[{"name":"a.tgz","state":"uploaded"},{"name":"b.tgz","state":"uploaded"}]}]
JSON
	ASSETS=$'a.tgz,\n b.tgz' run bash "$SCRIPT" --check
	xberg_assert_status 0
	[ "$(cat "$GITHUB_OUTPUT")" = "exists=true" ]
}

@test "Release asset check should prefer the published release and require every name" {
	releases <<'JSON'
[{"tag_name":"v1.0.0","draft":true,"assets":[{"name":"a.tgz","state":"uploaded"},{"name":"b.tgz","state":"uploaded"}]},
 {"tag_name":"v1.0.0","draft":false,"assets":[{"name":"a.tgz","state":"uploaded"},{"name":"b.tgz","state":"starter"}]}]
JSON
	ASSETS=a.tgz,b.tgz run bash "$SCRIPT" --check
	xberg_assert_status 0
	[ "$(cat "$GITHUB_OUTPUT")" = "exists=false" ]
}

@test "Release asset check should report a missing release as absent" {
	releases <<<'[]'
	ASSETS=a.tgz run bash "$SCRIPT" --check
	xberg_assert_status 0
	[ "$(cat "$GITHUB_OUTPUT")" = "exists=false" ]
}

@test "Release asset check should fail when the release listing fails" {
	releases <<<'[]'
	GH_FAILS=1 ASSETS=a.tgz run bash "$SCRIPT" --check
	xberg_assert_status 1
	[ ! -s "$GITHUB_OUTPUT" ]
}

published() {
	local name assets=()
	for name in "$@"; do
		assets+=("{\"name\":\"$name\",\"state\":\"uploaded\"}")
	done
	releases <<<"[{\"tag_name\":\"v1.0.0\",\"draft\":true,\"assets\":[$(
		IFS=,
		echo "${assets[*]}"
	)]}]"
}

@test "Release asset drop should delete only the files the release already carries" {
	mkdir dist
	printf a >dist/a.tgz
	printf b >dist/b.tgz
	published a.tgz
	ASSET_DIR=dist ASSETS='*.tgz' run bash "$SCRIPT"
	xberg_assert_status 0
	[ ! -e dist/a.tgz ]
	[ -e dist/b.tgz ]
	[ "$(cat "$GITHUB_OUTPUT")" = "all_dropped=false" ]
}

@test "Release asset drop should report when nothing is left to upload" {
	printf a >a.tgz
	published a.tgz
	ASSETS=a.tgz run bash "$SCRIPT"
	xberg_assert_status 0
	[ ! -e a.tgz ]
	[ "$(cat "$GITHUB_OUTPUT")" = "all_dropped=true" ]
}

@test "Release asset drop should not report an empty build as already published" {
	mkdir dist
	published a.tgz
	ASSET_DIR=dist ASSETS='*.tgz' run bash "$SCRIPT"
	xberg_assert_status 0
	[ "$(cat "$GITHUB_OUTPUT")" = "all_dropped=false" ]
}

@test "Release asset drop should write a missing checksum from the published archive" {
	printf rebuilt >a.tar.gz
	sha256sum a.tar.gz >a.tar.gz.sha256
	published a.tar.gz
	ASSETS='a.tar.gz*' run bash "$SCRIPT"
	xberg_assert_status 0
	[ ! -e a.tar.gz ]
	printf 'published a.tar.gz' >expected
	[ "$(cat a.tar.gz.sha256)" = "$(sha256sum expected | cut -d' ' -f1)  a.tar.gz" ]
	[ "$(cat "$GITHUB_OUTPUT")" = "all_dropped=false" ]
}

@test "Release asset drop should reject a published checksum without its archive" {
	printf rebuilt >a.tar.gz
	published a.tar.gz.sha256
	ASSETS='a.tar.gz*' run bash "$SCRIPT"
	xberg_assert_status 1
	[ -e a.tar.gz ]
}

@test "Release asset drop should delete an unfinished upload and keep the file to upload" {
	releases <<'JSON'
[{"tag_name":"v1.0.0","draft":true,"assets":[{"id":7,"name":"a.tgz","state":"open"},{"id":8,"name":"other.tgz","state":"open"}]}]
JSON
	printf a >a.tgz
	ASSETS=a.tgz run bash "$SCRIPT"
	xberg_assert_status 0
	[ -e a.tgz ]
	[ "$(cat "$XBERG_WORK/deleted")" = "DELETE repos/owner/repo/releases/assets/7" ]
	[ "$(cat "$GITHUB_OUTPUT")" = "all_dropped=false" ]
}

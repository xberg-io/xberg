#!/usr/bin/env bash
# Loads a staged Elixir NIF archive through the package's own RustlerPrecompiled
# loader and runs a real extraction, in a clean container (Alpine by default) or
# on the host.
#
# Usage: smoke-test-musl-elixir-nif.sh <archive.tar.gz> <archive.tar.gz.sha256> [image|host]
# Pass elixir:1.17-otp-27-slim for a glibc NIF, and `host` for Windows (Elixir
# and Erlang on PATH). XBERG_SOURCE_ROOT names the checkout whose packages/elixir
# is loaded, when it is not the one holding this script.
set -euo pipefail

die() {
  echo "smoke-test-musl-elixir-nif: $*" >&2
  exit 1
}

archive="${1:?usage: $0 <archive.tar.gz> <archive.tar.gz.sha256>}"
checksum="${2:?missing archive checksum}"
[ -f "$archive" ] || die "archive not found: $archive"
[ -f "$checksum" ] || die "checksum not found: $checksum"
archive="$(cd "$(dirname "$archive")" && pwd -P)/$(basename "$archive")"
checksum="$(cd "$(dirname "$checksum")" && pwd -P)/$(basename "$checksum")"

image="${3:-alpine:3.24.3}"
script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
repo="$(cd "${XBERG_SOURCE_ROOT:-$script_dir/../..}" && pwd -P)"
fixture="$script_dir/fixtures/musl-python-smoke.pdf"
[ -f "$fixture" ] || die "smoke-test fixture missing: $fixture"
[ -f "$repo/packages/elixir/lib/xberg/native.ex" ] || die "generated Xberg.Native module missing"
# Use the package lock so the probe runs the consumer's exact loader. ~keep
read -r version digest < <(sed -nE 's/.*"rustler_precompiled": \{:hex, :rustler_precompiled, "([^"]+)".*"([0-9a-f]{64})"\},?$/\1 \2/p' "$repo/packages/elixir/mix.lock")
# Git Bash on Windows hands native programs POSIX paths they cannot open. ~keep
native_path() {
  if command -v cygpath >/dev/null 2>&1; then cygpath -m "$1"; else printf '%s\n' "$1"; fi
}

if [ "$image" = host ]; then
  work="$(mktemp -d)"
  trap 'rm -rf "$work"' EXIT
  mkdir "$work/project" "$work/loader" "$work/cache"
  cd "$work/project"
  cp "$repo/packages/elixir/mix.exs" .
  curl --fail --silent --show-error --location --retry 3 \
    "https://repo.hex.pm/tarballs/rustler_precompiled-$version.tar" -o "$work/loader/hex.tar"
  printf '%s  %s\n' "$digest" "$work/loader/hex.tar" | sha256sum -c -
  tar -xf "$work/loader/hex.tar" -O contents.tar.gz | tar -xzf - -C "$work/loader"
  read -r hash name <"$checksum"
  # sha256sum on Windows marks binary input with a leading asterisk. ~keep
  name="${name#\*}"
  [ "$name" = "$(basename "$archive")" ] || die "checksum names $name, not $(basename "$archive")"
  cp "$archive" "$work/cache/$name"
  printf '%%{\n  "%s" => "sha256:%s"\n}\n' "$name" "$hash" >checksum-Elixir.Xberg.Native.exs
  lib="$(native_path "$work/loader/lib")"
  MIX_ENV=prod RUSTLER_PRECOMPILED_GLOBAL_CACHE_PATH="$(native_path "$work/cache")" \
    XBERG_PACKAGE_DIR="$(native_path "$repo/packages/elixir")" \
    elixir -r "$lib/rustler_precompiled/config/available_targets.ex" \
    -r "$lib/rustler_precompiled/config.ex" -r "$lib/rustler_precompiled.ex" \
    "$(native_path "$script_dir/smoke_test_elixir_nif.exs")" "$(native_path "$fixture")" "XBERG MUSL SMOKE 490"
  exit 0
fi

docker run --rm \
  -v "$archive:/staged/$(basename "$archive"):ro" \
  -v "$checksum:/staged/checksum:ro" \
  -v "$fixture:/fixture.pdf:ro" \
  -v "$script_dir/smoke_test_elixir_nif.exs:/smoke/smoke_test_elixir_nif.exs:ro" \
  -v "$repo/packages/elixir:/package:ro" \
  -e "ARCHIVE_NAME=$(basename "$archive")" \
  -e RUSTLER_CACHE=/nif-cache \
  -e "LOADER_VERSION=$version" \
  -e "LOADER_DIGEST=$digest" \
  -e EXPECTED_TEXT="XBERG MUSL SMOKE 490" \
  "$image" sh -euc '
    if command -v apk >/dev/null; then
    apk add --no-cache elixir curl >/dev/null
    # Erlang links libstdc++ itself, so the copy the BEAM has mapped wins over the $ORIGIN
    # one beside the NIF. It has to be as new as the one docker/Dockerfile.musl-rustler
    # built against, which is the latest in the same Alpine release. ~keep
    apk add --no-cache --upgrade libstdc++ >/dev/null
    else
      apt-get update -qq
      apt-get install -y -qq --no-install-recommends curl ca-certificates >/dev/null
    fi
    mkdir -p /work /loader "$RUSTLER_CACHE"
    cd /work
    cp /package/mix.exs .
    curl --fail --silent --show-error --location --retry 3 \
      "https://repo.hex.pm/tarballs/rustler_precompiled-$LOADER_VERSION.tar" -o /loader/hex.tar
    printf "%s  %s\n" "$LOADER_DIGEST" /loader/hex.tar | sha256sum -c -
    tar -xf /loader/hex.tar -O contents.tar.gz | tar -xzf - -C /loader

    read -r hash name </staged/checksum
    test "$name" = "$ARCHIVE_NAME"
    write_checksum() {
      printf "%%{\n  \"%s\" => \"sha256:%s\"\n}\n" "$name" "$1" >checksum-Elixir.Xberg.Native.exs
    }
    run_loader() {
      MIX_ENV=prod RUSTLER_PRECOMPILED_GLOBAL_CACHE_PATH="$RUSTLER_CACHE" \
        elixir -r /loader/lib/rustler_precompiled/config/available_targets.ex \
          -r /loader/lib/rustler_precompiled/config.ex -r /loader/lib/rustler_precompiled.ex \
          /smoke/smoke_test_elixir_nif.exs /fixture.pdf "$EXPECTED_TEXT"
    }
    cp "/staged/$name" "$RUSTLER_CACHE/$name"
    write_checksum "$hash"
    # Not a pipeline: the Debian sh has no pipefail, so tee would hide a failed load. ~keep
    run_loader >positive.log 2>&1 || {
      cat positive.log >&2
      exit 1
    }
    cat positive.log
    grep -F "Copying NIF from cache and extracting to " positive.log | grep -F "${name%.tar.gz}"

    # Keep the same cached archive and change only its expected digest. ~keep
    rm -r xberg
    bad_hash=$(printf "%064d" 0)
    test "$hash" != "$bad_hash"
    write_checksum "$bad_hash"
    if run_loader >negative.log 2>&1; then
      echo "RustlerPrecompiled accepted an incorrect checksum" >&2
      exit 1
    fi
    if ! grep -F "the integrity check failed because the checksum of files does not match" negative.log; then
      cat negative.log >&2
      exit 1
    fi
  '

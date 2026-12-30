#!/usr/bin/env bash
set -euo pipefail

log() { echo "vendor-native-closure: $*" >&2; }
die() {
  log "$*"
  exit 1
}
cleanup() { [ -n "${WORKDIR:-}" ] && rm -rf "$WORKDIR"; }

# --- diagnostics for task #490 (mysterious exit 127 late in the vendor loop) ---
# This script is invoked as `bash vendor-native-closure.sh ...` by the Dockerfile
# (see docker/Dockerfile.musl-python), so bash — not ash/dash — always interprets
# it; bash-only constructs below (PS4 expansions, ERR trap, BASH_COMMAND) are safe.
# `-x` plus a PS4 carrying file:line:function makes every executed command and its
# location visible in the CI log, so the exact failing invocation is no longer
# ambiguous even after ~28 prior successful loop iterations. ~keep
export PS4='+ [vendor-native-closure ${BASH_SOURCE##*/}:${LINENO} ${FUNCNAME[0]:-main}] '
set -x

# A bare "command not found" (exit 127) from the shell itself — as opposed to an
# error returned BY patchelf/ldd — most often means either (a) the binary truly
# isn't on PATH, or (b) the shell couldn't fork/exec it at all (e.g. process/
# memory exhaustion). Checking both up front rules out (a) immediately; the ERR
# trap below plus the Dockerfile's df/free dump right before this script runs
# help distinguish (b) from resource exhaustion mid-run. ~keep
for tool in patchelf ldd env readlink mktemp find sed grep chmod cp sort; do
  command -v "$tool" >/dev/null 2>&1 || die "required tool '$tool' not found on PATH ($PATH)"
done

# Fires on any command failing under `set -e`, including the exec-failure case
# that manufactures exit 127; prints the exact source line and command so the
# next CI run pins precisely which invocation broke.
#
# `set -E` is REQUIRED here and not redundant with the `set -euo pipefail` on
# line 2: without errtrace an ERR trap is NOT inherited by shell functions, and
# the two suspects (`set_origin_rpath`, `verify_local_closure`) are both
# functions -- so the trap would stay silent in exactly the frames we are
# trying to pin. ~keep
set -E
trap 'log "ERROR: exit $? at line ${LINENO} (function: ${FUNCNAME[0]:-main}): ${BASH_COMMAND}"' ERR

# libc and the loader are the only things a target is truly guaranteed to
# supply at a compatible version, so they -- and the openssl pair, which a
# host is expected to patch on its own schedule -- stay unbundled.
#
# libstdc++/libgcc_s are deliberately bundled only on musl. A consumer's Alpine release may ship an older
# libstdc++ than the pinned release the musl images build on, and the vendored libonnxruntime.so.1 then has
# undefined symbols and cannot load. Bundling the C++ runtime beside the artifact under $ORIGIN is what
# auditwheel already does for the musl Python wheel. On glibc, manylinux supplies the C++ runtime and
# bundling the runner's copy can raise the artifact's effective glibc floor. ~keep
IS_MUSL=0
if compgen -G '/lib/ld-musl-*.so.1' >/dev/null; then
  IS_MUSL=1
fi

is_base_lib() {
  case "$1" in
  libstdc++.so* | libgcc_s.so*) [ "$IS_MUSL" = 0 ] ;;
  ld-linux* | ld-musl* | libc.so* | libc.musl* | libc-*.so* | libm.so* | libmvec.so* | \
    libdl.so* | librt.so* | libpthread.so* | libresolv.so* | \
    libssl.so* | libcrypto.so*) return 0 ;;
  *) return 1 ;;
  esac
}

set_origin_rpath() {
  local elf="$1"
  # shellcheck disable=SC2016
  patchelf --set-rpath '$ORIGIN' "$elf"
}

verify_local_closure() {
  local native="$1" dir report lib base resolved needed_report needed dlopen_report ldd_status
  dir="$(cd "$(dirname "$native")" && pwd)"
  report="$(mktemp)"

  # --- diagnostics for task #490 (musl wheel: "a required shared library is
  # missing" with nothing naming it) ---
  #
  # `ldd`'s wording and exit-code semantics differ between glibc and musl (see
  # the commit note above `vendor_one`), so it is not a reliable ground truth
  # to key pass/fail decisions on by itself. `readelf -d` reads the ELF
  # dynamic section directly -- the DT_NEEDED sonames the binary actually
  # declares -- which is identical machinery on both libcs and does not go
  # through either libc's ldd wrapper at all. Print it unconditionally (not
  # only on failure) so a human can diff the declared closure of a passing run
  # against a failing one instead of re-deriving it from a raw ldd dump. ~keep
  log "declared NEEDED/RPATH/RUNPATH entries for $(basename "$native"):"
  if command -v readelf >/dev/null 2>&1; then
    # `|| true` guards `set -o pipefail`: a fully-static binary has no dynamic
    # section, so `readelf -d` reports nothing and `grep` legitimately finds
    # no match -- that is informative ("statically linked, no closure to
    # verify"), not a script error.
    readelf -d "$native" 2>&1 | { grep -E 'NEEDED|RPATH|RUNPATH' || true; } | while IFS= read -r entry; do
      log "  $entry"
    done
  else
    log "  (readelf not on PATH; skipping declared-closure listing)"
  fi

  # Explicit resolved/unresolved verdict per declared soname, independent of
  # ldd. A soname either sits beside the artifact (bundled and resolvable), is
  # a recognized base-libc/runtime entry we deliberately do not bundle, or is
  # neither -- and that third case is exactly "a required shared library is
  # missing", named directly instead of inferred from a die() message.
  if command -v readelf >/dev/null 2>&1; then
    needed_report="$(mktemp)"
    { readelf -d "$native" 2>/dev/null || true; } | sed -n 's/.*Shared library: \[\(.*\)\]/\1/p' >"$needed_report"
    log "per-soname resolution for $(basename "$native"):"
    while IFS= read -r needed; do
      [ -n "$needed" ] || continue
      if [ -f "$dir/$needed" ]; then
        log "  RESOLVED   $needed -> $dir/$needed (bundled)"
      elif is_base_lib "$needed"; then
        log "  ASSUMED    $needed -> expected on the target system (base libc/runtime, not bundled)"
      else
        log "  UNRESOLVED $needed -- not bundled beside $(basename "$native") and not a recognized base-libc entry"
      fi
    done <"$needed_report"
    rm -f "$needed_report"
  fi

  # ldd still runs, and its full output is now always printed (not just on
  # failure) so it can be diffed against a good run the same way the NEEDED
  # listing above can.
  ldd_status=0
  env -u LD_LIBRARY_PATH ldd "$native" >"$report" 2>&1 || ldd_status=$?
  log "ldd output for $(basename "$native") (exit $ldd_status):"
  cat "$report" >&2

  # musl's ldd performs full relocation processing, so it reports undefined
  # SYMBOLS (`Error relocating <file>: <sym>: symbol not found`) in the same
  # breath as missing LIBRARIES, and exits 127 for either. A CPython extension
  # module leaves every `Py*` symbol undefined by design -- it links no
  # libpython, and the interpreter exports those symbols to the process at
  # load time -- so keying failure on ldd's exit status, or on a bare
  # `not found` substring, rejects a wheel whose closure is in fact complete.
  # That is exactly what killed the musl wheel build: `_xberg.abi3.so has
  # unresolved dependencies after vendoring (ldd exited 127)`, where all 101
  # named symbols were `Py*`/`_Py*` and no library was missing at all.
  # A genuinely absent library is what must be fatal, and it is reported
  # distinctly: musl says `Error loading shared library <soname>`, glibc says
  # `<soname> => not found`. Undefined symbols fall through to the dlopen
  # probe below, which resolves them against a real interpreter process. ~keep
  if grep -qE '=> not found|Error loading shared library' "$report"; then
    rm -f "$report"
    die "$(basename "$native") is missing a shared library after vendoring"
  fi
  if [ "$ldd_status" -ne 0 ]; then
    log "ldd exited $ldd_status for $(basename "$native") but named no missing library; treating the remaining diagnostics as undefined symbols the host process supplies at load time"
  fi

  while IFS= read -r lib; do
    [ -f "$lib" ] || continue
    base="$(basename "$lib")"
    is_base_lib "$base" && continue
    resolved="$(readlink -f "$lib")"
    case "$resolved" in
    "$dir"/*) ;;
    *)
      cat "$report" >&2
      rm -f "$report"
      die "$base still resolves outside the bundle: $resolved"
      ;;
    esac
  done < <(
    sed -n 's/.*=> *\(\/[^ ]*\).*/\1/p; s/^[[:space:]]*\(\/[^ ]*\) (0x[0-9a-f]*)$/\1/p' "$report"
  )

  rm -f "$report"

  # Loader-verbatim probe. ldd/readelf both describe the STATIC NEEDED graph;
  # neither actually asks the runtime loader to resolve and load the file, so
  # both can stay green on a binary that will still fail to start (e.g. a
  # symbol-versioning mismatch, or a dependency ldd resolves against a system
  # copy that will not exist on the target). Invoking the loader for real via
  # `python3 -c "ctypes.CDLL(...)"` (for a shared object) or by executing the
  # artifact directly (for a CLI binary) surfaces the loader's own error text
  # verbatim -- on both glibc and musl that names the missing soname directly
  # ("cannot open shared object file" / "Error loading shared library") --
  # which is strictly more direct evidence than inferring it from ldd's
  # differing wording. This is a hard failure, matching the existing
  # unresolved-closure checks above: it re-checks the exact same
  # already-fatal condition (an artifact that cannot load) more reliably, so
  # it does not add a new way for a good build to be blocked -- it only
  # catches real breakage the older checks could miss. python3 is present in
  # every image that calls this script for a wheel (musl-python installs it
  # to build the wheel itself); skip silently if absent rather than adding a
  # new hard requirement for artifact types where it may not be. ~keep
  case "$native" in
  *.so | *.so.*)
    if command -v python3 >/dev/null 2>&1; then
      dlopen_report="$(mktemp)"
      log "dlopen probe for $(basename "$native"):"
      if python3 -c "import ctypes, sys; ctypes.CDLL(sys.argv[1])" "$native" >"$dlopen_report" 2>&1; then
        log "  dlopen($(basename "$native")) succeeded"
      elif case "$(basename "$native")" in libxberg_nif*) true ;; *) false ;; esac &&
        grep -q 'undefined symbol: enif_' "$dlopen_report"; then
        # A NIF resolves enif_* from the BEAM that loads it, so a bare dlopen cannot satisfy
        # them; rustler 0.39 references them directly. A missing soname still reads
        # "cannot open shared object file", which this branch does not match. ~keep
        log "  dlopen($(basename "$native")) reached the BEAM-provided enif_* symbols; closure resolved"
      else
        cat "$dlopen_report" >&2
        rm -f "$dlopen_report"
        die "$(basename "$native") failed to dlopen after vendoring (see loader error above)"
      fi
      rm -f "$dlopen_report"
    else
      log "dlopen probe skipped for $(basename "$native"): python3 not on PATH"
    fi
    ;;
  esac

  log "verified local dependency closure for $(basename "$native")"
}

vendor_one() {
  local native="$1" dir queue seen bin lib base destination ldd_output ldd_status
  dir="$(cd "$(dirname "$native")" && pwd)"
  native="$dir/$(basename "$native")"
  queue="$(mktemp)"
  seen="$(mktemp)"
  printf '%s\n' "$native" >"$queue"
  while [ -s "$queue" ]; do
    bin="$(head -n1 "$queue")"
    tail -n +2 "$queue" >"$queue.tmp" && mv "$queue.tmp" "$queue"

    # musl's `ldd` (unlike glibc's) exits non-zero -- observed as a bare exit 127
    # -- when a transitive dependency can't be resolved, instead of exiting 0 and
    # under this script's `set -euo pipefail` (line 2) turned that into a silent,
    # unattributed script death partway through the closure walk: stderr was
    # discarded (`2>/dev/null`) so nothing said which binary or which library
    # broke, and pipefail killed the whole multi-wheel loop rather than just this
    # one branch of the walk. Capture ldd's output and exit status explicitly so
    # a resolution failure here is logged with the offending binary and ldd's raw
    # policy for individually-missing libraries below. This does not weaken the
    # closure guarantee: `verify_local_closure` still runs ldd on the top-level
    # artifact afterward and `die`s loudly if anything is genuinely unresolved.
    ldd_output="$(mktemp)"
    ldd_status=0
    ldd "$bin" >"$ldd_output" 2>&1 || ldd_status=$?
    if [ "$ldd_status" -ne 0 ]; then
      log "WARNING: ldd exited $ldd_status resolving dependencies of $(basename "$bin"); output:"
      cat "$ldd_output" >&2
    fi
    sed -n 's/.*=> *\(\/[^ ]*\).*/\1/p; s/^[[:space:]]*\(\/[^ ]*\) (0x[0-9a-f]*)$/\1/p' "$ldd_output" |
      while IFS= read -r lib; do
        [ -f "$lib" ] || continue
        base="$(basename "$lib")"
        is_base_lib "$base" && continue
        grep -qxF "$base" "$seen" 2>/dev/null && continue
        printf '%s\n' "$base" >>"$seen"
        destination="$dir/$base"
        if [ "$(readlink -f "$lib")" != "$(readlink -f "$destination" 2>/dev/null || true)" ]; then
          cp -L "$lib" "$destination"
          if [ -n "${VENDORED_SOURCES:-}" ]; then
            readlink -f "$lib" >>"$VENDORED_SOURCES"
          fi
        fi
        chmod u+w "$destination" 2>/dev/null || true
        set_origin_rpath "$destination"
        printf '%s\n' "$destination" >>"$queue"
        log "vendored $base beside $(basename "$native")"
      done
    rm -f "$ldd_output"
  done
  rm -f "$queue" "$seen"
  set_origin_rpath "$native"
  verify_local_closure "$native"
}

xberg_natives() {
  find "$1" \( -name 'libxberg_*.so' -o -name '_xberg*.so' -o -name 'php_xberg.so' -o -name '*.node' \) -type f
}

vendor_tree() {
  local root="$1" found=0 lib
  while IFS= read -r lib; do
    found=1
    vendor_one "$lib"
  done < <(xberg_natives "$root")
  [ "$found" = 1 ] || die "no xberg native library found under $root"
}

# auditwheel, which cibuildwheel runs on a Linux wheel before this script, bundles the wheel's native dependencies
# into <package>.libs/. `vendor_one` then copies each one beside the extension and points every RPATH at $ORIGIN, so
# nothing loads the originals any more and the wheel would ship those libraries twice. Remove the originals `vendor_one`
# copied, which it lists in $VENDORED_SOURCES, and each directory that leaves empty. A file is never removed for its
# name alone: another package or another .libs directory may hold a different library with the same basename. ~keep
drop_repaired_originals() {
  local root libs source native
  root="$(readlink -f "$1")"
  while IFS= read -r source; do
    libs="$(dirname "$source")"
    case "$libs" in
    *.libs) [ "$(dirname "$libs")" = "$root" ] || continue ;;
    *) continue ;;
    esac
    rm -f "$source"
    log "dropped $(basename "$libs")/$(basename "$source"), vendored beside the extension"
  done < <(sort -u "$VENDORED_SOURCES")
  while IFS= read -r libs; do
    rmdir "$libs" 2>/dev/null || log "kept $(basename "$libs"): it holds files that were not vendored"
  done < <(find "$root" -mindepth 1 -maxdepth 1 -type d -name '*.libs')
  while IFS= read -r native; do
    verify_local_closure "$native"
  done < <(xberg_natives "$root")
}

main() {
  local artifact="${1:?usage: $(basename "$0") <artifact>}"
  case "$artifact" in
  *.tar.gz | *.tgz)
    WORKDIR="$(mktemp -d)"
    trap cleanup EXIT
    tar -xzf "$artifact" -C "$WORKDIR"
    vendor_tree "$WORKDIR"
    rm -f "$artifact"
    tar -czf "$artifact" -C "$WORKDIR" .
    ;;
  *.whl)
    WORKDIR="$(mktemp -d)"
    trap cleanup EXIT
    artifact="$(cd "$(dirname "$artifact")" && pwd)/$(basename "$artifact")"
    unzip -qo "$artifact" -d "$WORKDIR"
    VENDORED_SOURCES="$(mktemp)"
    vendor_tree "$WORKDIR"
    drop_repaired_originals "$WORKDIR"
    rm -f "$VENDORED_SOURCES"
    python3 "$(dirname "${BASH_SOURCE[0]}")/rewrite_wheel_record.py" "$WORKDIR"
    rm -f "$artifact"
    (cd "$WORKDIR" && zip -qr "$artifact" .)
    ;;
  *.so | *.node) vendor_one "$artifact" ;;
  *)
    if [ -f "$artifact" ]; then
      vendor_one "$artifact"
    elif [ -d "$artifact" ]; then
      vendor_tree "$artifact"
    else
      die "unsupported artifact '$artifact'"
    fi
    ;;
  esac
  log "done"
}

main "$@"

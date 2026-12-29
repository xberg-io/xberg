#!/usr/bin/env python3
"""Install the final GNU archive through Go setup and start a linked executable."""

import argparse
import filecmp
import functools
import hashlib
import http.server
import json
import os
import pathlib
import re
import shlex
import subprocess
import tempfile
import threading
import tomllib

PROGRAM = r"""package main

// #include <stdint.h>
// const char *xberg_version(void);
// uint32_t xberg_abi_version(void);
import "C"
import (
	"fmt"
	"os"
)

func main() {
	if C.GoString(C.xberg_version()) == "" {
		panic("empty Xberg version")
	}
	if abi := fmt.Sprint(C.xberg_abi_version()); abi != os.Args[1] {
		panic(fmt.Sprintf("Xberg ABI version %s, expected %s", abi, os.Args[1]))
	}
}
"""


GO_MODULE = "github.com/xberg-io/xberg/packages/go/v2"
MAIN_MARKER = "XBERG_GO_ABI_SMOKE_MAIN"
BINDING_PROGRAM = f"""package main

import _ "{GO_MODULE}"

func main() {{
    println("{MAIN_MARKER}")
}}
"""


def require_linked_soname(binary: pathlib.Path, soname: str) -> None:
    dynamic = subprocess.check_output(["readelf", "-d", binary], text=True)
    if not any(
        "(NEEDED)" in line and f"[{soname}]" in line for line in dynamic.splitlines()
    ):
        raise SystemExit(f"Go smoke executable does not need {soname}")


def smoke_binding_mismatch(
    root: pathlib.Path,
    workspace: pathlib.Path,
    runtime: pathlib.Path,
    abi_version: int,
    env: dict[str, str],
) -> None:
    package = workspace / "packages/go"
    subprocess.run(
        ["go", "mod", "init", "example.invalid/xberg-abi-smoke"],
        cwd=root,
        env=env,
        check=True,
    )
    subprocess.run(
        [
            "go",
            "mod",
            "edit",
            f"-require={GO_MODULE}@v2.0.0",
            f"-replace={GO_MODULE}={package}",
        ],
        cwd=root,
        env=env,
        check=True,
    )
    (root / "main.go").write_text(BINDING_PROGRAM)
    binary = root / "binding-smoke"
    subprocess.run(
        ["go", "build", "-mod=mod", "-o", binary, "."], cwd=root, env=env, check=True
    )
    require_linked_soname(binary, runtime.name)

    # Check that the normal process uses the library installed by setup even
    # when the source checkout happens to have its own native cache.
    loaded = subprocess.check_output(["ldd", binary], cwd=root, env=env, text=True)
    resolved = next(
        (
            line.strip().rsplit(" (", 1)[0].split(" => ", 1)[1]
            for line in loaded.splitlines()
            if line.strip().startswith(f"{runtime.name} => ")
        ),
        "",
    )
    loaded_runtime = pathlib.Path(resolved)
    if not loaded_runtime.is_file() or not loaded_runtime.samefile(runtime):
        raise SystemExit(f"Go binding did not resolve the archive's {runtime.name}")

    normal = subprocess.run(
        [binary], cwd=root, env=env, capture_output=True, text=True, check=False
    )
    if normal.returncode != 0 or MAIN_MARKER not in normal.stderr.splitlines():
        raise SystemExit(
            f"Go binding did not reach main with ABI {abi_version}: {normal.stderr}"
        )

    wrong_abi = abi_version + 1
    stub = root / "wrong_abi.c"
    stub.write_text(
        f'#include "xberg.h"\nuint32_t xberg_abi_version(void) {{ return {wrong_abi}; }}\n'
    )
    override = root / "wrong-abi.so"
    subprocess.run(
        ["cc", "-shared", "-fPIC", "-I", package / "include", stub, "-o", override],
        cwd=root,
        env=env,
        check=True,
    )
    # Override only the query in this child. The real FFI library and its
    # native dependencies still satisfy all ordinary binding symbols.
    negative = subprocess.run(
        [binary],
        cwd=root,
        env={**env, "LD_PRELOAD": f"./{override.name}"},
        capture_output=True,
        text=True,
        check=False,
    )
    panic = f"panic: xberg: native library ABI version {wrong_abi}, bindings expect {abi_version}"
    if (
        negative.returncode == 0
        or MAIN_MARKER in (negative.stdout + negative.stderr).splitlines()
        or panic not in negative.stderr.splitlines()
    ):
        raise SystemExit(
            f"Go binding did not reject the wrong ABI before main: {negative.stderr}"
        )
    print(
        f"Go binding started with ABI {abi_version} and rejected ABI {wrong_abi} before main"
    )


def smoke(
    archive: pathlib.Path,
    workspace: pathlib.Path,
    abi_version: int,
    check_binding_mismatch: bool = False,
) -> None:
    soname = f"libxberg_ffi.so.{abi_version}"
    with tempfile.TemporaryDirectory(prefix="xberg-go-archive-") as directory:
        root = pathlib.Path(directory)
        assets = root / "assets"
        assets.mkdir()
        # Go setup requests the published filename. Dry runs append the build
        # commit to the version, while the checked-out module keeps its version.
        asset_name = re.sub(
            r"-dryrun-[0-9a-f]{7}(?=-linux-(?:x86_64|aarch64)\.tar\.gz$)",
            "",
            archive.name,
        )
        (assets / asset_name).symlink_to(archive)
        with archive.open("rb") as stream:
            checksum = hashlib.file_digest(stream, "sha256").hexdigest()
        (assets / f"{asset_name}.sha256").write_text(f"{checksum}  {asset_name}\n")

        handler = functools.partial(
            http.server.SimpleHTTPRequestHandler, directory=assets
        )
        with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
            thread = threading.Thread(target=server.serve_forever)
            thread.start()
            try:
                env = os.environ.copy()
                for name in (
                    "LD_LIBRARY_PATH",
                    "LD_PRELOAD",
                    "LIBRARY_PATH",
                    "CGO_LDFLAGS",
                ):
                    env.pop(name, None)
                env["XDG_CACHE_HOME"] = str(root / "cache")
                env["XBERG_GO_NATIVE_BASE_URL"] = (
                    f"http://127.0.0.1:{server.server_port}"
                )
                env["CGO_ENABLED"] = "1"
                env["GOTOOLCHAIN"] = "local"
                env["GOPROXY"] = "off"
                if check_binding_mismatch:
                    env.update(
                        GOCACHE=str(root / "go-build"),
                        GOPATH=str(root / "go-path"),
                        GOMODCACHE=str(root / "go-mod"),
                        XDG_CONFIG_HOME=str(root / "config"),
                        GOENV="off",
                        GOFLAGS="",
                        GOWORK="off",
                        TMPDIR=str(root),
                    )
                output = subprocess.check_output(
                    ["go", "run", "./cmd/setup", "-print-env"],
                    cwd=workspace / "packages/go",
                    env=env,
                    text=True,
                )
            finally:
                server.shutdown()
                thread.join()

        prefix = "export CGO_LDFLAGS="
        shell_flags = json.loads(
            next(
                line.removeprefix(prefix)
                for line in output.splitlines()
                if line.startswith(prefix)
            )
        )
        flags = shlex.split(shell_flags)
        cache = pathlib.Path(next(flag[2:] for flag in flags if flag.startswith("-L")))
        runtime = cache / soname
        linker = cache / "libxberg_ffi.so"
        if not runtime.is_file() or not linker.is_file():
            raise SystemExit(
                f"Go setup did not install both {linker.name} and {runtime.name}"
            )
        if not runtime.samefile(linker) and not filecmp.cmp(
            runtime, linker, shallow=False
        ):
            raise SystemExit(
                f"Installed {soname} and {linker.name} refer to different libraries"
            )
        library_dynamic = subprocess.check_output(["readelf", "-d", runtime], text=True)
        if not any(
            "(SONAME)" in line and f"[{soname}]" in line
            for line in library_dynamic.splitlines()
        ):
            raise SystemExit(f"Installed library does not declare SONAME {soname}")
        env["CGO_LDFLAGS"] = shlex.join(flags)
        program = root / "main.go"
        program.write_text(PROGRAM)
        binary = root / "smoke"
        subprocess.run(
            ["go", "build", "-o", binary, program], cwd=root, env=env, check=True
        )
        require_linked_soname(binary, soname)
        subprocess.run([binary, str(abi_version)], cwd=root, env=env, check=True)
        print(
            f"Go startup passed with DT_NEEDED={soname} and ABI version {abi_version}"
        )

        if check_binding_mismatch:
            binding_root = root / "binding"
            binding_root.mkdir()
            smoke_binding_mismatch(binding_root, workspace, runtime, abi_version, env)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=pathlib.Path)
    parser.add_argument("--workspace", type=pathlib.Path, default=pathlib.Path.cwd())
    parser.add_argument(
        "--check-binding-mismatch",
        action="store_true",
        help="exercise the generated Go package with the archive and an isolated wrong-ABI override",
    )
    args = parser.parse_args()
    workspace = args.workspace.resolve()
    with (workspace / "alef.toml").open("rb") as stream:
        config = tomllib.load(stream)
    xberg = next(crate for crate in config["crates"] if crate["name"] == "xberg")
    abi_version = xberg.get("ffi", {}).get("abi_version")
    if abi_version is None:
        if args.check_binding_mismatch:
            parser.error("--check-binding-mismatch requires an ABI-versioned checkout")
        print("Skipping versioned Go startup smoke for an unversioned release source")
        return
    smoke(
        args.archive.resolve(strict=True),
        workspace,
        abi_version,
        args.check_binding_mismatch,
    )


if __name__ == "__main__":
    main()

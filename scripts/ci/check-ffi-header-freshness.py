"""Fail when the committed C headers differ from what cbindgen writes for the current sources.

`alef verify` compares an input hash, and the declaration parity check reads the committed header, so
neither sees a header that was not regenerated.
"""

import difflib
import os
import subprocess
import sys
from collections.abc import Callable
from pathlib import Path

ROOT = Path(__file__).parents[2]
HEADERS = ("crates/xberg-ffi/include/xberg.h", "packages/go/include/xberg.h")
# The headers are not inputs of the build script, so it reruns only when one of its inputs changes. ~keep
RERUN_TRIGGER = "crates/xberg-ffi/cbindgen.toml"
DIFF_LINES = 200


def regenerate(root: Path) -> None:
    """Write both headers with cbindgen and apply the formatting `alef generate` applies."""
    (root / RERUN_TRIGGER).touch()
    environment = {**os.environ, "ALEF_EXPORT_GENERATED_HEADERS": "1"}
    subprocess.run(["cargo", "check", "--locked", "-p", "xberg-ffi"], cwd=root, env=environment, check=True)
    subprocess.run(["poly", "fmt", "--fix", *HEADERS], cwd=root, check=True)


def stale_headers(root: Path, write: Callable[[Path], None]) -> list[str]:
    """Regenerate the headers in place and return the diff lines from the committed copies."""
    committed = {name: (root / name).read_bytes() for name in HEADERS}
    # Removed first, so that a run which writes nothing cannot compare a header with itself. ~keep
    for name in HEADERS:
        (root / name).unlink()
    try:
        write(root)
        generated = {name: (root / name).read_bytes() for name in HEADERS}
    except BaseException:
        for name, contents in committed.items():
            (root / name).write_bytes(contents)
        raise
    return [
        line
        for name in HEADERS
        for line in difflib.unified_diff(
            committed[name].decode().splitlines(),
            generated[name].decode().splitlines(),
            f"committed/{name}",
            f"generated/{name}",
            lineterm="",
        )
    ]


def main(root: Path = ROOT, write: Callable[[Path], None] = regenerate) -> int:
    difference = stale_headers(root, write)
    if not difference:
        print(f"{len(HEADERS)} C headers match cbindgen")
        return 0
    print("\n".join(difference[:DIFF_LINES]))
    print(f"error: the committed C header is stale ({len(difference)} diff lines); commit the regenerated copies")
    return 1


if __name__ == "__main__":
    sys.exit(main())

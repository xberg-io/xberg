#!/usr/bin/env python3
"""Counts the extra input copies the Python binding makes for bytes input, from peak RSS.

usage: input-copy-rss.py FILE [FILE...] [--rounds 5] [--python PYTHON]

For each file, extracts it from its path and from `bytes` with the `xberg` package installed for
PYTHON, each in a fresh process, interleaved. `copies` is the difference of the median peaks
divided by the file size: the copies beyond what path input holds. Path input keeps the file
resident too (read to the heap or mapped), which cancels the caller's own `bytes` object, so a
binding that adds nothing reads about 0 (up to 1 if a mapped file is only partly touched). Use a
large file; on a small one the difference is below the noise.
"""

from __future__ import annotations

import argparse
import statistics
import subprocess
import sys
from pathlib import Path

CHILD = """
import asyncio, pathlib, resource, sys
import xberg

mode, path = sys.argv[1], pathlib.Path(sys.argv[2])
if mode == "bytes":
    source = xberg.ExtractInput(kind="bytes", bytes=path.read_bytes(), filename=path.name)
else:
    source = xberg.ExtractInput(kind="uri", uri=str(path))


async def main():
    output = await xberg.extract(source, xberg.ExtractionConfig(use_cache=False))
    if not output.results or not output.results[0].content:
        sys.exit("extraction produced no content")
    return output.results[0].mime_type


mime = asyncio.run(main())
peak = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
print(mime)
print(peak if sys.platform == "darwin" else peak * 1024)
"""


def peak_bytes(python: str, mode: str, path: Path) -> tuple[str, int]:
    run = subprocess.run([python, "-c", CHILD, mode, str(path)], capture_output=True, text=True, check=False)
    if run.returncode != 0:
        raise SystemExit(f"{mode} extraction of {path} failed:\n{run.stderr[-2000:]}")
    mime, peak = run.stdout.strip().splitlines()[-2:]
    return mime, int(peak)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("files", type=Path, nargs="+")
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--python", default=sys.executable)
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("--rounds must be positive")
    missing = [str(path) for path in args.files if not path.is_file() or path.stat().st_size == 0]
    if missing:
        parser.error(f"not a non-empty file: {', '.join(missing)}")

    print("file\tbytes\tpath_peak_kib\tbytes_peak_kib\tcopies")
    for path in args.files:
        path = path.resolve()
        peaks: dict[str, list[int]] = {"path": [], "bytes": []}
        mimes: dict[str, str] = {}
        for round_index in range(args.rounds):
            order = ("path", "bytes") if round_index % 2 == 0 else ("bytes", "path")
            for mode in order:
                mimes[mode], peak = peak_bytes(args.python, mode, path)
                peaks[mode].append(peak)
        if mimes["path"] != mimes["bytes"]:
            raise SystemExit(f"{path}: path input detected {mimes['path']} but bytes input {mimes['bytes']}")
        by_path, by_bytes = statistics.median(peaks["path"]), statistics.median(peaks["bytes"])
        size = path.stat().st_size
        copies = (by_bytes - by_path) / size
        print(f"{path}\t{size}\t{by_path / 1024:.0f}\t{by_bytes / 1024:.0f}\t{copies:.2f}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

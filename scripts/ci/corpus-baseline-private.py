#!/usr/bin/env python3
"""Run the word check on documents whose names and words must not reach a log.

usage: python3 -I corpus-baseline-private.py run|readings|merge <the arguments of corpus-baseline.py>

The check runs as a child process, so also a message that Python prints before the first line of the check stays inside.
This script prints one word, `PASS`, `FAIL` or `ERROR`, and nothing else. Everything that the child prints goes to
`private.log` in `--out`. Exit codes: 0 for `PASS`, 1 for `FAIL` (a finding), 2 for bad arguments, 3 for any other error.
`run` and `merge` also write `summary.json` to `--out`: the shard, the commit, the number of documents, and the id, the
kind and the count of each finding, with no word. After an error there is no `summary.json`.

Another user can read `--out`, so its files have the mode 0644 and its folders 0755. It holds only plain files and
folders. A name in it that has another form, a link or a file over 256 MB is an error. Start the script with `python3 -I`:
without it, Python prints a bad PYTHON variable before any script starts.
"""

from __future__ import annotations

import json
import os
import re
import stat
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import IO

CHECK = Path(__file__).resolve().with_name("corpus-baseline.py")
SUMMARY, LOG = "summary.json", "private.log"
WORDS = {0: "PASS", 1: "FAIL"}
BAD_ARGUMENTS, FAILED = 2, 3
NAME = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,99}")
MAX_BYTES = 256 * 1024 * 1024
LOG_BYTES = 64 * 1024 * 1024  # the findings stand at the end of the output, so a longer log keeps its end ~keep


def out_folder(args: list[str]) -> Path | None:
    """The value of `--out`, the last one when it is given twice, as argparse takes it."""
    found = None
    for n, arg in enumerate(args):
        if arg == "--out" and n + 1 < len(args):
            found = args[n + 1]
        elif arg.startswith("--out="):
            found = arg.partition("=")[2]
    return Path(found) if found else None


def verdict(command: str, code: int, out: Path) -> int:
    """The exit code of this script. A child that ends with 1 and wrote no summary stopped at an error."""
    if code == BAD_ARGUMENTS:
        return BAD_ARGUMENTS
    if command == "readings":
        return 0 if code == 0 else FAILED
    result = json.loads((out / SUMMARY).read_text(encoding="utf-8"))["result"]
    return code if WORDS.get(code) == result else FAILED


def keep_log(output: IO[bytes], file: Path) -> None:
    output.seek(max(0, output.seek(0, os.SEEK_END) - LOG_BYTES))
    file.write_bytes(output.read())


def open_up(folder: Path) -> None:
    """Let other users into `--out` itself. Its owner can be another user, so a folder that is open already stays."""
    mode = stat.S_IMODE(folder.stat().st_mode)
    if mode & 0o055 != 0o055:
        folder.chmod(mode | 0o055)


def settle(folder: Path) -> None:
    """Make everything in the folder readable for other users, and refuse what is no plain file or folder."""
    for entry in list(os.scandir(folder)):
        info = entry.stat(follow_symlinks=False)
        is_folder = stat.S_ISDIR(info.st_mode)
        plain = stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_size <= MAX_BYTES
        if not (is_folder or plain) or not NAME.fullmatch(entry.name):
            raise ValueError(f"{entry.path} is not a plain file or folder with a plain name")
        mode = 0o755 if is_folder else 0o644
        if stat.S_IMODE(info.st_mode) != mode:
            Path(entry.path).chmod(mode)
        if is_folder:
            settle(Path(entry.path))


def check(args: list[str]) -> int:
    out = out_folder(args)
    if out is None or args[0] not in ("run", "readings", "merge"):
        return BAD_ARGUMENTS
    out.mkdir(parents=True, exist_ok=True)
    (out / SUMMARY).unlink(missing_ok=True)
    (out / LOG).write_bytes(b"")  # a folder that cannot be written to ends the run here, not after hours
    private = [] if args[0] == "readings" else ["--private"]
    try:
        with tempfile.TemporaryFile() as output:
            command = [sys.executable, "-I", str(CHECK), args[0], *private, *args[1:]]
            done = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=output, stderr=output, check=False)
            keep_log(output, out / LOG)
        code = verdict(args[0], done.returncode, out)
        settle(out)
        open_up(out)
    except Exception as err:
        (out / SUMMARY).unlink(missing_ok=True)
        with (out / LOG).open("a", encoding="utf-8") as log:
            log.write(f"\n{type(err).__name__}: {err}\n")
        settle(out)
        open_up(out)
        raise
    if code not in WORDS:
        (out / SUMMARY).unlink(missing_ok=True)
    return code


def main() -> int:
    try:
        code = check(sys.argv[1:])
    except BaseException:  # noqa: BLE001  # the text of any error can hold a name; a stop signal prints one too
        code = FAILED
    print(WORDS.get(code, "ERROR"))
    return code


if __name__ == "__main__":
    sys.exit(main())

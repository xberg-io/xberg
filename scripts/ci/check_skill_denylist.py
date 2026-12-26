#!/usr/bin/env python3
"""Fail when a published skill source names something the current major release removed.

The sources under ``plugin/.ai-rulez/`` are what ``skills/`` and ``plugin/skills/`` are generated
from. A line that names a removed option on purpose carries ``<!-- migration -->``.

Usage:
    python3 scripts/ci/check_skill_denylist.py
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SOURCES = "plugin/.ai-rulez"
MIGRATION_MARKER = "<!-- migration -->"
# A removed option needs a line here; the check cannot find it on its own. ~keep
DENYLIST = re.compile(
    r"force_ocr_pages|force_ocr(?!-)|disable_ocr|ocr_strategy|forceOcr|disableOcr|paddle_ocr_config"
    r'|max_characters|maxCharacters|xberg = \{ version = "1'
)


def scanned_files(root: Path) -> list[Path]:
    return sorted(path for path in (root / SOURCES).rglob("*") if path.is_file())


def violations(root: Path, files: list[Path]) -> list[str]:
    """Return one ``path:line: token`` per denied token outside a migration line."""
    found = []
    for path in files:
        text = path.read_text(encoding="utf-8", errors="replace")
        for number, line in enumerate(text.split("\n"), start=1):
            if MIGRATION_MARKER in line:
                continue
            relative = path.relative_to(root).as_posix()
            found += [f"{relative}:{number}: {match.group()}" for match in DENYLIST.finditer(line)]
    return found


def main(root: Path = ROOT) -> int:
    files = scanned_files(root)
    if not files:
        print(f"no files found under {SOURCES}")
        return 1
    found = violations(root, files)
    for violation in found:
        print(violation)
    if found:
        print(f"{len(found)} removed name(s) in {len(files)} skill source files")
        return 1
    print(f"no removed names in {len(files)} skill source files")
    return 0


if __name__ == "__main__":
    sys.exit(main())

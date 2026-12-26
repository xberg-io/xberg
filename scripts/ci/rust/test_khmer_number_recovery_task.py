"""The Khmer number-recovery task requires its named controls and accepts further tests."""

from __future__ import annotations

import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / "mise-tasks" / "rust" / "test" / "khmer-number-recovery.sh"
CRATE = ROOT / "crates" / "xberg"
NUMBER_RECOVERY = "extractors::pdf::ocr::number_recovery::"
# Each group's list of required names in the script, and the module prefix cargo prints before them.
GROUPS = {
    "integration": ("expected_names", ""),
    "units": ("unit_names", f"{NUMBER_RECOVERY}tests::"),
    "shapes": ("shape_names", f"{NUMBER_RECOVERY}shape_proof::"),
    "pages": ("page_names", f"{NUMBER_RECOVERY}page_ranges_tests::"),
}
# Lists $STUB_DIR/<group>.list, and reports $STUB_DIR/<group>.ran tests as passed.
CARGO_STUB = """#!/usr/bin/env bash
case "$*" in
*pdf_khmer_number_2408*) group=integration ;;
*number_recovery::tests::*) group=units ;;
*number_recovery::shape_proof::*) group=shapes ;;
*number_recovery::page_ranges_tests::*) group=pages ;;
*) exit 2 ;;
esac
case "$*" in
*--list*) cat "$STUB_DIR/$group.list" ;;
*) echo "test result: ok. $(cat "$STUB_DIR/$group.ran") passed; 0 failed; 0 ignored; 0 measured" ;;
esac
"""
# Stands in for the model checksum step, which needs the pinned model.
PYTHON_STUB = """#!/usr/bin/env bash
cat >/dev/null
"""


def required_names(variable: str) -> list[str]:
    match = re.search(rf"(?ms)^{variable}=\(\n(.*?)^\)$", SCRIPT.read_text())
    assert match, variable
    return match[1].split()


def listings() -> dict[str, list[str]]:
    """The names each cargo filter would collect if it found exactly the required tests."""
    return {group: [prefix + name for name in required_names(var)] for group, (var, prefix) in GROUPS.items()}


def run_task(listed: dict[str, list[str]], unrun: str | None = None) -> subprocess.CompletedProcess[str]:
    """Run the task over `listed`; the group named `unrun` executes one test fewer than it lists."""
    with tempfile.TemporaryDirectory() as directory:
        for name, body in (("cargo", CARGO_STUB), ("python3", PYTHON_STUB)):
            stub = Path(directory) / name
            stub.write_text(body)
            stub.chmod(0o755)
        for group, names in listed.items():
            (Path(directory) / f"{group}.list").write_text("".join(f"{name}: test\n" for name in names))
            (Path(directory) / f"{group}.ran").write_text(str(len(names) - (group == unrun)))
        return subprocess.run(
            ["bash", str(SCRIPT)],
            env={
                **os.environ,
                "PATH": f"{directory}{os.pathsep}{os.environ['PATH']}",
                "STUB_DIR": directory,
                "TMPDIR": directory,
                "XBERG_2408_KHM_MODEL": "unused",
            },
            capture_output=True,
            text=True,
            check=False,
        )


class KhmerNumberRecoveryTaskTests(unittest.TestCase):
    def test_tests_beyond_the_required_names_are_accepted(self) -> None:
        listed = {group: [*names, f"{GROUPS[group][1]}a_new_test"] for group, names in listings().items()}
        result = run_task(listed)
        assert result.returncode == 0, result.stderr

    def test_a_missing_required_name_fails_even_when_the_count_is_reached(self) -> None:
        for group, names in listings().items():
            listed = listings()
            listed[group] = [*names[1:], f"{GROUPS[group][1]}a_new_test"]
            result = run_task(listed)
            assert result.returncode == 1, group
            assert names[0].removeprefix(GROUPS[group][1]) in result.stderr, group

    def test_an_empty_listing_fails(self) -> None:
        for group in GROUPS:
            result = run_task({**listings(), group: []})
            assert result.returncode == 1, group
            assert "observed 0" in result.stderr, group

    def test_a_collected_test_that_did_not_run_fails(self) -> None:
        for group in GROUPS:
            result = run_task(listings(), unrun=group)
            assert result.returncode == 1, group
            assert "executed" in result.stderr, group

    def test_every_required_name_exists(self) -> None:
        sources = "".join(path.read_text() for folder in ("src", "tests") for path in (CRATE / folder).rglob("*.rs"))
        for group, (variable, _) in GROUPS.items():
            names = required_names(variable)
            assert names, group
            missing = [name for name in names if f"fn {name.rsplit('::', 1)[-1]}(" not in sources]
            assert missing == [], group


if __name__ == "__main__":
    unittest.main()

"""The feature test legs of CI Rust name real tests, and each leg of the script has a CI matrix entry."""

from __future__ import annotations

import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / "scripts" / "ci" / "rust" / "run-feature-test-leg.sh"
CRATES = [ROOT / "crates" / "xberg", ROOT / "crates" / "xberg-cli"]
# Prints one passing line per name in STUB_PASSED.
CARGO_STUB = """#!/usr/bin/env bash
for name in $STUB_PASSED; do
  echo "test module::tests::$name ... ok"
done
"""


def script_legs() -> dict[str, list[str]]:
    """The required test names of every leg of the script."""
    text = SCRIPT.read_text()
    body = text.split('case "$leg" in\n', 1)[1].split("\n*)\n", 1)[0]
    legs = re.findall(r"(?ms)^([a-z0-9-]+)\)\n(.*?)^  ;;$", body)
    return {name: re.search(r"(?ms)^  required=\(\n(.*?)^  \)$", block)[1].split() for name, block in legs}


def run_leg(leg: str, passed: list[str]) -> subprocess.CompletedProcess[str]:
    with tempfile.TemporaryDirectory() as directory:
        stub = Path(directory) / "cargo"
        stub.write_text(CARGO_STUB)
        stub.chmod(0o755)
        path = f"{directory}{os.pathsep}{os.environ['PATH']}"
        return subprocess.run(
            ["bash", str(SCRIPT), leg],
            env={**os.environ, "PATH": path, "STUB_PASSED": " ".join(passed)},
            capture_output=True,
            text=True,
            check=False,
        )


class FeatureTestLegTests(unittest.TestCase):
    def test_ci_runs_every_leg_of_the_script(self) -> None:
        workflow = (ROOT / ".github" / "workflows" / "ci-rust.yaml").read_text()
        job = workflow.split("\n  feature-test-legs:\n", 1)[1]
        job = re.split(r"(?m)^  [a-z0-9-]+:\n", job, maxsplit=1)[0]
        assert sorted(re.findall(r"(?m)^          - \{ name: ([a-z0-9-]+),", job)) == sorted(script_legs())
        assert 'run: bash scripts/ci/rust/run-feature-test-leg.sh "${{ matrix.name }}"' in job

    def test_every_required_test_exists(self) -> None:
        sources = "".join(
            path.read_text()
            for crate in CRATES
            for folder in ("src", "tests")
            for path in (crate / folder).rglob("*.rs")
        )
        legs = script_legs()
        assert len(legs) == 12
        for leg, names in legs.items():
            assert names, leg
            missing = [name for name in names if f"fn {name}(" not in sources]
            assert missing == [], leg

    def test_a_leg_passes_only_when_every_required_test_reports_ok(self) -> None:
        names = script_legs()["ner-candle"]
        passed = run_leg("ner-candle", names)
        assert passed.returncode == 0, passed.stderr
        assert passed.stdout.splitlines()[-1] == "ner-candle: 2 required tests passed"
        failed = run_leg("ner-candle", names[:1])
        assert failed.returncode == 1
        assert failed.stderr.splitlines() == [f"::error::required test did not pass in the ner-candle leg: {names[1]}"]

    def test_an_unknown_leg_fails(self) -> None:
        assert run_leg("nothing", []).returncode == 2


if __name__ == "__main__":
    unittest.main()

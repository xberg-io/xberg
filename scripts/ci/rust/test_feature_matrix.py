"""The feature matrix task runs one clippy command per line of the file that CI reads."""

from __future__ import annotations

import json
import os
import subprocess
import tempfile
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
TASK = ROOT / "mise-tasks" / "rust" / "check" / "feature-matrix.sh"
MATRIX = ROOT / "scripts" / "ci" / "rust" / "feature-matrix.txt"
LEGS = [
    "pdf",
    "pdf-ocr-pipeline",
    "pdf-ocr-pipeline-tokio",
    "sceptre-ocr-ort",
    "no-ort-target",
    "formats-no-heic",
    "email",
    "xml",
    "hwpx",
    "none",
    "full",
    "full-no-candle",
    "server",
    "mobile",
    "office",
    "office-ocr",
    "ocr-static-embeddings",
    "api-tokio-runtime",
    "tokio-runtime-pdf-layout-detection",
    "classification-onnx",
    "captioning-onnx",
    "transcription",
    "formula-recognition-pdf",
    "ocr-auto-rotate-tract",
    "layout-tract",
    "full-opt-in",
]
# Records each call and fails the feature set named by STUB_FAIL.
CARGO_STUB = """#!/usr/bin/env bash
echo "$*" >>"$STUB_LOG"
for argument in "$@"; do
  [ "$argument" != "${STUB_FAIL:-unset}" ] || exit 101
done
"""


def run(*arguments: str, **environment: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["bash", str(TASK), *arguments],
        env={**os.environ, **environment},
        capture_output=True,
        text=True,
        check=False,
    )


def run_with_stub(**environment: str) -> tuple[subprocess.CompletedProcess[str], list[str]]:
    with tempfile.TemporaryDirectory() as directory:
        stub = Path(directory) / "cargo"
        stub.write_text(CARGO_STUB)
        stub.chmod(0o755)
        log = Path(directory) / "calls"
        log.touch()
        path = f"{directory}{os.pathsep}{os.environ['PATH']}"
        result = run(PATH=path, STUB_LOG=str(log), **environment)
        return result, log.read_text().splitlines()


def matrix_legs() -> list[dict]:
    result = run("--json")
    assert result.returncode == 0, result.stderr
    return json.loads(result.stdout)["include"]


class FeatureMatrixTests(unittest.TestCase):
    def test_the_matrix_lists_every_leg_once(self) -> None:
        legs = matrix_legs()
        assert [leg["name"] for leg in legs] == LEGS
        result = run("--list")
        assert result.returncode == 0, result.stderr
        assert result.stdout.splitlines()[-1] == "26/26 feature sets"

    def test_every_feature_exists_in_the_crate(self) -> None:
        features = tomllib.loads((ROOT / "crates" / "xberg" / "Cargo.toml").read_text())["features"]
        unknown = {name for leg in matrix_legs() for name in leg["features"].split(",") if name} - set(features)
        assert unknown == set()

    def test_only_the_xml_and_hwpx_legs_lint_the_library_alone(self) -> None:
        assert [leg["name"] for leg in matrix_legs() if leg["mode"] == "lib"] == ["xml", "hwpx"]

    def test_the_sceptre_leg_provisions_onnx_runtime(self) -> None:
        [leg] = [leg for leg in matrix_legs() if leg["name"] == "sceptre-ocr-ort"]
        assert leg == {
            "name": "sceptre-ocr-ort",
            "features": "sceptre-ocr-ort",
            "mode": "all",
            "ort": True,
            "system_deps": False,
        }

    def test_the_run_lints_every_line_and_counts_them(self) -> None:
        result, calls = run_with_stub()
        assert result.returncode == 0, result.stderr
        assert result.stdout.splitlines()[-1] == "26/26 feature sets passed"
        assert len(calls) == 26
        assert calls[0] == "clippy --locked -p xberg --no-default-features --features pdf --all-targets -- -D warnings"
        assert "clippy --locked -p xberg --no-default-features --features xml --lib -- -D warnings" in calls
        assert "clippy --locked -p xberg --no-default-features --features  --all-targets -- -D warnings" in calls

    def test_a_failing_leg_fails_the_run_after_the_others(self) -> None:
        result, calls = run_with_stub(STUB_FAIL="office")
        assert result.returncode == 1
        assert len(calls) == 26
        assert result.stdout.splitlines()[-1] == "25/26 feature sets passed"
        assert result.stderr.splitlines()[-1] == "failed: office"

    def test_a_matrix_with_no_feature_set_fails(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            empty = Path(directory) / "matrix.txt"
            empty.write_text("# only a comment\n\n")
            assert run("--list", XBERG_FEATURE_MATRIX=str(empty)).returncode == 1

    def test_an_unknown_token_fails(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            matrix = Path(directory) / "matrix.txt"
            matrix.write_text("pdf libs\n")
            result = run("--list", XBERG_FEATURE_MATRIX=str(matrix))
            assert result.returncode == 2
            assert result.stderr == "unknown token 'libs' for feature set 'pdf'\n"

    def test_ci_builds_its_matrix_from_the_task(self) -> None:
        workflow = (ROOT / ".github" / "workflows" / "ci-rust-execution.yaml").read_text()
        assert 'matrix="$(bash mise-tasks/rust/check/feature-matrix.sh --json)"' in workflow
        assert "matrix: ${{ fromJSON(needs.feature-matrix.outputs.matrix) }}" in workflow


if __name__ == "__main__":
    unittest.main()

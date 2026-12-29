"""The feature parity check fails when a feature is added to an aggregate above the list that carries it."""

from __future__ import annotations

import contextlib
import importlib.util
import io
import tempfile
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = ROOT / "crates" / "xberg" / "Cargo.toml"
FORMATS = 'formats = ["formats-no-heic", "heic"]'
FULL = 'full = ["full-no-candle", "ocr-candle-vlm"]'

_spec = importlib.util.spec_from_file_location(
    "check_feature_parity", ROOT / "scripts" / "ci" / "check-feature-parity.py"
)
parity = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(parity)


def check_with(old: str, new: str) -> tuple[int, list[str]]:
    """Run the check on the real manifest with `old` replaced and a feature `added` that gates a dependency."""
    text = MANIFEST.read_text(encoding="utf-8")
    assert text.count(old) == 1, old
    text = text.replace(old, new).replace("[features]\n", '[features]\nadded = ["dep:added"]\n')
    with tempfile.TemporaryDirectory() as directory:
        manifest = Path(directory) / "Cargo.toml"
        manifest.write_text(text, encoding="utf-8")
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr), contextlib.redirect_stdout(io.StringIO()):
            status = parity.check(manifest, ROOT / "crates" / "xberg" / "src")
    return status, [line.split(". Each one")[0] for line in stderr.getvalue().splitlines()]


class FeatureParityTests(unittest.TestCase):
    def test_the_larger_aggregates_are_derived_from_the_smaller_ones(self) -> None:
        features = tomllib.loads(MANIFEST.read_text(encoding="utf-8"))["features"]
        assert features["formats"] == ["formats-no-heic", "heic"]
        assert features["full"] == ["full-no-candle", "ocr-candle-vlm"]

    def test_ort_models_does_not_select_a_linking_mode(self) -> None:
        features = tomllib.loads(MANIFEST.read_text(encoding="utf-8"))["features"]
        reachable = {"ort-models", *parity.closure(features, "ort-models")}
        self.assertTrue({"ort-bundled", "ort-dynamic"}.isdisjoint(reachable))
        entries = {entry for feature in reachable for entry in features.get(feature, [])}
        self.assertIn("dep:ort", entries)
        # Cargo's weak dependency syntax (ort?/...) can select a linking mode too.
        for entry in sorted(entries):
            dependency, _, feature = entry.partition("/")
            self.assertNotIn(feature, {"ort-bundled", "ort-dynamic"}, entry)
            if dependency.removesuffix("?") == "ort":
                self.assertNotIn(feature, {"download-binaries", "load-dynamic"}, entry)

    def test_a_feature_added_to_formats_alone_fails(self) -> None:
        status, errors = check_with(FORMATS, 'formats = ["formats-no-heic", "heic", "added"]')
        assert status == 1
        assert errors == [
            "FAIL: `windows-target` is missing 1 code-bearing feature(s) that `full` has: added",
            "FAIL: `formats-no-heic` is missing 1 code-bearing feature(s) that `formats` has: added",
            "FAIL: `windows-gnu-target` is missing 1 code-bearing feature(s) that `full` has: added",
        ]

    def test_a_feature_added_to_full_alone_fails(self) -> None:
        status, errors = check_with(FULL, 'full = ["full-no-candle", "ocr-candle-vlm", "added"]')
        assert status == 1
        assert errors == [
            "FAIL: `windows-target` is missing 1 code-bearing feature(s) that `full` has: added",
            "FAIL: `full-no-candle` is missing 1 code-bearing feature(s) that `full` has: added",
            "FAIL: `windows-gnu-target` is missing 1 code-bearing feature(s) that `full` has: added",
        ]


if __name__ == "__main__":
    unittest.main()

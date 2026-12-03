from __future__ import annotations

import contextlib
import hashlib
import importlib.util
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPT_PATH = Path(__file__).with_name("validate-cohort-fixtures.py")
SPEC = importlib.util.spec_from_file_location("validate_cohort_fixtures", SCRIPT_PATH)
assert SPEC is not None and SPEC.loader is not None
VALIDATOR = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(VALIDATOR)

CACHE_RELATIVE = "../../../../test_documents/.reference-ocr-cache/omnidocbench/pdf/page.pdf"
CACHE_KEY = "omnidocbench/pdf/page.pdf"


class TestCacheKey(unittest.TestCase):
    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self._temporary.cleanup)
        self.root = Path(self._temporary.name).resolve()
        self.cache_root = self.root / "test_documents/.reference-ocr-cache"
        self.descriptor = self.root / "tools/benchmark-harness/fixtures-reference/omnidocbench/page.json"
        self.descriptor.parent.mkdir(parents=True)

    def test_resolves_the_committed_relative_path_to_its_lock_key(self) -> None:
        assert VALIDATOR.cache_key(self.descriptor, CACHE_RELATIVE, self.cache_root) == CACHE_KEY

    def test_rejects_an_absolute_asset_path_even_when_the_locked_object_exists(self) -> None:
        with self.assertRaisesRegex(ValueError, "absolute asset paths are not allowed"):
            VALIDATOR.cache_key(self.descriptor, f"/missing/{CACHE_KEY}", self.cache_root)

    def test_rejects_a_relative_path_that_resolves_outside_the_cache(self) -> None:
        with self.assertRaisesRegex(ValueError, "does not resolve under"):
            VALIDATOR.cache_key(self.descriptor, "../../../../elsewhere/page.pdf", self.cache_root)

    def test_rejects_a_cache_name_reached_by_climbing_out_and_back_in(self) -> None:
        climbing = f"../../../../x/{CACHE_KEY}"
        with self.assertRaisesRegex(ValueError, "does not resolve under"):
            VALIDATOR.cache_key(self.descriptor, climbing, self.cache_root)


class TestGate(unittest.TestCase):
    """Run the gate end to end so a descriptor path is checked, not only its suffix."""

    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self._temporary.cleanup)
        self.root = Path(self._temporary.name).resolve()
        payload = b"page\n"
        self.page = self.root / "test_documents/.reference-ocr-cache" / CACHE_KEY
        self.page.parent.mkdir(parents=True)
        self.page.write_bytes(payload)
        self.lock = self.root / "lock.json"
        self.lock.write_text(
            json.dumps(
                {
                    "schema": 1,
                    "objects": {CACHE_KEY: {"size": len(payload), "sha256": hashlib.sha256(payload).hexdigest()}},
                }
            ),
            encoding="utf-8",
        )
        (self.root / "tools/benchmark-harness/cohorts").mkdir(parents=True)
        (self.root / "tools/benchmark-harness/cohorts/fake-v1.json").write_text(
            json.dumps({"fixtures": ["omnidocbench/page.json"]}),
            encoding="utf-8",
        )

    def run_gate(self, document: str) -> tuple[int, str]:
        descriptor_dir = self.root / "tools/benchmark-harness/fixtures-reference/omnidocbench"
        descriptor_dir.mkdir(parents=True, exist_ok=True)
        (descriptor_dir / "page.json").write_text(json.dumps({"document": document}), encoding="utf-8")
        arguments = [
            "validate-cohort-fixtures.py",
            "--root",
            str(self.root),
            "--lock",
            str(self.lock),
            "--cohorts",
            "fake-v1",
        ]
        stderr = io.StringIO()
        with (
            mock.patch.object(sys, "argv", arguments),
            mock.patch.dict(VALIDATOR.COHORTS, {"fake-v1": 1}, clear=True),
            contextlib.redirect_stderr(stderr),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            status = VALIDATOR.main()
        return status, stderr.getvalue()

    def test_accepts_the_committed_relative_path(self) -> None:
        status, stderr = self.run_gate(CACHE_RELATIVE)

        assert (status, stderr) == (0, ""), stderr

    def test_rejects_a_descriptor_that_names_an_absolute_missing_path(self) -> None:
        status, stderr = self.run_gate(f"/missing/{CACHE_KEY}")

        assert status == 1
        assert "absolute asset paths are not allowed" in stderr
        assert "1 OmniDocBench fixture resolution failure(s)" in stderr


if __name__ == "__main__":
    unittest.main()

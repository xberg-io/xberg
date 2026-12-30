"""Missing-input and skipped-case controls for the hosted E2E gates."""

import json
import tempfile
import unittest
from pathlib import Path

from require_receipts import require_corpus, require_pass


class RequireReceiptsTests(unittest.TestCase):
    def test_partial_corpus_does_not_pass(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fixtures = root / "fixtures"
            fixtures.mkdir()
            corpus = root / "test_documents"
            corpus.mkdir()
            (corpus / "present.pdf").write_bytes(b"fixture")
            body_files = ["../test_documents/present.pdf", "../test_documents/missing.pdf"]
            (fixtures / "case.json").write_text(
                json.dumps({"input": {"mock_responses": [{"body_file": file} for file in body_files]}}),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(ValueError, "missing.pdf"):
                require_corpus(fixtures)
            (corpus / "missing.pdf").write_bytes(b"fixture")
            self.assertEqual(require_corpus(fixtures), 2)

    def test_passing_peer_does_not_hide_missing_or_skipped_required_case(self):
        with tempfile.TemporaryDirectory() as directory:
            report = Path(directory) / "report.xml"
            peer = '<testcase classname="tests.test_contract" name="test_peer"/>'
            for task in (
                "",
                '<testcase classname="tests.test_contract" name="test_api_extract_uri"><skipped/></testcase>',
                '<testcase classname="tests.test_contract" name="test_api_extract_uri"><failure/></testcase>',
            ):
                report.write_text(f"<testsuites><testsuite>{peer}{task}</testsuite></testsuites>", encoding="utf-8")
                with self.assertRaisesRegex(ValueError, "expected exactly one passing"):
                    require_pass(report, "python")
            task = '<testcase classname="tests.test_contract" name="test_api_extract_uri"/>'
            report.write_text(f"<testsuites><testsuite>{peer}{task}</testsuite></testsuites>", encoding="utf-8")
            self.assertEqual(require_pass(report, "python"), 2)

    def test_surefire_single_suite_requires_exact_case(self):
        with tempfile.TemporaryDirectory() as directory:
            report = Path(directory) / "report.xml"
            report.write_text(
                '<testsuite><testcase classname="io.xberg.e2e.ContractTest" name="testApiExtractUri"/></testsuite>',
                encoding="utf-8",
            )
            self.assertEqual(require_pass(report, "java"), 1)

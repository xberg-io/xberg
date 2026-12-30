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

    def test_node_requires_a_unique_passing_case_from_the_contract_suite(self):
        with tempfile.TemporaryDirectory() as directory:
            report = Path(directory) / "report.json"
            title = "api_extract_uri: Tests URI extraction API"
            contract_file = "/checkout/e2e/node/tests/contract.test.ts"
            case = {"title": title, "status": "passed"}
            for file, cases in (
                (contract_file, []),
                (contract_file, [{**case, "status": "skipped"}]),
                (contract_file, [case, case]),
                ("/checkout/e2e/node/tests/unrelated.test.ts", [case]),
            ):
                with self.subTest(file=file, cases=cases):
                    suite = {"name": file, "status": "passed", "assertionResults": cases}
                    report.write_text(json.dumps({"testResults": [suite]}), encoding="utf-8")
                    with self.assertRaisesRegex(ValueError, "expected exactly one passing"):
                        require_pass(report, "node")
            suite = {"name": contract_file, "status": "passed", "assertionResults": [case]}
            report.write_text(json.dumps({"testResults": [suite]}), encoding="utf-8")
            self.assertEqual(require_pass(report, "node"), 1)

    def test_go_requires_a_started_and_passing_case_in_the_exact_package(self):
        with tempfile.TemporaryDirectory() as directory:
            report = Path(directory) / "events.jsonl"
            package = "github.com/xberg-io/xberg/packages/go/e2e"
            case = {"Package": package, "Test": "Test_ApiExtractUri"}
            started = {**case, "Action": "run"}
            passed = {**case, "Action": "pass"}
            package_pass = {"Package": package, "Action": "pass"}
            for events in (
                [package_pass],
                [passed],
                [started, {**case, "Action": "skip"}, package_pass],
                [started, passed, started, passed],
                [{**started, "Package": "different"}, {**passed, "Package": "different"}],
            ):
                with self.subTest(events=events):
                    report.write_text("\n".join(map(json.dumps, events)), encoding="utf-8")
                    with self.assertRaisesRegex(ValueError, "expected exactly one passing"):
                        require_pass(report, "go")
            events = [started, {**case, "Action": "output"}, passed, package_pass]
            report.write_text("\n".join(map(json.dumps, events)), encoding="utf-8")
            self.assertEqual(require_pass(report, "go"), 1)

    def test_php_requires_a_clean_named_case_in_phpunit_junit(self):
        with tempfile.TemporaryDirectory() as directory:
            report = Path(directory) / "report.xml"
            case = (
                '<testcase name="test_api_extract_uri" class="Xberg\\E2e\\ContractTest"'
                ' classname="Xberg.E2e.ContractTest" assertions="3">{}</testcase>'
            )
            for selected in ("", case.format("<skipped/>"), case.format("<error/>"), case.format("") * 2):
                with self.subTest(selected=selected):
                    report.write_text(f"<testsuites><testsuite>{selected}</testsuite></testsuites>", encoding="utf-8")
                    with self.assertRaisesRegex(ValueError, "expected exactly one passing"):
                        require_pass(report, "php")
            selected = case.format("")
            report.write_text(f"<testsuites><testsuite>{selected}</testsuite></testsuites>", encoding="utf-8")
            self.assertEqual(require_pass(report, "php"), 1)

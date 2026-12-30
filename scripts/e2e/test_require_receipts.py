"""Missing-input and skipped-case controls for the hosted E2E gates."""

import json
from pathlib import Path

import pytest
from require_receipts import require_corpus, require_pass


def test_partial_corpus_does_not_pass(tmp_path: Path) -> None:
    fixtures = tmp_path / "fixtures"
    fixtures.mkdir()
    corpus = tmp_path / "test_documents"
    corpus.mkdir()
    (corpus / "present.pdf").write_bytes(b"fixture")
    body_files = ["../test_documents/present.pdf", "../test_documents/missing.pdf"]
    (fixtures / "case.json").write_text(
        json.dumps({"input": {"mock_responses": [{"body_file": file} for file in body_files]}}),
        encoding="utf-8",
    )
    with pytest.raises(ValueError, match=r"missing\.pdf"):
        require_corpus(fixtures)
    (corpus / "missing.pdf").write_bytes(b"fixture")
    assert require_corpus(fixtures) == 2


def test_passing_peer_does_not_hide_missing_or_skipped_required_case(
    tmp_path: Path,
) -> None:
    report = tmp_path / "report.xml"
    peer = '<testcase classname="tests.test_contract" name="test_peer"/>'
    for task in (
        "",
        '<testcase classname="tests.test_contract" name="test_api_extract_uri"><skipped/></testcase>',
        '<testcase classname="tests.test_contract" name="test_api_extract_uri"><failure/></testcase>',
    ):
        report.write_text(
            f"<testsuites><testsuite>{peer}{task}</testsuite></testsuites>",
            encoding="utf-8",
        )
        with pytest.raises(ValueError, match="expected exactly one passing"):
            require_pass(report, "python")
    task = '<testcase classname="tests.test_contract" name="test_api_extract_uri"/>'
    report.write_text(
        f"<testsuites><testsuite>{peer}{task}</testsuite></testsuites>",
        encoding="utf-8",
    )
    assert require_pass(report, "python") == 2


def test_surefire_single_suite_requires_exact_case(tmp_path: Path) -> None:
    report = tmp_path / "report.xml"
    report.write_text(
        '<testsuite><testcase classname="io.xberg.e2e.ContractTest" name="testApiExtractUri"/></testsuite>',
        encoding="utf-8",
    )
    assert require_pass(report, "java") == 1


def test_node_requires_a_unique_passing_case_from_the_contract_suite(
    tmp_path: Path,
) -> None:
    report = tmp_path / "report.json"
    title = "api_extract_uri: Tests URI extraction API"
    contract_file = "/checkout/e2e/node/tests/contract.test.ts"
    case = {"title": title, "status": "passed"}
    for file, cases in (
        (contract_file, []),
        (contract_file, [{**case, "status": "skipped"}]),
        (contract_file, [case, case]),
        ("/checkout/e2e/node/tests/unrelated.test.ts", [case]),
    ):
        suite = {"name": file, "status": "passed", "assertionResults": cases}
        report.write_text(json.dumps({"testResults": [suite]}), encoding="utf-8")
        with pytest.raises(ValueError, match="expected exactly one passing"):
            require_pass(report, "node")
    suite = {"name": contract_file, "status": "passed", "assertionResults": [case]}
    report.write_text(json.dumps({"testResults": [suite]}), encoding="utf-8")
    assert require_pass(report, "node") == 1


def test_go_requires_a_started_and_passing_case_in_the_exact_package(
    tmp_path: Path,
) -> None:
    report = tmp_path / "events.jsonl"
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
        report.write_text("\n".join(map(json.dumps, events)), encoding="utf-8")
        with pytest.raises(ValueError, match="expected exactly one passing"):
            require_pass(report, "go")
    events = [started, {**case, "Action": "output"}, passed, package_pass]
    report.write_text("\n".join(map(json.dumps, events)), encoding="utf-8")
    assert require_pass(report, "go") == 1


def test_php_requires_a_clean_named_case_in_phpunit_junit(tmp_path: Path) -> None:
    report = tmp_path / "report.xml"
    case = (
        '<testcase name="test_api_extract_uri" class="Xberg\\E2e\\ContractTest"'
        ' classname="Xberg.E2e.ContractTest" assertions="3">{}</testcase>'
    )
    for selected in (
        "",
        case.format("<skipped/>"),
        case.format("<error/>"),
        case.format("") * 2,
    ):
        report.write_text(
            f"<testsuites><testsuite>{selected}</testsuite></testsuites>",
            encoding="utf-8",
        )
        with pytest.raises(ValueError, match="expected exactly one passing"):
            require_pass(report, "php")
    selected = case.format("")
    report.write_text(f"<testsuites><testsuite>{selected}</testsuite></testsuites>", encoding="utf-8")
    assert require_pass(report, "php") == 1


def test_ruby_requires_a_unique_passing_contract_example(tmp_path: Path) -> None:
    report = tmp_path / "rspec.json"
    case = {
        "file_path": "./spec/contract_spec.rb",
        "full_description": "contract api_extract_uri: Tests URI extraction API",
        "status": "passed",
    }
    for examples in (
        [],
        [{**case, "status": "pending"}],
        [{**case, "status": "failed"}],
        [{**case, "file_path": "./spec/other_spec.rb"}],
        [case, case],
    ):
        report.write_text(json.dumps({"examples": examples}), encoding="utf-8")
        with pytest.raises(ValueError, match="expected exactly one passing"):
            require_pass(report, "ruby")
    report.write_text(json.dumps({"examples": [case]}), encoding="utf-8")
    assert require_pass(report, "ruby") == 1


def test_csharp_joins_the_exact_definition_to_one_passing_trx_result(
    tmp_path: Path,
) -> None:
    report = tmp_path / "results.trx"
    definition = (
        '<UnitTest id="required"><TestMethod className="Xberg.ContractTests" name="Test_ApiExtractUri"/></UnitTest>'
    )
    passed = '<UnitTestResult testId="required" outcome="Passed"/>'
    peer = '<UnitTestResult testId="peer" outcome="Passed"/>'

    def write_report(definitions, results):
        report.write_text(
            '<TestRun xmlns="http://microsoft.com/schemas/VisualStudio/TeamTest/2010">'
            f"<TestDefinitions>{definitions}</TestDefinitions><Results>{results}</Results></TestRun>",
            encoding="utf-8",
        )

    for definitions, results in (
        ("", peer),
        (definition, peer),
        (definition, '<UnitTestResult testId="required" outcome="NotExecuted"/>'),
        (definition, '<UnitTestResult testId="required" outcome="Failed"/>'),
        (definition, passed + passed),
        (definition + definition, passed),
        (definition.replace("Xberg.ContractTests", "Other.ContractTests"), passed),
    ):
        write_report(definitions, results)
        with pytest.raises(ValueError, match="expected exactly one passing"):
            require_pass(report, "csharp")
    write_report(definition, peer + passed)
    assert require_pass(report, "csharp") == 2

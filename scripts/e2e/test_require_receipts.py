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


def test_python_accepts_repository_root_junit_classname_once(tmp_path: Path) -> None:
    report = tmp_path / "report.xml"
    uri_case = '<testcase classname="e2e.python.tests.test_contract" name="test_api_extract_uri"/>'
    report.write_text(f"<testsuite>{uri_case}</testsuite>", encoding="utf-8")
    assert require_pass(report, "python") == 1

    duplicate = uri_case.replace("e2e.python.tests.", "tests.")
    wrong_suite = uri_case.replace("e2e.python.tests.", "packages.python.tests.")
    for cases in (uri_case + duplicate, wrong_suite):
        report.write_text(f"<testsuite>{cases}</testsuite>", encoding="utf-8")
        with pytest.raises(ValueError, match="expected exactly one passing"):
            require_pass(report, "python")


def test_surefire_single_suite_requires_exact_case(tmp_path: Path) -> None:
    report = tmp_path / "report.xml"
    report.write_text(
        '<testsuite><testcase classname="io.xberg.e2e.ContractTest" name="testApiExtractUri"/></testsuite>',
        encoding="utf-8",
    )
    assert require_pass(report, "java") == 1


@pytest.mark.parametrize("framework", ["node", "wasm"])
def test_vitest_requires_a_unique_passing_case_from_the_contract_suite(
    tmp_path: Path,
    framework: str,
) -> None:
    report = tmp_path / "report.json"
    title = "api_extract_uri: Tests URI extraction API"
    suite_root = f"/checkout/e2e/{framework}/tests"
    contract_file = f"{suite_root}/contract.test.ts"
    case = {"title": title, "status": "passed"}
    for file, cases in (
        (contract_file, []),
        (contract_file, [{**case, "status": "skipped"}]),
        (contract_file, [{**case, "title": "api_extract_uri: Other case"}]),
        (contract_file, [case, case]),
        (f"{suite_root}/unrelated.test.ts", [case]),
    ):
        suite = {"name": file, "status": "passed", "assertionResults": cases}
        report.write_text(json.dumps({"testResults": [suite]}), encoding="utf-8")
        with pytest.raises(ValueError, match="expected exactly one passing"):
            require_pass(report, framework)
    suite = {"name": contract_file, "status": "passed", "assertionResults": [case]}
    report.write_text(json.dumps({"testResults": [suite]}), encoding="utf-8")
    assert require_pass(report, framework) == 1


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


def test_dart_requires_a_completed_visible_unskipped_contract_case(tmp_path: Path) -> None:
    report = tmp_path / "dart.jsonl"
    suite = {"type": "suite", "suite": {"id": 1, "path": "test/contract_test.dart"}}
    start = {
        "type": "testStart",
        "test": {"id": 2, "suiteID": 1, "name": "Tests URI extraction API"},
    }
    complete = {"type": "testDone", "testID": 2, "result": "success", "skipped": False, "hidden": False}
    done = {"type": "done", "success": True}
    for events in (
        [suite, done],
        [suite, start, done],
        [suite, start, {**complete, "skipped": True}, done],
        [suite, start, {**complete, "hidden": True}, done],
        [suite, start, {**complete, "result": "error"}, done],
        [suite, start, complete, complete, done],
        [suite, start, start, complete, done],
        [suite, complete, start, done],
        [suite, start, complete, {**done, "success": False}],
        [{**suite, "suite": {"id": 1, "path": "test/other_test.dart"}}, start, complete, done],
        [suite, start, complete, {"type": "error", "testID": 2}, done],
    ):
        report.write_text("\n".join(map(json.dumps, events)), encoding="utf-8")
        with pytest.raises(ValueError, match="expected exactly one passing"):
            require_pass(report, "dart")
    report.write_text("\n".join(map(json.dumps, [suite, start, complete, done])), encoding="utf-8")
    assert require_pass(report, "dart") == 1
    report.write_text("{", encoding="utf-8")
    with pytest.raises(ValueError):
        require_pass(report, "dart")


def alef_console(language: str, output: str) -> str:
    return "".join(f"[{language}] \x1b[32m{line}\x1b[0m\n" for line in output.splitlines())


def test_rust_requires_a_passing_named_case_in_the_contract_binary(tmp_path: Path) -> None:
    report = tmp_path / "rust.log"
    header = "     Running tests/contract_test.rs (target/debug/deps/contract_test-abc)\n"
    case = "test test_api_extract_uri ... ok\n"
    summary = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n"
    for output in (
        header + "test_api_extract_uri: test\n" + summary,
        header + summary,
        header + case.replace("ok", "ignored") + summary,
        header + case.replace("ok", "FAILED") + summary,
        header + case + case + summary,
        header + case + summary.replace("ok.", "FAILED."),
        "     Running tests/other_test.rs (target/debug/deps/other-abc)\n" + case + summary,
        header + case + summary + header + case + summary,
        header + case,
        alef_console("zig", header + case + summary),
    ):
        report.write_text(output, encoding="utf-8")
        with pytest.raises(ValueError, match="rust: expected"):
            require_pass(report, "rust")
    for output in (header + case + summary, alef_console("rust", header + case + summary)):
        report.write_text(output, encoding="utf-8")
        assert require_pass(report, "rust") == 1


def test_elixir_requires_a_passing_test_finished_before_suite_completion(tmp_path: Path) -> None:
    report = tmp_path / "elixir.log"
    for output in (
        "",
        "suite_finished\n",
        "nonpassing\nsuite_finished\n",
        "passed\n",
        "passed\npassed\nsuite_finished\n",
    ):
        report.write_text(output, encoding="utf-8")
        with pytest.raises(ValueError, match="expected exactly one passing"):
            require_pass(report, "elixir")
    report.write_text("passed\nsuite_finished\n", encoding="utf-8")
    assert require_pass(report, "elixir") == 1


def test_kotlin_requires_exactly_one_passing_debug_contract_case(tmp_path: Path) -> None:
    classname = "io.xberg.e2e.ContractTest"
    case = f'<testcase classname="{classname}" name="testApiExtractUri()">{{}}</testcase>'
    release = tmp_path / "testReleaseUnitTest" / f"TEST-{classname}.xml"
    release.parent.mkdir()
    release.write_text(f"<testsuite>{case.format('')}</testsuite>", encoding="utf-8")
    with pytest.raises(FileNotFoundError, match="testDebugUnitTest"):
        require_pass(tmp_path, "kotlin-android")
    release.unlink()

    debug = tmp_path / "testDebugUnitTest" / f"TEST-{classname}.xml"
    debug.parent.mkdir()
    for selected in (
        "",
        case.format("<skipped/>"),
        case.format("<failure/>"),
        case.format("<error/>"),
        case.format("") * 2,
        case.format("").replace("testApiExtractUri", "unrelatedCase"),
    ):
        debug.write_text(f"<testsuite>{selected}</testsuite>", encoding="utf-8")
        with pytest.raises(ValueError, match="expected exactly one passing"):
            require_pass(tmp_path, "kotlin-android")
    debug.write_text(f"<testsuite>{case.format('')}</testsuite>", encoding="utf-8")
    assert require_pass(tmp_path, "kotlin-android") == 1


def test_swift_requires_a_named_completed_xctest(tmp_path: Path) -> None:
    report = tmp_path / "swift.log"
    start = "Test Case 'ContractTests.testApiExtractUri' started at now\n"
    passed = "Test Case 'ContractTests.testApiExtractUri' passed (0.1 seconds).\n"
    for output in (
        "",
        start,
        passed,
        start + passed.replace("passed", "skipped"),
        start + passed * 2,
        alef_console("rust", start + passed),
    ):
        report.write_text(output, encoding="utf-8")
        with pytest.raises(ValueError, match="expected exactly one passing"):
            require_pass(report, "swift")
    for output in (start + passed, alef_console("swift", start + passed)):
        report.write_text(output, encoding="utf-8")
        assert require_pass(report, "swift") == 1


def test_zig_requires_the_named_contract_test_to_finish_ok(tmp_path: Path) -> None:
    report = tmp_path / "zig.log"
    passed = "1/20 contract_test.test.api_extract_uri...OK\n"
    for output in (
        "",
        passed.replace("OK", "SKIP"),
        passed.replace("OK", "FAIL"),
        passed * 2,
        passed.replace("contract_test", "other"),
        alef_console("swift", passed),
    ):
        report.write_text(output, encoding="utf-8")
        with pytest.raises(ValueError, match="expected exactly one passing"):
            require_pass(report, "zig")
    for output in (passed, alef_console("zig", passed)):
        report.write_text(output, encoding="utf-8")
        assert require_pass(report, "zig") == 1

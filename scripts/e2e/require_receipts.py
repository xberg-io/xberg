"""Check provisioned mock corpus bodies and named managed E2E test receipts."""

import argparse
import json
import re
import xml.etree.ElementTree as ET
from pathlib import Path

CORPUS_PREFIX = "../test_documents/"
JUNIT_CASES = {
    "python": ("test_contract", "test_api_extract_uri"),
    "java": ("io.xberg.e2e.ContractTest", "testApiExtractUri"),
    "php": ("Xberg.E2e.ContractTest", "test_api_extract_uri"),
}


def require_corpus(fixtures: Path) -> int:
    corpus = fixtures.parent.joinpath("test_documents").resolve()
    references = set()
    for path in fixtures.rglob("*.json"):
        fixture = json.loads(path.read_text(encoding="utf-8"))
        fixture_input = fixture.get("input") if isinstance(fixture, dict) else None
        if not isinstance(fixture_input, dict):
            continue
        for response in fixture_input.get("mock_responses", []):
            body_file = response.get("body_file")
            if (
                isinstance(body_file, str)
                and body_file.startswith(CORPUS_PREFIX)
                and not isinstance(response.get("body_inline"), str)
            ):
                references.add(body_file)

    if not references:
        raise ValueError("no managed E2E mock corpus bodies were selected")

    for body_file in sorted(references):
        # Alef resolves against fixtures/responses before falling back to fixtures. ~keep
        candidates = [fixtures / "responses" / body_file, fixtures / body_file]
        for candidate in candidates:
            try:
                with candidate.open("rb") as stream:
                    nonempty = bool(stream.read(1))
            except OSError:
                continue
            if not nonempty or not candidate.resolve().is_relative_to(corpus):
                raise ValueError(f"{body_file}: required a nonempty body in the provisioned corpus")
            break
        else:
            raise ValueError(f"{body_file}: required mock corpus body is unreadable")
    return len(references)


def require_junit_pass(report: Path, framework: str) -> int:
    classname, name = JUNIT_CASES[framework]
    root = ET.parse(report).getroot()  # noqa: S314 -- local runner output
    cases = list(root.iter("testcase"))
    matches = [
        case
        for case in cases
        if case.get("name") == name
        and (
            case.get("classname") == classname
            or (framework == "python" and case.get("classname") == f"tests.{classname}")
        )
    ]
    nonpassing = {"failure", "error", "skipped"}
    if len(matches) != 1 or any(child.tag in nonpassing for child in matches[0]):
        raise ValueError(f"{framework}: expected exactly one passing {classname}.{name}")
    return sum(not any(child.tag in nonpassing for child in case) for case in cases)


def require_vitest_pass(report: Path, framework: str) -> int:
    result = json.loads(report.read_text(encoding="utf-8"))
    suites = result["testResults"]
    title = "api_extract_uri: Tests URI extraction API"
    matches = [
        (suite["status"], case["status"])
        for suite in suites
        if Path(suite["name"]).parts[-4:] == ("e2e", framework, "tests", "contract.test.ts")
        for case in suite["assertionResults"]
        if case["title"] == title
    ]
    if matches != [("passed", "passed")]:
        raise ValueError(f"{framework}: expected exactly one passing {title} in tests/contract.test.ts")
    return sum(case["status"] == "passed" for suite in suites for case in suite["assertionResults"])


def require_go_pass(report: Path) -> int:
    package = "github.com/xberg-io/xberg/packages/go/e2e"
    name = "Test_ApiExtractUri"
    lifecycle = []
    passed = 0
    with report.open(encoding="utf-8") as lines:
        for line in lines:
            event = json.loads(line)
            action = event["Action"]
            test = event.get("Test")
            if test and action == "pass":
                passed += 1
            if test == name and event.get("Package") == package and action in {"run", "pass", "fail", "skip"}:
                lifecycle.append(action)
    if lifecycle != ["run", "pass"]:
        raise ValueError(f"go: expected exactly one passing {package}.{name}")
    return passed


def require_ruby_pass(report: Path) -> int:
    result = json.loads(report.read_text(encoding="utf-8"))
    examples = result["examples"]
    description = "contract api_extract_uri: Tests URI extraction API"
    matches = [
        example
        for example in examples
        if Path(example["file_path"]).parts[-2:] == ("spec", "contract_spec.rb")
        and example["full_description"] == description
    ]
    if len(matches) != 1 or matches[0]["status"] != "passed":
        raise ValueError(f"ruby: expected exactly one passing {description}")
    return sum(example["status"] == "passed" for example in examples)


def require_dart_pass(report: Path) -> int:
    events = [json.loads(line) for line in report.read_text(encoding="utf-8").splitlines()]
    suites = [
        event["suite"]["id"]
        for event in events
        if event["type"] == "suite"
        and isinstance(event["suite"].get("path"), str)
        and (
            Path(event["suite"]["path"]).parts == ("test", "contract_test.dart")
            or Path(event["suite"]["path"]).parts[-4:] == ("e2e", "dart", "test", "contract_test.dart")
        )
    ]
    starts = [
        event["test"]["id"]
        for event in events
        if event["type"] == "testStart"
        and event["test"]["suiteID"] in suites
        and event["test"]["name"] == "Tests URI extraction API"
    ]
    completions = [event for event in events if event["type"] == "testDone" and event["testID"] in starts]
    done = [event for event in events if event["type"] == "done"]
    errors = [event for event in events if event["type"] == "error" and event["testID"] in starts]
    start_positions = [
        index for index, event in enumerate(events) if event["type"] == "testStart" and event["test"]["id"] in starts
    ]
    completion_positions = [
        index for index, event in enumerate(events) if event["type"] == "testDone" and event["testID"] in starts
    ]
    all_starts = [event["test"]["id"] for event in events if event["type"] == "testStart"]
    suite_ids = [event["suite"]["id"] for event in events if event["type"] == "suite"]
    if (
        len(suites) != 1
        or len(starts) != 1
        or len(completions) != 1
        or completions[0]["result"] != "success"
        or completions[0]["skipped"] is not False
        or completions[0]["hidden"] is not False
        or len(done) != 1
        or done[0]["success"] is not True
        or events[-1] != done[0]
        or errors
        or start_positions[0] >= completion_positions[0]
        or all_starts.count(starts[0]) != 1
        or any(suite_ids.count(suite) != 1 for suite in suites)
    ):
        raise ValueError("dart: expected exactly one passing Tests URI extraction API in test/contract_test.dart")
    return sum(
        event["type"] == "testDone"
        and event["result"] == "success"
        and event["skipped"] is False
        and event["hidden"] is False
        for event in events
    )


def runner_output(report: Path, language: str) -> str:
    output = re.sub(r"\x1b\[[0-?]*[ -/]*[@-~]", "", report.read_text(encoding="utf-8"))
    prefix = f"[{language}] "
    return "\n".join(line.removeprefix(prefix) for line in output.splitlines())


def require_rust_pass(report: Path) -> int:
    # Cargo runs each test binary separately. The stable libtest completion line
    # is only meaningful within the named integration-test binary. ~keep
    output = runner_output(report, "rust")
    sections = re.split(r"(?m)^\s*(?:Running |Doc-tests )", output)
    target = [section for section in sections[1:] if re.match(r"tests/contract_test\.rs \(", section)]
    if len(target) != 1:
        raise ValueError("rust: expected exactly one passing tests/contract_test.rs::test_api_extract_uri")
    section = target[0]
    completions = re.findall(r"(?m)^test test_api_extract_uri \.\.\. (.+)$", section)
    summaries = re.findall(r"(?m)^test result: (.+)$", section)
    if completions != ["ok"] or len(summaries) != 1 or not summaries[0].startswith("ok. "):
        raise ValueError("rust: expected exactly one passing tests/contract_test.rs::test_api_extract_uri")
    passed = re.match(r"ok\. (\d+) passed; 0 failed;", summaries[0])
    if passed is None or int(passed.group(1)) < 1:
        raise ValueError("rust: expected a successful contract test binary")
    return int(passed.group(1))


def require_elixir_pass(report: Path) -> int:
    if report.read_text(encoding="utf-8").splitlines() != ["passed", "suite_finished"]:
        raise ValueError("elixir: expected exactly one passing E2e.ContractTest api_extract_uri")
    return 1


def require_kotlin_pass(report: Path) -> int:
    classname = "io.xberg.e2e.ContractTest"
    count = 0
    for task in ("testDebugUnitTest", "testReleaseUnitTest"):
        path = report / task / f"TEST-{classname}.xml"
        root = ET.parse(path).getroot()  # noqa: S314 -- local runner output
        cases = list(root.iter("testcase"))
        matches = [
            case
            for case in cases
            if case.get("classname") == classname and case.get("name") in {"testApiExtractUri", "testApiExtractUri()"}
        ]
        if len(matches) != 1 or any(child.tag in {"failure", "error", "skipped"} for child in matches[0]):
            raise ValueError(f"kotlin-android: expected exactly one passing {classname}.testApiExtractUri in {task}")
        count += 1
    return count


def require_swift_pass(report: Path) -> int:
    output = runner_output(report, "swift")
    names = {
        "ContractTests.testApiExtractUri",
        "XbergE2ETests.ContractTests.testApiExtractUri",
        "-[XbergE2ETests.ContractTests testApiExtractUri]",
    }
    events = [
        (name, state)
        for name, state in re.findall(r"(?m)^Test Case '([^']+)' (started|passed|skipped|failed)\b", output)
        if name in names
    ]
    if len(events) != 2 or events[0][0] != events[1][0] or [state for _, state in events] != ["started", "passed"]:
        raise ValueError("swift: expected exactly one passing ContractTests.testApiExtractUri")
    return 1


def require_zig_pass(report: Path) -> int:
    output = runner_output(report, "zig")
    results = re.findall(r"(?m)^\d+/\d+ contract_test\.test\.api_extract_uri\.\.\.(.+)$", output)
    if results != ["OK"]:
        raise ValueError("zig: expected exactly one passing contract_test.test.api_extract_uri")
    return 1


def require_csharp_pass(report: Path) -> int:
    root = ET.parse(report).getroot()  # noqa: S314 -- local runner output
    definitions = [
        test
        for test in root.findall(".//{*}TestDefinitions/{*}UnitTest")
        if (method := test.find("{*}TestMethod")) is not None
        and method.get("className") == "Xberg.ContractTests"
        and method.get("name") == "Test_ApiExtractUri"
    ]
    if len(definitions) != 1 or not definitions[0].get("id"):
        raise ValueError("csharp: expected exactly one passing Xberg.ContractTests.Test_ApiExtractUri")
    results = root.findall(".//{*}Results/{*}UnitTestResult")
    matches = [result for result in results if result.get("testId") == definitions[0].get("id")]
    if len(matches) != 1 or matches[0].get("outcome") != "Passed":
        raise ValueError("csharp: expected exactly one passing Xberg.ContractTests.Test_ApiExtractUri")
    return sum(result.get("outcome") == "Passed" for result in results)


def require_pass(report: Path, framework: str) -> int:
    if framework in {"node", "wasm"}:
        return require_vitest_pass(report, framework)

    handlers = {
        "elixir": require_elixir_pass,
        "kotlin-android": require_kotlin_pass,
        "swift": require_swift_pass,
        "zig": require_zig_pass,
        "dart": require_dart_pass,
        "rust": require_rust_pass,
        "ruby": require_ruby_pass,
        "csharp": require_csharp_pass,
        "go": require_go_pass,
    }
    if framework in handlers:
        return handlers[framework](report)
    return require_junit_pass(report, framework)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "kind",
        choices=(
            "corpus",
            *JUNIT_CASES,
            "node",
            "wasm",
            "go",
            "ruby",
            "csharp",
            "dart",
            "rust",
            "elixir",
            "kotlin-android",
            "swift",
            "zig",
        ),
    )
    parser.add_argument("path", type=Path)
    args = parser.parse_args()
    try:
        if args.kind == "corpus":
            count = require_corpus(args.path)
            print(f"Required managed E2E mock corpus bodies verified: {count}")
        else:
            count = require_pass(args.path, args.kind)
            print(f"{args.kind}: required corpus-backed case passed; {count} passing cases in report")
    except (OSError, ValueError, KeyError, TypeError, ET.ParseError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()

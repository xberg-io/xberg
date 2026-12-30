"""Check provisioned mock corpus bodies and named managed E2E test receipts."""

import argparse
import json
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


def require_node_pass(report: Path) -> int:
    result = json.loads(report.read_text(encoding="utf-8"))
    suites = result["testResults"]
    title = "api_extract_uri: Tests URI extraction API"
    matches = [
        (suite["status"], case["status"])
        for suite in suites
        if Path(suite["name"]).parts[-4:] == ("e2e", "node", "tests", "contract.test.ts")
        for case in suite["assertionResults"]
        if case["title"] == title
    ]
    if matches != [("passed", "passed")]:
        raise ValueError(f"node: expected exactly one passing {title} in tests/contract.test.ts")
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
    if framework == "ruby":
        return require_ruby_pass(report)
    if framework == "csharp":
        return require_csharp_pass(report)
    if framework == "node":
        return require_node_pass(report)
    if framework == "go":
        return require_go_pass(report)
    return require_junit_pass(report, framework)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kind", choices=("corpus", *JUNIT_CASES, "node", "go", "ruby", "csharp"))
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

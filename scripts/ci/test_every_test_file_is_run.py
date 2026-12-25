"""Fail when a tracked script test file is reached by no workflow, directly or through a mise task.

A test that nothing runs guards nothing. Importing a test module from another one does not count:
the importer collects its own tests only.
"""

import fnmatch
import re
import subprocess
import tomllib
from pathlib import Path, PurePosixPath

import yaml

ROOT = Path(__file__).parents[2]
SCOPE = ("scripts/", "mise-tasks/", "cli-proxy/", "integrations/", "tools/", "crates/", "packages/")
# Sourced helper libraries of the Bats suite, not tests.
NOT_TESTS = ("scripts/tests/lib/",)
TEST_NAME = re.compile(
    r"(^test[_-].*\.(py|sh|rb|js|mjs|cjs|ts|ps1)$)|(^test\.(js|mjs|ts)$)|(\.bats$)|(\.Tests\.ps1$)"
    r"|(\.test\.(js|mjs|cjs|ts)$)|(_test\.(py|sh|rb)$)"
)
# Suites that need an environment no workflow builds. An entry that becomes reached must be removed.
MANUAL = {
    "tools/benchmark-harness/tests/test_olmocr_official.py": "needs the isolated pinned olmOCR evaluator",
    "tools/benchmark-harness/tests/test_parsebench_html_official.py": "needs the isolated pinned ParseBench evaluator",
    "tools/benchmark-harness/tests/test_parsebench_html_runtime_pins.py": "fails outside the ParseBench evaluator",
}
# What a runner collects when it is handed a directory.
COLLECTORS = {"pytest": "test_*.py", "bats": "*.bats", "Invoke-Pester": "*.Tests.ps1"}


def tracked_files(root: Path) -> set[str]:
    listed = subprocess.run(["git", "-C", str(root), "ls-files"], capture_output=True, text=True, check=True)
    return set(listed.stdout.splitlines())


def test_files(root: Path, tracked: set[str]) -> set[str]:
    found = set()
    for path in tracked:
        if not path.startswith(SCOPE) or path.startswith(NOT_TESTS) or not TEST_NAME.search(PurePosixPath(path).name):
            continue
        # A `test_*.py` module that defines no test is a helper of another suite.
        if path.endswith(".py") and not re.search(r"\bdef test", (root / path).read_text(encoding="utf-8")):
            continue
        found.add(path)
    return found


def discovered_by(root: Path, runner: str, tests: set[str]) -> set[str]:
    """Return the suites a Python runner loads through `unittest` discovery by file name."""
    text = (root / runner).read_text(encoding="utf-8")
    patterns = re.findall(r'\.discover\(.*?pattern="([^"]+)"', text)
    package = f"{PurePosixPath(runner).parent}/"
    return {t for t in tests for p in patterns if t.startswith(package) and fnmatch.fnmatch(PurePosixPath(t).name, p)}


def mise_tasks(root: Path, tracked: set[str]) -> dict[str, list[tuple[str, str, str]]]:
    """Map a task name to its `(command, directory, source file)` entries."""
    tasks: dict[str, list[tuple[str, str, str]]] = {}
    tables = dict(tomllib.loads((root / "mise.toml").read_text(encoding="utf-8")).get("tasks", {}))
    for path in sorted(tracked):
        if path.startswith("mise-tasks/") and path.endswith(".toml"):
            tables.update(tomllib.loads((root / path).read_text(encoding="utf-8")))
    for name, table in tables.items():
        directory = str(table.get("dir", "")).replace("{{config_root}}", "").strip("/")
        entries = []
        for key in ("depends", "run"):
            value = table.get(key, [])
            for item in value if isinstance(value, list) else [value]:
                if isinstance(item, dict):
                    item = f"mise run {item['task']}"
                elif key == "depends":
                    item = f"mise run {item}"
                entries.append((item, directory, ""))
        tasks[name] = entries
    for path in tracked:
        parts = PurePosixPath(path).parts
        if parts[0] == "mise-tasks" and path.endswith(".sh") and not any(part.startswith(".") for part in parts):
            name = ":".join([*parts[1:-1], PurePosixPath(path).stem])
            tasks[name] = [((root / path).read_text(encoding="utf-8"), "", path)]
    return tasks


def workflow_commands(root: Path, tracked: set[str]) -> list[tuple[str, str, str]]:
    commands = []
    for path in sorted(tracked):
        if not re.fullmatch(r"\.github/workflows/[^/]+\.ya?ml", path):
            continue
        workflow = yaml.safe_load((root / path).read_text(encoding="utf-8"))
        for job in workflow.get("jobs", {}).values():
            default = job.get("defaults", {}).get("run", {}).get("working-directory", "")
            for step in job.get("steps", []):
                directory = step.get("working-directory", default)
                if "run" in step:
                    commands.append((step["run"], directory, ""))
                uses = str(step.get("uses", ""))
                for action, runner in (("/run-bats@", "bats"), ("/run-pester@", "Invoke-Pester")):
                    if action in uses:
                        commands.append((f"{runner} {step['with'].get('path', '')}", "", ""))
    return commands


def shell_lines(command: str, source: str) -> list[str]:
    """Join continuations, drop comments and expand the simple path variables a script assigns."""
    lines = [line.strip() for line in command.replace("\\\n", " ").splitlines()]
    lines = [line for line in lines if line and not line.startswith("#")]
    variables = {"SCRIPT_DIR": str(PurePosixPath(source).parent)} if source else {}
    expanded = []
    for line in lines:
        assignment = re.fullmatch(r'(\w+)="?(?:\$\(.*\)/)?([\w./-]+)"?', line)
        if assignment and assignment[1] != "SCRIPT_DIR":
            variables[assignment[1]] = assignment[2]
        elif root_assignment := re.fullmatch(r'(\w+)="\$\(cd .*&& pwd[^)]*\)"', line):
            variables.setdefault(root_assignment[1], ".")
        for name, value in variables.items():
            line = re.sub(rf"\$\{{?{name}\b\}}?", lambda _, value=value: value, line)
        expanded.append(line)
    return expanded


def under(directory: str, token: str) -> str:
    token = token.removeprefix("./").rstrip("/")
    return str(PurePosixPath(directory) / token) if directory else token


def integration_reach(root: Path, seen: set[str], tests: set[str]) -> set[str]:
    """The integration tasks `cd` into each package named in `packages.sh` and run its own suite."""
    packages = (root / "mise-tasks/integrations/.lib/packages.sh").read_text(encoding="utf-8")

    def array(name: str) -> list[str]:
        match = re.search(rf"(?ms)^{name}=\(\n(.*?)^\)", packages)
        assert match, f"packages.sh has no {name} array"
        return match[1].split()

    reached = set()
    if "mise-tasks/integrations/ci/test/python-all.sh" in seen:
        for package in array("py_test_packages"):
            prefix = f"integrations/{package}/tests/"
            reached |= {test for test in tests if test.startswith(prefix) and test.endswith(".py")}
    if "mise-tasks/integrations/ci/test/node-all.sh" in seen:
        for package in array("node_test_packages"):
            directory = root / "integrations/node" / package
            if '"test":' in (directory / "package.json").read_text(encoding="utf-8"):
                prefix = f"integrations/node/{package}/"
                reached |= {test for test in tests if test.startswith(prefix)}
    return reached


def unreached_test_files(root: Path) -> set[str]:
    tracked = tracked_files(root)
    tests = test_files(root, tracked)
    tasks = mise_tasks(root, tracked)
    scripts = {path for path in tracked if path.endswith((".sh", ".ps1"))}
    queue = workflow_commands(root, tracked)
    seen: set[str] = set()
    reached: set[str] = set()
    visited: set[tuple[str, str]] = set()
    while queue:
        command, directory, source = queue.pop()
        if (command, directory) in visited:
            continue
        visited.add((command, directory))
        if source:
            seen.add(source)
        for line in shell_lines(command, source):
            for name in re.findall(r"\bmise (?:run )(?:-\S+ )*([\w:.-]+)", line):
                queue.extend(tasks.get(name, []))
            tokens = [under(directory, token) for token in re.findall(r"[\w./*-]+", line)]
            for token in tokens:
                if token in tests:
                    reached.add(token)
                elif token.endswith(".py") and token in tracked:
                    reached |= discovered_by(root, token, tests)
                if token in scripts:
                    queue.append(((root / token).read_text(encoding="utf-8"), "", token))
            if re.search(r"(?<![\w.-])node --test(?![\w.-])", line):
                reached |= {test for test in tests for token in tokens if "*" in token and fnmatch.fnmatch(test, token)}
            for runner, pattern in COLLECTORS.items():
                # Not `*.bats` in a `find`, nor the `pytest` of a `--with pytest` requirement. ~keep
                if not re.search(rf"(?<![\w.*-])(?<!--with ){runner}(?![\w.-])", line):
                    continue
                directories = [token for token in tokens if any(test.startswith(f"{token}/") for test in tests)]
                if runner == "pytest" and directory and not directories and not set(tokens) & tests:
                    directories = [directory]
                for found in directories:
                    reached |= {
                        test
                        for test in tests
                        if test.startswith(f"{found}/") and fnmatch.fnmatch(PurePosixPath(test).name, pattern)
                    }
            discover = re.search(r"unittest discover\b.*?-s (\S+).*?-p [\"']?([^\"'\s]+)", line)
            if discover:
                start = under(directory, discover[1])
                reached |= {
                    test
                    for test in tests
                    if test.startswith(f"{start}/") and fnmatch.fnmatch(PurePosixPath(test).name, discover[2])
                }
    return tests - reached - integration_reach(root, seen, tests)


def test_every_tracked_test_file_is_run_by_a_workflow() -> None:
    tests = test_files(ROOT, tracked_files(ROOT))
    # An empty or narrowed discovery would pass without looking at anything. ~keep
    assert {
        "cli-proxy/npm/test.mjs",
        "crates/xberg-node/tests/removed-ocr-keys.test.mjs",
        "packages/python/tests/test_exception_families.py",
        "integrations/node/langchain-xberg/tests/mapping.test.ts",
        "scripts/ci/test_every_test_file_is_run.py",
        "scripts/tests/bats/helm_chart.bats",
        "scripts/tests/pester/WindowsBuildTools.Tests.ps1",
    } <= tests
    assert sorted(unreached_test_files(ROOT)) == sorted(MANUAL)


if __name__ == "__main__":
    test_every_tracked_test_file_is_run_by_a_workflow()

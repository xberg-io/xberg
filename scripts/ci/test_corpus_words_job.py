"""Run the corpus-words job of ci-focused-pr.yaml against stubs, and pin the clauses of the job.

The job is read as data. A small evaluator runs the `if:` of the job and of each step, and renders each `env:` and
`with:` value, from the workflow itself, so a gate, an output name or a variable that the shell reads cannot be
dropped with every test green. The steps run through the shell that GitHub uses (`bash -e -o pipefail`), in a scratch
git repository. The stubs stand for `gh`, `cargo`, `ldd` and the scripts of the job, so each test names the input
that decides one clause.
"""

from __future__ import annotations

import copy
import json
import os
import re
import shutil
import stat
import subprocess
import tempfile
import unittest
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING

import yaml

if TYPE_CHECKING:
    from collections.abc import Callable

WORKFLOW = Path(__file__).parents[2] / ".github" / "workflows" / "ci-focused-pr.yaml"
REACH_MAP = Path(__file__).parent / "corpus-baseline" / "reach.json"
JOB = "corpus-words"
SELECT_STEP = "Select the documents that the pushed commits reach"
DOWNLOAD_STEP = "Download the reference lists"
RUN_STEP = "Read the documents and compare them with the reference"
MAP_STEP = "Test the map of the changed files to the formats"
FETCH_SOME_STEP = "Fetch the selected test documents"
FETCH_FULL_STEP = "Fetch every test document"
LIBRARIES_STEP = "Check the libraries of the CLI"
SYSTEM_DEPS = "./.github/actions/install-system-deps"
CHECKOUT = "actions/checkout@v7"
SETUP_RUST = "xberg-io/actions/setup-rust@v1"
# The word check reads these, so a push that changes one of them must start the workflow.
TRIGGER_PATHS = (
    ".github/workflows/ci-corpus-baseline.yaml",
    "mise-tasks/corpus.toml",
    "scripts/ci/corpus-baseline.py",
    "scripts/ci/corpus-baseline/**",
    "scripts/ci/corpus-baseline-tessdata.sh",
    "scripts/ci/corpus-reach.py",
    "scripts/ci/test_corpus_*.py",
)
RUN_GATE = "steps.select.outputs.run == 'true'"
ARTIFACTS = [
    {"expired": False, "created_at": "2026-01-01T00:00:00Z", "workflow_run": {"id": 11, "head_branch": "main"}},
    {"expired": True, "created_at": "2026-01-09T00:00:00Z", "workflow_run": {"id": 12, "head_branch": "main"}},
    {"expired": False, "created_at": "2026-01-08T00:00:00Z", "workflow_run": {"id": 13, "head_branch": "feature"}},
    {"expired": False, "created_at": "2026-01-03T00:00:00Z", "workflow_run": {"id": 14, "head_branch": "main"}},
    {"expired": False, "created_at": "2026-01-02T00:00:00Z", "workflow_run": {"id": 15, "head_branch": "main"}},
]
REACH_STUB = """import os, pathlib, sys
args = sys.argv[1:]
pathlib.Path("args.txt").write_text(" ".join(args))
pathlib.Path(args[args.index("--out") + 1]).write_text("selected-list.txt\\n")
pathlib.Path(args[args.index("--include-out") + 1]).write_text("a.txt\\n")
verdict = os.environ.get("STUB_VERDICT", "some 1")
if verdict != "silent":
    print("SELECT " + verdict)
"""
GH_STUB = """#!/bin/sh
test -n "$GH_TOKEN" && test -n "$GH_REPO" || exit 9
case "$1" in
api)
  case "$2" in
    "repos/$GH_REPO/actions/artifacts?name=corpus-words&per_page=100") ;;
    *) exit 9 ;;
  esac
  test "$3" = --jq || exit 9
  jq -r "$4" "$ARTIFACTS_JSON"
  ;;
run)
  test "$2 $3 $4 $5 $6 $7" = "download $RUN_ID --name corpus-words --dir reference" || exit 9
  mkdir reference
  printf '%s' "$DL_MANIFEST" > reference/manifest.tsv
  printf '%s' "$DL_COMMIT" > reference/commit.txt
  ;;
*) exit 9 ;;
esac
"""
PYTHON_STUB = """#!/bin/sh
echo "$@" > "$ARGS_OUT"
"""
# The scripts that the job runs, as stubs that record how the job called them.
BASELINE_STUB = """import pathlib, sys
pathlib.Path("baseline-args.txt").write_text(" ".join(sys.argv[1:]))
"""
MAP_TEST_STUB = """import pathlib, unittest


class MapTest(unittest.TestCase):
    def test_map(self):
        pathlib.Path("map-test.ran").write_text("yes")
"""
TESSDATA_STUB = '#!/bin/sh\necho "$1"\n'
CARGO_STUB = '#!/bin/sh\necho "$@" >> cargo.log\n'
LDD_STUB = """#!/bin/sh
echo "libc.so.6 => /lib/libc.so.6"
if [ -n "$STUB_LDD_MISSING" ]; then echo "libonnxruntime.so.1 => not found"; fi
"""
GITHUB_CONTEXT = {"github": {"token": "t", "repository": "o/r"}}
STUB_ARTIFACTS = {
    "live": ARTIFACTS,
    "none": [ARTIFACTS[1], ARTIFACTS[2]],
}
STATUS_CALLS = ("success", "always", "failure", "cancelled")
TOKEN = re.compile(r"\s*(?:(?P<text>'(?:[^']|'')*')|(?P<op>&&|\|\||==|!=|[!()])|(?P<name>[A-Za-z_][\w.]*))")
TEMPLATE = re.compile(r"\$\{\{(.*?)\}\}", re.DOTALL)


class Expression:
    """The subset of the GitHub expression language that the workflow uses.

    `&&` and `||` return an operand, as GitHub does. A context that the case does not hold is an error, and a missing
    key inside a context is null, so a step id that the workflow lacks reads as an empty output.
    """

    def __init__(self, source: str, context: dict, failed: bool = False) -> None:
        self.context = context
        self.failed = failed
        self.used_status = False
        self.tokens: list[tuple[str, str]] = []
        source = source.strip()
        pos = 0
        while pos < len(source):
            found = TOKEN.match(source, pos)
            if found is None or found.lastgroup is None:
                raise ValueError(f"cannot read {source[pos:]!r}")
            pos = found.end()
            self.tokens.append((found.lastgroup, found.group(found.lastgroup)))
        self.at = 0

    def peek(self) -> tuple[str, str]:
        return self.tokens[self.at] if self.at < len(self.tokens) else ("end", "")

    def take(self) -> tuple[str, str]:
        token = self.peek()
        self.at += 1
        return token

    def evaluate(self) -> object:
        value = self.parse_or()
        if self.peek()[0] != "end":
            raise ValueError(f"unread tokens from {self.peek()[1]!r}")
        return value

    def parse_or(self) -> object:
        left = self.parse_and()
        while self.peek() == ("op", "||"):
            self.take()
            right = self.parse_and()
            left = left or right
        return left

    def parse_and(self) -> object:
        left = self.parse_equal()
        while self.peek() == ("op", "&&"):
            self.take()
            right = self.parse_equal()
            left = right if left else left
        return left

    def parse_equal(self) -> object:
        left = self.parse_not()
        while self.peek() in (("op", "=="), ("op", "!=")):
            op = self.take()[1]
            right = self.parse_not()
            same = same_value(left, right)
            left = same if op == "==" else not same
        return left

    def parse_not(self) -> object:
        if self.peek() == ("op", "!"):
            self.take()
            return not self.parse_not()
        return self.parse_primary()

    def parse_primary(self) -> object:
        kind, text = self.take()
        if kind == "text":
            return text[1:-1].replace("''", "'")
        if kind == "op" and text == "(":
            value = self.parse_or()
            if self.take() != ("op", ")"):
                raise ValueError("a bracket is not closed")
            return value
        if kind != "name":
            raise ValueError(f"unexpected {text!r}")
        if self.peek() == ("op", "("):
            self.take()
            if self.take() != ("op", ")") or text not in STATUS_CALLS:
                raise ValueError(f"unknown call {text}")
            self.used_status = True
            return {"success": not self.failed, "always": True, "failure": self.failed, "cancelled": False}[text]
        if text in ("true", "false"):
            return text == "true"
        root, *path = text.split(".")
        node = self.context[root]
        for part in path:
            node = node.get(part) if isinstance(node, dict) else None
        return node


def same_value(left: object, right: object) -> bool:
    """GitHub compares strings without regard to case, and reads null as an empty string next to a string."""
    if isinstance(left, str) and isinstance(right, str):
        return left.lower() == right.lower()
    if left is None and isinstance(right, str):
        return right == ""
    if right is None and isinstance(left, str):
        return left == ""
    return left == right


def condition(source: str | None, context: dict, failed: bool) -> bool:
    """Whether a job or a step with this `if:` runs. Without a status call, GitHub adds `success()`."""
    if source is None:
        return not failed
    text = source.strip()
    if text.startswith("${{") and text.endswith("}}"):
        text = text[3:-2]
    expression = Expression(text, context, failed)
    value = expression.evaluate()
    return bool(value) if expression.used_status else bool(value) and not failed


def render(value: object, context: dict) -> object:
    """A `${{ }}` template in a string, as GitHub renders it."""
    if not isinstance(value, str):
        return value

    def one(found: re.Match[str]) -> str:
        result = Expression(found[1], context).evaluate()
        if result is None:
            return ""
        return str(result).lower() if isinstance(result, bool) else str(result)

    return TEMPLATE.sub(one, value)


@dataclass
class Case:
    """The event and the world of one run of the job."""

    event: str = "push"
    ref: str = "refs/heads/main"
    repository: str = "xberg-io/xberg"
    smoke: bool = False
    verdict: str = "some 1"
    artifacts: str = "live"
    reference_commit: int = 0  # the index of the history commit that the reference records
    head: int = 2
    missing_library: bool = False


@dataclass
class Outcome:
    ran: list[str] = field(default_factory=list)
    failed: str | None = None
    uses: dict[str, dict] = field(default_factory=dict)
    repo: Path = field(default_factory=Path)

    def read(self, name: str) -> str:
        """A file that the steps wrote in the checkout, or an empty text when no step wrote it."""
        path = self.repo / name
        return path.read_text(encoding="utf-8") if path.is_file() else ""


def option(words: str, flag: str) -> str | None:
    """The word after `flag` in a command line, or none."""
    parts = words.split()
    return parts[parts.index(flag) + 1] if flag in parts else None


def load_workflow() -> dict:
    return yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))


def step_of(job: dict, name: str) -> dict:
    return next(s for s in job["steps"] if s.get("name") == name)


def covers(pattern: str, path: str) -> bool:
    """A path filter of GitHub: `**` crosses folders, `*` stays in one."""
    rx = re.escape(pattern).replace(r"\*\*", ".*").replace(r"\*", "[^/]*")
    return re.fullmatch(rx, path) is not None


def job_problems(workflow: dict) -> list[str]:
    """The clauses of the job that the shell tests do not run: its triggers, checkout, limits and step gates."""
    problems = []
    paths = workflow[True]["push"]["paths"]
    problems += [f"push paths miss {p}" for p in TRIGGER_PATHS if not any(covers(q, p) for q in paths)]
    for pattern in json.loads(REACH_MAP.read_text(encoding="utf-8"))["everything"]:
        sample = pattern + "x" if pattern.endswith("/") else pattern
        if not any(covers(q, sample) for q in paths):
            problems.append(
                f"push paths miss {sample}: the map runs {pattern} in full, and a push there starts no check"
            )
    job = workflow["jobs"].get(JOB)
    if job is None:
        return [*problems, "the job is missing"]
    if not isinstance(job.get("timeout-minutes"), int) or job["timeout-minutes"] < 240:
        problems.append("the timeout is under 240 minutes, the time of the full check in one process")
    checkout = next(s for s in job["steps"] if str(s.get("uses", "")).startswith("actions/checkout@"))
    if checkout.get("with", {}).get("fetch-depth") != 0:
        problems.append("the checkout must fetch the whole history, because a push holds several commits")
    if checkout.get("with", {}).get("submodules") != "recursive":
        problems.append("the checkout must fetch the submodules, which pin the documents")
    names = [s.get("name") for s in job["steps"]]
    after = job["steps"][names.index(SELECT_STEP) + 1 :]
    problems += [
        f"step {s.get('name') or s.get('uses')} runs without the run flag"
        for s in after
        if RUN_GATE not in s.get("if", "")
    ]
    fetch = {
        "some": next(
            s for s in after if "fetch-test-documents" in s.get("uses", "") and "include" in s.get("with", {})
        ),
        "full": next(
            s for s in after if "fetch-test-documents" in s.get("uses", "") and "include" not in s.get("with", {})
        ),
    }
    for verdict, step in fetch.items():
        if f"steps.select.outputs.verdict == '{verdict}'" not in step["if"]:
            problems.append(f"the {verdict} fetch step must run only for the {verdict} verdict")
    if fetch["some"]["with"]["include"] != "${{ steps.select.outputs.include }}":
        problems.append("the fetch step must take the selected paths")
    build = " ".join(s.get("run", "") for s in after if "cargo build" in s.get("run", ""))
    if "--locked" not in build or "--release" not in build or "-p xberg-cli" not in build:
        problems.append("the CLI must be a locked release build of xberg-cli")
    stage = " ".join(s.get("run", "") for s in after if "mkdir cli" in s.get("run", ""))
    if "target/release/xberg cli/" not in stage or "libonnxruntime" not in stage:
        problems.append("the CLI folder must hold the binary and its ONNX Runtime")
    if not any("ldd cli/xberg" in s.get("run", "") for s in after):
        problems.append("the libraries of the CLI must be checked on the runner")
    if not any("corpus-baseline-tessdata.sh" in s.get("run", "") for s in after):
        problems.append("the run must use the pinned Tesseract data")
    return problems


def drop_key(path: tuple[str, ...]) -> Callable[[dict], None]:
    def change(job: dict) -> None:
        target = job
        for key in path[:-1]:
            target = target[key]
        del target[path[-1]]

    return change


def step_change(name: str, change: Callable[[dict], None]) -> Callable[[dict], None]:
    def apply(job: dict) -> None:
        change(next(s for s in job["steps"] if s.get("name") == name or s.get("uses") == name))

    return apply


def replace_in_run(old: str, new: str) -> Callable[[dict], None]:
    def apply(job: dict) -> None:
        step = next(s for s in job["steps"] if old in s.get("run", ""))
        step["run"] = step["run"].replace(old, new)

    return apply


def checkout(change: Callable[[dict], None]) -> Callable[[dict], None]:
    return step_change("actions/checkout@v7", change)


def bash(text: str, cwd: Path, env: dict[str, str]) -> subprocess.CompletedProcess:
    script = cwd / "step.sh"
    script.write_text(text, encoding="utf-8")
    return subprocess.run(
        ["bash", "--noprofile", "--norc", "-e", "-o", "pipefail", str(script)],
        cwd=cwd,
        env=env,
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
        stdin=subprocess.DEVNULL,
    )


class Sandbox(unittest.TestCase):
    """A scratch git repository, stub tools, and the run of the steps of the job from the workflow as data."""

    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="corpus-words-job-")).resolve()
        self.addCleanup(shutil.rmtree, self.tmp)
        self.job = load_workflow()["jobs"][JOB]
        self.bin = self.tmp / "bin"
        self.bin.mkdir()
        self.repo = self.tmp / "repo"
        self.repo.mkdir()

    def stub(self, name: str, text: str) -> None:
        path = self.bin / name
        path.write_text(text, encoding="utf-8")
        path.chmod(path.stat().st_mode | stat.S_IEXEC)

    def env(self, **extra: str) -> dict[str, str]:
        env = {k: v for k, v in os.environ.items() if not k.startswith(("GITHUB_", "STUB_"))}
        env["PATH"] = f"{self.bin}{os.pathsep}{env['PATH']}"
        env.update(extra)
        return env

    def git(self, *args: str) -> str:
        cmd = ["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false", *args]
        done = subprocess.run(cmd, cwd=self.repo, capture_output=True, text=True, check=True)
        return done.stdout.strip()

    def commit(self, name: str, **files: str | None) -> str:
        for rel, text in files.items():
            path = self.repo / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text or "", encoding="utf-8")
        self.git("add", "--all")
        self.git("commit", "--quiet", "-m", name)
        return self.git("rev-parse", "HEAD")

    def history(self) -> list[str]:
        """c1 holds the stub and f1; c2 adds f2; c3 adds f3; c4 renames f1 to g1."""
        self.git("init", "--quiet")
        (self.repo / "scripts/ci").mkdir(parents=True)
        (self.repo / "scripts/ci/corpus-reach.py").write_text(REACH_STUB, encoding="utf-8")
        shas = [self.commit("c1", f1="one\n")]
        shas.append(self.commit("c2", f2="two\n"))
        shas.append(self.commit("c3", f3="three\n"))
        self.git("mv", "f1", "g1")
        self.git("commit", "--quiet", "-m", "c4")
        shas.append(self.git("rev-parse", "HEAD"))
        return shas

    def step_env(self, step: dict, context: dict) -> dict[str, str]:
        """The `env:` of a step as the runner renders it, and nothing that the test adds."""
        return {key: str(render(value, context)) for key, value in step.get("env", {}).items()}

    def simulate(self, case: Case, workflow: dict | None = None) -> Outcome:
        """Run the job of the workflow for one event: each `if:`, each `env:` and `with:` and each shell step."""
        job = (workflow or load_workflow())["jobs"][JOB]
        context: dict = {
            "github": {"ref": case.ref, "repository": case.repository, "event_name": case.event, "token": "tok"},
            "inputs": {"python_callback_smoke": case.smoke} if case.event == "workflow_dispatch" else {},
            "steps": {},
            "runner": {"temp": str(self.tmp / "runner")},
        }
        outcome = Outcome()
        if not condition(job.get("if"), context, failed=False):
            return outcome
        self.repo = outcome.repo = Path(tempfile.mkdtemp(dir=self.tmp, prefix="repo-"))
        shas = self.history()
        self.git("checkout", "--quiet", shas[case.head])
        for rel, text in (
            ("scripts/ci/corpus-baseline.py", BASELINE_STUB),
            ("scripts/ci/test_corpus_reach.py", MAP_TEST_STUB),
            ("scripts/ci/corpus-baseline-tessdata.sh", TESSDATA_STUB),
            ("target/release/xberg", "binary\n"),
            ("ort-libs/libonnxruntime.so.1", "library\n"),
            ("test_documents/d1.txt", "x\n"),
        ):
            (self.repo / rel).parent.mkdir(parents=True, exist_ok=True)
            (self.repo / rel).write_text(text, encoding="utf-8")
        for name, text in (("gh", GH_STUB), ("cargo", CARGO_STUB), ("ldd", LDD_STUB)):
            self.stub(name, text)
        artifacts = self.tmp / "artifacts.json"
        artifacts.write_text(json.dumps({"artifacts": STUB_ARTIFACTS[case.artifacts]}), encoding="utf-8")
        commit = shas[case.reference_commit]
        runner = {
            "RUNNER_TEMP": str(self.tmp / "runner"),
            "GITHUB_ENV": str(self.tmp / "github-env"),
            "STUB_VERDICT": case.verdict,
            "STUB_LDD_MISSING": "1" if case.missing_library else "",
            "ARTIFACTS_JSON": str(artifacts),
            "RUN_ID": "14",
            "DL_MANIFEST": "a.txt\tok\t1\t0\t0\t1\ttext/plain\n",
            "DL_COMMIT": commit,
        }
        (self.tmp / "github-env").write_text("", encoding="utf-8")
        for number, step in enumerate(job["steps"]):
            label = step.get("name") or step.get("uses")
            if not condition(step.get("if"), context, failed=outcome.failed is not None):
                continue
            outcome.ran.append(label)
            if "uses" in step:
                outcome.uses[label] = {k: render(v, context) for k, v in step.get("with", {}).items()}
                continue
            out = self.tmp / f"github-output-{number}"
            out.write_text("", encoding="utf-8")
            env = self.env(**runner, **self.step_env(step, context), GITHUB_OUTPUT=str(out))
            for line in (self.tmp / "github-env").read_text(encoding="utf-8").splitlines():
                key, _, value = line.partition("=")
                env[key] = value
            if bash(step["run"], self.repo, env).returncode != 0:
                outcome.failed = label
            elif "id" in step:
                context["steps"][step["id"]] = {"outputs": self.outputs(out)}
        return outcome

    def select(
        self, reference_commit: str | None, verdict: str = "some 1", reference: bool = True, head: str | None = None
    ) -> tuple[subprocess.CompletedProcess, dict[str, str]]:
        """Run the select step. A reference holds a manifest, and a commit file when `reference_commit` is not none."""
        if head:
            self.git("checkout", "--quiet", head)
        shutil.rmtree(self.repo / "reference", ignore_errors=True)
        if reference:
            (self.repo / "reference").mkdir(exist_ok=True)
            (self.repo / "reference/manifest.tsv").write_text("a.txt\tok\t1\t0\t0\t1\ttext/plain\n", encoding="utf-8")
            if reference_commit is not None:
                (self.repo / "reference/commit.txt").write_text(reference_commit + "\n", encoding="utf-8")
        out = self.tmp / "github-output"
        out.write_text("", encoding="utf-8")
        step = step_of(self.job, SELECT_STEP)
        env = self.env(**self.step_env(step, {}), GITHUB_OUTPUT=str(out), STUB_VERDICT=verdict)
        done = bash(step["run"], self.repo, env)
        return done, self.outputs(out)

    @staticmethod
    def outputs(path: Path) -> dict[str, str]:
        lines = path.read_text(encoding="utf-8").split("\n")
        found: dict[str, str] = {}
        i = 0
        while i < len(lines):
            if "<<" in lines[i]:
                key, delimiter = lines[i].split("<<")
                end = lines.index(delimiter, i + 1)
                found[key] = "\n".join(lines[i + 1 : end])
                i = end
            elif "=" in lines[i]:
                key, value = lines[i].split("=", 1)
                found[key] = value
            i += 1
        return found


class JobShellTests(Sandbox):
    def changed(self) -> list[str]:
        return sorted((self.repo / "changed.txt").read_text(encoding="utf-8").split())

    def test_should_check_the_whole_pushed_range_of_commits(self) -> None:
        shas = self.history()
        done, _ = self.select(shas[0], head=shas[2])
        assert done.returncode == 0, done.stderr
        assert self.changed() == ["f2", "f3"]  # c1..c3; the last commit alone would hold f3 only

    def test_should_hold_the_commits_of_a_push_that_a_newer_push_cancelled(self) -> None:
        """The push of c4 cancels the run of c3. The run of c4 starts at the reference, so c3 is in its range."""
        shas = self.history()
        done, _ = self.select(shas[0], head=shas[3])
        assert done.returncode == 0, done.stderr
        assert self.changed() == ["f1", "f2", "f3", "g1"]

    def test_should_check_the_last_commit_when_the_reference_has_no_usable_commit(self) -> None:
        shas = self.history()
        for label, commit in (("commit gone", "a" * 40), ("empty commit file", ""), ("no commit file", None)):
            with self.subTest(label):
                done, _ = self.select(commit, head=shas[2])
                assert done.returncode == 0, done.stderr
                assert self.changed() == ["f3"]

    def test_should_count_a_renamed_file_under_both_names(self) -> None:
        shas = self.history()
        done, _ = self.select(shas[2], head=shas[3])
        assert done.returncode == 0, done.stderr
        assert self.changed() == ["f1", "g1"]

    def test_should_pass_the_changed_paths_and_the_reference_to_the_selection(self) -> None:
        shas = self.history()
        self.select(shas[0], head=shas[2])
        args = (self.repo / "args.txt").read_text(encoding="utf-8").split()
        assert args == [
            "select", "--repo", ".", "--changed", "changed.txt", "--out", "selected.txt",
            "--include-out", "include.txt", "--reference", "reference",
        ]  # fmt: skip
        self.select(shas[0], reference=False)
        assert "--reference" not in (self.repo / "args.txt").read_text(encoding="utf-8")

    def test_should_run_the_check_for_a_some_verdict_with_a_reference_and_pass_the_selection_on(self) -> None:
        shas = self.history()
        done, out = self.select(shas[0], verdict="some 1", head=shas[2])
        assert done.returncode == 0, done.stderr
        assert (out["verdict"], out["run"], out["include"]) == ("some", "true", "a.txt")

    def test_should_run_the_full_check_with_no_selection_to_pass_on(self) -> None:
        shas = self.history()
        _, out = self.select(shas[0], verdict="full", head=shas[2])
        assert (out["verdict"], out["run"], out["include"]) == ("full", "true", "")

    def test_should_run_no_check_for_a_none_verdict(self) -> None:
        shas = self.history()
        done, out = self.select(shas[0], verdict="none (no reference)", head=shas[2])
        assert done.returncode == 0, done.stderr
        assert (out["verdict"], out["run"], out["include"]) == ("none", "false", "")

    def test_should_run_no_check_when_there_is_nothing_to_compare_with(self) -> None:
        shas = self.history()
        for verdict in ("some 1", "full"):
            with self.subTest(verdict):
                _, out = self.select(shas[0], verdict=verdict, reference=False, head=shas[2])
                assert out["run"] == "false" and out["verdict"] == verdict.split()[0]

    def test_should_fail_when_the_selection_prints_no_verdict(self) -> None:
        shas = self.history()
        done, _ = self.select(shas[0], verdict="silent", head=shas[2])
        assert done.returncode != 0

    def download(self, **extra: str) -> tuple[subprocess.CompletedProcess, Path]:
        work = self.tmp / "dl"
        work.mkdir(exist_ok=True)
        (self.tmp / "artifacts.json").write_text(json.dumps({"artifacts": ARTIFACTS}), encoding="utf-8")
        self.stub("gh", GH_STUB)
        fields = {"DL_MANIFEST": "a.txt\tok\n", "DL_COMMIT": "abc\n", **extra}
        step = step_of(self.job, DOWNLOAD_STEP)
        env = self.env(
            **self.step_env(step, GITHUB_CONTEXT),
            ARTIFACTS_JSON=str(self.tmp / "artifacts.json"),
            RUN_ID="14",
            **fields,
        )
        return bash(step["run"], work, env), work

    def test_should_download_the_newest_live_artifact_of_main(self) -> None:
        done, work = self.download()
        assert done.returncode == 0, done.stderr
        assert "Reference: run 14, commit abc" in done.stdout
        assert (work / "reference/manifest.tsv").read_text(encoding="utf-8") == "a.txt\tok\n"

    def test_should_use_no_reference_when_no_live_artifact_of_main_exists(self) -> None:
        self.stub("gh", GH_STUB)
        work = self.tmp / "dl"
        work.mkdir()
        (self.tmp / "artifacts.json").write_text(
            json.dumps({"artifacts": [ARTIFACTS[1], ARTIFACTS[2]]}), encoding="utf-8"
        )
        step = step_of(self.job, DOWNLOAD_STEP)
        env = self.env(
            **self.step_env(step, GITHUB_CONTEXT), ARTIFACTS_JSON=str(self.tmp / "artifacts.json"), RUN_ID="x"
        )
        done = bash(step["run"], work, env)
        assert done.returncode == 0, done.stderr
        assert "no reference" in done.stdout and not (work / "reference").exists()

    def test_should_fail_when_the_listed_artifact_downloads_empty(self) -> None:
        for cell, value in (("DL_MANIFEST", ""), ("DL_COMMIT", "")):
            with self.subTest(cell):
                shutil.rmtree(self.tmp / "dl", ignore_errors=True)
                done, _ = self.download(**{cell: value})
                assert done.returncode != 0

    def run_step(self, verdict: str, documents: int) -> tuple[subprocess.CompletedProcess, list[str]]:
        work = self.tmp / f"run-{verdict}-{documents}"
        (work / "test_documents").mkdir(parents=True)
        for n in range(documents):
            (work / "test_documents" / f"d{n}.txt").write_text("x\n", encoding="utf-8")
        self.stub("python3", PYTHON_STUB)
        self.stub("nproc", "#!/bin/sh\necho 2\n")
        args_out = work / "args.out"
        step = step_of(self.job, RUN_STEP)
        context = {"steps": {"select": {"outputs": {"verdict": verdict}}}}
        env = self.env(**self.step_env(step, context), RUNNER_TEMP=str(work / "tmp"), ARGS_OUT=str(args_out))
        done = bash(step["run"], work, env)
        return done, args_out.read_text(encoding="utf-8").split() if args_out.exists() else []

    def test_should_read_only_the_selected_documents_for_a_some_verdict(self) -> None:
        done, args = self.run_step("some", 3)
        assert done.returncode == 0, done.stderr
        assert args[:2] == ["scripts/ci/corpus-baseline.py", "run"]
        assert args[args.index("--only") + 1] == "selected.txt"
        assert args[args.index("--reference") + 1] == "reference"
        assert args[args.index("--exe") + 1] == "cli/xberg"

    def test_should_read_every_document_for_a_full_verdict(self) -> None:
        done, args = self.run_step("full", 3)
        assert done.returncode == 0, done.stderr
        assert "--only" not in args and args[args.index("--reference") + 1] == "reference"

    def test_should_fail_when_no_test_document_is_on_disk(self) -> None:
        done, args = self.run_step("some", 0)
        assert done.returncode != 0 and args == []


class JobClauseTests(unittest.TestCase):
    def test_should_hold_every_clause_in_the_workflow(self) -> None:
        assert job_problems(load_workflow()) == []

    def test_should_report_each_clause_that_a_change_removes(self) -> None:
        fetch_some = "xberg-io/actions/fetch-test-documents@v1"
        changes: dict[str, Callable[[dict], None]] = {
            "no history": checkout(lambda s: s["with"].pop("fetch-depth")),
            "one commit of history": checkout(lambda s: s["with"].update({"fetch-depth": 1})),
            "no submodules": checkout(lambda s: s["with"].update({"submodules": False})),
            "short timeout": lambda job: job.update({"timeout-minutes": 30}),
            "no timeout": drop_key(("timeout-minutes",)),
            "build without the lock": replace_in_run("cargo build --locked", "cargo build"),
            "debug build": replace_in_run("--release -p", "-p"),
            "no onnx runtime in the folder": replace_in_run("cp ort-libs/libonnxruntime*.so* cli/", "true"),
            "no library check": replace_in_run("ldd cli/xberg", "true"),
            "no pinned tessdata": replace_in_run("corpus-baseline-tessdata.sh", "true"),
            "fetch every document for a some verdict": lambda job: next(
                s for s in job["steps"] if s.get("uses") == fetch_some and "include" in s["with"]
            ).update({"if": RUN_GATE}),
            "fetch no selection": lambda job: next(
                s for s in job["steps"] if s.get("uses") == fetch_some and "include" in s["with"]
            )["with"].update({"include": ""}),
        }
        for name in ("Build the release CLI", "Stage the CLI", RUN_STEP, "Stage the pinned Tesseract data"):
            changes[f"{name} ignores the run flag"] = step_change(name, lambda s: s.pop("if", None))
        base = load_workflow()
        for name, change in changes.items():
            with self.subTest(name):
                workflow = copy.deepcopy(base)
                change(workflow["jobs"][JOB])
                assert job_problems(workflow), f"{name}: no clause failed"

    def test_should_report_each_path_that_the_filter_of_the_push_loses(self) -> None:
        base = load_workflow()
        for path in TRIGGER_PATHS:
            with self.subTest(path):
                workflow = copy.deepcopy(base)
                filters = workflow[True]["push"]["paths"]
                workflow[True]["push"]["paths"] = [p for p in filters if not covers(p, path)]
                assert any(path in problem for problem in job_problems(workflow))

    def test_should_report_each_full_check_path_of_the_map_that_the_filter_loses(self) -> None:
        rules = json.loads(REACH_MAP.read_text(encoding="utf-8"))
        assert rules["everything"], "the map has no full check path, so nothing was tested"
        base = load_workflow()
        for pattern in rules["everything"]:
            sample = pattern + "x" if pattern.endswith("/") else pattern
            with self.subTest(pattern):
                workflow = copy.deepcopy(base)
                filters = workflow[True]["push"]["paths"]
                workflow[True]["push"]["paths"] = [p for p in filters if not covers(p, sample)]
                assert any(f"the map runs {pattern} in full" in problem for problem in job_problems(workflow))


def scenario_labels(job: dict) -> list[str]:
    return [step.get("name") or step.get("uses") for step in job["steps"]]


def expected_steps(job: dict, verdict: str | None, failed_at: str | None = None) -> list[str]:
    """The steps that run in the order of the job: all before the gate, and all or none behind it."""
    after = scenario_labels(job)
    gated = after[after.index(SELECT_STEP) + 1 :]
    wanted = set(after[: after.index(SELECT_STEP) + 1])
    if verdict in ("some", "full"):
        wanted |= {label for label in gated if label not in (FETCH_SOME_STEP, FETCH_FULL_STEP)}
        wanted.add(FETCH_SOME_STEP if verdict == "some" else FETCH_FULL_STEP)
    ordered = [label for label in after if label in wanted]
    if not failed_at:
        return ordered
    cut = ordered.index(failed_at) + 1
    always = {(s.get("name") or s.get("uses")) for s in job["steps"] if "always()" in str(s.get("if"))}
    return ordered[:cut] + [label for label in ordered[cut:] if label in always]


class WiringTests(Sandbox):
    """The workflow around the shell: each `if:`, each output name, each `env:` and each step that must exist."""

    def wiring_problems(self, workflow: dict, first_only: bool = False) -> list[str]:
        """Run the job for each event that matters, and name each place where the run differs from the one it needs."""
        job = load_workflow()["jobs"][JOB]  # the steps and the order that a run must follow
        problems: list[str] = []

        def expect(label: str, got: object, want: object) -> None:
            if got != want:
                problems.append(f"{label}: got {got!r}, wanted {want!r}")
                if first_only:
                    raise StopIteration

        try:
            for label, case in {
                "a push of a branch other than main": Case(ref="refs/heads/feature"),
                "a push to a fork": Case(repository="someone/xberg"),
                "the Python smoke dispatch": Case(event="workflow_dispatch", smoke=True),
            }.items():
                expect(label, self.simulate(case, workflow).ran, [])
            some = self.simulate(Case(), workflow)
            expect("a some verdict: the steps", some.ran, expected_steps(job, "some"))
            expect("a some verdict: the include list", some.uses.get(FETCH_SOME_STEP, {}).get("include"), "a.txt")
            expect(
                "a some verdict: the documents of the run",
                option(some.read("baseline-args.txt"), "--only"),
                "selected.txt",
            )
            expect(
                "a some verdict: the reference of the run",
                option(some.read("baseline-args.txt"), "--reference"),
                "reference",
            )
            expect("a some verdict: the map test", some.read("map-test.ran"), "yes")
            expect(
                "a some verdict: the commits since the reference",
                sorted(some.read("changed.txt").split()),
                ["f2", "f3"],
            )
            expect("a some verdict: the build", some.read("cargo.log").strip(), "build --locked --release -p xberg-cli")
            full = self.simulate(Case(verdict="full"), workflow)
            expect("a full verdict: the steps", full.ran, expected_steps(job, "full"))
            expect("a full verdict: no include list", full.uses.get(FETCH_FULL_STEP), {})
            expect("a full verdict: every document", option(full.read("baseline-args.txt"), "--only"), None)
            manual = self.simulate(Case(event="workflow_dispatch", verdict="full"), workflow)
            expect("a manual run", manual.ran, expected_steps(job, "full"))
            expect(
                "a none verdict",
                self.simulate(Case(verdict="none (no reference)"), workflow).ran,
                expected_steps(job, None),
            )
            expect(
                "no live reference",
                self.simulate(Case(verdict="full", artifacts="none"), workflow).ran,
                expected_steps(job, None),
            )
            broken = self.simulate(Case(missing_library=True), workflow)
            expect("a missing library: the failed step", broken.failed, LIBRARIES_STEP)
            expect("a missing library: the steps", broken.ran, expected_steps(job, "some", LIBRARIES_STEP))
        except StopIteration:
            pass
        except (ValueError, KeyError) as error:
            problems.append(f"the workflow cannot be run: {error!r}")
        return problems

    def test_should_run_each_step_that_the_job_names_and_no_other(self) -> None:
        assert self.wiring_problems(load_workflow()) == []

    def test_should_report_each_wiring_clause_that_a_change_removes(self) -> None:
        base = load_workflow()
        names = scenario_labels(base["jobs"][JOB])
        changes: dict[str, Callable[[dict], None]] = {
            "the select step has no id": step_change(SELECT_STEP, lambda s: s.pop("id")),
            "the output of the select step is renamed": replace_in_run('echo "run=$run"', 'echo "go=$run"'),
            "the push clause is gone": replace_in_job_if("github.event_name == 'push' ||", "false ||"),
            "the smoke dispatch runs the job": replace_in_job_if(" && !inputs.python_callback_smoke", ""),
            "the ref clause is gone": replace_in_job_if("github.ref == 'refs/heads/main' && ", ""),
            "the repository clause is gone": replace_in_job_if("github.repository == 'xberg-io/xberg' &&", ""),
            "the build gate is negated": step_change("Build the release CLI", negate_gate),
            "the build gate allows a failed run": step_change(
                "Build the release CLI", lambda s: s.update({"if": s["if"] + " || always()"})
            ),
            "the some fetch runs on either clause": step_change(FETCH_SOME_STEP, either_clause),
            "the full fetch runs on either clause": step_change(FETCH_FULL_STEP, either_clause),
            "the full fetch has no verdict clause": step_change(FETCH_FULL_STEP, lambda s: s.update({"if": RUN_GATE})),
            "the verdict is not passed to the run step": step_change(RUN_STEP, lambda s: s.pop("env")),
            "the token is not passed to the download step": step_change(
                DOWNLOAD_STEP, lambda s: s["env"].pop("GH_TOKEN")
            ),
            "the repository is not passed to the download step": step_change(
                DOWNLOAD_STEP, lambda s: s["env"].pop("GH_REPO")
            ),
            "a missing library does not fail": replace_in_run("grep -qF 'not found' ldd.log", "grep -qF 'zzz' ldd.log"),
            "the include output holds the selected list": replace_in_run("cat include.txt", "cat selected.txt"),
            "the range ignores the commit of the reference": replace_in_run(
                'base="$(cat reference/commit.txt)"', 'base="HEAD^1"'
            ),
        }
        for name in names:
            changes[f"the step {name} is gone"] = remove_step(name)
        for name in names[names.index(SELECT_STEP) + 1 :]:
            changes[f"the step {name} runs without a gate"] = step_change(name, lambda s: s.pop("if", None))
        for name, change in changes.items():
            with self.subTest(name):
                workflow = copy.deepcopy(base)
                change(workflow["jobs"][JOB])
                assert self.wiring_problems(workflow, first_only=True), f"{name}: no scenario failed"


def replace_in_job_if(old: str, new: str) -> Callable[[dict], None]:
    def apply(job: dict) -> None:
        assert old in job["if"], f"the job condition lacks {old!r}"
        job["if"] = job["if"].replace(old, new)

    return apply


def negate_gate(step: dict) -> None:
    step["if"] = step["if"].replace("== 'true'", "!= 'true'")


def either_clause(step: dict) -> None:
    step["if"] = step["if"].replace(" && ", " || ")


def remove_step(name: str) -> Callable[[dict], None]:
    def apply(job: dict) -> None:
        job["steps"] = [s for s in job["steps"] if (s.get("name") or s.get("uses")) != name]

    return apply


if __name__ == "__main__":
    unittest.main()

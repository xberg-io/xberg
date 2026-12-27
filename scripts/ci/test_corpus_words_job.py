"""Run the corpus-words job of ci-focused-pr.yaml against stubs, and pin the clauses of the job.

The job is read as data. A small evaluator runs the `if:` of the job and of each step, and renders each `env:` and
`with:` value, from the workflow itself, so a gate, an output name or a variable that the shell reads cannot be
dropped with every test green. Each step runs through the shell that the workflow gives it: `shell: bash` is
`bash -eo pipefail`, and no shell is `bash -e`, as on the runner. The steps run in a scratch git repository. The stubs
stand for `gh`, `cargo`, `ldd`, `git`, `cp`, `find`, `mkdir`, `chmod` and the scripts of the job. Each `uses:` step and
each stub can fail on request, a tool on one line of a step alone, and the job must then end red at that step: a
`continue-on-error` on any step or on the job turns a test red. A `|| true` on a stubbed command turns a test red when
no other line of the same step ends the job red for that failure. The list of steps is a literal in this file: a step
that the workflow loses or changes is a change here too.
"""

from __future__ import annotations

import argparse
import copy
import functools
import importlib.util
import json
import os
import re
import shlex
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
    from types import ModuleType

WORKFLOW = Path(__file__).parents[2] / ".github" / "workflows" / "ci-focused-pr.yaml"
REACH_MAP = Path(__file__).parent / "corpus-baseline" / "reach.json"


def load_sibling(name: str, file: str) -> ModuleType:
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(file))
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


REACH = load_sibling("corpus_reach", "corpus-reach.py")
EXPR = load_sibling("test_corpus_words_expr", "test_corpus_words_expr.py")
condition, render = EXPR.condition, EXPR.render
JOB = "corpus-words"
SELECT_STEP = "Select the documents that the pushed commits reach"
DOWNLOAD_STEP = "Download the reference lists"
RUN_STEP = "Read the documents and compare them with the reference"
MAP_STEP = "Test the map of the changed files to the formats"
FETCH_SOME_STEP = "Fetch the selected test documents"
FETCH_FULL_STEP = "Fetch every test document"
LIBRARIES_STEP = "Check the libraries of the CLI"
UPLOAD_STEP = "Upload the findings"
UPLOAD_ACTION = "actions/upload-artifact@v7"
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
    "scripts/ci/install-system-deps/**",
    "scripts/ci/test_corpus_*.py",
)
RUN_GATE = "steps.select.outputs.run == 'true'"
FETCH_ACTION = "xberg-io/actions/fetch-test-documents@v1"
GRAMMAR_STEP = "Warm the tree-sitter grammars"
TESSDATA_STEP = "Stage the pinned Tesseract data"
READERS_STEP = "Install pdftotext and the encoding detector"
STAGE_STEP = "Stage the CLI"
BUILD_STEP = "Build the release CLI"
ONNX_STEP = "Setup ONNX Runtime"
ONNX_ACTION = "./.github/actions/setup-onnx-runtime"
# Every step of the job, in order: (label, `uses:` value or none, when it runs). A step has the label of its `name:`,
# or its `uses:` value when it has no name. This is a literal on purpose: the job file cannot change the list.
# `when` is `always` (every run), `run` (a run that checked), `some` or `full` (that verdict only), or `kept` (after a
# failed step too, when the run checked, because the findings of a red run are what the report job needs).
STEPS: tuple[tuple[str, str | None, str], ...] = (
    (CHECKOUT, CHECKOUT, "always"),
    (SETUP_RUST, SETUP_RUST, "always"),
    (MAP_STEP, None, "always"),
    (DOWNLOAD_STEP, None, "always"),
    (SELECT_STEP, None, "always"),
    (SYSTEM_DEPS, SYSTEM_DEPS, "run"),
    (ONNX_STEP, ONNX_ACTION, "run"),
    (BUILD_STEP, None, "run"),
    (STAGE_STEP, None, "run"),
    (FETCH_SOME_STEP, FETCH_ACTION, "some"),
    (FETCH_FULL_STEP, FETCH_ACTION, "full"),
    (LIBRARIES_STEP, None, "run"),
    (GRAMMAR_STEP, None, "run"),
    (TESSDATA_STEP, None, "run"),
    (READERS_STEP, None, "run"),
    (RUN_STEP, None, "run"),
    (UPLOAD_STEP, UPLOAD_ACTION, "kept"),
)
# A command of the job that a stub can fail, and the step that must then fail the job: (stub key, step label). A line
# that calls a wrapped tool and each `uses:` step get their rows from the workflow (`failure_rows`).
FAILURES: tuple[tuple[str, str], ...] = (
    ("map", MAP_STEP),
    ("gh-api", DOWNLOAD_STEP),
    ("gh-download", DOWNLOAD_STEP),
    ("select", SELECT_STEP),
    ("cargo", BUILD_STEP),
    ("ldd", LIBRARIES_STEP),
    ("grammars", GRAMMAR_STEP),
    ("tessdata", TESSDATA_STEP),
    ("apt-get:update", READERS_STEP),
    ("apt-get:install", READERS_STEP),
    ("venv", READERS_STEP),
    ("pip", READERS_STEP),
    ("find", RUN_STEP),
    ("baseline", RUN_STEP),
)
OWN = {"repository_id": 7, "head_repository_id": 7}
ARTIFACTS = [
    {"expired": False, "created_at": "2026-01-01T00:00:00Z", "workflow_run": {"id": 11, "head_branch": "main", **OWN}},
    {"expired": True, "created_at": "2026-01-09T00:00:00Z", "workflow_run": {"id": 12, "head_branch": "main", **OWN}},
    {
        "expired": False,
        "created_at": "2026-01-08T00:00:00Z",
        "workflow_run": {"id": 13, "head_branch": "feature", **OWN},
    },
    {"expired": False, "created_at": "2026-01-03T00:00:00Z", "workflow_run": {"id": 14, "head_branch": "main", **OWN}},
    {"expired": False, "created_at": "2026-01-02T00:00:00Z", "workflow_run": {"id": 15, "head_branch": "main", **OWN}},
]
REACH_STUB = """import os, pathlib, sys
if os.environ.get("STUB_FAIL") == "select":
    sys.exit(1)
args = sys.argv[1:]
pathlib.Path("args.txt").write_text(" ".join(args))
pathlib.Path(args[args.index("--out") + 1]).write_text("selected-list.txt\\n")
pathlib.Path(args[args.index("--include-out") + 1]).write_text("a.txt\\n")
verdict = os.environ.get("STUB_VERDICT", "some 1")
if verdict == "by-path":  # no check when every changed path is under docs/, else one document
    paths = pathlib.Path(args[args.index("--changed-z") + 1]).read_bytes().split(b"\\0")
    verdict = "none" if all(p.startswith(b"docs/") for p in paths if p) else "some 1"
if verdict != "silent":
    print("SELECT " + verdict)
"""
GH_STUB = """#!/bin/sh
test -n "$GH_TOKEN" && test -n "$GH_REPO" || exit 9
case "$1" in
api)
  test "$2 $3" = "--paginate --slurp" || exit 9
  test "$4" = "repos/$GH_REPO/actions/artifacts?name=corpus-words&per_page=100" || exit 9
  test "$STUB_FAIL" = gh-api && exit 1
  jq -s . "$ARTIFACTS_JSON"
  ;;
run)
  test "$2 $3 $4 $5 $6 $7" = "download $RUN_ID --name corpus-words --dir reference" || exit 9
  test "$STUB_FAIL" = gh-download && exit 1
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
BASELINE_STUB = """import os, pathlib, sys
pathlib.Path("baseline-args.txt").write_text(" ".join(sys.argv[1:]))
if os.environ.get("STUB_FAIL") == "baseline":
    sys.exit(1)
# The run reads the pinned Tesseract data only when an earlier step exported the folder that it staged.
if os.environ.get("TESSDATA_PREFIX") != os.environ["RUNNER_TEMP"] + "/tessdata":
    sys.exit(3)
# The encoding detector is installed in the venv, so the run must start with the python3 of the venv.
if os.environ.get("STUB_VENV") != "1":
    sys.exit(4)
"""
MAP_TEST_STUB = """import os, pathlib, unittest


class MapTest(unittest.TestCase):
    def test_map(self):
        pathlib.Path("map-test.ran").write_text("yes")
        self.assertNotEqual(os.environ.get("STUB_FAIL"), "map")
"""
TESSDATA_STUB = '#!/bin/sh\ntest "$STUB_FAIL" = tessdata && exit 1\necho "$1"\n'
CARGO_STUB = '#!/bin/sh\ntest "$STUB_FAIL" = cargo && exit 1\necho "$@" >> cargo.log\n'
# The install of the readers: `sudo apt-get <verb>` installs nothing, and `python3 -m venv DIR` makes a venv whose
# `python -m pip` installs nothing and whose `python3` is the real one with a mark (`STUB_VENV`). Each call fails alone
# by its key; any other python3 call runs the real one.
SUDO_STUB = '#!/bin/sh\ntest "$1" = apt-get && test "$STUB_FAIL" = "apt-get:$2" && exit 1\necho "$@" >> sudo.log\n'
VENV_STUB = """#!/bin/sh
if [ "$1 $2" = "-m venv" ]; then
  test "$STUB_FAIL" = venv && exit 1
  mkdir -p "$3/bin"
  printf '#!/bin/sh\\ntest "$STUB_FAIL" = pip && exit 1\\necho "$@" >> pip.log\\n' > "$3/bin/python"
  printf '#!/bin/sh\\nSTUB_VENV=1 exec "%s" "$@"\\n' {real} > "$3/bin/python3"
  chmod +x "$3/bin/python" "$3/bin/python3"
  exit 0
fi
exec {real} "$@"
"""
# A real tool that a test can make fail: it ends 1 when `STUB_FAIL` names it, or names it with a glob that its first
# argument matches (`cp:ort-libs/*`), and runs the real tool otherwise.
WRAPPER_STUB = """#!/bin/sh
case "$STUB_FAIL" in
{name}) exit 1 ;;
{name}:*) pattern="${{STUB_FAIL#{name}:}}"; case "$1" in $pattern) exit 1 ;; esac ;;
esac
exec {real} "$@"
"""
DETECTOR_PIP = "-m pip install --disable-pip-version-check -r scripts/ci/corpus-baseline/python-requirements.txt"
WRAPPED_TOOLS = ("git", "cp", "find", "mkdir", "chmod")
ACTION_FAIL = "action:"  # a `STUB_FAIL` of this prefix and a step label fails that `uses:` step
# A call of a wrapped tool on a `run:` line, wherever it sits on the line: the tool and its first argument. A tool
# called by a path is found by the last part of the path. No stub stands before such a call, so its row is red.
TOOL_CALL = re.compile(r"(?<![\w.-])(" + "|".join(WRAPPED_TOOLS) + r")\s+(\S+)")
# The calls whose failure the job handles on purpose, so no row fails them: `git cat-file` asks whether the
# recorded commit exists, and `git merge-base` asks whether it is an ancestor of the checkout.
HANDLED_CALLS = frozenset({"git:cat-file", "git:merge-base"})
LDD_STUB = """#!/bin/sh
test "$STUB_FAIL" = ldd && exit 1
echo "libc.so.6 => /lib/libc.so.6"
if [ -n "$STUB_LDD_MISSING" ]; then echo "libonnxruntime.so.1 => not found"; fi
"""
GITHUB_CONTEXT = {"github": {"token": "t", "repository": "o/r"}}
STUB_ARTIFACTS = {
    "live": ARTIFACTS,
    "none": [ARTIFACTS[1]],
}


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
    fail: str = ""  # the key of a command or a `uses:` step that ends 1, one of `failure_rows`


@dataclass
class Outcome:
    ran: list[str] = field(default_factory=list)
    failed: str | None = None  # the step that failed the job; a step with `continue-on-error` fails nothing
    red: bool = False  # the job ends red: a step failed and the job does not continue on error
    uses: dict[str, dict] = field(default_factory=dict)
    repo: Path = field(default_factory=Path)
    path: Path = field(default_factory=Path)  # the file that the steps append the later PATH folders to ~keep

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


@functools.cache
def filter_regex(pattern: str) -> re.Pattern[str]:
    return re.compile(re.escape(pattern).replace(r"\*\*", ".*").replace(r"\*", "[^/]*"))


def covers(pattern: str, path: str) -> bool:
    """A path filter of GitHub: `**` crosses folders, `*` stays in one."""
    return filter_regex(pattern).fullmatch(path) is not None


def repository_files() -> list[str]:
    """Every file that the repository tracks, at any depth."""
    done = subprocess.run(
        ["git", "ls-files", "-z"], cwd=WORKFLOW.parents[2], capture_output=True, text=True, check=True
    )
    return [path for path in done.stdout.split("\0") if path]


def full_check_files(files: list[str]) -> list[tuple[str, str]]:
    """(rule, file) for each file of the repository that a rule of the map reads as a change to every format."""
    rules = json.loads(REACH_MAP.read_text(encoding="utf-8"))["everything"]
    return [(rule, path) for path in files for rule in rules if REACH.matches(rule, path)]


def step_shell(job: dict, step: dict) -> list[str]:
    """The command that the runner starts for the `run:` of a step: `shell: bash` adds pipefail, no shell does not."""
    shell = step.get("shell") or job.get("defaults", {}).get("run", {}).get("shell")
    flags = {None: ["-e"], "bash": ["-e", "-o", "pipefail"]}
    if shell not in flags:
        raise ValueError(f"the test does not know the shell {shell!r}")
    return ["bash", "--noprofile", "--norc", *flags[shell]]


def failure_rows(job: dict) -> list[tuple[str, str, str]]:
    """(stub key, step label, verdict) for each failure that must end the job red at that step.

    The rows of FAILURES, one row for each call of a wrapped tool on a `run:` line, keyed by its first argument so
    that each call fails alone, and one row for each `uses:` step. A call in HANDLED_CALLS gets no row. A step that
    runs for the full verdict only is run with that verdict.
    """
    rows = list(FAILURES)
    for step in job["steps"]:
        label = step.get("name") or step.get("uses")
        if "uses" in step:
            rows.append((ACTION_FAIL + label, label))
        for line in step.get("run", "").splitlines():
            for tool, argument in TOOL_CALL.findall(line):
                if f"{tool}:{argument}" not in HANDLED_CALLS:
                    rows.append((f"{tool}:{argument}", label))
    keys = [key for key, _ in rows]
    if len(keys) != len(set(keys)):
        raise ValueError(f"two failures share a key, so one cannot fail alone: {sorted(keys)}")
    when = {label: when for label, _, when in STEPS}
    return [(key, label, "full" if when.get(label) == "full" else "some") for key, label in rows]


def job_problems(workflow: dict, files: list[str] | None = None) -> list[str]:
    """The clauses of the job that the shell tests do not run: its triggers, checkout, limits and step gates.

    `files` are the files of the repository; the filter of the push must hold every file that a full check rule reads.
    """
    problems = []
    paths = workflow[True]["push"]["paths"]
    problems += [f"push paths miss {p}" for p in TRIGGER_PATHS if not any(covers(q, p) for q in paths)]
    for rule, path in full_check_files(repository_files() if files is None else files):
        if not any(covers(q, path) for q in paths):
            problems.append(f"push paths miss {path}: the map runs {rule} in full, and a push there starts no check")
    job = workflow["jobs"].get(JOB)
    if job is None:
        return [*problems, "the job is missing"]
    problems += [
        f"step {s.get('name') or s.get('uses')} has no `shell: bash`, so it runs without pipefail"
        for s in job["steps"]
        if "run" in s and (s.get("shell") or job.get("defaults", {}).get("run", {}).get("shell")) != "bash"
    ]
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
    if not any(
        "tree-sitter download --all" in s.get("run", "") and s.get("env", {}).get("HF_HUB_OFFLINE") == "" for s in after
    ):
        problems.append("the run must warm the tree-sitter grammars with network access")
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


def bash(text: str, cwd: Path, env: dict[str, str], shell: list[str]) -> subprocess.CompletedProcess:
    script = cwd / "step.sh"
    script.write_text(text, encoding="utf-8")
    return subprocess.run(
        [*shell, str(script)],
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
            (
                "target/release/xberg",
                '#!/bin/sh\ntest "$STUB_FAIL" = grammars && exit 1\ntest "$HF_HUB_OFFLINE" = "" || exit 2\necho "$@" >> xberg.log\n',
            ),
            ("ort-libs/libonnxruntime.so.1", "library\n"),
            ("test_documents/d1.txt", "x\n"),
        ):
            (self.repo / rel).parent.mkdir(parents=True, exist_ok=True)
            (self.repo / rel).write_text(text, encoding="utf-8")
        python = VENV_STUB.format(real=shlex.quote(shutil.which("python3") or "python3"))
        for name, text in (("gh", GH_STUB), ("cargo", CARGO_STUB), ("ldd", LDD_STUB), ("sudo", SUDO_STUB)):
            self.stub(name, text)
        self.stub("python3", python)
        for name in WRAPPED_TOOLS:
            self.stub(name, WRAPPER_STUB.format(name=name, real=shlex.quote(shutil.which(name) or name)))
        artifacts = self.tmp / "artifacts.json"
        artifacts.write_text(json.dumps({"artifacts": STUB_ARTIFACTS[case.artifacts]}), encoding="utf-8")
        commit = shas[case.reference_commit]
        runner = {
            "RUNNER_TEMP": str(self.tmp / "runner"),
            "GITHUB_ENV": str(self.tmp / "github-env"),
            "GITHUB_PATH": str(self.tmp / "github-path"),
            "STUB_VERDICT": case.verdict,
            "STUB_FAIL": case.fail,
            "STUB_LDD_MISSING": "1" if case.missing_library else "",
            "ARTIFACTS_JSON": str(artifacts),
            "RUN_ID": "14",
            "DL_MANIFEST": "a.txt\tok\t1\t0\t0\t1\ttext/plain\n",
            "DL_COMMIT": commit,
        }
        for file in ("github-env", "github-path"):
            (self.tmp / file).write_text("", encoding="utf-8")
        outcome.path = self.tmp / "github-path"
        for number, step in enumerate(job["steps"]):
            label = step.get("name") or step.get("uses")
            if not condition(step.get("if"), context, failed=outcome.failed is not None):
                continue
            outcome.ran.append(label)
            if "uses" in step:
                outcome.uses[label] = {k: render(v, context) for k, v in step.get("with", {}).items()}
                passed = case.fail != ACTION_FAIL + label
            else:
                out = self.tmp / f"github-output-{number}"
                out.write_text("", encoding="utf-8")
                env = self.env(**runner, **self.step_env(step, context), GITHUB_OUTPUT=str(out))
                for line in (self.tmp / "github-env").read_text(encoding="utf-8").splitlines():
                    key, _, value = line.partition("=")
                    env[key] = value
                for folder in (self.tmp / "github-path").read_text(encoding="utf-8").splitlines():
                    env["PATH"] = f"{folder}{os.pathsep}{env['PATH']}"
                passed = bash(step["run"], self.repo, env, step_shell(job, step)).returncode == 0
                if "id" in step:
                    context["steps"][step["id"]] = {"outputs": self.outputs(out)}
            if not passed and render(step.get("continue-on-error", False), context) not in (True, "true"):
                outcome.failed = label
        outcome.red = outcome.failed is not None and render(job.get("continue-on-error", False), context) not in (
            True,
            "true",
        )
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
        done = bash(step["run"], self.repo, env, step_shell(self.job, step))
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
    def listed(self) -> list[bytes]:
        """The list that the step wrote, read by the reader of the selection itself."""
        return sorted(REACH.changed_names(argparse.Namespace(changed=None, changed_z=self.repo / "changed.z")))

    def changed(self) -> list[str]:
        return [name.decode("utf-8") for name in self.listed()]

    def commit_names(self, name: str, *paths: bytes) -> str:
        """A commit that adds a file at each path, through the index alone: no file system has to take the name."""
        blob = self.git("rev-parse", "HEAD:f2").encode("ascii")
        for path in paths:
            entry = b"100644," + blob + b"," + path
            subprocess.run([b"git", b"update-index", b"--add", b"--cacheinfo", entry], cwd=self.repo, check=True)
        self.git("commit", "--quiet", "-m", name)
        return self.git("rev-parse", "HEAD")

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

    def test_should_run_the_full_check_when_the_reference_has_no_usable_commit(self) -> None:
        shas = self.history()
        for label, commit in (("commit gone", "a" * 40), ("empty commit file", ""), ("no commit file", None)):
            with self.subTest(label):
                done, out = self.select(commit, head=shas[2])
                assert done.returncode == 0, done.stderr
                assert (out["verdict"], out["run"], out["include"]) == ("full", "true", "")
                assert "Full check." in done.stdout, done.stdout
                assert not (self.repo / "changed.z").exists() and not (self.repo / "args.txt").exists()  # no range

    def test_should_run_the_full_check_for_a_push_that_ends_with_a_docs_commit_when_the_reference_commit_is_gone(
        self,
    ) -> None:
        """The last commit alone is docs, so a range of it says no check. The earlier commit changed extraction."""
        self.history()
        self.commit("c5", **{"crates/xberg/src/extractors/pdf.rs": "x\n"})
        head = self.commit("c6", **{"docs/note.md": "x\n"})
        done, out = self.select("a" * 40, verdict="by-path", head=head)
        assert done.returncode == 0, done.stderr
        assert (out["verdict"], out["run"], out["include"]) == ("full", "true", "")
        assert not (self.repo / "changed.z").exists() and not (self.repo / "args.txt").exists()
        done, out = self.select(None, verdict="by-path", reference=False)  # control: the last commit alone is docs
        assert (done.returncode, out["verdict"], out["run"]) == (0, "none", "false"), done.stderr
        assert self.changed() == ["docs/note.md"]
        first = self.git("rev-list", "--max-parents=0", "HEAD")
        done, out = self.select(first, verdict="by-path")  # control: a reference in the history sees the extractor
        assert (done.returncode, out["verdict"], out["run"]) == (0, "some", "true"), done.stderr
        assert "crates/xberg/src/extractors/pdf.rs" in self.changed()

    def test_should_count_a_renamed_file_under_both_names(self) -> None:
        shas = self.history()
        done, _ = self.select(shas[2], head=shas[3])
        assert done.returncode == 0, done.stderr
        assert self.changed() == ["f1", "g1"]

    def test_should_run_no_check_for_a_reference_commit_that_is_not_an_ancestor(self) -> None:
        """A later run wrote the reference, or it is of another line of history: its lists are of another commit."""
        shas = self.history()
        self.git("checkout", "--quiet", "-b", "side", shas[1])
        side = self.commit("s1", s1="side\n")
        for label, commit, head in (("a later commit", shas[3], shas[1]), ("another line", side, shas[2])):
            with self.subTest(label):
                done, out = self.select(commit, head=head)
                assert done.returncode == 0, done.stderr
                said = f"The reference is of commit {commit}, which is not an ancestor of this commit."
                assert said in done.stdout, done.stdout
                assert (out["verdict"], out["run"], out["include"]) == ("none", "false", "")
                assert not (self.repo / "changed.z").exists()  # no range command
                assert not (self.repo / "args.txt").exists()  # no selection
        done, out = self.select(shas[2], head=shas[2])  # control: a commit is an ancestor of itself
        assert (done.returncode, self.changed(), out["run"]) == (0, [], "true"), done.stderr

    def test_should_fail_when_git_cannot_answer_the_ancestor_question(self) -> None:
        """Exit 1 of `git merge-base --is-ancestor` says no ancestor. Any other status is an error, not an answer."""
        shas = self.history()
        real = shlex.quote(shutil.which("git") or "git")
        for status in (128, 2):
            with self.subTest(status):
                broken = f'test "$1" = merge-base && {{ echo "fatal: stub {status}" >&2; exit {status}; }}'
                self.stub("git", f'#!/bin/sh\n{broken}\nexec {real} "$@"\n')
                done, out = self.select(shas[0], head=shas[2])
                assert done.returncode == status, (done.returncode, done.stdout, done.stderr)
                assert f"fatal: stub {status}" in done.stderr  # the error of git itself
                assert f"exit status {status}." in done.stdout and "not an ancestor" not in done.stdout
                assert out == {}  # no verdict and no run flag
                assert not (self.repo / "changed.z").exists() and not (self.repo / "args.txt").exists()

    def test_should_pass_a_name_with_a_non_ascii_character_or_a_quote_as_it_is(self) -> None:
        """Git quotes such a name unless it splits the paths by NUL, and a quoted name matches no rule of the map."""
        shas = self.history()
        names = [f"crates/xberg/tests/fixtures/{name}" for name in ("a b.md", 'a"b.md', "caf\u00e9.md")]
        head = self.commit("c5", **dict.fromkeys(names, "x\n"))
        done, _ = self.select(shas[3], head=head)
        assert done.returncode == 0, done.stderr
        assert self.changed() == names
        rules = REACH.load_map(WORKFLOW.parents[2])
        assert [kind for _, kind, _ in REACH.path_kinds(self.listed(), rules, [])] == ["none", "none", "none"]

    def test_should_pass_each_changed_path_whole_whatever_bytes_it_holds(self) -> None:
        """NUL is the one byte that no path holds. A list split at line ends gave each half of such a name a class."""
        shas = self.history()
        names = sorted(
            [
                b"README.md\nREADME.md",  # each half alone is a path that needs no check
                b"crates/xberg/src/extractors/pdf.rs\nREADME.md",  # the first half alone is one extractor
                b"crates/xberg/tests/fixtures/caf\xe9.md",  # not UTF-8
                b"docs/a\ndocs/b.md",  # a file of docs/, whatever its name holds
            ]
        )
        self.commit_names("c5", *names)
        done, _ = self.select(shas[3])
        assert done.returncode == 0, done.stderr
        assert self.listed() == names  # each name arrives whole
        assert names[2].decode("utf-8", "ignore").encode() != names[2]  # control: the third name is not UTF-8
        rules = REACH.load_map(WORKFLOW.parents[2])
        kinds = REACH.path_kinds(self.listed(), rules, [])
        assert [kind for _, kind, _ in kinds] == ["all", "all", "all", "none"]
        assert kinds[2][2].startswith("not UTF-8") and kinds[2][0].endswith("caf\\xe9.md")
        assert [REACH.classify(half, rules, [])[0] for half in ("README.md", "docs/b.md")] == ["none", "none"]
        assert REACH.classify("crates/xberg/src/extractors/pdf.rs", rules, []) == ("mods", "pdf")
        assert all("\n" not in shown for shown, _, _ in kinds)

    def test_should_pass_the_changed_paths_and_the_reference_to_the_selection(self) -> None:
        shas = self.history()
        self.select(shas[0], head=shas[2])
        args = (self.repo / "args.txt").read_text(encoding="utf-8").split()
        assert args == [
            "select", "--repo", ".", "--changed-z", "changed.z", "--out", "selected.txt",
            "--include-out", "include.txt", "--base-rev", shas[0], "--reference", "reference",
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
        return bash(step["run"], work, env, step_shell(self.job, step)), work

    def test_should_download_the_newest_live_artifact_of_main(self) -> None:
        done, work = self.download()
        assert done.returncode == 0, done.stderr
        assert "Reference: run 14, commit abc" in done.stdout
        assert (work / "reference/manifest.tsv").read_text(encoding="utf-8") == "a.txt\tok\n"

    def test_should_use_no_reference_when_no_live_artifact_of_main_exists(self) -> None:
        self.stub("gh", GH_STUB)
        work = self.tmp / "dl"
        work.mkdir()
        (self.tmp / "artifacts.json").write_text(json.dumps({"artifacts": [ARTIFACTS[1]]}), encoding="utf-8")
        step = step_of(self.job, DOWNLOAD_STEP)
        env = self.env(
            **self.step_env(step, GITHUB_CONTEXT), ARTIFACTS_JSON=str(self.tmp / "artifacts.json"), RUN_ID="x"
        )
        done = bash(step["run"], work, env, step_shell(self.job, step))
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
        done = bash(step["run"], work, env, step_shell(self.job, step))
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
            "no grammar warm": replace_in_run("tree-sitter download --all", "true"),
            "offline grammar warm": lambda job: next(
                s for s in job["steps"] if "tree-sitter download --all" in s.get("run", "")
            )["env"].pop("HF_HUB_OFFLINE"),
            "fetch every document for a some verdict": lambda job: next(
                s for s in job["steps"] if s.get("uses") == fetch_some and "include" in s["with"]
            ).update({"if": RUN_GATE}),
            "fetch no selection": lambda job: next(
                s for s in job["steps"] if s.get("uses") == fetch_some and "include" in s["with"]
            )["with"].update({"include": ""}),
        }
        for name in (
            "Build the release CLI",
            "Stage the CLI",
            GRAMMAR_STEP,
            RUN_STEP,
            "Stage the pinned Tesseract data",
        ):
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

    def test_should_report_each_file_of_the_repository_that_the_filter_loses(self) -> None:
        """Every tracked file that a full check rule reads must start the workflow, at any depth.

        Each pattern of the filter loses in turn: dropped, or cut to one level by `**` becoming `*`. A file that only
        that pattern covers must then be named.
        """
        files = repository_files()
        read = full_check_files(files)
        assert len({rule for rule, _ in read}) > 5 and any(path.count("/") > 2 for _, path in read), "too few files"
        base = load_workflow()
        paths = base[True]["push"]["paths"]
        losers = 0
        for index, pattern in enumerate(paths):
            for label, cut in (("dropped", None), ("one level", pattern.replace("**", "*"))):
                if cut == pattern:
                    continue
                kept = paths[:index] + ([cut] if cut else []) + paths[index + 1 :]
                lost = sorted(
                    path for _, path in read if covers(pattern, path) and not any(covers(q, path) for q in kept)
                )
                if not lost:
                    continue
                losers += 1
                with self.subTest(f"{label}: {pattern}"):
                    workflow = copy.deepcopy(base)
                    workflow[True]["push"]["paths"] = kept
                    reported = job_problems(workflow, files)
                    for path in lost:
                        assert any(f"push paths miss {path}:" in problem for problem in reported), path
        assert losers >= 2, "no filter pattern was tested"

    def test_should_hold_the_nested_files_of_the_local_actions_in_the_filter(self) -> None:
        """`.github/actions/*` reaches one level only: a file two levels down must still start the workflow."""
        nested = ".github/actions/install-system-deps/action.yml"
        assert nested in repository_files()
        workflow = load_workflow()
        workflow[True]["push"]["paths"] = [
            ".github/actions/*" if p == ".github/actions/**" else p for p in workflow[True]["push"]["paths"]
        ]
        assert any(f"push paths miss {nested}" in problem for problem in job_problems(workflow))

    def test_should_start_the_workflow_for_each_script_that_a_local_action_of_the_job_runs(self) -> None:
        """A local action runs scripts of another folder: each must be in the filter and give the full check."""
        files = repository_files()
        workflow = load_workflow()
        scripts: set[str] = set()
        for step in workflow["jobs"][JOB]["steps"]:
            uses = str(step.get("uses", ""))
            for action in (f"{uses[2:]}/action.yml", f"{uses[2:]}/action.yaml"):
                if uses.startswith("./") and action in files:
                    text = (WORKFLOW.parents[2] / action).read_text(encoding="utf-8")
                    named = {n for n in re.findall(r"scripts/ci/[\w./-]+", text) if n in files}
                    homes = tuple(n.rsplit("/", 1)[0] + "/" for n in named)
                    scripts |= {f for f in files if f.startswith(homes)}
        linux = "scripts/ci/install-system-deps/install-linux.sh"
        assert linux in scripts and len(scripts) > 5, scripts
        paths = workflow[True]["push"]["paths"]
        assert [s for s in sorted(scripts) if not any(covers(q, s) for q in paths)] == []
        rules = json.loads(REACH_MAP.read_text(encoding="utf-8"))
        assert {REACH.classify(s, rules, [])[0] for s in scripts} == {"all"}
        # a rule of the map names the folder, so the guard of the filter reads its files ~keep
        assert linux in {path for _, path in full_check_files(sorted(scripts))}

    def test_should_report_a_step_without_the_bash_shell(self) -> None:
        for name, change in {
            "no default shell": drop_key(("defaults",)),
            "a step with the sh shell": step_change(MAP_STEP, lambda s: s.update({"shell": "sh"})),
        }.items():
            with self.subTest(name):
                workflow = load_workflow()
                change(workflow["jobs"][JOB])
                assert any("`shell: bash`" in problem for problem in job_problems(workflow))

    def test_should_find_a_call_by_the_last_part_of_its_path_and_by_no_longer_name(self) -> None:
        assert TOOL_CALL.findall("/usr/bin/git diff --name-only | tee changed.txt") == [("git", "diff")]
        assert TOOL_CALL.findall("./cp a b && mkdir -p c") == [("cp", "a"), ("mkdir", "-p")]
        for line in ("repo.git status", "my-cp a b", "xfind . -type f"):
            with self.subTest(line):
                assert TOOL_CALL.findall(line) == []


def expected_steps(verdict: str | None, failed_at: str | None = None) -> list[str]:
    """The steps that run, from the pinned list STEPS: all before the gate, and all or none behind it."""
    checked = verdict in ("some", "full")
    ordered = [label for label, _, when in STEPS if when == "always" or (checked and when in ("run", "kept", verdict))]
    if not failed_at:
        return ordered
    cut = ordered.index(failed_at) + 1
    labels = [label for label, _, _ in STEPS]
    selected = labels.index(failed_at) > labels.index(SELECT_STEP)
    kept = [label for label, _, when in STEPS if when == "kept" and label in ordered[cut:]]
    return ordered[:cut] + (kept if selected else [])


class WiringTests(Sandbox):
    """The workflow around the shell: each `if:`, each output name, each `env:` and each step that must exist."""

    def wiring_problems(self, workflow: dict, first_only: bool = False) -> list[str]:
        """Run the job for each event that matters, and name each place where the run differs from the one it needs."""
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
            steps = workflow["jobs"][JOB]["steps"]
            expect(
                "the steps of the job",
                [(step.get("name") or step.get("uses"), step.get("uses")) for step in steps],
                [(label, uses) for label, uses, _ in STEPS],
            )
            expect("a some verdict: the steps", some.ran, expected_steps("some"))
            expect("a some verdict: no step fails", (some.failed, some.red), (None, False))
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
            expect("a some verdict: the encoding detector", some.read("pip.log").strip(), DETECTOR_PIP)
            expect(
                "a some verdict: the folder of the encoding detector on the path",
                some.path.read_text(encoding="utf-8").strip(),
                str(self.tmp / "runner" / "venv" / "bin"),
            )
            expect(
                "a some verdict: the commits since the reference",
                sorted(name for name in some.read("changed.z").split("\0") if name),
                ["f2", "f3"],
            )
            expect("a some verdict: the build", some.read("cargo.log").strip(), "build --locked --release -p xberg-cli")
            expect(
                "a some verdict: the warmed grammars",
                some.read("xberg.log").strip(),
                "tree-sitter download --all",
            )
            full = self.simulate(Case(verdict="full"), workflow)
            expect("a full verdict: the steps", full.ran, expected_steps("full"))
            expect("a full verdict: no include list", full.uses.get(FETCH_FULL_STEP), {})
            expect("a full verdict: every document", option(full.read("baseline-args.txt"), "--only"), None)
            manual = self.simulate(Case(event="workflow_dispatch", verdict="full"), workflow)
            expect("a manual run", manual.ran, expected_steps("full"))
            expect(
                "a none verdict",
                self.simulate(Case(verdict="none (no reference)"), workflow).ran,
                expected_steps(None),
            )
            expect(
                "no live reference",
                self.simulate(Case(verdict="full", artifacts="none"), workflow).ran,
                expected_steps(None),
            )
            broken = self.simulate(Case(missing_library=True), workflow)
            expect("a missing library: the failed step", broken.failed, LIBRARIES_STEP)
            expect("a missing library: the steps", broken.ran, expected_steps("some", LIBRARIES_STEP))
            # A command that fails must end the job red at its own step, whatever a step or the job does about errors.
            for key, label, verdict in failure_rows(workflow["jobs"][JOB]):
                failing = self.simulate(Case(fail=key, verdict=verdict), workflow)
                expect(f"the command {key} fails: the red step", (failing.failed, failing.red), (label, True))
                expect(f"the command {key} fails: the steps", failing.ran, expected_steps(verdict, label))
        except StopIteration:
            pass
        except (ValueError, KeyError) as error:
            problems.append(f"the workflow cannot be run: {error!r}")
        return problems

    def test_should_run_each_step_that_the_job_names_and_no_other(self) -> None:
        assert self.wiring_problems(load_workflow()) == []

    def test_should_fail_the_job_for_a_failure_at_each_step(self) -> None:
        """Each step of the job, `run:` or `uses:`, has a failure in `failure_rows`, so no step can hide a failure."""
        rows = failure_rows(load_workflow()["jobs"][JOB])
        assert {label for _, label, _ in rows} == {label for label, _, _ in STEPS}
        lines = [key for key, _, _ in rows if key.split(":")[0] in WRAPPED_TOOLS]
        assert len(lines) >= 5, f"too few lines of a wrapped tool: {lines}"
        for key, label, verdict in rows:
            with self.subTest(key):
                done = self.simulate(Case(fail=key, verdict=verdict))
                assert (done.failed, done.red) == (label, True)

    def test_should_report_each_wiring_clause_that_a_change_removes(self) -> None:
        base = load_workflow()
        names = [label for label, _, _ in STEPS]
        changes: dict[str, Callable[[dict], None]] = {
            "the pinned Rust setup is another action": step_change(
                SETUP_RUST, lambda s: s.update({"uses": "other/setup-rust@v1"})
            ),
            "the system libraries step runs another action": step_change(
                SYSTEM_DEPS, lambda s: s.update({"uses": "./.github/actions/other"})
            ),
            "the tessdata folder is not exported": replace_in_run(
                'echo "TESSDATA_PREFIX=$tessdata" >> "$GITHUB_ENV"', "true"
            ),
            "the tessdata folder is exported under another name": replace_in_run("TESSDATA_PREFIX=", "TESSDATA="),
            "the encoding detector comes from another file": replace_in_run(
                "python-requirements.txt", "requirements.txt"
            ),
            "the encoding detector leaves the path": replace_in_run(
                'echo "$RUNNER_TEMP/venv/bin" >> "$GITHUB_PATH"', "true"
            ),
            "the compare command ends in true": replace_in_run(
                'corpus-baseline.py run "${args[@]}"', 'corpus-baseline.py run "${args[@]}" || true'
            ),
            "the map test ends in true": replace_in_run(
                "unittest scripts/ci/test_corpus_reach.py", "unittest scripts/ci/test_corpus_reach.py || true"
            ),
            "the job continues on error": lambda job: job.update({"continue-on-error": True}),
            "the steps run without the bash shell": drop_key(("defaults",)),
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
            "the range command is called by its path, past its stub": replace_in_run(
                "git diff -z", f"{shutil.which('git')} diff -z"
            ),
        }
        for name in names:
            changes[f"the step {name} is gone"] = remove_step(name)
        for name in names:
            changes[f"the step {name} continues on error"] = step_change(
                name, lambda s: s.update({"continue-on-error": True})
            )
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

"""Run the shell steps of the corpus-words job of ci-focused-pr.yaml against stubs, and pin the clauses of the job.

The steps run through the shell that GitHub uses (`bash -e -o pipefail`), in a scratch git repository. The stubs stand
for `gh`, `python3` and `scripts/ci/corpus-reach.py`, so each test names the input that decides one clause.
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
from pathlib import Path
from typing import TYPE_CHECKING

import yaml

if TYPE_CHECKING:
    from collections.abc import Callable

WORKFLOW = Path(__file__).parents[2] / ".github" / "workflows" / "ci-focused-pr.yaml"
JOB = "corpus-words"
SELECT_STEP = "Select the documents that the pushed commits reach"
DOWNLOAD_STEP = "Download the reference lists"
RUN_STEP = "Read the documents and compare them with the reference"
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
pathlib.Path(args[args.index("--out") + 1]).write_text("a.txt\\n")
pathlib.Path(args[args.index("--include-out") + 1]).write_text("a.txt\\n")
verdict = os.environ.get("STUB_VERDICT", "some 1")
if verdict != "silent":
    print("SELECT " + verdict)
"""
GH_STUB = """#!/bin/sh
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


class JobShellTests(unittest.TestCase):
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

    def select(
        self, before: str, verdict: str = "some 1", reference: bool = True, head: str | None = None
    ) -> tuple[subprocess.CompletedProcess, dict[str, str]]:
        if head:
            self.git("checkout", "--quiet", head)
        shutil.rmtree(self.repo / "reference", ignore_errors=True)
        if reference:
            (self.repo / "reference").mkdir(exist_ok=True)
            (self.repo / "reference/manifest.tsv").write_text("a.txt\tok\t1\t0\t0\t1\ttext/plain\n", encoding="utf-8")
        out = self.tmp / "github-output"
        out.write_text("", encoding="utf-8")
        env = self.env(BEFORE=before, GITHUB_OUTPUT=str(out), STUB_VERDICT=verdict)
        done = bash(step_of(self.job, SELECT_STEP)["run"], self.repo, env)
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

    def changed(self) -> list[str]:
        return sorted((self.repo / "changed.txt").read_text(encoding="utf-8").split())

    def test_should_check_the_whole_pushed_range_of_commits(self) -> None:
        shas = self.history()
        done, _ = self.select(shas[0], head=shas[2])
        assert done.returncode == 0, done.stderr
        assert self.changed() == ["f2", "f3"]  # c1..c3; the last commit alone would hold f3 only

    def test_should_check_the_last_commit_when_the_push_has_no_known_before(self) -> None:
        shas = self.history()
        for label, before in (("first push", "0" * 40), ("forced push", "a" * 40), ("manual run", "")):
            with self.subTest(label):
                done, _ = self.select(before, head=shas[2])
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
        fields = {"DL_MANIFEST": "a.txt\tok\n", "DL_COMMIT": "abc\n", "GH_TOKEN": "t", **extra}
        env = self.env(GH_REPO="o/r", ARTIFACTS_JSON=str(self.tmp / "artifacts.json"), RUN_ID="14", **fields)
        return bash(step_of(self.job, DOWNLOAD_STEP)["run"], work, env), work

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
        fields = {"GH_TOKEN": "t", "GH_REPO": "o/r", "ARTIFACTS_JSON": str(self.tmp / "artifacts.json"), "RUN_ID": "x"}
        env = self.env(**fields)
        done = bash(step_of(self.job, DOWNLOAD_STEP)["run"], work, env)
        assert done.returncode == 0, done.stderr
        assert "no reference" in done.stdout and not (work / "reference").exists()

    def test_should_fail_when_the_listed_artifact_downloads_empty(self) -> None:
        for field, value in (("DL_MANIFEST", ""), ("DL_COMMIT", "")):
            with self.subTest(field):
                shutil.rmtree(self.tmp / "dl", ignore_errors=True)
                done, _ = self.download(**{field: value})
                assert done.returncode != 0

    def run_step(self, verdict: str, documents: int) -> tuple[subprocess.CompletedProcess, list[str]]:
        work = self.tmp / f"run-{verdict}-{documents}"
        (work / "test_documents").mkdir(parents=True)
        for n in range(documents):
            (work / "test_documents" / f"d{n}.txt").write_text("x\n", encoding="utf-8")
        self.stub("python3", PYTHON_STUB)
        self.stub("nproc", "#!/bin/sh\necho 2\n")
        args_out = work / "args.out"
        env = self.env(VERDICT=verdict, RUNNER_TEMP=str(work / "tmp"), ARGS_OUT=str(args_out))
        done = bash(step_of(self.job, RUN_STEP)["run"], work, env)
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


if __name__ == "__main__":
    unittest.main()

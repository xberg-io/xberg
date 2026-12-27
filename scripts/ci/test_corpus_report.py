"""Exercise `corpus-baseline.py report` through its command line, with a fake extractor and a fake `gh`."""

from __future__ import annotations

import importlib.util
import json
import os
from pathlib import Path
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    import subprocess

SIBLING = Path(__file__).with_name("test_corpus_baseline.py").resolve()

# The fake `gh api`. It appends each call and its JSON input to the file that GH_LOG names, answers a read with an
# empty list (a page of it when the call asks for `--paginate`), a compare with four commits and a commit with its
# date, and answers a write with a new issue whose id differs from its number, as GitHub does.
FAKE_GH = """#!/usr/bin/env python3
import json, os, sys
args = sys.argv[1:]
body = json.loads(sys.stdin.read()) if "--input" in args else None
log = os.environ["GH_LOG"]
count = len(open(log).readlines()) if os.path.exists(log) else 0
open(log, "a").write(json.dumps({"argv": args, "input": body}) + "\\n")
if args[2] == "GET":
    out = {"total_commits": 4} if "/compare/" in args[3] else []
    if "/actions/runs/" in args[3]:
        out = {"created_at": "2026-12-17T23:59:59Z"}
    if "/commits/" in args[3]:
        out = {"commit": {"committer": {"date": "2026-12-17T12:00:00Z"}}}
    out = [out] if "--paginate" in args else out
else:
    out = {"id": 7000 + count, "number": count + 1, "state": "open", "body": (body or {}).get("body", "")}
print(json.dumps(out))
"""


def load_fixture() -> Any:
    spec = importlib.util.spec_from_file_location("test_corpus_baseline_fixture", SIBLING)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


FIXTURE = load_fixture()


class ReportTests(FIXTURE.CheckCase):  # type: ignore[misc]
    """`report` after a word check, with a fake `gh` that records every call and answers like an empty GitHub."""

    def setUp(self) -> None:
        super().setUp()
        bin_dir = self.tmp / "bin"
        bin_dir.mkdir()
        (bin_dir / "gh").write_text(FAKE_GH)
        (bin_dir / "gh").chmod(0o700)
        self.gh_log = self.tmp / "gh.jsonl"
        self.env = {
            "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
            "GH_LOG": str(self.gh_log),
            "GH_TOKEN": "token",
            "GITHUB_REF": "refs/heads/main",
            "GITHUB_EVENT_NAME": "schedule",
        }
        (self.ref / "commit.txt").write_text("b" * 40 + "\n")

    def checked(self, **env: str) -> Path:
        """A word check against the reference; its folder holds `findings.json`."""
        out = self.tmp / "checked"
        code, _ = self.cli(out, "--reference", str(self.ref), "--noise-passes", "1", env=env)
        assert code == (1 if env else 0)
        return out

    def report(self, out: Path, **env: str) -> subprocess.CompletedProcess[str]:
        args = ["--repo", "o/r", "--commit", "a" * 40, "--run-url", "https://example.test/runs/1", "--pause", "0"]
        return FIXTURE.run_full("report", *args, str(out), env={**self.env, **env})

    def calls(self) -> list[dict[str, Any]]:
        lines = self.gh_log.read_text().splitlines() if self.gh_log.exists() else []
        return [json.loads(line) for line in lines]

    def writes(self) -> list[dict[str, Any]]:
        return [c for c in self.calls() if c["argv"][2] != "GET"]

    def test_should_write_one_row_for_each_regressed_document_with_its_type_and_lost_words(self) -> None:
        data = json.loads((self.checked(XBERG_PLANT_LOSS="a.txt") / "findings.json").read_text())
        (row,) = data["rows"]
        assert (row["path"], row["mime"], row["kind"]) == ("a.txt", "text/plain", "lost")
        assert (row["real_words"], row["lost_real"]) == ([["possible", 1]], 1)
        assert data["reference"] == {"commit": "b" * 40}
        assert "a.txt" in data["ok"]

    def test_should_file_one_issue_for_the_group_under_one_epic_and_attach_it(self) -> None:
        done = self.report(self.checked(XBERG_PLANT_LOSS="a.txt", XBERG_PLANT_LOSS_WORDS="2"))
        assert done.returncode == 0, done.stderr
        writes = self.writes()
        filed = [w["input"] for w in writes if w["argv"][2] == "POST" and w["argv"][3].endswith("/issues")]
        titles = [i["title"] for i in filed]
        night = "bug(ci): nightly corpus regressions of 17 Dec 2026"  # the day of the fixed `created_at` of the run
        assert titles == ["bug(ci): word regressions on main", night, "bug(txt): 1 TXT document loses words"]
        assert "- `a.txt`: real: beta, possible" in filed[2]["body"]
        attached = [w for w in writes if w["argv"][3].endswith("/sub_issues")]
        number = {  # the fake gives a new issue the position of its call in the log, counted from one
            c["input"]["title"]: str(at + 1)
            for at, c in enumerate(self.calls())
            if c["argv"][2] == "POST" and c["argv"][3].endswith("/issues")
        }
        parents = [w["argv"][3].split("/")[-2] for w in attached]
        assert parents == [number[titles[0]], number[night]], "the night joins the root, the group joins the night"

    def test_should_file_a_document_that_lost_one_word_that_its_source_holds(self) -> None:
        done = self.report(self.checked(XBERG_PLANT_LOSS="a.txt"))
        filed = [w["input"] for w in self.writes() if w["argv"][2] == "POST" and w["argv"][3].endswith("/issues")]
        assert done.returncode == 0, done.stderr
        assert [i["title"] for i in filed][-1] == "bug(txt): 1 TXT document loses words"
        assert "- `a.txt`: real: possible" in filed[-1]["body"]

    def test_should_file_nothing_for_a_run_with_no_regression(self) -> None:
        done = self.report(self.checked())
        assert (done.returncode, self.writes()) == (0, []), done.stderr
        assert self.calls(), "the report reads the open issues first"

    def test_should_file_nothing_off_main_or_for_a_manual_run_that_rebaselines(self) -> None:
        out = self.checked(XBERG_PLANT_LOSS="a.txt", XBERG_PLANT_LOSS_WORDS="2")
        manual = {"GITHUB_EVENT_NAME": "workflow_dispatch"}
        for env in (
            {"GITHUB_REF": "refs/heads/topic"},
            {**manual, "GITHUB_REF": "refs/heads/topic"},
            {**manual, "REBASELINE": "true"},
        ):
            done = self.report(out, **env)
            assert (done.returncode, "SKIP" in done.stdout, self.calls()) == (0, True, [])
        assert self.report(out).returncode == 0
        assert self.writes(), "the same findings on main are filed"

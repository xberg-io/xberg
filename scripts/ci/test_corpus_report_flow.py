"""Run `corpus-baseline.py report` through a stateful fake `gh`, from the findings of several runs in a row.

The fake of test_corpus_fake_gh.py keeps its issues, comments and sub-issues in a JSON file, so a test can run the
report more than once and read what the forge holds after each run. Nothing here reaches GitHub.
"""

from __future__ import annotations

import hashlib
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from collections import Counter
from pathlib import Path
from typing import Any

SCRIPT = Path(__file__).with_name("corpus-baseline.py").resolve()
FAKE = Path(__file__).with_name("test_corpus_fake_gh.py").resolve()
ID_BASE = 7_000_000_000
# The title rule of the issue template. A bot issue skips the validator, so `report` checks its own titles. ~keep
TITLE = re.compile(r"^(bug|fix|feat|docs|chore|refactor|test|ci|perf|build)(\([a-z0-9._-]+\))?: .{8,}$")
EPIC_TITLE = "fix(ci): word regressions on main"
RUN_TITLE = "fix(ci): the corpus word check"
REF = "1a2b3c4" + "0" * 33
NEWER_REF = "9f8e7d6" + "9" * 33
H1, H2, H3, H4 = ("2b3c4d5" + "1" * 33, "3c4d5e6" + "2" * 33, "4d5e6f7" + "3" * 33, "5e6f708" + "4" * 33)
EPUB = "application/epub+zip"
PDF = "application/pdf"
DOCX = "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
RUN_URL = "https://github.com/o/r/actions/runs/424242"
UNREAD = [{"kind": "UNREAD", "text": "only 1 of 40 documents read ok; at least 90% must"}]


def load_module(name: str, path: Path) -> Any:
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


FIXTURE = load_module("test_corpus_baseline_flow_fixture", Path(__file__).with_name("test_corpus_baseline.py"))


CORPUS = load_module("corpus_baseline_flow_script", SCRIPT)


def row(
    path: str,
    mime: str | None = EPUB,
    kind: str = "lost",
    words: tuple = (("alpha", 2),),
    held: dict[str, int] | None = None,
) -> dict:
    """A finding row, built by the script's own row builder: `words` are the words that count, and `held` the words
    that the document still reads. The reference held both.
    """
    lost = dict(words) if kind == "lost" else {}
    ref = {path: {"mime": mime, "words": 120}}
    want = Counter(held or {}) + Counter(lost)
    back_at = CORPUS.copies_back(want, Counter(), lost, lost)
    built = CORPUS.regression_row(path, ref, {"mime": mime}, kind, lost, back_at)
    return {**built, "reference_commit": REF}


def part(rows: list | tuple = (), ok: list | None = None, ref: str | None = REF, **more: Any) -> dict:
    """The findings.json of one shard."""
    base = {"version": 1, "shard": None, "scope": "all", "run": [], "words_graded": True}
    return {**base, **more, "reference": {"commit": ref}, "ok": list(ok or []), "rows": list(rows)}


def docs(n: int = 3, mime: str = EPUB, ext: str = "epub", **kw: Any) -> list[dict]:
    return [row(f"books/b{i}.{ext}", mime, **kw) for i in range(n)]


def formats(count: int, sizes: tuple[int, ...] = ()) -> list[dict]:
    """One group for each of `count` made-up MIME types; the group k holds `sizes[k]` documents, else one."""
    return [
        row(f"d/f{k:02d}-{j}.ext{k:02d}", f"application/x-fmt{k:02d}")
        for k in range(count)
        for j in range(sizes[k] if k < len(sizes) else 1)
    ]


def link(sha: str) -> str:
    return f"[{sha[:7]}](https://github.com/o/r/commit/{sha})"


def head(commit: str, verdict: str) -> str:
    """The first line of the comment of a change. Every run of these tests is on 17 Dec."""
    return f"**The nightly check of {link(commit)} (17 Dec) finds {verdict}.**"


def totals(before: str, now: str, was: tuple[int, int], are: tuple[int, int]) -> str:
    return "\n".join(
        [
            f"| | {link(before)} | {now[:7]} (17 Dec) |",
            "|---|---|---|",
            f"| Documents that lose words | {was[0]} | **{are[0]}** |",
            f"| Real words lost | {was[1]} | **{are[1]}** |",
        ]
    )


def between(low: str, high: str) -> str:
    return f"[Commits between the two runs](https://github.com/o/r/compare/{low}...{high})"


def table(*rows: tuple[str, str, str]) -> str:
    return "\n".join(["| Document | Before | Now |", "|---|---|---|", *["| " + " | ".join(r) + " |" for r in rows]])


def lost(path: str, count: int, word: str = "alpha") -> dict:
    return row(path, words=((word, count),))


class Reporting:
    """A fake `gh` on the PATH, its state and its call log, and one `report` run on findings."""

    tmp: Path

    def fake_gh(self) -> None:
        (self.tmp / "bin").mkdir()
        gh = self.tmp / "bin" / "gh"
        gh.write_text(f'#!/bin/sh\nexec {sys.executable} {FAKE} "$@"\n')
        gh.chmod(0o755)
        self.state_path = self.tmp / "state.json"
        self.log_path = self.tmp / "calls.jsonl"
        self.log_path.write_text("")
        self.parts = 0

    def state(self) -> dict:
        return json.loads(self.state_path.read_text()) if self.state_path.exists() else {"issues": {}, "parents": {}}

    def seed(self, **changes: Any) -> None:
        self.state_path.write_text(json.dumps({**self.state(), **changes}))

    def add_issue(self, title: str, labels: list[str], body: str = "", **more: Any) -> int:
        state = self.state()
        n = state.get("next", 1)
        issue = {"title": title, "body": body, "state": "open", "labels": labels, "comment_list": [], **more}
        state.setdefault("issues", {})[str(n)] = issue
        state["next"] = n + 1
        self.state_path.write_text(json.dumps(state))
        return n

    def calls(self) -> list[dict]:
        return [json.loads(line) for line in self.log_path.read_text().splitlines() if line]

    def writes(self, since: int = 0) -> list[dict]:
        return [c for c in self.calls()[since:] if c["method"] != "GET"]

    def mark(self) -> int:
        return len(self.calls())

    def creates(self, since: int = 0) -> list[dict]:
        return [c for c in self.writes(since) if c["method"] == "POST" and c["path"] == "/issues"]

    def comments(self, number: int | None = None, since: int = 0) -> list[dict]:
        pattern = r"/issues/\d+/comments" if number is None else f"/issues/{number}/comments"
        return [c for c in self.writes(since) if c["method"] == "POST" and re.fullmatch(pattern, c["path"])]

    def patches(self, number: int, since: int = 0) -> list[dict]:
        return [c for c in self.writes(since) if c["method"] == "PATCH" and c["path"] == f"/issues/{number}"]

    def issue(self, number: int) -> dict:
        return self.state()["issues"][str(number)]

    def listed(self, number: int) -> list[str]:
        """The lines of the collapsed list of full word lists in the body of an issue."""
        return (
            self.issue(number)["body"]
            .split("<details><summary>Full word lists</summary>\n\n", 1)[1]
            .split("\n\n</details>", 1)[0]
            .split("\n")
        )

    def count(self, number: int) -> int:
        found = re.search(r"^\*\*(\d+) \S+ documents? ", self.issue(number)["body"])
        assert found, "the body names the number of documents"
        return int(found[1])

    def by_title(self, start: str) -> list[int]:
        return [int(n) for n, i in self.state()["issues"].items() if i["title"].startswith(start)]

    def epic(self) -> int:
        found = self.by_title(EPIC_TITLE)
        assert len(found) == 1, f"expected one epic, found {found}"
        return found[0]

    def groups(self) -> list[int]:
        found = self.state()["issues"].items()
        return [int(n) for n, i in found if i["title"] != EPIC_TITLE and "<!-- corpus-regression:" in i["body"]]

    def nights(self) -> list[int]:
        """The epics of the night, by their marker."""
        return sorted(int(n) for n, i in self.state()["issues"].items() if NIGHT_MARK in i["body"])

    def group_of(self, mime: str = EPUB) -> int:
        found = [n for n in self.groups() if f"<!-- corpus-regression: {mime} " in self.issue(n)["body"]]
        assert len(found) == 1, f"expected one issue for {mime}, found {found}"
        return found[0]

    def write_part(self, data: dict) -> Path:
        """The folder of one shard: its findings, and the word lists of the run that `_lists` (a run folder) or
        `_words` (path to word counts) give.
        """
        self.parts += 1
        folder = self.tmp / f"part-{self.parts}"
        folder.mkdir()
        lists, words = data.get("_lists"), data.get("_words", {})
        (folder / "findings.json").write_text(json.dumps({k: v for k, v in data.items() if not k.startswith("_")}))
        for name in ("words", "other", "numbers") if lists else ():
            if (Path(lists) / name).is_dir():
                shutil.copytree(Path(lists) / name, folder / name)
        for path, counts in words.items():
            (folder / "words" / path).parent.mkdir(parents=True, exist_ok=True)
            (folder / "words" / f"{path}.tsv").write_text(CORPUS.tsv_of(Counter(counts)), encoding="utf-8")
        return folder

    def environment(
        self, event: str, ref: str, value: str | None = "fake-value", rebaseline: bool = False
    ) -> dict[str, str]:
        env = {k: v for k, v in os.environ.items() if k not in ("GH_TOKEN", "REBASELINE")}
        if rebaseline:
            env["REBASELINE"] = "true"
        env.update(PATH=f"{self.tmp / 'bin'}:{os.environ['PATH']}", FAKE_GH_STATE=str(self.state_path))
        env.update(FAKE_GH_LOG=str(self.log_path), GITHUB_EVENT_NAME=event, GITHUB_REF=ref)
        return {**env, "GH_TOKEN": value} if value else env

    def report(
        self,
        *shards: dict,
        commit: str = H1,
        event: str = "schedule",
        ref: str = "refs/heads/main",
        extra: tuple = (),
        rebaseline: bool = False,
    ) -> subprocess.CompletedProcess[str]:
        folders = [str(self.write_part(d)) for d in shards]
        cmd = [sys.executable, "-I", str(SCRIPT), "report", "--repo", "o/r", "--commit", commit]
        cmd += ["--run-url", RUN_URL, "--pause", "0", *extra, *folders]
        env = self.environment(event, ref, rebaseline=rebaseline)
        return subprocess.run(cmd, capture_output=True, text=True, env=env, check=False)

    def ok(self, *shards: dict, **kw: Any) -> subprocess.CompletedProcess[str]:
        done = self.report(*shards, **kw)
        assert done.returncode == 0, f"rc={done.returncode} stderr={done.stderr.strip()[-300:]}"
        return done


class Base(Reporting, unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="report-flow-"))
        self.addCleanup(shutil.rmtree, self.tmp)
        self.fake_gh()
        self.seed(lineage=[H1, H2, H3, H4])


class FilingTests(Base):
    def test_should_open_one_issue_for_three_documents_of_one_format_under_the_epic(self) -> None:
        self.ok(part(docs(3)))
        creates = self.creates()
        titles = [c["input"]["title"] for c in creates]
        assert sorted(titles) == sorted([EPIC_TITLE, NIGHT17, "fix(epub): 3 EPUB documents lose words"]), titles
        group = next(c for c in creates if c["input"]["title"] not in (EPIC_TITLE, NIGHT17))
        assert TITLE.match(group["input"]["title"])
        assert set(group["input"]["labels"]) == {"bug", "testing", "P1"}
        n, epic, (night,) = self.group_of(), self.epic(), self.nights()
        attach = [c for c in self.writes() if c["path"] == f"/issues/{night}/sub_issues"]
        assert [c["input"]["sub_issue_id"] for c in attach] == [ID_BASE + n * 13], "the id of the issue, not its number"
        assert self.state()["parents"] == {str(n): night, str(night): epic}
        assert set(self.issue(epic)["labels"]) == {"bug", "testing", "epic", "P2"}

    def test_should_write_the_summary_the_table_the_collapsed_lists_the_steps_and_the_marker(self) -> None:
        self.ok(part(docs(3, words=(("alpha", 2), ("beta", 1), ("omega", 4)))))
        body = self.issue(self.group_of())["body"]
        first = body.split("\n\n")[0]
        assert re.fullmatch(
            rf"\*\*3 EPUB documents lose words since \[{H1[:7]}\]\(\S+\) \(17 Dec\)\.\*\* 21 real words are lost\.",
            first,
        ), first
        assert "### " not in body, "the body has no template headings"
        assert "noise" not in body.lower(), "the body names no noise"
        table = [line for line in body.splitlines() if line.startswith("|")]
        assert table[0] == "| Document | Real words lost | Example real words |"
        assert table[2] == "| `books/b0.epub` | 7 | omega, alpha, beta |"
        assert len(table) == 5
        assert "<details><summary>Full word lists</summary>" in body
        assert self.listed(self.group_of())[0] == "- `books/b0.epub`: real: omega ×4, alpha ×2, beta"
        assert "**To reproduce:** build the CLI at " in body
        assert re.search(r"`xberg extract \S*books/b0\.epub .*--config \S+ --format json`", body)
        assert f"<!-- corpus-regression: {EPUB} {H1} -->" in body.splitlines()
        assert REF in body
        assert RUN_URL in body
        assert "corpus-baseline/config.json" in body

    def test_should_show_ten_documents_in_the_table_and_count_the_rest(self) -> None:
        many = [row(f"books/b{i:02d}.epub", words=(("alpha", i + 1),)) for i in range(13)]
        self.ok(part(many))
        body = self.issue(self.group_of())["body"]
        table = [line for line in body.splitlines() if line.startswith("|")]
        assert len(table) == 2 + 10 + 1
        assert table[2].startswith("| `books/b12.epub` | 13 |"), "the worst document comes first"
        assert table[-1] == "| … 3 more | | |"
        assert len(self.listed(self.group_of())) == 13

    def test_should_show_numbers_as_numbers_and_cut_a_long_name_in_the_middle(self) -> None:
        name = "pdf/algebra_topology_differential_calculus_and_optimization_theory_math_deep.pdf"
        self.ok(part([row(name, words=(("04", 10), ("02", 6))), row("pdf/other.pdf", words=(("alpha", 1),))]))
        line = next(x for x in self.issue(self.group_of())["body"].splitlines() if x.startswith("| `pdf/alg"))
        assert "…" in line
        assert line.endswith("| 16 | numbers 04, 02 |")

    def test_should_change_nothing_for_the_same_loss_on_the_next_run(self) -> None:
        self.ok(part(docs(3)))
        n, before = self.group_of(), self.issue(self.group_of())
        at = self.mark()
        self.ok(part(docs(3)), commit=H2)
        assert self.creates(at) == []
        assert self.comments(since=at) == []
        assert self.patches(n, at) == []
        assert self.issue(n) == before

    @staticmethod
    def rows_that_do_not_fit() -> list[dict]:
        """100 documents whose word lists do not all fit in the state of one body."""

        def words(k: int) -> tuple:
            return tuple((hashlib.sha256(f"{k}-{j}".encode()).hexdigest()[:12], 1 + j % 3) for j in range(45))

        return [row(f"books/document-{k:03d}.epub", words=words(k)) for k in range(100)]

    def cut_of(self, number: int) -> list[str]:
        return CORPUS.decode_state(self.issue(number)["body"])["cut"]

    def test_should_drop_a_recovered_document_from_the_list_of_the_word_lists_left_out(self) -> None:
        many = self.rows_that_do_not_fit()
        self.ok(part(many))
        n = self.group_of()
        gone = self.cut_of(n)[0]
        self.ok(part([r for r in many if r["path"] != gone], ok=[gone]), commit=H2)
        docs_left = CORPUS.decode_state(self.issue(n)["body"])["docs"]
        assert gone not in docs_left, "the control: the document left the group"
        assert self.cut_of(n), "the control: the state still leaves lists out"
        assert set(self.cut_of(n)) <= set(docs_left)

    def test_should_remember_a_word_list_left_out_when_a_run_does_not_read_the_document(self) -> None:
        """The second run rewrites the body for another document; the third reads all with the loss of the second."""
        many = self.rows_that_do_not_fit()
        self.ok(part(many))
        n = self.group_of()
        unread = self.cut_of(n)[0]
        changed = next(k for k, r in enumerate(many) if r["path"] not in self.cut_of(n))
        many[changed] = row(many[changed]["path"], words=(("omega", 4),))
        at = self.mark()
        self.ok(part([r for r in many if r["path"] != unread]), commit=H2)
        assert len(self.patches(n, at)) == 1, "the control: the second run wrote the body"
        assert unread in self.cut_of(n)
        at = self.mark()
        self.ok(part(many), commit=H3)
        assert self.patches(n, at) == []

    def test_should_change_nothing_for_the_same_loss_when_the_body_leaves_word_lists_out(self) -> None:
        """A body that leaves the word lists of its largest documents out to fit is no change on the next run.

        Each document lists all its lost words (fewer than a row holds), and the words do not compress, so the state
        must leave lists out.
        """
        many = self.rows_that_do_not_fit()
        self.ok(part(many))
        n, before = self.group_of(), self.issue(self.group_of())
        state = CORPUS.decode_state(before["body"])
        kept = len(state["back"])
        assert 0 < kept < 100, f"the body must keep some word lists and leave some out: {kept}"
        at = self.mark()
        self.ok(part(many), commit=H2)
        assert self.patches(n, at) == []
        assert self.comments(since=at) == []
        assert self.issue(n) == before

    def test_should_comment_and_rewrite_the_body_when_a_document_loses_more(self) -> None:
        self.ok(part(docs(3)))
        n = self.group_of()
        worse = docs(3)
        worse[1] = row("books/b1.epub", words=(("alpha", 2), ("omega", 4)))
        at = self.mark()
        self.ok(part(worse), commit=H2)
        got = self.comments(n, at)
        assert len(got) == 1
        assert len(self.comments(since=at)) == 1
        assert self.creates(at) == []
        assert got[0]["input"]["body"] == "\n\n".join(
            [
                head(H2, "more lost words in the same 3 documents"),
                totals(H1, H2, (3, 6), (3, 10)),
                between(H1, H2),
                "### Worse: 1 document",
                table(("`b1.epub`", "2", "**6**")),
                "The other 2 documents did not change. The issue text has the full word lists.",
            ]
        )
        assert len(self.patches(n, at)) == 1
        assert "omega ×4" in self.issue(n)["body"], "the body lists the new loss"
        assert "The trend is worse: 1 got worse at" in self.issue(n)["body"]
        assert self.issue(n)["state"] == "open"

    def test_should_open_its_own_issue_for_a_document_that_breaks_later(self) -> None:
        self.ok(part(docs(3)))
        old = self.group_of()
        at = self.mark()
        self.ok(part([*docs(3), row("books/late.epub")]), commit=H2)
        assert self.comments(old, at) == []
        fresh = [n for n in self.groups() if n != old]
        assert len(fresh) == 1
        assert self.issue(fresh[0])["title"] == "fix(epub): 1 EPUB document loses words"

    def test_should_close_a_recovered_group_with_the_range_of_the_fixing_commits(self) -> None:
        group = docs(3)
        self.ok(part(group))
        n = self.group_of()
        at = self.mark()
        self.ok(part([], ok=[d["path"] for d in group]), commit=H2)
        got = self.comments(n, at)
        assert len(got) == 1
        assert f"compare/{H1}...{H2}" in got[0]["input"]["body"]
        assert (self.issue(n)["state"], self.issue(n)["state_reason"]) == ("closed", "completed")
        assert self.issue(self.epic())["state"] == "open"

    def test_should_start_the_range_of_a_close_at_the_run_before_it_and_not_at_the_first_red_commit(self) -> None:
        group = docs(2)
        self.ok(part(group))
        self.ok(part(group), commit=H2)
        n = self.group_of()
        at = self.mark()
        self.ok(part([], ok=[d["path"] for d in group]), commit=H3)
        text = self.comments(n, at)[0]["input"]["body"]
        assert f"compare/{H2}...{H3}" in text, text
        assert H1 not in text
        assert f"after {H2[:7]}" in text

    def test_should_list_the_documents_that_recovered_and_keep_the_issue_open(self) -> None:
        group = docs(3)
        self.ok(part(group))
        n = self.group_of()
        at = self.mark()
        self.ok(part(group[:1], ok=[d["path"] for d in group[1:]]), commit=H2)
        got = self.comments(n, at)
        assert len(got) == 1
        text = got[0]["input"]["body"]
        assert text == "\n\n".join(
            [
                head(H2, "fewer lost words in fewer documents"),
                totals(H1, H2, (3, 6), (1, 2)),
                between(H1, H2),
                "### No lost word left: 2 documents",
                "- `b1.epub` (2 before)\n- `b2.epub` (2 before)",
                "The other 1 document did not change. The issue text has the full word lists.",
            ]
        )
        assert "alpha" not in text, "a note names no lost word"
        assert "The trend is better: 2 documents recovered at" in self.issue(n)["body"]
        assert self.issue(n)["state"] == "open"

    def test_should_close_a_group_when_its_documents_now_lose_only_words_that_no_reading_holds(self) -> None:
        group = docs(2)
        self.ok(part(group))
        n = self.group_of()
        self.ok(part([], ok=[d["path"] for d in group]), commit=H2)
        assert self.issue(n)["state"] == "closed", "the grading counts no word of these documents, so none is lost"

    def test_should_open_ten_issues_for_twelve_groups_and_list_two_on_the_epic(self) -> None:
        self.ok(part(formats(12)))
        groups = self.groups()
        assert len(groups) == 10
        assert len(self.state()["parents"]) == 11, "ten groups under the night, the night under the root"
        body = self.issue(self.epic())["body"]
        assert all(f"application/x-fmt{k}" in body for k in (10, 11)), "the epic lists the groups not filed yet"
        assert all(f"#{n}" in body for n in groups)

    def test_should_file_the_groups_past_the_limit_on_a_later_run(self) -> None:
        self.ok(part(formats(12)))
        at = self.mark()
        self.ok(part(formats(12)), commit=H2)
        assert len(self.creates(at)) == 2
        assert len(self.groups()) == 12

    def test_should_file_every_type_when_one_group_is_too_large_for_the_issue_body(self) -> None:
        def large(k: int) -> dict:
            path = f"pdf/document-{k:04d}.pdf"
            words = tuple((hashlib.sha256(f"{path} {n}".encode()).hexdigest()[:8], 1) for n in range(60))
            return row(path, PDF, words=words)

        self.ok(part([*(large(k) for k in range(700)), row("epub/one.epub")]))
        titles = [i["title"] for i in self.state()["issues"].values()]
        assert "fix(pdf): 700 PDF documents lose words" in titles, titles
        assert "fix(epub): 1 EPUB document loses words" in titles, titles
        pdf_issue = next(i for i in self.state()["issues"].values() if i["title"].startswith("fix(pdf):"))
        assert len(pdf_issue["body"]) < 65_536
        assert "`corpus-findings-part-*` artifacts" in pdf_issue["body"]

    def test_should_file_the_largest_groups_first_when_a_limit_cuts_the_rest(self) -> None:
        self.ok(part(formats(4, sizes=(1, 3, 2, 1))), extra=("--limit", "2"))
        mimes = sorted(re.search(r"corpus-regression: (\S+) ", self.issue(n)["body"])[1] for n in self.groups())
        assert mimes == ["application/x-fmt01", "application/x-fmt02"], mimes
        body = self.issue(self.epic())["body"]
        assert "application/x-fmt00, 1 documents" in body
        assert "application/x-fmt03, 1 documents" in body

    def test_should_file_ten_issues_without_a_flag_and_the_flag_changes_it(self) -> None:
        self.ok(part(formats(5)), extra=("--limit", "3"))
        assert len(self.groups()) == 3

    def test_should_file_nothing_for_a_loss_that_the_ledger_accepts(self) -> None:
        self.ok(part([], ok=["a.txt", "dir/b.txt"]))
        assert self.writes() == []

    def test_should_comment_once_on_a_recovery_and_add_nothing_on_a_later_clean_run(self) -> None:
        self.ok(part(docs(1)))
        at = self.mark()
        self.ok(part([], ok=["books/b0.epub"]), commit=H2)
        self.ok(part([], ok=["books/b0.epub"]), commit=H3)
        assert self.creates(at) == []
        assert len(self.comments(since=at)) == 1


class NoteTests(Base):
    """The comment of a change."""

    def note_of(self, before: list[dict], after: list[dict], ok: list[str] | None = None, **more: Any) -> str:
        self.ok(part(before))
        n = self.group_of()
        at = self.mark()
        self.ok(part(after, ok=ok, **more), commit=H2)
        (note,) = self.comments(n, at)
        return note["input"]["body"]

    def open_issue(self, counts: dict[str, int | None]) -> int:
        """An issue as the open ones are stored today (read from #5028 and #5097): counts, and no run of them."""
        rows = [lost(p, c or 1) for p, c in counts.items()]
        state = {
            "mime": EPUB,
            "ref": REF,
            "red": H1,
            "between": 3,
            "night": "2026-12-16",
            "since": "2026-12-16",
            "docs": {r["path"]: "lost" for r in rows},
            "rows": {r["path"]: CORPUS.row_digest(r) for r in rows},
            "counts": {r["path"]: None if counts[r["path"]] is None else CORPUS.row_counts(r) for r in rows},
            "back": CORPUS.back_of(rows),
            "cut": [],
            "trend": None,
            "unread": {},
            "oracle": 1,
        }
        body = (
            f"<!-- corpus-regression: {EPUB} {H1} -->\n<!-- corpus-regression-state: {CORPUS.encode_state(state)} -->\n"
        )
        return self.add_issue(f"bug(epub): {len(rows)} EPUB documents lose words", ["bug", "testing"], body)

    def note_on(self, n: int, after: list[dict], **more: Any) -> str:
        at = self.mark()
        self.ok(part(after, **more), commit=H2)
        (note,) = self.comments(n, at)
        return note["input"]["body"]

    def test_should_say_worse_with_both_counts_for_an_issue_that_records_no_run(self) -> None:
        n = self.open_issue({"books/w1.epub": 2, "books/b1.epub": 8, "books/g1.epub": 5})
        after = [lost("books/w1.epub", 241), lost("books/b1.epub", 6)]
        assert self.note_on(n, after, ok=["books/g1.epub"]) == "\n\n".join(
            [
                head(H2, "more lost words in fewer documents"),
                (
                    f"| | Before | {H2[:7]} (17 Dec) |\n|---|---|---|\n"
                    "| Documents that lose words | 3 | **2** |\n| Real words lost | 15 | **247** |"
                ),
                "The earlier counts can come from different runs.",
                "### Worse: 1 document",
                table(("`w1.epub`", "2", "**241**")),
                "### Better, but words are still lost: 1 document",
                table(("`b1.epub`", "8", "**6**")),
                "### No lost word left: 1 document",
                "- `g1.epub` (5 before)",
                "The issue text has the full word lists.",
            ]
        )

    def test_should_say_fewer_with_both_counts_for_an_issue_that_records_no_run(self) -> None:
        n = self.open_issue({"books/b0.epub": 9, "books/b1.epub": 8})
        text = self.note_on(n, [lost("books/b0.epub", 3), row("books/b1.epub", kind="fails")])
        assert head(H2, "fewer lost words, and 1 document that it could not read") in text
        assert "| Real words lost | 9 | **3** |" in text
        assert table(("`b1.epub`", "8", "fails to read")) in text
        assert table(("`b0.epub`", "9", "**3**")) in text
        assert "compare/" not in text

    def test_should_say_that_only_a_document_with_no_stored_count_has_no_earlier_count(self) -> None:
        n = self.open_issue({"books/b0.epub": 2, "books/b1.epub": None})
        text = self.note_on(n, [lost("books/b0.epub", 4), lost("books/b1.epub", 7)])
        assert table(("`b0.epub`", "2", "**4**")) in text
        assert "### Changed, with no earlier count: 1 document\n\n- `b1.epub` (7 now)" in text
        assert "1 document has no recorded count, so the word totals leave it out." in text

    def test_should_keep_the_run_of_a_count_that_a_failed_read_hid(self) -> None:
        self.ok(part([lost("books/b0.epub", 2)]))
        n = self.group_of()
        self.ok(part([row("books/b0.epub", kind="fails")]), commit=H2)
        self.ok(part([], ok=["books/b0.epub"], words_graded=False), commit=H3)
        at = self.mark()
        self.ok(part([lost("books/b0.epub", 5)]), commit=H4)
        (note,) = self.comments(n, at)
        text = note["input"]["body"]
        assert f"| | {link(H1)} | {H4[:7]} (17 Dec) |" in text
        assert between(H1, H4) in text

    def test_should_leave_a_document_that_no_row_and_no_ok_list_names_out_of_both_totals(self) -> None:
        # what the grading writes for a removed document that the ledger accepts: nothing at all ~keep
        self.ok(part([lost("books/b0.epub", 2), lost("books/b1.epub", 8)]))
        n = self.group_of()
        at = self.mark()
        self.ok(part([lost("books/b0.epub", 6)], ok=[]), commit=H2)
        (note,) = self.comments(n, at)
        text = note["input"]["body"]
        assert totals(H1, H2, (1, 2), (1, 6)) in text
        assert "1 document was not read in one of the two runs, so it is in neither column." in text

    def test_should_name_no_run_after_an_older_reporter_wrote_other_counts(self) -> None:
        self.ok(part([lost("books/b0.epub", 2)]))
        n = self.group_of()
        # an older reporter writes its counts and keeps each key that it does not know ~keep
        state = CORPUS.decode_state(self.issue(n)["body"])
        state["counts"]["books/b0.epub"][0] = 5
        issues = self.state()["issues"]
        body = issues[str(n)]["body"]
        mark = CORPUS.STATE_MARK.search(body)
        issues[str(n)]["body"] = body[: mark.start(1)] + CORPUS.encode_state(state) + body[mark.end(1) :]
        self.seed(issues=issues)
        at = self.mark()
        self.ok(part([lost("books/b0.epub", 9)]), commit=H3)
        (note,) = self.comments(n, at)
        text = note["input"]["body"]
        assert f"| | Before | {H3[:7]} (17 Dec) |" in text
        assert "compare/" not in text

    def test_should_name_no_run_when_a_document_left_the_group_beside_one_not_read(self) -> None:
        self.ok(part([lost("books/b0.epub", 2), lost("books/b1.epub", 8), lost("books/b2.epub", 5)]))
        n = self.group_of()
        self.ok(part([lost("books/b0.epub", 2)], ok=["books/b2.epub"]), commit=H2)
        at = self.mark()
        self.ok(part([lost("books/b0.epub", 6), lost("books/b1.epub", 8)]), commit=H3)
        (note,) = self.comments(n, at)
        text = note["input"]["body"]
        assert f"| | Before | {H3[:7]} (17 Dec) |" in text
        assert "compare/" not in text

    def test_should_say_neither_more_nor_fewer_when_no_document_has_a_count_from_both_runs(self) -> None:
        n = self.open_issue({"books/b0.epub": None, "books/b1.epub": None})
        assert self.note_on(n, [lost("books/b0.epub", 3)], ok=[]) == "\n\n".join(
            [
                head(H2, "a change"),
                f"| | {H2[:7]} (17 Dec) |\n|---|---|\n| Documents that lose words | **2** |\n| Real words lost | **3** |",
                "1 document in the column was not read in this run and keeps what an earlier run found.",
                "1 document has no recorded count, so the word totals leave it out.",
                "### Changed, with no earlier count: 1 document",
                "- `b0.epub` (3 now)",
                (
                    "No document has a count from both runs, so this comment compares none. "
                    "The issue text has the full word lists."
                ),
            ]
        )

    def test_should_say_how_many_documents_of_the_one_column_were_not_read(self) -> None:
        n = self.open_issue({"books/a.epub": None, "books/b.epub": 8})
        text = self.note_on(n, [lost("books/a.epub", 3)], ok=[])
        assert "| Real words lost | **11** |" in text
        assert "\n\n1 document in the column was not read in this run and keeps what an earlier run found.\n\n" in text

    def test_should_say_nothing_of_unread_documents_when_the_run_read_every_document(self) -> None:
        n = self.open_issue({"books/a.epub": None, "books/b.epub": None})
        text = self.note_on(n, [lost("books/a.epub", 3), lost("books/b.epub", 8)])
        assert "| Real words lost | **11** |" in text
        assert "not read in this run" not in text

    def test_should_call_the_words_unknown_when_no_document_that_loses_words_has_a_count(self) -> None:
        n = self.open_issue({"books/b0.epub": None, "books/b1.epub": None})
        text = self.note_on(n, [row("books/b0.epub", kind="fails")], ok=[])
        assert "| Real words lost | **unknown** |" in text
        assert "compare/" not in text

    def test_should_show_no_zero_totals_for_a_group_whose_documents_all_fail_to_read(self) -> None:
        self.ok(part([lost("books/b0.epub", 2)]))
        n = self.group_of()
        at = self.mark()
        self.ok(part([row("books/b0.epub", kind="fails")]), commit=H2)
        self.ok(part([lost("books/b0.epub", 4)]), commit=H3)
        failed, again = (c["input"]["body"] for c in self.comments(n, at))
        assert failed.startswith(head(H2, "1 document that it could not read"))
        assert "Real words lost" not in failed and "compare/" not in failed
        assert table(("`b0.epub`", "2", "fails to read")) in failed
        assert f"| | {H3[:7]} (17 Dec) |\n|---|---|\n" in again
        assert "| Real words lost | **4** |" in again
        assert "neither column" not in failed + again

    def test_should_write_one_heading_for_each_kind_of_change(self) -> None:
        before = [lost(f"books/{name}.epub", count) for name, count in (("w1", 2), ("w2", 7), ("b1", 19), ("g1", 5))]
        before += [lost("books/s1.epub", 2), lost("books/u1.epub", 3)]
        after = [lost("books/w1.epub", 241), lost("books/w2.epub", 66), lost("books/b1.epub", 6)]
        after += [lost("books/s1.epub", 2, "omega"), lost("books/u1.epub", 3)]
        assert self.note_of(before, after, ok=["books/g1.epub"]) == "\n\n".join(
            [
                head(H2, "more lost words in fewer documents"),
                totals(H1, H2, (6, 38), (5, 318)),
                between(H1, H2),
                "### Worse: 2 documents",
                table(("`w1.epub`", "2", "**241**"), ("`w2.epub`", "7", "**66**")),
                "### Better, but words are still lost: 1 document",
                table(("`b1.epub`", "19", "**6**")),
                "### No lost word left: 1 document",
                "- `g1.epub` (5 before)",
                "### Same count, other words: 1 document",
                "- `s1.epub` (2)",
                "The other 1 document did not change. The issue text has the full word lists.",
            ]
        )

    def test_should_write_no_before_column_and_claim_no_comparison_for_a_group_of_the_old_form(self) -> None:
        old = {
            "mime": EPUB,
            "ref": REF,
            "red": H1,
            "between": 3,
            "night": "2026-12-16",
            "docs": {"books/b0.epub": "lost", "books/b1.epub": "lost"},
            "rows": {"books/b0.epub": "old", "books/b1.epub": "old"},
        }
        body = (
            f"<!-- corpus-regression: {EPUB} {H1} -->\n<!-- corpus-regression-state: {CORPUS.encode_state(old)} -->\n"
        )
        n = self.add_issue("bug(epub): 2 documents lose words since 2b3c4d5", ["bug", "testing"], body)
        at = self.mark()
        self.ok(part([lost("books/b0.epub", 5)], ok=["books/b1.epub"]), commit=H2)
        (note,) = self.comments(n, at)
        text = note["input"]["body"]
        assert text == "\n\n".join(
            [
                head(H2, "1 document with no lost word left"),
                f"| | {H2[:7]} (17 Dec) |\n|---|---|\n| Documents that lose words | **1** |\n| Real words lost | **5** |",
                "### No lost word left: 1 document",
                "- `b1.epub`",
                (
                    "The earlier counts of this issue were not recorded, so this comment compares none. "
                    "The issue text has the full word lists."
                ),
            ]
        )

    def test_should_say_that_a_document_could_not_be_read_and_keep_it_out_of_the_word_totals(self) -> None:
        before = [lost("books/b0.epub", 2), lost("books/b1.epub", 8)]
        failed = row("books/b1.epub", kind="fails")
        assert self.note_of(before, [before[0], failed]) == "\n\n".join(
            [
                head(H2, "the same number of lost words, and 1 document that it could not read"),
                totals(H1, H2, (1, 2), (1, 2)),
                "1 document was not read in one of the two runs, so it is in neither column.",
                between(H1, H2),
                "### Could not be read: 1 document",
                table(("`b1.epub`", "8", "fails to read")),
                "The other 1 document did not change. The issue text has the full word lists.",
            ]
        )

    def test_should_say_that_a_document_is_read_again_and_loses_words(self) -> None:
        group = [lost("books/b0.epub", 2), lost("books/b1.epub", 8)]
        self.ok(part(group))
        n = self.group_of()
        self.ok(part([group[0], row("books/b1.epub", kind="timeout")]), commit=H2)
        at = self.mark()
        self.ok(part([group[0], lost("books/b1.epub", 9)]), commit=H3)
        (note,) = self.comments(n, at)
        text = note["input"]["body"]
        assert "### Read again, and words are lost: 1 document\n\n" + table(("`b1.epub`", "times out", "**9**")) in text
        assert totals(H1, H3, (1, 2), (1, 2)).replace(link(H1), "Before") in text
        assert "compare/" not in text
        assert "### Worse" not in text

    def test_should_show_ten_rows_of_a_table_and_count_the_rest(self) -> None:
        before = [lost(f"books/b{i:02d}.epub", 1) for i in range(14)]
        after = [lost(f"books/b{i:02d}.epub", 20 + i) for i in range(14)]
        text = self.note_of(before, after)
        rows = [line for line in text.splitlines() if line.startswith("| `")]
        assert len(rows) == 10
        assert rows[0] == "| `b13.epub` | 1 | **33** |", "the worst document comes first"
        assert "\n| … 4 more | | |\n" in text
        assert "The other" not in text

    def test_should_keep_two_documents_with_one_file_name_apart(self) -> None:
        long = "a_very_long_file_name_that_the_table_cuts_in_the_middle.epub"
        paths = ["first/report.epub", "second/report.epub", f"first/{long}", f"second/{long}"]
        text = self.note_of([lost(p, 1) for p in paths], [lost(p, 2) for p in paths])
        cells = [line.split("|")[1].strip() for line in text.splitlines() if line.startswith("| `")]
        assert len(set(cells)) == 4, cells
        assert "`first/report.epub`" in cells and "`second/report.epub`" in cells

    def test_should_keep_a_table_whole_for_a_name_with_a_bar_and_a_backtick(self) -> None:
        text = self.note_of([lost("books/a|b`c.epub", 1)], [lost("books/a|b`c.epub", 2)])
        assert "| ``a\\|b`c.epub`` | 1 | **2** |" in text

    def test_should_name_the_push_run_that_counted_the_words_and_not_the_last_checked_commit(self) -> None:
        clean = row("other/a.pdf", PDF)
        self.ok(part([clean]))
        self.ok(part([lost("books/b0.epub", 2), lost("books/b1.epub", 8)]), commit=H2, event="push")
        n = self.group_of()
        at = self.mark()
        self.ok(part([clean, lost("books/b0.epub", 5), lost("books/b1.epub", 8)]), commit=H3)
        (note,) = self.comments(n, at)
        text = note["input"]["body"]
        assert totals(H2, H3, (2, 10), (2, 13)) in text
        assert between(H2, H3) in text
        assert link(H1) not in text
        assert "different runs" not in text

    def test_should_keep_the_run_of_the_counts_when_a_later_run_reads_the_same_words(self) -> None:
        group = [lost("books/b0.epub", 2), lost("books/b1.epub", 8)]
        self.ok(part(group))
        n = self.group_of()
        self.ok(part(group), commit=H2)
        at = self.mark()
        self.ok(part([lost("books/b0.epub", 5), group[1]]), commit=H3)
        (note,) = self.comments(n, at)
        assert totals(H1, H3, (2, 10), (2, 13)) in note["input"]["body"]

    def test_should_name_the_earlier_run_after_a_nightly_that_graded_no_word(self) -> None:
        group = [lost("books/b0.epub", 2), lost("books/b1.epub", 8)]
        self.ok(part(group))
        n = self.group_of()
        self.ok(part([], words_graded=False), commit=H2)
        at = self.mark()
        self.ok(part([lost("books/b0.epub", 5), group[1]]), commit=H3)
        (note,) = self.comments(n, at)
        text = note["input"]["body"]
        assert f"| | {link(H1)} | {H3[:7]} (17 Dec) |" in text
        assert between(H1, H3) in text

    def test_should_name_no_run_after_a_run_that_graded_no_word_could_not_read_a_document(self) -> None:
        group = [lost("books/b0.epub", 2), lost("books/b1.epub", 8)]
        self.ok(part(group))
        n = self.group_of()
        self.ok(part([row("books/b1.epub", kind="fails")], words_graded=False), commit=H2)
        at = self.mark()
        self.ok(part([lost("books/b0.epub", 5), group[1]]), commit=H3)
        (note,) = self.comments(n, at)
        text = note["input"]["body"]
        assert f"| | Before | {H3[:7]} (17 Dec) |" in text
        assert "compare/" not in text

    def test_should_name_no_run_when_the_counts_of_an_issue_come_from_two_runs(self) -> None:
        self.ok(part([lost("books/b0.epub", 2), lost("books/b1.epub", 8)]))
        n = self.group_of()
        # b1 is not read at all, so the issue keeps its count of H1 beside the count of H2 for b0 ~keep
        self.ok(part([lost("books/b0.epub", 5)], ok=[]), commit=H2)
        at = self.mark()
        self.ok(part([lost("books/b0.epub", 6), lost("books/b1.epub", 8)]), commit=H3)
        (note,) = self.comments(n, at)
        text = note["input"]["body"]
        assert f"| | Before | {H3[:7]} (17 Dec) |" in text
        assert "| Real words lost | 13 | **14** |" in text
        assert "**\n\n| | Before |" in text and "|\n\nThe earlier counts can come from different runs.\n\n" in text
        assert "compare/" not in text

    def test_should_say_that_a_document_has_no_recorded_count_and_leave_it_out_of_the_word_totals(self) -> None:
        old = {
            "mime": EPUB,
            "ref": REF,
            "red": H1,
            "between": 3,
            "night": "2026-12-16",
            "docs": {"books/b0.epub": "lost", "books/b1.epub": "lost"},
            "rows": {"books/b0.epub": "old", "books/b1.epub": "old"},
        }
        body = (
            f"<!-- corpus-regression: {EPUB} {H1} -->\n<!-- corpus-regression-state: {CORPUS.encode_state(old)} -->\n"
        )
        n = self.add_issue("bug(epub): 2 documents lose words since 2b3c4d5", ["bug", "testing"], body)
        self.ok(part([lost("books/b0.epub", 5)]), commit=H2)
        at = self.mark()
        self.ok(part([lost("books/b0.epub", 5), lost("books/b1.epub", 7)]), commit=H3)
        (note,) = self.comments(n, at)
        text = note["input"]["body"]
        assert "1 document has no recorded count, so the word totals leave it out." in text
        assert "| Real words lost | 5 | **5** |" in text
        assert "### Changed, with no earlier count: 1 document\n\n- `b1.epub` (7 now)" in text

    def test_should_compare_nothing_in_the_note_of_a_run_that_graded_no_word(self) -> None:
        group = [lost("books/b0.epub", 2), lost("books/b1.epub", 8)]
        self.ok(part(group))
        n = self.group_of()
        at = self.mark()
        self.ok(part([row("books/b1.epub", kind="fails")], words_graded=False), commit=H2)
        (note,) = self.comments(n, at)
        text = note["input"]["body"]
        assert head(H2, "1 document that it could not read") in text
        assert f"| | {H2[:7]} (17 Dec) |\n|---|---|\n" in text
        assert "compare/" not in text
        assert "This run compared no words." in text

    def test_should_read_no_comment_of_an_issue(self) -> None:
        self.note_of([lost("books/b0.epub", 1)], [lost("books/b0.epub", 2)])
        assert [c for c in self.calls() if c["method"] == "GET" and "comments" in c["path"]] == []


class PartialRunTests(Base):
    """A post-push run reads a subset of the documents; a group that it did not read stays as it was."""

    def test_should_not_touch_a_group_whose_documents_the_run_did_not_read(self) -> None:
        self.ok(part(docs(3), ok=["z/ok1.epub", "z/ok2.epub"]))
        n, before = self.group_of(), self.issue(self.group_of())
        at = self.mark()
        self.ok(part([], ok=["z/ok1.epub", "z/ok2.epub"], scope="only"), commit=H2, event="push")
        assert self.comments(since=at) == []
        assert self.patches(n, at) == []
        assert self.issue(n) == before

    def test_should_not_comment_on_the_next_nightly_run_for_the_same_loss_after_a_subset_run(self) -> None:
        unrelated = ["z/ok1.epub", "z/ok2.epub"]
        self.ok(part(docs(3), ok=unrelated))
        self.ok(part([], ok=unrelated, scope="only"), commit=H2, event="push")
        self.ok(part([], ok=unrelated, scope="only"), commit=H3, event="push")
        at = self.mark()
        self.ok(part(docs(3), ok=unrelated), commit=H4)
        assert self.comments(since=at) == []
        assert [c["path"] for c in self.writes(at) if c["path"] != f"/issues/{self.epic()}"] == []

    def test_should_never_count_a_document_that_the_run_did_not_read_as_recovered(self) -> None:
        self.ok(part(docs(3)))
        n = self.group_of()
        at = self.mark()
        self.ok(part([], ok=["books/b0.epub"]), commit=H2)
        assert self.issue(n)["state"] == "open"
        got = self.comments(n, at)
        assert len(got) == 1
        assert "### No lost word left: 1 document\n\n- `b0.epub` (2 before)\n\n" in got[0]["input"]["body"]
        assert "b1.epub" not in got[0]["input"]["body"]

    def test_should_keep_the_state_of_the_unread_documents_when_a_subset_run_changes_one(self) -> None:
        self.ok(part(docs(3)))
        n = self.group_of()
        worse = row("books/b0.epub", words=(("alpha", 2), ("omega", 4)))
        self.ok(part([worse], ok=[]), commit=H2)
        at = self.mark()
        self.ok(part([worse, *docs(3)[1:]]), commit=H3)
        assert self.comments(n, at) == [], "the unread documents had no change in the run between"
        assert self.creates(at) == [], "the unread documents still belong to the group"
        assert self.issue(n)["state"] == "open"

    def test_should_keep_the_group_open_when_the_one_document_of_a_later_subset_run_recovers(self) -> None:
        n, _ = self.worse_in_a_subset_run()
        at = self.mark()
        self.ok(part([], ok=["books/b0.epub"], scope="only"), commit=H3, event="push")
        assert self.issue(n)["state"] == "open", "b1 and b2 were not read"
        assert self.creates(at) == []

    def worse_in_a_subset_run(self) -> tuple[int, dict]:
        """Three documents lose words; a post-push run reads the first one alone, and it loses more."""
        self.ok(part(docs(3)))
        worse = row("books/b0.epub", words=(("alpha", 2), ("omega", 4)))
        self.ok(part([worse], ok=[]), commit=H2)
        return self.group_of(), worse

    def test_should_list_every_document_of_the_group_after_a_subset_run_changes_one(self) -> None:
        n, _ = self.worse_in_a_subset_run()
        assert self.count(n) == 3
        assert self.listed(n) == [
            "- `books/b0.epub`: real: omega ×4, alpha ×2",
            "- `books/b1.epub`: real: alpha ×2",
            "- `books/b2.epub`: real: alpha ×2",
        ]
        assert "xberg extract test_documents/books/b0.epub " in self.issue(n)["body"]

    def test_should_keep_the_whole_list_through_the_nightly_runs_that_follow_a_subset_run(self) -> None:
        n, worse = self.worse_in_a_subset_run()
        at = self.mark()
        self.ok(part([worse, *docs(3)[1:]]), commit=H3)
        self.ok(part([worse, *docs(3)[1:]]), commit=H4)
        assert len(self.listed(n)) == 3
        assert self.count(n) == 3
        assert self.patches(n, at) == []

    def test_should_list_the_documents_that_remain_when_a_subset_run_reads_one_recovered(self) -> None:
        self.ok(part(docs(3)))
        n = self.group_of()
        self.ok(part([], ok=["books/b0.epub"]), commit=H2)
        assert self.issue(n)["state"] == "open"
        assert self.count(n) == 2
        assert self.listed(n) == [
            "- `books/b1.epub`: real: alpha ×2",
            "- `books/b2.epub`: real: alpha ×2",
        ]
        assert "xberg extract test_documents/books/b1.epub " in self.issue(n)["body"], "the first document that is left"

    def test_should_keep_the_line_of_an_unread_document_whose_path_ends_a_longer_path(self) -> None:
        self.ok(part([row("b.epub"), row("x/b.epub")]))
        n = self.group_of()
        worse = row("x/b.epub", words=(("alpha", 2), ("omega", 4)))
        self.ok(part([worse], ok=[]), commit=H2)
        assert self.listed(n) == [
            "- `b.epub`: real: alpha ×2",
            "- `x/b.epub`: real: omega ×4, alpha ×2",
        ]

    def test_should_count_the_documents_that_a_cut_list_leaves_out_after_a_subset_run(self) -> None:
        words = (("alpha", 2), *((f"w{j:03d}", 1) for j in range(50)))
        many = [row(f"large/folder/with/a/long/path/document-{k:04d}.epub", words=words) for k in range(300)]
        self.ok(part(many))
        n = self.group_of()
        worse = row(many[0]["path"], words=(*words, ("zzz", 5)))
        self.ok(part([worse], ok=[]), commit=H2)
        body = self.issue(n)["body"]
        shown = self.listed(n)
        assert len(body) < 60_000
        assert self.count(n) == 300
        assert "zzz ×5" in shown[0], "the document that the run read is listed with its new loss"
        assert shown[-1] == f"- and {300 - (len(shown) - 1)} more documents", shown[-1]


class DigestTests(Base):
    """A group writes a note when a document, its kind, its lost words or its lost total changes, each alone."""

    def comments_for(self, before: dict, after: dict) -> int:
        self.ok(part([before]))
        n = self.group_of()
        at = self.mark()
        self.ok(part([after]), commit=H2)
        return len(self.comments(n, at))

    def test_should_write_the_comment_of_a_change_in_the_next_run_when_it_failed_in_this_one(self) -> None:
        self.ok(part(docs(2)))
        n = self.group_of()
        after = part(docs(1), ok=[docs(2)[1]["path"]])
        self.seed(fail_next={f"POST /issues/{n}/comments": 1})
        assert self.report(after, commit=H2).returncode != 0
        assert self.issue(n)["comment_list"] == [], "the control: the comment failed"
        self.ok(after, commit=H2)
        (note,) = self.issue(n)["comment_list"]
        assert "### No lost word left: 1 document" in note

    def test_should_comment_when_only_the_lost_words_change(self) -> None:
        before = row("books/b0.epub", words=(("alpha", 2), ("beta", 1)))
        assert self.comments_for(before, {**before, "real_words": [["alpha", 2], ["gamma", 1]]}) == 1

    def test_should_comment_when_only_the_kind_changes(self) -> None:
        before = row("books/b0.epub", kind="fails")
        assert self.comments_for(before, {**before, "kind": "timeout"}) == 1

    def test_should_comment_when_only_the_counted_words_change(self) -> None:
        before = row("books/b0.epub", words=(("alpha", 2), ("beta", 1)))
        assert self.comments_for(before, {**before, "real_words": [["alpha", 2], ["gamma", 1]]}) == 1

    def test_should_not_comment_when_only_a_figure_that_no_counted_word_changes_moves(self) -> None:
        before = row("books/b0.epub", words=(("alpha", 2), ("beta", 1)))
        assert self.comments_for(before, {**before, "lost_total": before["lost_total"] + 1}) == 0

    def test_should_not_comment_when_the_row_is_the_same(self) -> None:
        before = row("books/b0.epub", words=(("alpha", 2), ("beta", 1)))
        assert self.comments_for(before, dict(before)) == 0


class RunFailureTests(Base):
    def test_should_file_one_run_issue_and_no_group_issue_for_a_run_that_fails_as_a_whole(self) -> None:
        self.ok(part(docs(3), run=UNREAD))
        titles = sorted(i["title"] for i in self.state()["issues"].values())
        assert titles == sorted([EPIC_TITLE, NIGHT17, f"{RUN_TITLE} failed on 17 Dec 2026"]), titles
        run_issue = self.issue(self.by_title(RUN_TITLE)[0])
        assert TITLE.match(run_issue["title"])
        assert set(run_issue["labels"]) == {"bug", "testing", "P1"}
        assert "only 1 of 40 documents read ok" in run_issue["body"]
        assert self.groups() == []

    def test_should_fail_a_run_where_one_of_two_shards_wrote_no_findings(self) -> None:
        self.ok(part(docs(3), shard="0/2"))
        assert len(self.by_title(RUN_TITLE)) == 1
        assert self.groups() == []
        assert "only 1 of 2 shards wrote findings" in self.issue(self.by_title(RUN_TITLE)[0])["body"]

    def test_should_fail_a_run_that_has_no_findings_file_when_two_shards_are_expected(self) -> None:
        self.ok(extra=("--expect", "2"))
        assert len(self.by_title(RUN_TITLE)) == 1
        assert self.groups() == []

    def test_should_fail_a_run_that_has_one_findings_file_when_two_shards_are_expected(self) -> None:
        self.ok(part([], ok=["a"]), extra=("--expect", "2"))
        assert len(self.by_title(RUN_TITLE)) == 1
        assert "only 1 of 2 shards wrote findings" in self.issue(self.by_title(RUN_TITLE)[0])["body"]

    def test_should_pass_a_run_that_has_one_findings_file_when_one_shard_is_expected(self) -> None:
        self.ok(part([], ok=["a"]), extra=("--expect", "1"))
        assert self.by_title(RUN_TITLE) == []

    def test_should_read_the_findings_file_that_a_single_artifact_download_leaves_in_parts_itself(self) -> None:
        flat = self.write_part(part([], ok=["a"])) / "findings.json"
        cmd = [sys.executable, "-I", str(SCRIPT), "report", "--repo", "o/r", "--commit", H1, "--run-url", RUN_URL]
        done = subprocess.run(
            [*cmd, "--pause", "0", "--expect", "1", str(flat)],
            capture_output=True,
            text=True,
            env=self.environment("push", "refs/heads/main"),
            check=False,
        )
        assert done.returncode == 0, done.stderr.strip()[-300:]
        assert self.by_title(RUN_TITLE) == []

    def test_should_file_a_run_issue_when_one_of_two_shards_died_and_the_other_left_a_flat_file_with_no_reference(
        self,
    ) -> None:
        flat = self.write_part(part([], ok=["a.epub"], ref=None, shard="1/2")) / "findings.json"
        cmd = [sys.executable, "-I", str(SCRIPT), "report", "--repo", "o/r", "--commit", H1, "--run-url", RUN_URL]
        done = subprocess.run(
            [*cmd, "--pause", "0", "--expect", "2", str(flat)],
            capture_output=True,
            text=True,
            env=self.environment("schedule", "refs/heads/main"),
            check=False,
        )
        assert done.returncode == 0, done.stderr.strip()[-300:]
        failed = self.by_title(RUN_TITLE)
        assert len(failed) == 1, done.stdout
        assert "only 1 of 2 shards wrote findings" in self.issue(failed[0])["body"]

    def test_should_count_a_shard_once_when_its_folder_and_its_findings_file_are_both_named(self) -> None:
        folder = self.write_part(part([], ok=["a.epub"], shard="1/2"))
        self.ok(extra=("--expect", "2", str(folder), str(folder / "findings.json")))
        failed = self.by_title(RUN_TITLE)
        assert len(failed) == 1, "the other shard is missing"
        assert "only 1 of 2 shards wrote findings" in self.issue(failed[0])["body"]

    def test_should_fail_a_run_whose_documents_return_no_text(self) -> None:
        empty = [{"kind": "EMPTY", "text": "only 0 of 40 documents that read ok hold words; at least 50%"}]
        self.ok(part([], ok=["a"], run=empty))
        assert len(self.by_title(RUN_TITLE)) == 1

    def test_should_fail_a_run_whose_shards_compared_with_different_references(self) -> None:
        other = "9f8e7d6" + "9" * 33
        self.ok(part(docs(1), shard="0/2"), part(docs(1, mime=PDF, ext="pdf"), ref=other, shard="1/2"))
        assert self.groups() == []
        run_issue = self.issue(self.by_title(RUN_TITLE)[0])
        assert "compared with different references" in run_issue["body"]

    def test_should_leave_an_open_group_untouched_in_a_failed_run(self) -> None:
        self.ok(part(docs(3)))
        n, before = self.group_of(), self.issue(self.group_of())
        at = self.mark()
        self.ok(part([], ok=[], run=UNREAD), commit=H2)
        assert self.issue(n) == before
        assert self.comments(n, at) == []

    def test_should_file_no_second_run_issue_and_no_comment_for_the_same_failure(self) -> None:
        self.ok(part([], run=UNREAD))
        at = self.mark()
        self.ok(part([], run=UNREAD), commit=H2)
        assert self.creates(at) == []
        assert self.comments(since=at) == []

    def test_should_comment_once_when_the_failure_changes(self) -> None:
        self.ok(part([], run=UNREAD))
        number = self.by_title(RUN_TITLE)[0]
        at = self.mark()
        self.ok(part([], run=[{"kind": "THIN", "text": "a second reason"}]), commit=H2)
        got = self.comments(number, at)
        assert len(got) == 1
        assert "a second reason" in got[0]["input"]["body"]

    def test_should_close_the_run_issue_when_a_later_run_is_whole(self) -> None:
        self.ok(part([], run=UNREAD))
        number = self.by_title(RUN_TITLE)[0]
        self.ok(part([], ok=["a"]), commit=H2)
        assert self.issue(number)["state"] == "closed"


class GuardTests(Base):
    def test_should_call_gh_for_no_event_or_ref_but_a_nightly_manual_or_push_run_on_main(self) -> None:
        for event, ref in (
            ("pull_request", "refs/pull/7/merge"),
            ("pull_request_target", "refs/heads/main"),
            ("workflow_dispatch", "refs/heads/feature"),
            ("schedule", "refs/heads/feature"),
            ("push", "refs/heads/feature"),
        ):
            with self.subTest(event=event, ref=ref):
                at = self.mark()
                self.ok(part(docs(3)), event=event, ref=ref)
                assert self.calls()[at:] == []

    def test_should_report_a_manual_run_on_main_like_the_nightly_run(self) -> None:
        self.ok(part(docs(3)), event="workflow_dispatch")
        group = self.group_of()
        assert len(self.groups()) == 1
        assert self.state()["parents"][str(group)] == self.nights()[0]

    def test_should_comment_on_and_close_groups_in_a_manual_run_like_the_nightly_run(self) -> None:
        group = docs(3)
        self.ok(part(group))
        n = self.group_of()
        at = self.mark()
        self.ok(part(group[:1], ok=[d["path"] for d in group[1:]]), commit=H2, event="workflow_dispatch")
        assert len(self.comments(n, at)) == 1, "a manual run writes the note of a change"
        assert self.issue(n)["state"] == "open"
        self.ok(part([], ok=[d["path"] for d in group]), commit=H3, event="workflow_dispatch")
        assert self.issue(n)["state"] == "closed", "a manual run closes a group that recovered"

    def test_should_use_the_summary_of_the_night_for_a_manual_run_after_the_nightly_run(self) -> None:
        self.ok(part(docs(2)))
        (night,) = self.nights()
        self.ok(part([*docs(2), *docs(1, PDF, "pdf")]), commit=H2, event="workflow_dispatch")
        assert self.nights() == [night]
        assert self.state()["parents"][str(self.group_of(PDF))] == night

    def test_should_write_nothing_for_a_rebaseline_run(self) -> None:
        at = self.mark()
        done = self.ok(part(docs(3)), event="workflow_dispatch", rebaseline=True)
        assert self.calls()[at:] == []
        assert "rebaseline" in done.stdout

    def test_should_ignore_the_rebaseline_flag_of_a_nightly_run(self) -> None:
        self.ok(part(docs(3)), event="schedule", rebaseline=False)
        assert len(self.groups()) == 1

    def test_should_not_close_a_group_in_a_push_run(self) -> None:
        group = docs(3)
        self.ok(part(group))
        n = self.group_of()
        at = self.mark()
        self.ok(part([], ok=[d["path"] for d in group], scope="only"), commit=H2, event="push")
        assert self.issue(n)["state"] == "open"
        assert self.comments(n, at) == []

    def test_should_file_for_a_push_on_main_like_the_nightly_run(self) -> None:
        self.ok(part(docs(3)), event="push")
        assert len(self.groups()) == 1

    def test_should_write_nothing_for_a_run_without_a_reference(self) -> None:
        self.ok(part(docs(3), ref=None))
        assert self.writes() == []

    def test_should_stop_with_a_message_that_names_the_token_when_there_is_none(self) -> None:
        folder = self.write_part(part(docs(3)))
        cmd = [sys.executable, "-I", str(SCRIPT), "report", "--repo", "o/r", "--commit", H1, "--run-url", RUN_URL]
        env = self.environment("schedule", "refs/heads/main", value=None)
        done = subprocess.run([*cmd, "--pause", "0", str(folder)], capture_output=True, text=True, env=env, check=False)
        assert done.returncode != 0
        assert "GH_TOKEN" in done.stderr
        assert self.state().get("issues", {}) == {}

    def test_should_leave_a_pull_request_that_carries_the_marker_alone(self) -> None:
        number = self.add_issue("a pull request", ["bug", "testing"], "<!-- corpus-regression: x -->", pr=True)
        at = self.mark()
        self.ok(part(docs(1)))
        assert self.writes(at)
        assert self.comments(number, at) == []
        assert self.patches(number, at) == []
        assert self.issue(number)["state"] == "open"


class GroupingTests(Base):
    def test_should_open_one_issue_for_each_mime_type_without_a_list_of_formats(self) -> None:
        rows = (
            docs(2, PDF, "pdf") + docs(2, DOCX, "docx") + docs(1, "text/markdown", "md") + docs(1, "x/made-up", "zzz")
        )
        self.ok(part(rows))
        titles = sorted(self.issue(n)["title"] for n in self.groups())
        assert titles == [
            "fix(docx): 2 DOCX documents lose words",
            "fix(md): 1 MD document loses words",
            "fix(pdf): 2 PDF documents lose words",
            "fix(zzz): 1 ZZZ document loses words",
        ]
        assert all(TITLE.match(t) for t in titles)

    def test_should_group_a_document_with_no_mime_type_under_a_dash_and_title_it_by_extension(self) -> None:
        self.ok(part([row("old/x.odt", None, kind="fails"), row("old/y.odt", None, kind="fails")]))
        title = self.issue(self.group_of("-"))["title"]
        assert title == "fix(odt): 2 ODT documents now fail to read"

    def test_should_take_the_title_scope_from_the_subtype_for_a_name_with_no_extension(self) -> None:
        self.ok(part([row("Makefile", "text/x-makefile")]))
        title = self.issue(self.group_of("text/x-makefile"))["title"]
        assert title == "fix(x-makefile): 1 X-MAKEFILE document loses words"
        assert TITLE.match(title)

    def test_should_word_each_kind_and_keep_a_group_of_mixed_kinds_valid(self) -> None:
        phrases = {
            "fails": ("now fails to read", "now fail to read"),
            "timeout": ("times out", "time out"),
            "removed": ("was removed", "were removed"),
        }
        for kind, (one, many) in phrases.items():
            for count, phrase in ((1, one), (2, many)):
                with self.subTest(kind=kind, count=count):
                    self.setUp()
                    self.ok(part([row(f"a/d{i}.pdf", PDF, kind=kind) for i in range(count)]))
                    noun = "document" if count == 1 else "documents"
                    title = self.issue(self.group_of(PDF))["title"]
                    assert title == f"fix(pdf): {count} PDF {noun} {phrase}"
        self.setUp()
        self.ok(part([row("a/x.pdf", PDF), row("a/y.pdf", PDF, kind="timeout")]))
        title = self.issue(self.group_of(PDF))["title"]
        assert TITLE.match(title)
        assert title.startswith("fix(pdf): 2 PDF documents ")

    def test_should_join_the_documents_of_two_shards_into_one_group(self) -> None:
        a = part([row("x/a.epub")], shard="0/2")
        b = part([row("x/b.epub"), row("x/c.epub")], shard="1/2")
        self.ok(a, b)
        assert len(self.groups()) == 1
        assert "3 EPUB documents lose words" in self.issue(self.groups()[0])["title"]


class BodyTests(Base):
    def test_should_list_fifty_lost_words_and_count_the_rest(self) -> None:
        big = row("b/big.epub", words=tuple((f"w{k:03d}", 1) for k in range(50)))
        big["real_distinct"], big["lost_real"], big["lost_total"] = 120, 120, 120
        self.ok(part([big]))
        body = self.issue(self.group_of())["body"]
        assert "w000" in body
        assert "w049" in body
        assert "w050" not in body
        assert "and 70 more" in body

    def test_should_keep_the_body_of_many_documents_under_the_limit_and_still_close_whole(self) -> None:
        words = (("alpha", 2), *((f"w_{j:03d}", 1) for j in range(50)))
        many = [row(f"large/folder/with/a/long/path/document-{k:04d}.epub", words=words) for k in range(300)]
        self.ok(part(many))
        n = self.group_of()
        assert len(self.issue(n)["body"]) < 60_000
        assert "more documents" in self.issue(n)["body"]
        at = self.mark()
        self.ok(part([], ok=[d["path"] for d in many]), commit=H2)
        assert self.issue(n)["state"] == "closed", "the issue remembers every document, not the listed ones"
        assert len(self.comments(n, at)) == 1


class ReferenceTests(Base):
    def test_should_keep_a_group_open_after_a_rebaseline_while_its_lost_words_are_still_lost(self) -> None:
        self.ok(part(docs(3)))
        n = self.group_of()
        paths = [d["path"] for d in docs(3)]
        still = {p: {"beta": 4} for p in paths}  # the new reference holds the loss, so no row names these documents
        at = self.mark()
        self.ok(part([], ok=paths, ref=NEWER_REF, _words=still), commit=H2)
        assert self.issue(n)["state"] == "open", "a rebaseline never closes an issue by itself"
        (note,) = self.comments(n, at)
        assert NEWER_REF[:7] in note["input"]["body"] and "3 documents still lose words" in note["input"]["body"]
        at = self.mark()
        self.ok(part([], ok=paths, ref=NEWER_REF, _words=still), commit=H3)
        assert [w for w in self.writes(at) if re.fullmatch(rf"/issues/{n}(/comments)?", w["path"])] == []
        assert self.issue(n)["state"] == "open"

    def test_should_write_the_comment_of_a_rebaseline_in_the_next_run_when_it_failed_in_this_one(self) -> None:
        self.ok(part(docs(1)))
        n = self.group_of()
        path = docs(1)[0]["path"]
        after = part([], ok=[path], ref=NEWER_REF, _words={path: {"beta": 4}})
        self.seed(fail_next={f"POST /issues/{n}/comments": 1})
        assert self.report(after, commit=H2).returncode != 0
        assert self.issue(n)["comment_list"] == [], "the control: the comment failed"
        self.ok(after, commit=H2)
        (note,) = self.issue(n)["comment_list"]
        assert "1 document still loses words" in note
        self.ok(after, commit=H3)
        assert self.issue(n)["comment_list"] == [note], "the same result again writes nothing"

    def test_should_close_a_group_after_a_rebaseline_when_every_lost_word_is_back(self) -> None:
        self.ok(part(docs(3)))
        n = self.group_of()
        paths = [d["path"] for d in docs(3)]
        partly = {paths[0]: {"alpha": 2}, paths[1]: {"alpha": 1}, paths[2]: {"beta": 3}}
        self.ok(part([], ok=paths, ref=NEWER_REF, _words=partly), commit=H2)
        assert self.issue(n)["state"] == "open", "one copy of a word lost twice is back, and none in another document"
        note = self.issue(n)["comment_list"][-1]
        assert "1 document has every lost word back" in note and "2 documents still lose words" in note
        self.ok(part([], ok=paths, ref=NEWER_REF, _words={p: {"alpha": 2, "beta": 1} for p in paths}), commit=H3)
        assert (self.issue(n)["state"], self.issue(n)["state_reason"]) == ("closed", "completed")
        assert NEWER_REF[:7] in self.issue(n)["comment_list"][-1]

    def test_should_close_a_group_after_a_rebaseline_only_when_the_copies_beside_the_lost_ones_are_there_too(
        self,
    ) -> None:
        """The document lost 2 of its 3 copies of a word, so 2 copies are one short."""
        path = "books/b0.epub"
        self.ok(part([row(path, words=(("alpha", 2),), held={"alpha": 1})]))
        n = self.group_of()
        self.ok(part([], ok=[path], ref=NEWER_REF, _words={path: {"alpha": 2}}), commit=H2)
        assert self.issue(n)["state"] == "open"
        self.ok(part([], ok=[path], ref=NEWER_REF, _words={path: {"alpha": 3}}), commit=H3)
        assert (self.issue(n)["state"], self.issue(n)["state_reason"]) == ("closed", "completed")

    def test_should_close_a_group_with_more_lost_words_than_it_prints_only_when_each_is_back(self) -> None:
        path, words = "books/many.epub", {f"word{k:02d}": 1 for k in range(CORPUS.WORDS_PER_ROW + 1)}
        self.ok(part([row(path, words=tuple(words.items()))]))
        n = self.group_of()
        assert " and 1 more" in self.issue(n)["body"], "the control: the text prints 50 of the 51 words"
        for back, commit, state in (({**words, "word50": 0}, H2, "open"), (words, H3, "closed")):
            self.ok(part([], ok=[path], ref=NEWER_REF, _words={path: back}), commit=commit)
            assert self.issue(n)["state"] == state

    def test_should_keep_a_group_that_recorded_no_lost_words_open_after_a_rebaseline(self) -> None:
        words = {hashlib.sha256(str(k).encode()).hexdigest()[:12]: 1 for k in range(4000)}
        self.ok(part([row("books/many.epub", words=tuple(words.items()))]))
        n = self.group_of()
        assert CORPUS.decode_state(self.issue(n)["body"])["back"] == {}, "the list does not fit in the issue"
        self.ok(part([], ok=["books/many.epub"], ref=NEWER_REF, _words={"books/many.epub": words}), commit=H2)
        assert self.issue(n)["state"] == "open"
        assert "1 document cannot be graded" in self.issue(n)["comment_list"][-1]

    def test_should_open_a_new_issue_when_a_closed_group_breaks_again(self) -> None:
        group = docs(2)
        self.ok(part(group))
        first = self.group_of()
        self.ok(part([], ok=[d["path"] for d in group]), commit=H2)
        self.ok(part(group), commit=H3)
        open_groups = [n for n in self.groups() if self.issue(n)["state"] == "open"]
        assert self.issue(first)["state"] == "closed"
        assert len(open_groups) == 1
        assert open_groups[0] != first
        assert self.issue(open_groups[0])["title"] == "fix(epub): 2 EPUB documents lose words"


class ClosedDuringTheRunTests(Base):
    """A fix merges while a run reads an earlier commit: the issue closes, and the run still finds the loss."""

    def setUp(self) -> None:
        super().setUp()
        self.ok(part(docs(2)), commit=H1)
        self.first = self.group_of()
        state = self.state()
        state["issues"][str(self.first)] |= {"state": "closed", "closed_at": "2026-12-17T05:48:00Z"}
        # H4 is the merge commit of the fix: GitHub closes the issue two seconds after it
        dates = {H1: "2026-12-17T02:00:00Z", H2: "2026-12-17T03:10:00Z", H4: "2026-12-17T05:47:58Z"}
        state["commit_dates"] = dates | {H3: "2026-12-17T05:49:00Z"}
        self.state_path.write_text(json.dumps(state))

    def open_groups(self) -> list[int]:
        return [n for n in self.groups() if self.issue(n)["state"] == "open"]

    def test_should_file_no_issue_for_a_loss_whose_issue_closed_after_the_checked_commit(self) -> None:
        at = self.mark()
        done = self.ok(part(docs(2)), commit=H2)
        assert self.creates(at) == [], self.creates(at)
        assert f"SKIP books/b0.epub: #{self.first} held the same loss" in done.stdout, done.stdout

    def test_should_file_an_issue_when_the_loss_comes_back_in_a_commit_after_the_closing(self) -> None:
        self.ok(part(docs(2)), commit=H2)
        self.ok(part(docs(2)), commit=H3)
        assert len(self.open_groups()) == 1
        assert self.count(self.open_groups()[0]) == 2

    def test_should_file_an_issue_for_another_word_or_count_in_the_same_document(self) -> None:
        for words in ((("alpha", 3),), (("beta", 2),), (("alpha", 2), ("beta", 1))):
            with self.subTest(words=words):
                before = self.state_path.read_text()
                self.ok(part([row("books/b0.epub", words=words), row("books/b1.epub")]), commit=H2)
                assert len(self.open_groups()) == 1
                held = CORPUS.decode_state(self.issue(self.open_groups()[0])["body"])["docs"]
                assert list(held) == ["books/b0.epub"], "the other document lost what its closed issue held"
                self.state_path.write_text(before)

    def test_should_file_an_issue_when_the_closed_issue_was_only_updated_after_the_commit(self) -> None:
        state = self.state()
        # main had an earlier commit than the checked one at that time, so only the date tells the two cases apart
        times = {"closed_at": "2026-12-17T02:30:00Z", "updated_at": "2026-12-17T05:00:00Z"}
        state["issues"][str(self.first)] |= times
        self.state_path.write_text(json.dumps(state))
        self.ok(part(docs(2)), commit=H2)
        assert len(self.open_groups()) == 1

    def test_should_file_an_issue_when_the_reference_is_not_the_one_of_the_closed_issue(self) -> None:
        self.ok(part(docs(2), ref=NEWER_REF), commit=H2)
        assert len(self.open_groups()) == 1

    def test_should_file_an_issue_when_the_merge_commit_of_the_fix_still_loses_the_words(self) -> None:
        self.ok(part(docs(2)), commit=H4)
        assert len(self.open_groups()) == 1
        assert self.count(self.open_groups()[0]) == 2

    def test_should_file_an_issue_when_the_commit_at_the_closing_is_unknown(self) -> None:
        self.seed(fail_next={"GET /commits": 1})
        done = self.ok(part(docs(2)), commit=H2)
        assert len(self.open_groups()) == 1
        assert f"WARN the commit at the closing of #{self.first} is unknown" in done.stdout, done.stdout

    def test_should_file_an_issue_when_the_date_of_the_commit_is_unknown(self) -> None:
        self.seed(fail_next={f"GET /commits/{H2}": 1})
        done = self.ok(part(docs(2)), commit=H2)
        assert len(self.open_groups()) == 1
        assert "WARN the date of" in done.stdout, done.stdout


class EpicTests(Base):
    def test_should_reuse_an_open_epic_with_the_exact_title_and_none_with_another_title(self) -> None:
        epic = self.add_issue(EPIC_TITLE, ["epic"])
        self.add_issue(f"{EPIC_TITLE} (old)", ["epic"])
        self.ok(part(docs(2)))
        assert self.by_title(EPIC_TITLE) == [epic, epic + 1]
        assert set(self.state()["parents"].values()) == {epic, self.nights()[0]}, "the night joins the epic"

    def test_should_prefer_the_older_renamed_epic_and_reuse_a_legacy_day(self) -> None:
        canonical = self.add_issue(EPIC_TITLE, ["epic"])
        duplicate = self.add_issue("bug(ci): word regressions on main", ["epic"])
        night = self.add_issue(
            "bug(ci): nightly corpus regressions of 17 Dec 2026",
            ["epic"],
            f"<!-- corpus-regression-night: 2026-12-17 {H1} 424242 -->",
        )
        self.seed(parents={str(night): duplicate}, run_created=DEC17)

        self.ok(part(docs(2)))
        assert self.nights() == [night]
        assert [c["input"]["title"] for c in self.creates()] == ["fix(epub): 2 EPUB documents lose words"]
        assert self.state()["parents"][str(self.group_of())] == night
        assert self.state()["parents"][str(night)] == duplicate
        assert self.patches(canonical)
        assert not self.patches(duplicate)

        self.seed(run_created=DEC18)
        at = self.mark()
        self.ok(part([*docs(2), row("p/new.pdf", mime=PDF)]), commit=H2)
        assert [c["input"]["title"] for c in self.creates(at)] == [
            "fix(ci): nightly corpus regressions of 18 Dec 2026",
            "fix(pdf): 1 PDF document loses words",
        ]
        new_night = next(n for n in self.nights() if n != night)
        assert self.state()["parents"][str(new_night)] == canonical

    def test_should_reuse_an_epic_with_only_the_legacy_title(self) -> None:
        epic = self.add_issue("bug(ci): word regressions on main", ["epic"])
        self.ok(part(docs(2)))
        (night,) = self.nights()
        assert self.state()["parents"][str(night)] == epic
        assert self.by_title(EPIC_TITLE) == []

    def test_should_adopt_an_issue_that_a_failed_attach_left_outside_the_night(self) -> None:
        self.seed(fail_next={"POST /issues/2/sub_issues": 1})  # the root is issue 1, the night issue 2
        assert self.ok(part(docs(2))).returncode == 0
        assert len(self.groups()) == 1
        assert self.state()["parents"] == {"2": 1}
        self.ok(part(docs(2)), commit=H2)
        assert len(self.groups()) == 1
        assert self.state()["parents"][str(self.group_of())] == self.nights()[0]

    def test_should_detach_the_closed_sub_issues_of_a_full_night_and_attach_the_new_one(self) -> None:
        self.seed(sub_cap=3)
        group = formats(3)
        self.ok(part(group))
        self.ok(part([], ok=[d["path"] for d in group]), commit=H2)
        assert all(self.issue(n)["state"] == "closed" for n in self.groups())
        self.ok(part([row("e/new.epub")]), commit=H3)
        assert self.state()["parents"].get(str(self.group_of(EPUB))) == self.nights()[0]
        assert [c["method"] for c in self.writes() if c["path"].endswith("/sub_issue")] == ["DELETE"] * 3

    def test_should_keep_the_open_sub_issues_of_a_full_night(self) -> None:
        self.seed(sub_cap=3)
        group = formats(3)
        self.ok(part(group))
        closed = self.group_of("application/x-fmt00")
        self.ok(part(group[1:], ok=[group[0]["path"]]), commit=H2)
        assert self.issue(closed)["state"] == "closed"
        self.ok(part([*group[1:], row("e/new.epub")]), commit=H3)
        (night,) = self.nights()
        kids = [int(n) for n, parent in self.state()["parents"].items() if parent == night]
        assert len(kids) == 3
        assert all(self.issue(n)["state"] == "open" for n in kids)
        assert closed not in kids
        assert [c["method"] for c in self.writes() if c["path"].endswith("/sub_issue")] == ["DELETE"]

    def test_should_show_each_open_group_and_the_last_checked_commit_on_the_epic(self) -> None:
        self.ok(part([*docs(2), *docs(1, PDF, "pdf")]), commit=H2)
        body = self.issue(self.epic())["body"]
        assert all(f"#{n}" in body for n in self.groups())
        assert H2[:7] in body


class OrderTests(Base):
    """Two runs of main reach the report in the reverse of their commits; the older one changes nothing."""

    def forge(self) -> dict:
        """Everything the forge holds: every issue with its comments, and every parent link."""
        return self.state()

    def marker(self) -> str:
        found = re.search(r"corpus-regression-epic: last (\w+) -->", self.issue(self.epic())["body"])
        assert found, "the epic carries the marker of the last applied commit"
        return found[1]

    def paths(self, group: list[dict]) -> list[str]:
        return [d["path"] for d in group]

    def stale_canonical_epic(self, group: list[dict], *, without_marker: bool = False) -> int:
        self.ok(part(group), commit=H1)
        canonical = self.epic()
        earlier = self.issue(canonical)["body"]
        self.ok(part(group), commit=H3)
        latest = self.issue(canonical)["body"]
        state = self.forge()
        state["issues"][str(canonical)]["body"] = "" if without_marker else earlier
        self.seed(**state)
        return self.add_issue("bug(ci): word regressions on main", ["epic"], latest)

    def test_should_skip_a_late_run_when_a_duplicate_epic_already_checked_newer(self) -> None:
        group = docs(2)
        self.stale_canonical_epic(group)
        before, at = self.forge(), self.mark()
        done = self.ok(part([], ok=self.paths(group)), commit=H2)
        assert not self.writes(at)
        assert self.forge() == before
        assert f"SKIP {H2[:7]} is older than {H3[:7]}" in done.stdout

    def test_should_preserve_the_duplicate_epics_marker_when_a_partial_run_writes(self) -> None:
        group = docs(2)
        duplicate = self.stale_canonical_epic(group, without_marker=True)
        pending = "- not filed yet (limit of 1 new issues for a run): application/pdf, 3 documents"
        state = self.forge()
        state["issues"][str(duplicate)]["body"] += f"\n{pending}\n"
        self.seed(**state)
        at = self.mark()
        self.ok(part([], ok=["another.epub"], scope="only"), commit=H4, event="push")
        assert self.marker() == H3
        assert pending in self.issue(self.epic())["body"]
        assert not self.patches(duplicate, at)

    def test_should_report_a_fix_after_the_latest_marker_across_epics(self) -> None:
        group = docs(2)
        self.stale_canonical_epic(group)
        issue = self.group_of()
        at = self.mark()
        self.ok(part([], ok=self.paths(group)), commit=H4)
        assert self.marker() == H4
        assert self.issue(issue)["state"] == "closed"
        (comment,) = self.comments(issue, at)
        assert f"/compare/{H3}...{H4}" in comment["input"]["body"]

    def test_should_not_reopen_a_regression_that_a_descendant_commit_fixed(self) -> None:
        group = docs(3)
        self.ok(part(group), commit=H1)
        fixed = self.group_of()
        self.ok(part([], ok=self.paths(group)), commit=H3)
        assert self.issue(fixed)["state"] == "closed"
        before, at = self.forge(), self.mark()
        done = self.ok(part(group), commit=H2)
        assert self.writes(at) == [], self.writes(at)
        assert self.forge() == before
        assert self.marker() == H3
        assert "SKIP" in done.stdout and H2[:7] in done.stdout, done.stdout

    def test_should_not_close_an_issue_that_a_descendant_commit_filed(self) -> None:
        epub, pdf = docs(2), docs(2, PDF, "pdf")
        self.ok(part(epub), commit=H1)
        self.ok(part([*epub, *pdf]), commit=H3)
        filed = self.group_of(PDF)
        before, at = self.forge(), self.mark()
        self.ok(part(epub, ok=self.paths(pdf)), commit=H2)
        assert self.issue(filed)["state"] == "open"
        assert self.writes(at) == []
        assert self.forge() == before

    def test_should_not_roll_the_epic_marker_back_or_change_a_group_of_the_newer_commit(self) -> None:
        group = docs(3)
        self.ok(part(group), commit=H1)
        self.ok(part([*group, row("books/late.epub")]), commit=H3)
        before, at = self.forge(), self.mark()
        self.ok(part(group[:1], ok=self.paths(group[1:])), commit=H2)
        assert self.marker() == H3
        assert self.writes(at) == []
        assert self.forge() == before

    def test_should_file_no_run_issue_for_a_run_that_failed_at_an_older_commit(self) -> None:
        group = docs(2)
        self.ok(part(group), commit=H3)
        before, at = self.forge(), self.mark()
        self.ok(part([], run=UNREAD), commit=H1)
        assert self.writes(at) == []
        assert self.forge() == before

    def test_should_write_nothing_for_a_commit_that_does_not_descend_from_the_last_applied_one(self) -> None:
        self.ok(part(docs(2)), commit=H2)
        self.seed(diverged=[f"{H2}...{H4}"])
        before, at = self.forge(), self.mark()
        self.ok(part(docs(2), ref=REF), commit=H4)
        assert self.writes(at) == []
        assert self.forge() == before

    def test_should_stop_without_a_write_when_the_order_of_two_commits_is_unknown(self) -> None:
        self.ok(part(docs(2)), commit=H2)
        unknown = "6f708192" + "5" * 32
        before, at = self.forge(), self.mark()
        done = self.report(part([], ok=self.paths(docs(2))), commit=unknown)
        assert done.returncode != 0, done.stdout
        assert "compare" in done.stderr, done.stderr
        assert self.writes(at) == []
        assert self.forge() == before

    def test_should_apply_a_run_at_a_descendant_commit_in_order(self) -> None:
        group = docs(3)
        self.ok(part(group), commit=H1)
        n = self.group_of()
        at = self.mark()
        self.ok(part(group[:1], ok=self.paths(group[1:])), commit=H3)
        assert len(self.comments(n, at)) == 1
        assert self.marker() == H3

    def test_should_apply_a_second_run_at_the_same_commit(self) -> None:
        group = docs(3)
        self.ok(part(group), commit=H2)
        n = self.group_of()
        at = self.mark()
        self.ok(part(group[:1], ok=self.paths(group[1:])), commit=H2)
        assert len(self.comments(n, at)) == 1
        assert self.marker() == H2


class MixedScopeTests(Base):
    """A push reads chosen documents (scope `only`) and only files new groups; a nightly run reads all of them."""

    def marker(self) -> str:
        found = re.search(r"corpus-regression-epic: last (\w+) -->", self.issue(self.epic())["body"])
        assert found, "the epic carries the marker of the last applied commit"
        return found[1]

    def push(self, *shards: dict, commit: str) -> subprocess.CompletedProcess[str]:
        return self.ok(*shards, commit=commit, event="push")

    def open_groups(self) -> list[int]:
        return [n for n in self.groups() if self.issue(n)["state"] == "open"]

    def test_should_keep_a_nightly_run_failure_open_when_a_push_run_over_chosen_documents_succeeds(self) -> None:
        self.ok(part([], run=UNREAD), commit=H1)
        failure = self.by_title(RUN_TITLE)
        assert len(failure) == 1
        at = self.mark()
        self.push(part([], ok=["a.epub"], scope="only"), commit=H2)
        assert self.issue(failure[0])["state"] == "open"
        assert self.comments(since=at) == []
        assert self.patches(failure[0], at) == []

    def test_should_not_comment_on_a_nightly_failure_when_a_push_loses_every_shard(self) -> None:
        self.ok(part([], run=UNREAD), commit=H1)
        failure = self.by_title(RUN_TITLE)[0]
        before, at = self.issue(failure), self.mark()
        self.ok(commit=H2, event="push", extra=("--expect", "1"))
        assert self.issue(failure) == before
        assert self.writes(at) == []

    def test_should_preserve_unfiled_nightly_formats_across_unrelated_pushes(self) -> None:
        self.ok(part(formats(4)), commit=H1, extra=("--limit", "2"))
        epic = self.epic()
        before = self.issue(epic)["body"]
        assert before.count("not filed yet") == 2
        self.push(part([], ok=["other.epub"], scope="only"), commit=H2)
        assert self.issue(epic)["body"] == before
        self.ok(part([], ok=["other.epub"]), commit=H3)
        assert "not filed yet" not in self.issue(epic)["body"]

    def test_should_keep_the_nightly_count_of_an_unfiled_format_when_a_push_lists_it_smaller(self) -> None:
        self.ok(part(formats(4, (1, 1, 5, 5))), commit=H1, extra=("--limit", "2"))
        epic = self.epic()
        before = self.issue(epic)["body"]
        assert "5 EXT03 documents" in before
        self.ok(part(formats(4, (1, 1, 1, 1)), scope="only"), commit=H2, event="push", extra=("--limit", "0"))
        assert self.issue(epic)["body"] == before

    def test_should_close_a_nightly_run_failure_when_a_later_whole_run_succeeds(self) -> None:
        self.ok(part([], run=UNREAD), commit=H1)
        failure = self.by_title(RUN_TITLE)[0]
        self.push(part([], ok=["a.epub"], scope="only"), commit=H2)
        self.ok(part([], ok=["a.epub"]), commit=H3)
        assert self.issue(failure)["state"] == "closed"

    def test_should_not_comment_on_a_nightly_run_failure_when_a_push_run_fails_differently(self) -> None:
        self.ok(part([], run=UNREAD), commit=H1)
        failure = self.by_title(RUN_TITLE)[0]
        before, at = self.issue(failure), self.mark()
        self.push(part([], run=[{"kind": "THIN", "text": "a second reason"}], scope="only"), commit=H2)
        assert self.comments(failure, at) == []
        assert self.patches(failure, at) == []
        assert self.issue(failure) == before

    def test_should_not_comment_on_a_run_failure_that_a_newer_commit_filed_when_an_older_push_fails(self) -> None:
        self.ok(part([], run=UNREAD), commit=H3)
        failure = self.by_title(RUN_TITLE)[0]
        at = self.mark()
        self.push(part([], run=[{"kind": "THIN", "text": "a second reason"}], scope="only"), commit=H2)
        assert self.comments(failure, at) == []
        assert self.patches(failure, at) == []

    def test_should_not_comment_on_a_run_failure_that_a_newer_commit_filed_when_an_older_whole_run_fails(self) -> None:
        self.ok(part([], run=UNREAD), commit=H3)
        failure = self.by_title(RUN_TITLE)[0]
        at = self.mark()
        self.ok(part([], run=[{"kind": "THIN", "text": "a second reason"}]), commit=H2)
        assert self.comments(failure, at) == []
        assert self.patches(failure, at) == []

    def test_should_file_the_findings_of_a_late_nightly_run_outside_the_selection_of_a_newer_push(self) -> None:
        self.ok(part(docs(2)), commit=H1)
        self.push(part([], ok=["z/unrelated.epub"], scope="only"), commit=H3)
        self.ok(part([*docs(2), *docs(2, PDF, "pdf")]), commit=H2)
        assert self.issue(self.group_of(PDF))["state"] == "open"
        assert self.count(self.group_of(PDF)) == 2

    def test_should_leave_the_group_of_a_newer_push_alone_when_a_late_nightly_run_reads_its_document_clean(
        self,
    ) -> None:
        self.ok(part([], ok=["books/b0.epub"]), commit=H1)
        self.push(part([row("books/b0.epub")], scope="only"), commit=H3)
        filed = self.group_of()
        at = self.mark()
        self.ok(part(docs(2, PDF, "pdf"), ok=["books/b0.epub"]), commit=H2)
        assert self.issue(filed)["state"] == "open", "the older run cannot call the newer loss recovered"
        assert self.comments(filed, at) == []
        assert self.group_of() == filed, "no second epub group"
        assert self.count(self.group_of(PDF)) == 2, "the findings outside the selection are filed"

    def test_should_not_file_a_second_group_when_a_late_nightly_run_reads_a_document_that_a_newer_push_filed(
        self,
    ) -> None:
        self.ok(part([], ok=["books/b0.epub"]), commit=H1)
        self.push(part([row("books/b0.epub", words=(("omega", 4),))], scope="only"), commit=H3)
        filed = self.group_of()
        at = self.mark()
        self.ok(part([row("books/b0.epub")]), commit=H2)
        assert self.group_of() == filed
        assert self.comments(filed, at) == []

    def test_should_keep_a_group_of_a_newer_reference_when_a_late_whole_run_uses_the_older_reference(self) -> None:
        self.ok(part(docs(2)), commit=H1)
        self.push(part(docs(2, PDF, "pdf"), ref=NEWER_REF, scope="only"), commit=H3)
        newer = self.group_of(PDF)
        self.ok(part(docs(2), ok=["books/b0.pdf", "books/b1.pdf"]), commit=H2)
        assert self.issue(newer)["state"] == "open", self.issue(newer).get("comment_list")

    def test_should_file_or_list_every_format_that_a_push_left_over_its_limit_after_a_late_nightly_run(self) -> None:
        self.ok(part([], ok=["z/a.epub"]), commit=H1)
        twelve = formats(12)
        self.push(part(twelve, scope="only"), commit=H3)
        self.ok(part(twelve), commit=H2)
        body = self.issue(self.epic())["body"]
        filed = {re.search(r"corpus-regression: (\S+) ", self.issue(n)["body"])[1] for n in self.open_groups()}
        listed = set(re.findall(r"not filed yet \([^)]*\): (\S+),", body))
        missing = {r["mime"] for r in twelve} - filed - listed
        assert not missing, f"neither filed nor listed: {sorted(missing)}"

    def test_should_keep_a_run_issue_that_a_newer_push_filed_when_a_late_whole_run_succeeds(self) -> None:
        self.ok(part(docs(1)), commit=H1)
        self.push(part([], run=UNREAD, scope="only"), commit=H3)
        failure = self.by_title(RUN_TITLE)[0]
        self.ok(part(docs(1)), commit=H2)
        assert self.issue(failure)["state"] == "open"

    def test_should_leave_an_open_group_as_it_was_when_a_push_reads_its_documents(self) -> None:
        self.ok(part(docs(3)), commit=H1)
        n = self.group_of()
        before, at = self.issue(n), self.mark()
        self.push(part([row("books/b0.epub", words=(("omega", 4),))], ok=["books/b1.epub"], scope="only"), commit=H2)
        assert self.issue(n) == before
        assert [w for w in self.writes(at) if w["path"] != f"/issues/{self.epic()}"] == []
        assert self.by_title(EPIC_TITLE)

    def test_should_keep_a_nightly_run_failure_and_the_marker_when_a_whole_corpus_push_succeeds(self) -> None:
        self.ok(part(docs(1)), commit=H1)
        self.ok(part([], ok=["a"]), commit=H2, extra=("--expect", "2"))
        failure = self.by_title(RUN_TITLE)[0]
        before, at = self.issue(failure), self.mark()
        assert self.marker() == H1
        self.ok(part([], ok=["a.epub"]), commit=H3, event="push", extra=("--expect", "1"))
        assert self.issue(failure) == before
        assert self.issue(failure)["state"] == "open"
        assert self.comments(since=at) == []
        assert self.marker() == H1


class FindingsTests(FIXTURE.CheckCase, Reporting):
    """The shard side: the real `run` writes findings.json, and `report` files from it."""

    def setUp(self) -> None:
        super().setUp()
        self.fake_gh()
        (self.ref / "commit.txt").write_text(REF + "\n")

    def findings(self, env: dict, *extra: str) -> tuple[int, dict]:
        self.runs += 1
        out = self.tmp / f"out-{self.runs}"
        code, text = self.cli(out, "--reference", str(self.ref), "--noise-passes", "1", *extra, env=env)
        path = out / "findings.json"
        assert path.exists(), f"the run wrote no findings.json beside its lists: rc={code} {text[-200:]}"
        return code, json.loads(path.read_text())

    def track(self, rel: str, text: str) -> None:
        """Add a document to the corpus and to the reference."""
        self.put(rel, text)
        subprocess.run(["git", "-C", str(self.root), "add", rel], check=True)
        code, text = self.cli(self.ref, "--noise-passes", "1")
        assert code == 0, text
        (self.ref / "commit.txt").write_text(REF + "\n")

    def test_should_write_a_lost_word_as_a_row_with_its_mime_type_words_and_reference_commit(self) -> None:
        code, data = self.findings({"XBERG_PLANT_LOSS": "a.txt"})
        assert (code, data["scope"], data["reference"]["commit"]) == (1, "all", REF)
        (found,) = data["rows"]
        assert (found["path"], found["kind"], found["mime"]) == ("a.txt", "lost", "text/plain")
        assert (found["real_words"], found["lost_total"]) == ([["possible", 1]], 1)
        assert (found["lost_real"], found["reference_commit"]) == (1, REF)
        assert not {"noise_words", "lost_noise", "noise_distinct"} & set(found), "a row holds counted words only"
        assert {"a.txt", "dir/b.txt"} <= set(data["ok"])

    def test_should_write_a_fails_row_with_the_mime_type_of_the_reference_and_the_words_of_the_document(self) -> None:
        _, data = self.findings({"XBERG_FAKE_FAIL": "dir/b.txt"})
        rows = {r["path"]: r for r in data["rows"]}
        assert (rows["dir/b.txt"]["kind"], rows["dir/b.txt"]["mime"]) == ("fails", "text/plain")
        assert (rows["dir/b.txt"]["real_words"], rows["dir/b.txt"]["lost_total"]) == ([], 3)
        assert "dir/b.txt" not in data["ok"]

    def test_should_write_a_timeout_row(self) -> None:
        _, data = self.findings({"XBERG_FAKE_SLOW": "dir/b.txt"}, "--timeout", "3")
        assert {r["path"]: r["kind"] for r in data["rows"]}["dir/b.txt"] == "timeout"

    def test_should_write_a_removed_row_for_a_document_that_left_the_corpus(self) -> None:
        subprocess.run(["git", "-C", str(self.root), "rm", "-q", "-f", "dir/b.txt"], check=True)
        _, data = self.findings({})
        rows = {r["path"]: r for r in data["rows"]}
        assert (rows["dir/b.txt"]["kind"], rows["dir/b.txt"]["lost_total"]) == ("removed", 3)

    def test_should_cut_the_words_of_a_row_to_the_fifty_most_lost(self) -> None:
        self.track("big.txt", " ".join(f"qxz{k}_kj" for k in range(60)))
        _, data = self.findings({"XBERG_FAKE_EMPTY": "big.txt"})
        rows = {r["path"]: r for r in data["rows"]}
        big = rows["big.txt"]
        assert (big["real_distinct"], big["lost_real"], big["lost_total"], len(big["real_words"])) == (60, 60, 60, 50)

    def test_should_write_no_row_for_a_loss_that_the_ledger_accepts_and_file_nothing(self) -> None:
        self.ledger("a.txt\tpossible\t1\t0\tintended in the test")
        code, data = self.findings({"XBERG_PLANT_LOSS": "a.txt"})
        assert (code, data["rows"]) == (0, [])
        self.ok(data)
        assert self.writes() == []

    def test_should_carry_a_run_finding_when_the_extractor_cannot_start_and_file_one_run_issue(self) -> None:
        code, data = self.findings({"XBERG_FAKE_FAIL_ALL": "1"})
        assert code == 1
        assert any(f["kind"] == "UNREAD" for f in data["run"]), data["run"]
        self.ok(data)
        assert len(self.by_title(RUN_TITLE)) == 1
        assert self.groups() == []

    def test_should_name_the_scope_and_the_documents_of_a_run_over_a_chosen_set(self) -> None:
        chosen = self.tmp / "chosen.txt"
        chosen.write_text("a.txt\n")
        _, data = self.findings({}, "--only", str(chosen))
        assert (data["scope"], data["ok"]) == ("only", ["a.txt"])

    def test_should_go_from_a_lost_word_through_run_and_report_to_one_issue(self) -> None:
        _, data = self.findings({"XBERG_PLANT_LOSS": "a.txt", "XBERG_PLANT_LOSS_WORDS": "2"})
        self.ok(data)
        assert [self.issue(n)["title"] for n in self.groups()] == ["fix(txt): 1 TXT document loses words"]


NIGHT_MARK = "<!-- corpus-regression-night: "
DEC17, DEC18 = "2026-12-17T03:17:42Z", "2026-12-18T03:17:40Z"
NIGHT17 = "fix(ci): nightly corpus regressions of 17 Dec 2026"
NIGHT18 = "fix(ci): nightly corpus regressions of 18 Dec 2026"
HASH = re.compile(r"\b[0-9a-f]{7,40}\b")


class NightTests(Base):
    """Each day that files a new issue has one epic, under the root; each regression issue has one parent."""

    def night_of(self, title: str) -> int:
        found = [n for n in self.nights() if self.issue(n)["title"] == title]
        assert len(found) == 1, f"expected one epic titled {title}, found {found}"
        return found[0]

    def parent(self, number: int) -> int | None:
        return self.state()["parents"].get(str(number))

    def night(self, created: str) -> None:
        self.seed(run_created=created)

    def still_open(self, epic: int) -> list[str]:
        body = self.issue(epic)["body"]
        if "Still open from earlier nights:" not in body:
            return []
        block = body.split("Still open from earlier nights:", 1)[1].strip().split("\n\n", 1)[0]
        return [line for line in block.splitlines() if line.startswith("- #")]

    def test_should_create_one_epic_for_the_night_under_the_root_with_each_group_under_it(self) -> None:
        self.night(DEC17)
        self.ok(part([*docs(3), *docs(2, PDF, "pdf")]))
        epic = self.night_of(NIGHT17)
        assert self.nights() == [epic]
        assert set(self.issue(epic)["labels"]) == {"bug", "testing", "epic", "P2"}
        assert self.parent(epic) == self.epic()
        assert [self.parent(self.group_of(m)) for m in (EPUB, PDF)] == [epic, epic]

    def test_should_title_a_group_by_its_format_with_no_commit_hash(self) -> None:
        self.ok(part([*docs(3), *docs(1, PDF, "pdf")]))
        titles = sorted(self.issue(n)["title"] for n in self.groups())
        assert titles == ["fix(epub): 3 EPUB documents lose words", "fix(pdf): 1 PDF document loses words"]

    def test_should_put_no_commit_hash_in_any_title(self) -> None:
        self.ok(part(formats(3, (2, 1, 1))))
        self.ok(part([], run=UNREAD), commit=H2)
        titles = [i["title"] for i in self.state()["issues"].values()]
        assert len(titles) == 6, titles
        assert [t for t in titles if HASH.search(t)] == []
        assert self.issue(self.by_title(RUN_TITLE)[0])["title"] == f"{RUN_TITLE} failed on 17 Dec 2026"

    def test_should_name_the_commit_the_reference_and_the_run_in_the_bodies(self) -> None:
        self.ok(part(docs(2)))
        commit = f"[{H1[:7]}](https://github.com/o/r/commit/{H1})"
        ref = f"[{REF[:7]}](https://github.com/o/r/commit/{REF})"
        for body in (self.issue(self.group_of())["body"], self.issue(self.night_of(NIGHT17))["body"]):
            assert commit in body, body
            assert ref in body, body
            assert RUN_URL in body, body
        assert f"since [{H1[:7]}]" in self.issue(self.group_of())["body"]
        assert "(17 Dec)" in self.issue(self.group_of())["body"]
        self.ok(part([], run=UNREAD), commit=H2)
        run_issue = self.by_title(RUN_TITLE)[0]
        assert f"[{H2[:7]}](https://github.com/o/r/commit/{H2})" in self.issue(run_issue)["body"]

    def test_should_reuse_the_epic_of_the_night_when_the_same_night_runs_again(self) -> None:
        self.ok(part(docs(2)))
        epub = self.group_of()
        self.ok(part([*docs(2), *docs(1, PDF, "pdf")]))
        epic = self.night_of(NIGHT17)
        assert self.nights() == [epic]
        assert self.groups() == [epub, self.group_of(PDF)], "the open group is not filed again"
        assert [self.parent(n) for n in self.groups()] == [epic, epic]
        assert self.still_open(epic) == [], "a sub-issue of the epic is not listed a second time"

    def test_should_share_one_epic_and_one_group_when_a_push_and_a_nightly_run_see_the_same_document(self) -> None:
        self.ok(part(docs(1), scope="only"), commit=H1, event="push")
        epub = self.group_of()
        epic = self.night_of(NIGHT17)
        self.ok(part([*docs(1), *docs(1, PDF, "pdf")]), commit=H2)
        assert self.nights() == [epic]
        assert self.groups() == [epub, self.group_of(PDF)]
        assert [self.parent(n) for n in self.groups()] == [epic, epic]

    def test_should_attach_a_push_finding_to_the_epic_of_its_day_and_write_nothing_else(self) -> None:
        self.ok(part(docs(1)))
        epic = self.night_of(NIGHT17)
        before = self.issue(epic)
        at = self.mark()
        self.ok(part(docs(1, PDF, "pdf"), scope="only"), commit=H2, event="push")
        assert self.parent(self.group_of(PDF)) == epic
        assert self.issue(epic) == before
        assert [c["path"] for c in self.creates(at)] == ["/issues"]
        assert self.patches(epic, at) == []

    def test_should_not_refile_a_regression_open_across_two_nights_and_list_it_once_as_still_open(self) -> None:
        self.night(DEC17)
        self.ok(part(docs(2)))
        epub, first = self.group_of(), self.night_of(NIGHT17)
        self.night(DEC18)
        at = self.mark()
        self.ok(part([*docs(2), *docs(1, PDF, "pdf")]), commit=H2)
        second = self.night_of(NIGHT18)
        assert len(self.creates(at)) == 2, "one epic and the new group, no copy of the open group"
        assert self.groups() == [epub, self.group_of(PDF)]
        assert (self.parent(epub), self.parent(self.group_of(PDF)), self.parent(second)) == (first, second, self.epic())
        assert self.still_open(second) == [f"- #{epub} {self.issue(epub)['title']}"]
        assert self.still_open(first) == []

    def test_should_create_no_epic_for_a_night_with_only_regressions_of_earlier_nights(self) -> None:
        self.night(DEC17)
        self.ok(part(docs(2)))
        self.night(DEC18)
        at = self.mark()
        self.ok(part(docs(2)), commit=H2)
        assert self.creates(at) == []
        assert self.nights() == [self.night_of(NIGHT17)]

    def test_should_drop_a_closed_group_from_the_still_open_list_of_its_night(self) -> None:
        self.night(DEC17)
        self.ok(part([*docs(1), *docs(1, PDF, "pdf")]))
        self.night(DEC18)
        self.ok(part([*docs(1), *docs(1, PDF, "pdf"), row("m/a.md", "text/markdown")]), commit=H2)
        second = self.night_of(NIGHT18)
        assert len(self.still_open(second)) == 2
        self.ok(part([*docs(1), row("m/a.md", "text/markdown")], ok=["books/b0.pdf"]), commit=H3)
        assert self.still_open(second) == [f"- #{self.group_of()} {self.issue(self.group_of())['title']}"]

    def test_should_close_the_epic_of_an_earlier_night_once_its_sub_issues_closed(self) -> None:
        self.night(DEC17)
        self.ok(part(docs(2)))
        first = self.night_of(NIGHT17)
        self.ok(part([], ok=[d["path"] for d in docs(2)]), commit=H2)
        assert self.issue(self.group_of())["state"] == "closed"
        assert self.issue(first)["state"] == "open", "the night that runs keeps its own epic open"
        self.night(DEC18)
        at = self.mark()
        self.ok(part([], ok=[d["path"] for d in docs(2)]), commit=H3)
        assert self.issue(first)["state"] == "closed"
        assert len(self.comments(first, at)) == 1
        assert self.creates(at) == []

    def test_should_keep_an_earlier_epic_open_while_one_of_its_sub_issues_is_open(self) -> None:
        self.night(DEC17)
        self.ok(part([*docs(1), *docs(1, PDF, "pdf")]))
        first = self.night_of(NIGHT17)
        self.night(DEC18)
        self.ok(part(docs(1), ok=["books/b0.pdf"]), commit=H2)
        assert self.issue(self.group_of(PDF))["state"] == "closed"
        assert self.issue(first)["state"] == "open"

    def test_should_not_close_an_epic_on_a_push(self) -> None:
        self.night(DEC17)
        self.ok(part(docs(1)))
        first = self.night_of(NIGHT17)
        self.ok(part([], ok=["books/b0.epub"]), commit=H2)
        self.night(DEC18)
        at = self.mark()
        self.ok(part([], ok=["books/b0.epub"], scope="only"), commit=H3, event="push")
        assert self.issue(first)["state"] == "open"
        assert self.writes(at) == []

    def test_should_keep_every_issue_and_log_when_the_sub_issue_api_fails(self) -> None:
        # the root is issue 1 and the epic of the night issue 2, so the first two attaches to the epic fail
        self.seed(fail_next={"POST /issues/2/sub_issues": 2})
        done = self.ok(part([*docs(2), *docs(1, PDF, "pdf")]))
        assert len(self.groups()) == 2, "both groups are filed"
        assert "WARN" in done.stdout and "#2" in done.stdout, done.stdout
        assert [self.parent(n) for n in self.groups()] == [None, None]
        at = self.mark()
        self.ok(part([*docs(2), *docs(1, PDF, "pdf")]), commit=H2)
        assert self.creates(at) == [], "the next run attaches, it files nothing again"
        assert [self.parent(n) for n in self.groups()] == [2, 2]

    def test_should_keep_the_issue_when_the_epic_cannot_join_the_root(self) -> None:
        self.seed(fail_next={"POST /issues/1/sub_issues": 1})
        done = self.ok(part(docs(1)))
        assert "WARN" in done.stdout, done.stdout
        assert self.parent(self.group_of()) == self.night_of(NIGHT17)

    def test_should_leave_a_summary_that_a_newer_commit_opened_alone_when_a_late_run_reads_an_older_commit(
        self,
    ) -> None:
        self.night(DEC17)
        self.ok(part(docs(1), scope="only"), commit=H3, event="push")
        first, group = self.night_of(NIGHT17), self.group_of()
        state = self.state()
        state["issues"][str(group)]["state"] = "closed"
        self.seed(**state)
        self.night(DEC18)
        before = self.issue(first)
        at = self.mark()
        self.ok(part([], ok=["books/b0.epub"]), commit=H1)
        assert self.issue(first) == before, "the late run changes neither the body nor the state of the newer summary"
        assert self.comments(first, at) == []
        assert self.patches(first, at) == []

    def test_should_attach_a_summary_on_a_later_run_when_the_first_attach_to_the_root_failed(self) -> None:
        self.seed(fail_next={"POST /issues/1/sub_issues": 1})
        done = self.ok(part(docs(1)))
        assert "WARN" in done.stdout, done.stdout
        night = self.night_of(NIGHT17)
        assert self.parent(night) is None
        at = self.mark()
        self.ok(part(docs(1)), commit=H2)
        assert self.parent(night) == self.epic()
        assert self.creates(at) == [], "the later run attaches the summary and files nothing again"

    def test_should_find_the_summary_of_the_run_by_its_marker_when_the_creation_time_of_the_run_is_unknown(
        self,
    ) -> None:
        self.night("2026-11-02T03:00:00Z")  # a day that is not today, so a fallback to today would show
        self.ok(part(docs(1)))
        epic = self.night_of("fix(ci): nightly corpus regressions of 2 Nov 2026")
        # a second open summary, of another day and another run, comes first in the list: only the run id picks the right one
        self.night("2026-11-01T03:00:00Z")
        other = "https://github.com/o/r/actions/runs/777"
        self.ok(part([*docs(1), *docs(1, PDF, "pdf")]), commit=H2, extra=("--run-url", other))
        decoy = self.night_of("fix(ci): nightly corpus regressions of 1 Nov 2026")
        self.seed(fail_next={"GET /actions/runs/424242": 1})
        at = self.mark()
        done = self.ok(part([*docs(1), *docs(1, PDF, "pdf"), *docs(1, DOCX, "docx")]), commit=H3)
        assert "WARN" in done.stdout, done.stdout
        assert self.nights() == [epic, decoy], "the report makes no third summary for the run"
        assert self.parent(self.group_of(DOCX)) == epic
        assert len(self.creates(at)) == 1, "only the new group is filed"

    def test_should_stop_before_a_write_when_the_day_of_the_run_is_unknown_and_no_summary_names_the_run(self) -> None:
        self.night(DEC17)
        self.ok(part(docs(1), scope="only"), commit=H3, event="push")  # the push run makes the summary of 17 Dec
        later = "https://github.com/o/r/actions/runs/555"
        self.seed(fail_next={"GET /actions/runs/555": 1})
        at = self.mark()
        done = self.report(part([*docs(1), *docs(1, PDF, "pdf")]), commit=H4, extra=("--run-url", later))
        assert done.returncode == 1, done.stderr
        assert "the day of run 555 is unknown, so the report writes nothing" in done.stderr, done.stderr
        assert "Traceback" not in done.stderr, "the report stops on purpose, it does not crash"
        assert self.writes(at) == [], "a report that cannot place the day files nothing, so a re-run files it right"
        self.ok(part([*docs(1), *docs(1, PDF, "pdf")]), commit=H4, extra=("--run-url", later))
        assert self.parent(self.group_of(PDF)) == self.night_of(NIGHT17)

    def test_should_attach_a_group_that_a_failed_attach_left_to_the_summary_of_its_own_day(self) -> None:
        self.night(DEC17)
        self.ok(part(docs(1)))
        first, group = self.night_of(NIGHT17), self.group_of()
        state = self.state()
        state["parents"].pop(str(group))
        self.seed(**state)
        self.night(DEC18)
        at = self.mark()
        self.ok(part(docs(1)), commit=H2)
        assert self.parent(group) == first, "the group joins the night that it was found on, not the night of the retry"
        assert self.nights() == [first]
        assert self.creates(at) == []

    def test_should_keep_a_summary_open_while_a_group_of_its_night_awaits_its_attach(self) -> None:
        self.night(DEC17)
        self.ok(part([*docs(1), *docs(1, PDF, "pdf")]))
        first, epub, pdf = self.night_of(NIGHT17), self.group_of(EPUB), self.group_of(PDF)
        state = self.state()
        state["parents"].pop(str(pdf))
        state["issues"][str(epub)]["state"] = "closed"
        state["fail_next"] = {f"POST /issues/{first}/sub_issues": 9}  # the attach keeps failing
        self.seed(**state)
        self.night(DEC18)
        self.ok(part(docs(1, PDF, "pdf"), ok=["books/b0.epub"]), commit=H2)
        assert self.issue(first)["state"] == "open", (
            "the one child that the summary holds is closed, the other regresses"
        )
        state = self.state()
        state["fail_next"] = {}
        self.seed(**state)
        self.ok(part(docs(1, PDF, "pdf"), ok=["books/b0.epub"]), commit=H3)
        assert self.parent(pdf) == first
        assert self.issue(first)["state"] == "open"

    def test_should_reuse_a_summary_that_a_person_closed_for_a_later_report_of_the_same_day(self) -> None:
        self.night(DEC17)
        self.ok(part(docs(1)))
        first = self.night_of(NIGHT17)
        state = self.state()
        state["issues"][str(first)]["state"] = "closed"
        self.seed(**state)
        at = self.mark()
        self.ok(part([*docs(1), *docs(1, PDF, "pdf")]), commit=H2)
        assert self.nights() == [first], "the report makes no second summary with the same day"
        assert self.parent(self.group_of(PDF)) == first
        assert self.patches(first, at) == [], "a closed summary is not rewritten"

    def test_should_leave_a_closed_summary_of_an_earlier_day_as_it_is_on_a_later_night(self) -> None:
        self.night(DEC17)
        self.ok(part(docs(1)))
        first, group = self.night_of(NIGHT17), self.group_of()
        state = self.state()
        state["issues"][str(first)]["state"] = "closed"
        state["issues"][str(group)]["state"] = "closed"
        self.seed(**state)
        self.night(DEC18)
        before = self.issue(first)
        at = self.mark()
        self.ok(part([], ok=[d["path"] for d in docs(1)]), commit=H2)
        assert self.issue(first) == before, "a closed summary keeps its body and its state"
        assert self.comments(first, at) == [], "the night does not close a summary that is closed already"
        assert self.patches(first, at) == []

    def test_should_close_a_summary_of_an_earlier_day_that_holds_no_sub_issue(self) -> None:
        self.night(DEC17)
        self.ok(part(docs(1)))
        first, group = self.night_of(NIGHT17), self.group_of()
        state = self.state()
        state["parents"].pop(str(group))  # the first child never joined: the summary holds none
        state["issues"][str(group)]["state"] = "closed"
        self.seed(**state)
        self.night(DEC18)
        self.ok(part([], ok=[d["path"] for d in docs(1)]), commit=H2)
        assert self.issue(first)["state"] == "closed", "an empty summary of an earlier day does not stay open for ever"

    def test_should_not_attach_a_closed_summary_again_that_the_root_gave_up(self) -> None:
        self.night(DEC17)
        self.ok(part(docs(1)))
        first, group = self.night_of(NIGHT17), self.group_of()
        state = self.state()
        state["issues"][str(first)]["state"] = "closed"
        state["issues"][str(group)]["state"] = "closed"
        state["parents"].pop(str(first))  # the root was full and detached the closed summary
        self.seed(**state)
        self.night(DEC18)
        at = self.mark()
        self.ok(part([], ok=[d["path"] for d in docs(1)]), commit=H2)
        assert self.parent(first) is None, "a closed summary stays detached"
        assert [c for c in self.writes(at) if c["path"].endswith("/sub_issues")] == []


# The migration of the open groups that the root held before the epics of the night, in the form that the report
# lists for the owner; `{epic}` and `{epic_id}` are what the first command returns. ~keep
MIGRATION_EPIC = {
    "title": NIGHT17,
    "body": "The corpus word check found new word regressions on main on 17 Dec 2026.\n\n"
    f"{NIGHT_MARK}2026-12-17 {H1} -->\n",
    "labels": ["bug", "testing", "epic"],
}


class MigrationTests(Base):
    """The migration of the groups that sit straight under the root: one new epic, no copy of any group."""

    def gh(self, *args: str, stdin: str | None = None) -> dict:
        env = self.environment("schedule", "refs/heads/main")
        cmd = [str(self.tmp / "bin" / "gh"), "api", *args]
        done = subprocess.run(cmd, input=stdin, capture_output=True, text=True, env=env, check=True)
        return json.loads(done.stdout)

    def legacy(self) -> tuple[int, list[int]]:
        """The root and two groups under it, as the reporter before the epics of the night left them."""
        self.ok(part([*docs(2), *docs(1, PDF, "pdf")]))
        state = self.state()
        root, groups = self.epic(), self.groups()
        for n, title in zip(
            groups,
            ["bug(epub): 2 documents lose words since 2b3c4d5", "bug(pdf): 1 document loses words since 2b3c4d5"],
            strict=True,
        ):
            state["issues"][str(n)]["title"] = title
            state["parents"][str(n)] = root
        for n in self.nights():
            del state["issues"][str(n)]
            state["parents"].pop(str(n), None)
        self.seed(**state)
        return root, groups

    def test_should_move_the_groups_under_one_new_epic_and_retitle_them_without_a_copy(self) -> None:
        root, groups = self.legacy()
        at = self.mark()
        epic = self.gh("-X", "POST", "repos/o/r/issues", "--input", "-", stdin=json.dumps(MIGRATION_EPIC))
        self.gh("-X", "POST", f"repos/o/r/issues/{root}/sub_issues", "-F", f"sub_issue_id={epic['id']}")
        titles = ["fix(epub): 2 EPUB documents lose words", "fix(pdf): 1 PDF document loses words"]
        for n, title in zip(groups, titles, strict=True):
            kid = ID_BASE + n * 13
            self.gh(
                "-X",
                "POST",
                f"repos/o/r/issues/{epic['number']}/sub_issues",
                "-F",
                f"sub_issue_id={kid}",
                "-F",
                "replace_parent=true",
            )
            self.gh("-X", "PATCH", f"repos/o/r/issues/{n}", "-f", f"title={title}")
        assert len(self.creates(at)) == 1, "the migration creates the epic and nothing else"
        assert [self.issue(n)["title"] for n in groups] == titles
        assert [self.state()["parents"][str(n)] for n in groups] == [epic["number"]] * 2
        assert self.state()["parents"][str(epic["number"])] == root
        at = self.mark()
        self.ok(part([*docs(2), *docs(1, PDF, "pdf")]), commit=H2)
        assert self.creates(at) == [], "the next nightly run on the same day reuses the epic and refiles nothing"
        assert self.groups() == groups

    def test_should_refile_nothing_when_the_nightly_run_comes_before_the_migration(self) -> None:
        root, groups = self.legacy()
        self.seed(run_created=DEC18)
        at = self.mark()
        self.ok(part([*docs(2), *docs(1, PDF, "pdf")]), commit=H2)
        assert self.creates(at) == []
        assert [self.state()["parents"][str(n)] for n in groups] == [root, root]


class ReadableTests(Base):
    """The body, the notes and the date of a group, in the form that a reader scans in a few seconds."""

    def test_should_date_the_first_bad_commit_by_the_commit_when_the_compare_lists_every_commit(self) -> None:
        self.seed(compare_date="2026-12-16T22:10:00Z", compare_total=3, lineage=[REF, H1, H2, H3, H4])
        self.ok(part(docs(2)))
        body = self.issue(self.group_of())["body"]
        assert f"since [{H1[:7]}](https://github.com/o/r/commit/{H1}) (16 Dec).**" in body

    def test_should_date_the_first_bad_commit_by_the_day_of_the_run_when_the_compare_lists_no_commit(self) -> None:
        self.ok(part(docs(2)))
        assert "(17 Dec).**" in self.issue(self.group_of())["body"]

    def test_should_write_the_trend_of_the_last_change_and_keep_it_in_the_body(self) -> None:
        group = docs(3)
        self.ok(part(group))
        n = self.group_of()
        self.ok(part(group[:2], ok=[group[2]["path"]]), commit=H2)
        assert "The trend is better: 1 document recovered at " in self.issue(n)["body"]
        assert self.issue(n)["title"] == "fix(epub): 2 EPUB documents lose words"
        worse = [row("books/b0.epub", words=(("alpha", 5),)), group[1]]
        self.ok(part(worse), commit=H3)
        assert "The trend is worse: 1 got worse at " in self.issue(n)["body"]

    def test_should_name_at_most_ten_documents_in_a_note(self) -> None:
        group = [row(f"books/b{i:02d}.epub") for i in range(14)]
        self.ok(part(group))
        n = self.group_of()
        at = self.mark()
        self.ok(part(group[12:], ok=[d["path"] for d in group[:12]]), commit=H2)
        (note,) = self.comments(n, at)
        listed = "\n".join(f"- `b{i:02d}.epub` (2 before)" for i in range(10))
        assert f"### No lost word left: 12 documents\n\n{listed}\n- … and 2 more\n\n" in note["input"]["body"]

    def test_should_pick_example_words_by_count_with_long_words_first_then_short_words_then_numbers(self) -> None:
        words = (("on", 9), ("the", 8), ("energy", 3), ("packaging", 2), ("us", 1), ("action", 1), ("04", 20))
        short = (("on", 2), ("us", 1))
        self.ok(part([row("books/b0.epub", words=words), row("books/b1.epub", words=short)]))
        table = [line for line in self.issue(self.group_of())["body"].splitlines() if line.startswith("|")]
        assert table[2] == "| `books/b0.epub` | 44 | energy, packaging, action, on, the |"
        assert table[3] == "| `books/b1.epub` | 3 | on, us |"

    def test_should_count_numbers_as_real_words_and_show_how_many_in_the_summary_line(self) -> None:
        self.ok(part([row("books/b0.epub", words=(("04", 10), ("alpha", 2), ("omega", 4)))]))
        first = self.issue(self.group_of())["body"].split("\n\n")[0]
        assert first.endswith("16 real words (10 numbers) are lost."), first
        self.ok(part([row("books/b0.epub", words=(("04", 1),))]), commit=H2)
        assert "1 real word (1 number) is lost." in self.issue(self.group_of())["body"]

    def test_should_pick_the_document_with_the_most_real_words_lost_for_the_reproduce_command(self) -> None:
        self.ok(part([row("books/a.epub", words=(("alpha", 1),)), row("books/z.epub", words=(("alpha", 9),))]))
        body = self.issue(self.group_of())["body"]
        assert "`xberg extract test_documents/books/z.epub --config " in body

    def test_should_show_the_full_path_of_a_group_of_one_document(self) -> None:
        long = "epub/edge-cases/metadata-and-more/se_frankenstein_or_the_modern_prometheus.epub"
        self.ok(part([row(long)]))
        assert f"| `{long}` |" in self.issue(self.group_of())["body"]

    def test_should_keep_two_documents_with_the_same_lost_words_apart_and_say_that_the_second_is_the_same(self) -> None:
        words = (("energy", 3), ("packaging", 2))
        group = [
            row("nougat/n47.epub", words=words),
            row("pdfa/p22.epub", words=words),
            row("books/b1.epub", words=(("energy", 3), ("action", 2))),
        ]
        self.ok(part(group))
        table = [line for line in self.issue(self.group_of())["body"].splitlines() if line.startswith("|")]
        assert table[2] == "| `books/b1.epub` | 5 | energy, action |"
        assert table[3] == "| `nougat/n47.epub` | 5 | energy, packaging |"
        assert table[4] == "| `pdfa/p22.epub` | 5 | energy, packaging (same as nougat/n47.epub) |"

    def test_should_say_that_one_document_and_two_documents_have_no_lost_word_left(self) -> None:
        group = docs(4)
        self.ok(part(group))
        n = self.group_of()
        at = self.mark()
        self.ok(part(group[1:], ok=[group[0]["path"]]), commit=H2)
        self.ok(part(group[3:], ok=[d["path"] for d in group[:3]]), commit=H3)
        one, two = (c["input"]["body"] for c in self.comments(n, at))
        assert "### No lost word left: 1 document\n\n- `b0.epub` (2 before)\n\n" in one
        assert "### No lost word left: 2 documents\n\n- `b1.epub` (2 before)\n- `b2.epub` (2 before)\n\n" in two

    def test_should_write_a_group_of_the_old_form_again_in_the_new_form_without_a_note(self) -> None:
        old = {
            "mime": EPUB,
            "ref": REF,
            "red": H1,
            "between": 3,
            "night": "2026-12-16",
            "docs": {"books/b0.epub": "lost"},
            "rows": {"books/b0.epub": "old"},
        }
        body = (
            f"### Description\n\nold\n\n<!-- corpus-regression: {EPUB} {H1} -->\n"
            f"<!-- corpus-regression-state: {CORPUS.encode_state(old)} -->\n"
        )
        n = self.add_issue("bug(epub): 1 documents lose words since 2b3c4d5", ["bug", "testing"], body)
        at = self.mark()
        self.ok(part([row("books/b0.epub", words=(("alpha", 2), ("omega", 3)))]), commit=H2)
        assert self.comments(n, at) == []
        issue = self.issue(n)
        assert issue["title"] == "fix(epub): 1 EPUB document loses words"
        assert issue["body"].startswith(f"**1 EPUB document loses words since [{H1[:7]}]")
        assert "(16 Dec).** 5 real words are lost." in issue["body"]
        assert CORPUS.decode_state(issue["body"])["oracle"] == 1, "the group is now graded"
        assert "The trend" not in issue["body"]

    def with_state_without(self, n: int, *keys: str) -> None:
        """Write the state of group `n` again as an earlier reporter wrote it: without these keys."""
        issue = self.issue(n)
        state = CORPUS.decode_state(issue["body"])
        assert set(keys) <= set(state), f"the state of a fresh group holds {sorted(state)}"
        # an earlier reporter that wrote no counts wrote no grading mark either ~keep
        lacking = {*keys, "oracle"} if "counts" in keys else set(keys)
        stripped = {k: v for k, v in state.items() if k not in lacking}
        mark = f"<!-- corpus-regression-state: {CORPUS.encode_state(stripped)} -->"
        old = CORPUS.STATE_MARK.sub(mark, issue["body"])
        self.seed(issues={**self.state()["issues"], str(n): {**issue, "body": old}})

    def write_again_without(self, *lacking: str) -> None:
        self.ok(part([row("books/b0.epub"), row("books/b1.epub")]))
        n = self.group_of()
        self.with_state_without(n, *lacking)
        self.ok(part([row("books/b0.epub", words=(("alpha", 5),)), row("books/b1.epub")]), commit=H2)
        assert self.issue(n)["body"].startswith("**2 EPUB documents lose words since ["), lacking

    def test_should_write_a_group_again_when_its_state_has_no_night(self) -> None:
        self.write_again_without("night")

    def test_should_write_a_group_again_when_its_state_has_no_since(self) -> None:
        self.write_again_without("since")

    def test_should_write_a_group_again_when_its_state_has_neither_since_nor_night(self) -> None:
        self.write_again_without("night", "since")

    def test_should_write_a_group_again_when_its_state_has_no_trend(self) -> None:
        self.write_again_without("trend")

    def test_should_write_a_group_again_when_its_state_has_no_rows(self) -> None:
        self.write_again_without("rows")

    def test_should_write_a_group_again_when_its_state_has_no_counts(self) -> None:
        self.write_again_without("counts")

    def test_should_write_a_group_again_when_its_state_has_only_the_first_form_of_keys(self) -> None:
        self.write_again_without("counts", "night", "since", "trend")

    def test_should_date_a_group_with_a_night_and_no_since_by_the_night_and_not_by_the_compare(self) -> None:
        self.ok(part([row("books/b0.epub")]))
        n = self.group_of()
        self.with_state_without(n, "since")
        self.seed(compare_date="2026-12-15T22:10:00Z", compare_total=3, lineage=[REF, H1, H2, H3, H4])
        self.ok(part([row("books/b0.epub", words=(("alpha", 5),))]), commit=H2)
        assert "(17 Dec).**" in self.issue(n)["body"]

    def test_should_date_a_group_with_no_day_in_its_state_by_its_first_bad_commit(self) -> None:
        self.ok(part([row("books/b0.epub")]))
        n = self.group_of()
        self.with_state_without(n, "counts", "night", "since", "trend")
        self.seed(compare_date="2026-12-15T22:10:00Z", compare_total=3, lineage=[REF, H1, H2, H3, H4])
        self.ok(part([row("books/b0.epub", words=(("alpha", 5),))]), commit=H2)
        assert "(15 Dec).**" in self.issue(n)["body"]

    def test_should_date_a_group_with_no_day_in_its_state_by_the_run_when_the_compare_lists_no_commit(self) -> None:
        self.ok(part([row("books/b0.epub")]))
        n = self.group_of()
        self.with_state_without(n, "counts", "night", "since", "trend")
        self.ok(part([row("books/b0.epub", words=(("alpha", 5),))]), commit=H2)
        assert "(17 Dec).**" in self.issue(n)["body"]

    def test_should_date_a_group_with_no_day_in_its_state_by_the_run_when_the_compare_lists_zero_commits(self) -> None:
        self.ok(part([row("books/b0.epub")]))
        n = self.group_of()
        self.with_state_without(n, "counts", "night", "since", "trend")
        self.seed(compare_total=0, lineage=[REF, H1, H2, H3, H4])
        self.ok(part([row("books/b0.epub", words=(("alpha", 5),))]), commit=H2)
        assert "(17 Dec).**" in self.issue(n)["body"]

    def test_should_keep_the_day_of_a_group_state_that_holds_one_when_the_compare_names_another(self) -> None:
        self.seed(compare_date="2026-12-15T22:10:00Z", compare_total=3, lineage=[REF, H1, H2, H3, H4])
        self.ok(part([row("books/b0.epub")]))
        n = self.group_of()
        state = CORPUS.decode_state(self.issue(n)["body"])
        assert (state["since"], state["night"]) == ("2026-12-15", "2026-12-17"), state
        self.seed(compare_date="2026-12-16T22:10:00Z")
        self.ok(part([row("books/b0.epub", words=(("alpha", 5),))]), commit=H2)
        body = self.issue(n)["body"]
        assert "(15 Dec).**" in body, body.splitlines()[0]


class TokenTests(unittest.TestCase):
    """What a token is: the combining marks of a script stay inside the word."""

    def test_should_keep_the_marks_of_thai_hindi_and_arabic_in_one_token(self) -> None:
        thai, hindi = "นี่คือที่ที่มีน้ำ", "नमस्ते दुनिया"
        assert CORPUS.words_of(thai) == {thai: 1}
        assert sorted(CORPUS.words_of(hindi)) == ["दुनिया", "नमस्ते"]
        assert CORPUS.words_of("مَرْحَبًا") == {"مَرْحَبًا": 1}
        assert CORPUS.words_of("الله\u0670") == {"الله\u0670": 1}

    def test_should_keep_the_prolonged_sound_mark_in_a_japanese_run(self) -> None:
        run = "スーパーコンピューター"
        assert CORPUS.words_of(run) == {run: 1}

    def test_should_keep_hebrew_maqaf_and_thai_or_indic_symbols_out_of_words(self) -> None:
        assert list(CORPUS.words_of("אל־הבית")) == ["אל", "הבית"]
        assert list(CORPUS.words_of("שָׁלוֹם")) == ["שָׁלוֹם"]
        assert list(CORPUS.words_of("฿100 ๏ ไทย\u0e48")) == ["100", "ไทย\u0e48"]
        assert list(CORPUS.words_of("₹5 नमस्ते ௳")) == ["5", "नमस्ते"]


class StepOutcomeTests(Base):
    """The report names the step that failed when the job wrote no findings, and counts shards only for a lost shard."""

    def run_issue_body(self) -> str:
        found = self.by_title(RUN_TITLE)
        assert len(found) == 1, found
        return self.issue(found[0])["body"]

    def test_should_say_the_cli_did_not_build_and_link_the_run_when_the_build_failed(self) -> None:
        self.ok(extra=("--expect", "1", "--build-outcome", "failure", "--read-outcome", "skipped"))
        body = self.run_issue_body()
        assert f"the CLI did not build, see {RUN_URL}" in body, body
        assert "shards wrote findings" not in body, body
        assert self.groups() == []

    def test_should_say_the_cli_did_not_build_for_every_shard_of_a_nightly_run(self) -> None:
        self.ok(extra=("--expect", "2", "--build-outcome", "failure", "--read-outcome", "skipped"))
        body = self.run_issue_body()
        assert f"the CLI did not build, see {RUN_URL}" in body, body
        assert "shards wrote findings" not in body, body

    def test_should_say_the_read_did_not_start_when_a_step_before_it_failed(self) -> None:
        self.ok(extra=("--expect", "1", "--build-outcome", "success", "--read-outcome", "skipped"))
        body = self.run_issue_body()
        assert f"the documents were not read, see {RUN_URL}" in body, body
        assert "shards wrote findings" not in body, body

    def test_should_count_the_shards_when_the_build_passed_and_a_shard_wrote_no_findings(self) -> None:
        self.ok(part([], ok=["a"]), extra=("--expect", "2", "--build-outcome", "success", "--read-outcome", "failure"))
        body = self.run_issue_body()
        assert "only 1 of 2 shards wrote findings" in body, body
        assert "did not build" not in body, body

    def test_should_say_the_tests_of_the_word_check_failed_and_link_the_run(self) -> None:
        outcomes = ("--build-outcome", "success", "--read-outcome", "skipped", "--test-outcome", "failure")
        self.ok(extra=("--expect", "2", *outcomes))
        body = self.run_issue_body()
        assert f"the tests of the word check failed, see {RUN_URL}" in body, body
        assert "shards wrote findings" not in body, body
        assert "documents were not read" not in body, body

    def body_for(self, *flags: str, shards: int = 2, found: tuple[dict, ...] = ()) -> str:
        self.ok(*found, extra=("--expect", str(shards), *flags))
        return self.run_issue_body()

    def test_should_count_the_shards_when_the_read_failed_and_no_shard_wrote_findings(self) -> None:
        body = self.body_for("--build-outcome", "success", "--read-outcome", "failure")
        assert "only 0 of 2 shards wrote findings" in body, body
        assert "documents were not read" not in body, body
        assert "did not build" not in body, body

    def test_should_count_the_shards_when_the_read_passed_and_no_shard_wrote_findings(self) -> None:
        body = self.body_for("--build-outcome", "success", "--read-outcome", "success")
        assert "only 0 of 2 shards wrote findings" in body, body
        assert "documents were not read" not in body, body

    def test_should_say_the_read_did_not_start_when_the_read_was_cancelled(self) -> None:
        body = self.body_for("--build-outcome", "success", "--read-outcome", "cancelled")
        assert f"the documents were not read, see {RUN_URL}" in body, body
        assert "shards wrote findings" not in body, body

    def test_should_count_the_shards_when_a_shard_wrote_findings_and_the_read_was_skipped(self) -> None:
        body = self.body_for("--read-outcome", "skipped", found=(part([], ok=["a"]),))
        assert "only 1 of 2 shards wrote findings" in body, body
        assert "documents were not read" not in body, body

    def test_should_count_the_shards_when_a_shard_wrote_findings_and_the_read_was_cancelled(self) -> None:
        body = self.body_for("--read-outcome", "cancelled", found=(part([], ok=["a"]),))
        assert "only 1 of 2 shards wrote findings" in body, body
        assert "documents were not read" not in body, body

    def test_should_count_the_shards_when_the_build_was_skipped_and_the_read_failed(self) -> None:
        body = self.body_for("--build-outcome", "skipped", "--read-outcome", "failure")
        assert "only 0 of 2 shards wrote findings" in body, body
        assert "did not build" not in body, body

    def test_should_count_the_shards_when_the_build_was_cancelled_and_the_read_failed(self) -> None:
        body = self.body_for("--build-outcome", "cancelled", "--read-outcome", "failure")
        assert "only 0 of 2 shards wrote findings" in body, body
        assert "did not build" not in body, body

    def test_should_count_the_shards_when_no_outcome_is_given(self) -> None:
        body = self.body_for()
        assert "only 0 of 2 shards wrote findings" in body, body
        assert "did not build" not in body, body
        assert "documents were not read" not in body, body

    def test_should_say_the_tests_failed_and_not_the_build_when_both_failed(self) -> None:
        body = self.body_for("--build-outcome", "failure", "--read-outcome", "skipped", "--test-outcome", "failure")
        assert f"the tests of the word check failed, see {RUN_URL}" in body, body
        assert "did not build" not in body, body

    def test_should_say_the_build_failed_when_the_test_job_was_cancelled(self) -> None:
        body = self.body_for("--build-outcome", "failure", "--read-outcome", "skipped", "--test-outcome", "cancelled")
        assert f"the CLI did not build, see {RUN_URL}" in body, body
        assert "tests of the word check" not in body, body

    def test_should_file_a_lost_word_when_the_build_passed_and_the_read_failed(self) -> None:
        self.ok(part(docs(3)), extra=("--build-outcome", "success", "--read-outcome", "failure"))
        assert self.by_title(RUN_TITLE) == []
        assert len(self.groups()) == 1


class ShardReadOutcomeTests(Base):
    """Each shard of the nightly run records how its read step ended, so the report names a shard that never read.

    The job result of a matrix is one value for every shard, so it cannot tell a shard that died before the read step
    from a shard whose read step failed. The shard uploads `read-outcome.txt` beside its findings: its name, a space and
    the outcome of the step. ~keep
    """

    NIGHTLY = ("--expect", "2", "--build-outcome", "success")

    def run_issue_body(self) -> str:
        found = self.by_title(RUN_TITLE)
        assert len(found) == 1, found
        return self.issue(found[0])["body"]

    def run_with(self, findings: tuple[dict, ...], outcomes: tuple[str, ...], loose: bool = False) -> str:
        """Report one folder for each findings dict and one for each outcome line; `loose` passes the files."""
        paths = [self.write_part(d) for d in findings]
        for line in outcomes:
            self.parts += 1
            folder = self.tmp / f"part-{self.parts}"
            folder.mkdir()
            (folder / "read-outcome.txt").write_text(line + "\n")
            paths.append(folder)
        if loose:  # one artifact unpacked straight into `parts`: the glob names the files
            paths = [f for p in paths for f in sorted(p.iterdir())]
        cmd = [sys.executable, "-I", str(SCRIPT), "report", "--repo", "o/r", "--commit", H1, "--run-url", RUN_URL]
        cmd += ["--pause", "0", *self.NIGHTLY, *map(str, paths)]
        done = subprocess.run(
            cmd, capture_output=True, text=True, env=self.environment("schedule", "refs/heads/main"), check=False
        )
        assert done.returncode == 0, f"rc={done.returncode} stderr={done.stderr.strip()[-300:]}"
        return self.run_issue_body()

    def test_should_name_the_shard_that_died_before_the_read_step(self) -> None:
        body = self.run_with((part([], ok=["a"], shard="0/2"),), ("1/2 skipped",))
        assert f"the documents of shard 1/2 were not read, see {RUN_URL}" in body, body
        assert "shards wrote findings" not in body, body

    def test_should_name_each_shard_that_died_before_the_read_step(self) -> None:
        body = self.run_with((), ("0/2 skipped", "1/2 cancelled"))
        assert f"the documents of shard 0/2 were not read, see {RUN_URL}" in body, body
        assert f"the documents of shard 1/2 were not read, see {RUN_URL}" in body, body
        assert "shards wrote findings" not in body, body

    def test_should_count_the_shard_whose_read_step_failed_without_findings(self) -> None:
        body = self.run_with((part([], ok=["a"], shard="0/2"),), ("1/2 failure",))
        assert "only 1 of 2 shards wrote findings" in body, body
        assert "documents of shard" not in body, body

    def test_should_count_the_shard_that_read_and_wrote_no_findings(self) -> None:
        body = self.run_with((part([], ok=["a"], shard="0/2"),), ("1/2 success",))
        assert "only 1 of 2 shards wrote findings" in body, body
        assert "documents of shard" not in body, body

    def test_should_name_the_unread_shard_and_count_the_lost_one(self) -> None:
        body = self.run_with((), ("0/2 skipped", "1/2 failure"))
        assert f"the documents of shard 0/2 were not read, see {RUN_URL}" in body, body
        assert "documents of shard 1/2" not in body, body
        assert "only 0 of 2 shards wrote findings" in body, body

    def test_should_not_name_a_shard_that_wrote_findings(self) -> None:
        body = self.run_with((part([], ok=["a"], shard="0/2"),), ("0/2 skipped", "1/2 skipped"))
        assert "documents of shard 0/2" not in body, body
        assert f"the documents of shard 1/2 were not read, see {RUN_URL}" in body, body

    def test_should_read_the_findings_beside_the_outcome_of_one_artifact_unpacked_into_parts(self) -> None:
        body = self.run_with((part([], ok=["a"], shard="0/2"),), ("1/2 skipped",), loose=True)
        assert f"the documents of shard 1/2 were not read, see {RUN_URL}" in body, body

    def test_should_keep_the_findings_when_the_outcome_file_sits_in_the_folder_of_the_shard(self) -> None:
        folder = self.write_part(part(docs(3), shard="0/1"))
        (folder / "read-outcome.txt").write_text("0/1 failure\n")
        cmd = [sys.executable, "-I", str(SCRIPT), "report", "--repo", "o/r", "--commit", H1, "--run-url", RUN_URL]
        cmd += ["--pause", "0", "--expect", "1", str(folder)]
        env = self.environment("schedule", "refs/heads/main")
        done = subprocess.run(cmd, capture_output=True, text=True, env=env, check=False)
        assert done.returncode == 0, done.stderr
        assert self.by_title(RUN_TITLE) == []
        assert len(self.groups()) == 1

    def test_should_count_the_shards_when_no_shard_recorded_an_outcome(self) -> None:
        body = self.run_with((), ())
        assert "only 0 of 2 shards wrote findings" in body, body

    def test_should_ignore_an_outcome_line_that_is_not_a_shard_and_an_outcome(self) -> None:
        body = self.run_with((part([], ok=["a"], shard="0/2"),), ("garbage",))
        assert "only 1 of 2 shards wrote findings" in body, body
        assert "documents of shard" not in body, body


class StandaloneReportTests(Base):
    def checkpoint(self, commit: str = H1) -> int:
        body = (
            f"Historical list\n\n- #42 old issue\nLast checked: old\n<!-- corpus-regression-epic: last {commit} -->\n"
        )
        return self.add_issue(EPIC_TITLE, ["epic", "bug", "testing"], body, state="closed")

    def options(self, checkpoint: int) -> tuple[str, str]:
        return "--checkpoint-issue", str(checkpoint)

    def test_should_file_standalone_groups_and_only_replace_the_closed_checkpoint_marker(self) -> None:
        checkpoint = self.checkpoint()
        before = self.issue(checkpoint)["body"]
        self.ok(part([*docs(2), *docs(1, PDF, "pdf")]), commit=H2, extra=self.options(checkpoint))
        assert self.issue(checkpoint)["body"] == before.replace(H1, H2)
        assert self.issue(checkpoint)["state"] == "closed"
        assert len(self.groups()) == 2
        assert self.nights() == []
        assert self.by_title(EPIC_TITLE) == [checkpoint]
        assert not self.state().get("parents")
        assert all("/sub_issue" not in c["path"] for c in self.writes())
        assert len(self.patches(checkpoint)) == 1

    def test_should_keep_the_checkpoint_on_partial_runs_and_deduplicate_existing_groups(self) -> None:
        checkpoint = self.checkpoint()
        before = self.issue(checkpoint)
        self.ok(part(docs(2), scope="only"), commit=H2, event="push", extra=self.options(checkpoint))
        group = self.group_of()
        at = self.mark()
        self.ok(part(docs(2), scope="only"), commit=H2, event="push", extra=self.options(checkpoint))
        assert self.issue(checkpoint) == before
        assert self.groups() == [group]
        assert self.patches(checkpoint, at) == []
        assert self.creates(at) == []
        assert not self.state().get("parents")

    def test_should_reject_an_older_whole_run_after_a_newer_checkpoint(self) -> None:
        checkpoint = self.checkpoint(H3)
        at = self.mark()
        done = self.ok(part(docs(2)), commit=H2, extra=self.options(checkpoint))
        assert "SKIP" in done.stdout
        assert self.writes(at) == []
        assert self.groups() == []

    def test_should_file_a_failed_run_without_a_tracker_or_checkpoint_advance(self) -> None:
        checkpoint = self.checkpoint()
        before = self.issue(checkpoint)
        self.ok(part([], run=UNREAD), commit=H2, extra=self.options(checkpoint))
        assert self.issue(checkpoint) == before
        assert len(self.by_title(RUN_TITLE)) == 1
        assert self.nights() == []
        assert not self.state().get("parents")
        self.ok(part([], ok=["a.epub"]), commit=H3, extra=self.options(checkpoint))
        assert self.issue(self.by_title(RUN_TITLE)[0])["state"] == "closed"
        assert H3 in self.issue(checkpoint)["body"]

    def test_should_file_each_failed_commit_and_digest_without_changing_other_failures(self) -> None:
        checkpoint = self.checkpoint()
        options = self.options(checkpoint)
        before = self.issue(checkpoint)
        self.ok(part([], run=UNREAD, scope="only"), commit=H2, event="push", extra=options)
        first = self.by_title(RUN_TITLE)[0]
        first_record = self.issue(first)
        self.ok(part([], run=UNREAD, scope="only"), commit=H3, event="push", extra=options)
        self.ok(part([], run=[{"kind": "THIN", "text": "a second reason"}]), commit=H3, extra=options)
        failures = self.by_title(RUN_TITLE)
        assert len(failures) == 3
        at = self.mark()
        self.ok(part([], run=[{"kind": "THIN", "text": "a second reason"}]), commit=H3, extra=options)
        assert self.writes(at) == []
        assert self.issue(first) == first_record
        assert self.issue(checkpoint) == before

    def test_should_keep_a_manually_closed_failure_closed_on_an_exact_rerun(self) -> None:
        checkpoint = self.checkpoint()
        options = self.options(checkpoint)
        self.ok(part([], run=UNREAD), commit=H2, extra=options)
        first = self.by_title(RUN_TITLE)[0]
        state = self.state()
        state["issues"][str(first)]["state"] = "closed"
        self.seed(**state)
        closed = self.issue(first)
        at = self.mark()
        self.ok(part([], run=UNREAD), commit=H2, extra=options)
        assert self.writes(at) == []
        self.ok(part([], run=[{"kind": "THIN", "text": "a second reason"}]), commit=H2, extra=options)
        self.ok(part([], run=UNREAD), commit=H3, extra=options)
        assert len(self.by_title(RUN_TITLE)) == 3
        assert self.issue(first) == closed

    def test_should_order_against_legacy_trackers_but_write_only_the_checkpoint(self) -> None:
        checkpoint = self.checkpoint(H1)
        legacy = self.add_issue(EPIC_TITLE, ["epic"], f"Legacy text\n<!-- corpus-regression-epic: last {H3} -->\n")
        checkpoint_before, legacy_before = self.issue(checkpoint), self.issue(legacy)
        at = self.mark()
        done = self.ok(part(docs(2)), commit=H2, extra=self.options(checkpoint))
        assert "SKIP" in done.stdout
        assert self.writes(at) == []
        self.ok(part([], ok=["a.epub"]), commit=H4, extra=self.options(checkpoint))
        assert self.issue(checkpoint)["body"] == checkpoint_before["body"].replace(H1, H4)
        assert self.issue(legacy) == legacy_before

    def test_should_file_all_groups_even_above_the_legacy_limit(self) -> None:
        checkpoint = self.checkpoint()
        self.ok(part(formats(4)), commit=H2, extra=(*self.options(checkpoint), "--limit", "1"))
        assert len(self.groups()) == 4
        assert self.nights() == []
        assert self.by_title(EPIC_TITLE) == [checkpoint]
        assert H2 in self.issue(checkpoint)["body"]
        assert not self.state().get("parents")

    def test_should_retry_only_remaining_groups_after_a_mid_batch_failure(self) -> None:
        checkpoint = self.checkpoint()
        before = self.issue(checkpoint)
        self.seed(fail_on={"POST /issues": 2})
        done = self.report(part(formats(4)), commit=H2, extra=self.options(checkpoint))
        assert done.returncode != 0
        assert self.issue(checkpoint) == before
        first = self.groups()
        assert len(first) == 1
        at = self.mark()
        self.ok(part(formats(4)), commit=H2, extra=self.options(checkpoint))
        assert len(self.groups()) == 4
        assert first[0] in self.groups()
        assert len(self.creates(at)) == 3
        assert H2 in self.issue(checkpoint)["body"]
        assert self.nights() == []
        assert not self.state().get("parents")

    def test_should_retry_after_a_failed_checkpoint_write_without_refiling_groups(self) -> None:
        checkpoint = self.checkpoint()
        self.seed(fail_next={f"PATCH /issues/{checkpoint}": 1})
        done = self.report(part(docs(2)), commit=H2, extra=self.options(checkpoint))
        assert done.returncode != 0
        assert H1 in self.issue(checkpoint)["body"]
        group = self.group_of()
        at = self.mark()
        self.ok(part(docs(2)), commit=H2, extra=self.options(checkpoint))
        assert self.groups() == [group]
        assert self.creates(at) == []
        assert H2 in self.issue(checkpoint)["body"]
        assert not self.state().get("parents")

    def test_should_stop_without_writes_when_the_checkpoint_has_no_marker(self) -> None:
        checkpoint = self.add_issue(EPIC_TITLE, ["epic"], "Historical text", state="closed")
        at = self.mark()
        done = self.report(part(docs(2)), commit=H2, extra=self.options(checkpoint))
        assert done.returncode != 0
        assert self.writes(at) == []


if __name__ == "__main__":
    unittest.main()

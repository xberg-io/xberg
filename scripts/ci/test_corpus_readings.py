"""The time limit for all scans of a run, and the readings of scans that one run keeps for the next.

The tests run the real `run`, `readings` and `report` commands with a fake extractor, a fake `tesseract` and a fake `gh`.
The fake `tesseract` writes the name of each page that it reads to a file, so a test can say what was read again.
"""

from __future__ import annotations

import contextlib
import hashlib
import importlib.util
import json
import re
import subprocess
import tempfile
import unittest
from collections.abc import Iterator
from pathlib import Path
from typing import Any
from unittest import mock

HERE = Path(__file__).parent


def load(name: str, file: str) -> Any:
    spec = importlib.util.spec_from_file_location(name, HERE / file)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


SPOTS = load("readings_blind_spots", "test_corpus_blind_spots.py")
GRADING, FLOW, FIXTURE, CORPUS = SPOTS.GRADING, SPOTS.FLOW, SPOTS.FIXTURE, SPOTS.CORPUS
LINES, TEXT, SCAN = SPOTS.LINES, SPOTS.TEXT, SPOTS.SCAN
SCANS = [f"b/s{n}.scan" for n in range(4)]
TINY = "0.001"  # seconds: over after the first page


class Scans(SPOTS.BlindSpots):
    """Four scans that the reference build read whole, and one text file."""

    def setUp(self) -> None:
        super().setUp()
        whole = "\n".join(LINES)
        for rel in SCANS:
            self.put(f"{rel}.ocr", whole)
        self.stage({rel: (whole, whole, None) for rel in SCANS})
        self.pages = self.tmp / "pages-read"
        self.env = {"FAKE_TESSERACT_CALLS": str(self.pages)}

    def read_pages(self) -> list[str]:
        """The pages that Tesseract read since the last call."""
        found = [Path(ln).name for ln in self.pages.read_text().splitlines()] if self.pages.exists() else []
        self.pages.write_text("")
        return found

    def go(self, *extra: str, env: dict[str, str] | None = None) -> tuple[int, str, Path]:
        self.runs += 1
        out = self.tmp / f"out-{self.runs}"
        args = ("--reference", str(self.ref), "--noise-passes", "1", *extra)
        code, text = self.cli(out, *args, env={**self.env, **(env or {})})
        return code, text, out

    def lose_a_line(self, *rels: str) -> None:
        for rel in rels:
            self.reads(rel, LINES[:-1])

    def make(self, out: Path, *extra: str, env: dict[str, str] | None = None) -> str:
        """Run `readings`; the return value is what it printed."""
        args = ("readings", "--root", str(self.root), "--out", str(out), "--tooling", str(self.tooling), *extra)
        done = FIXTURE.run_full(*args, env=self.with_tools({**self.env, **(env or {})}))
        assert done.returncode == 0, done.stdout + done.stderr
        return done.stdout


class LimitTests(Scans):
    def test_should_stop_at_the_limit_and_keep_the_findings_made_before_it(self) -> None:
        self.lose_a_line(TEXT, *SCANS)
        code, text, out = self.go("--scan-limit", TINY)
        data = json.loads((out / "findings.json").read_text())
        assert code == 1
        assert sorted(self.rows(data)) == [TEXT, SCANS[0]], text
        for rel in SCANS[1:]:
            assert (
                f"UNREAD-SCAN {rel} 12 lost tokens not confirmed: the time for scans ended before its first page"
                in text
            )
        assert "UNCONFIRMED" not in text, text
        assert self.read_pages() == ["s0.scan"]

    def test_should_fail_when_only_unread_scans_are_left_and_file_no_failed_run(self) -> None:
        for rel in SCANS:
            self.reads(rel, [*LINES[:-1], LINES[-1].replace("Account", "Acc0unt")])
            self.put(f"{rel}.ocr", "\n".join(LINES[:-1]))  # no reading holds the lost word, so nothing is proven
        code, text, out = self.go("--scan-limit", TINY)
        data = json.loads((out / "findings.json").read_text())
        assert (code, data["rows"], data["run"]) == (1, [], []), text
        self.ok({**data, "_lists": str(out)}, commit=FLOW.H1)
        assert self.groups() == []

    def test_should_leave_the_issue_of_an_unread_scan_open(self) -> None:
        self.lose_a_line(*SCANS)
        _, _, out = self.go()
        self.ok({**json.loads((out / "findings.json").read_text()), "_lists": str(out)}, commit=FLOW.H1)
        number = self.one_group()
        _, _, out = self.go("--scan-limit", "0")
        data = json.loads((out / "findings.json").read_text())
        assert not set(data["ok"]) & set(SCANS)
        self.ok({**data, "_lists": str(out)}, commit=FLOW.H2)
        assert self.issue(number)["state"] == "open"
        assert set(CORPUS.decode_state(self.issue(number)["body"])["docs"]) == set(SCANS)

    def test_should_read_every_scan_with_no_limit(self) -> None:
        self.lose_a_line(*SCANS)
        code, text, _ = self.go()
        assert (code, "UNREAD-SCAN " in text, sorted(self.read_pages())) == (1, False, [Path(s).name for s in SCANS])

    def test_should_need_and_start_no_tesseract_with_a_limit_of_zero(self) -> None:
        self.lose_a_line(SCANS[0])
        code, text, _ = self.go("--scan-limit", "0")
        assert (code, text.count("UNREAD-SCAN "), self.read_pages()) == (1, 1, []), text
        with mock.patch.object(CORPUS.shutil, "which", side_effect=lambda tool: tool != "tesseract" or None):
            assert CORPUS.missing_tool(self.ref, 0) is None
            assert CORPUS.missing_tool(self.ref, 1) == CORPUS.TESSERACT_HELP


class NextNightTests(Scans):
    def nights(self) -> list[tuple[int, str]]:
        """Nights with the same documents and a small limit, each from the readings of the one before, up to 9."""
        done: list[tuple[int, str]] = []
        kept: tuple[str, ...] = ()
        while len(done) < 9 and (not done or "ended before" in done[-1][1]):
            code, text, out = self.go("--scan-limit", TINY, *kept)
            done.append((code, text))
            kept = ("--readings", str(out / "readings"))
        return done

    def test_should_read_the_rest_the_next_night_and_fail_only_for_a_proven_loss(self) -> None:
        self.lose_a_line(*SCANS)
        nights = self.nights()
        assert [code for code, _ in nights] == [1, 1, 1, 1]
        assert sorted(self.read_pages()) == [Path(s).name for s in SCANS], "no scan is read twice"
        last = nights[-1][1]
        assert ("UNCONFIRMED" in last, "UNREAD-SCAN " in last) == (False, False), last
        assert all(f"LOST {rel} Account x1" in last for rel in SCANS), last

    def test_should_be_green_the_night_that_finishes_when_nothing_is_proven(self) -> None:
        for rel in SCANS:
            self.put(f"{rel}.ocr", "\n".join(LINES[:-1]))
        self.lose_a_line(*SCANS)
        assert [code for code, _ in self.nights()] == [1, 1, 1, 0]

    def test_should_finish_the_second_night_when_the_limit_holds_half_of_the_scans(self) -> None:
        self.lose_a_line(*SCANS)
        kept, unread = [], []
        for limit in ("1", "60"):
            code, text, out = self.go("--scan-limit", limit, *kept, env={"FAKE_TESSERACT_SLEEP": "0.6"})
            assert code == 1
            unread.append("UNREAD-SCAN " in text)
            kept = ["--readings", str(out / "readings")]
        assert unread == [True, False]
        assert sorted(self.read_pages()) == [Path(s).name for s in SCANS]

    def test_should_go_on_inside_a_scan_of_several_pages(self) -> None:
        env = SPOTS.ScanTests.scanned_pdf(self)
        self.env |= env
        self.reads("b/two.pdf", LINES[:-1])
        nights = self.nights()
        assert ["UNREAD-SCAN " in text for _, text in nights] == [True, False]
        assert "not confirmed: the time for scans ended before page 2 of 2" in nights[0][1], nights[0][1]
        assert self.read_pages() == ["page-1.pgm", "page-2.pgm"]
        assert "LOST b/two.pdf Account x1" in nights[-1][1], nights[-1][1]

    def kept(self) -> tuple[str, str]:
        """The readings of the last run, for the next one."""
        return "--readings", str(self.tmp / f"out-{self.runs}/readings")

    def test_should_try_a_failing_page_once_in_a_run_and_in_two_runs_for_each_version(self) -> None:
        self.put(f"{SCANS[0]}.fail", "")
        self.lose_a_line(SCANS[0])
        tried, kept = [], ()
        for version in ("5.0.0",) * 3 + ("5.9.9",) * 3:
            code, text, _ = self.go(*kept, env={"FAKE_TESSERACT_VERSION": version})
            assert (code, "the reading failed or timed out on its only page" in text) == (1, True), text
            tried.append(len(self.read_pages()))
            kept = self.kept()
        assert tried == [1, 1, 0, 1, 1, 0]

    def test_should_read_only_the_failed_page_again_with_another_version(self) -> None:
        self.env |= SPOTS.ScanTests.scanned_pdf(self)
        failing = Path(self.env["FAKE_TESSERACT_PAGES"]) / "page-2.pgm.fail"
        failing.write_text("")
        self.reads("b/two.pdf", LINES[:-1])
        self.go()
        self.go(*self.kept())
        assert self.read_pages() == ["page-1.pgm", "page-2.pgm", "page-2.pgm"]
        failing.unlink()
        code, text, out = self.go(*self.kept(), env={"FAKE_TESSERACT_VERSION": "5.9.9"})
        assert (code, "LOST b/two.pdf Account x1" in text, self.read_pages()) == (1, True, ["page-2.pgm"]), text
        kept = json.loads((out / "readings/b/two.pdf.json").read_text())
        assert (kept["version"], kept["failed_version"], kept["failed"]) == ("5.0.0", "5.9.9", {})

    def test_should_name_the_failed_page_when_no_time_is_left_to_try_it_again(self) -> None:
        self.put(f"{SCANS[0]}.fail", "")
        self.lose_a_line(SCANS[0])
        self.go()
        _, text, _ = self.go("--scan-limit", "0", *self.kept())
        assert "not confirmed: the reading failed or timed out on its only page" in text, text

    def test_should_hand_on_a_held_reading_that_the_run_does_not_need(self) -> None:
        self.lose_a_line(*SCANS)
        _, _, first = self.go()
        held = {f.name: f.read_text() for f in (first / "readings/b").iterdir()}
        kept = self.kept()
        for rel in SCANS:
            self.reads(rel, LINES)
        self.put(SCANS[3], "another image")
        self.read_pages()
        shards = [self.go("--shard", f"{n}/2", *kept)[2] / "readings/b" for n in range(2)]
        found = [{f.name: f.read_text() for f in folder.iterdir()} for folder in shards if folder.exists()]
        assert sum(map(len, found)) == 3, "each reading is in one shard"
        assert {name: text for part in found for name, text in part.items()} == {
            name: text for name, text in held.items() if name != "s3.scan.json"
        }
        assert self.read_pages() == []

    def test_should_hand_on_the_held_readings_before_it_reads_a_document(self) -> None:
        self.lose_a_line(SCANS[0])
        self.go()
        out = self.tmp / "stopped"
        args = ["run", "--exe", "none", "--root", str(self.root), "--out", str(out), "--tooling", str(self.tooling)]
        argv = mock.patch.object(CORPUS.sys, "argv", ["corpus-baseline.py", *args, *self.kept()])
        stop = mock.patch.object(CORPUS, "run_all", side_effect=KeyboardInterrupt)
        with argv, stop, contextlib.suppress(KeyboardInterrupt):
            CORPUS.main()
        assert (out / f"readings/{SCANS[0]}.json").is_file()

    def test_should_keep_a_reading_that_it_used_for_the_night_after(self) -> None:
        self.lose_a_line(SCANS[0])
        kept: tuple[str, ...] = ()
        for _ in range(3):
            _, _, out = self.go(*kept)
            kept = ("--readings", str(out / "readings"))
        assert self.read_pages() == ["s0.scan"]
        assert [f.name for f in (out / "readings").rglob("*") if f.is_file()] == ["s0.scan.json"]


class GrownTests(Scans):
    def test_should_name_the_new_text_of_a_scan_that_only_grew_and_is_not_read(self) -> None:
        self.reads(SCANS[0], [*LINES, *(f"new{n} words{n}" for n in range(200))])
        code, text, _ = self.go("--scan-limit", "0")
        line = f"UNREAD-SCAN {SCANS[0]} new text not confirmed: the time for scans ended before its first page"
        assert (code, line in text.splitlines()) == (1, True), text


class FailedPageTests(Scans):
    """A page that Tesseract cannot read: a loss that nothing confirms must not go into the reference."""

    def fail(self, rel: str) -> None:
        self.put(f"{rel}.fail", "")

    def test_should_fail_a_changed_scan_whose_page_fails_and_file_nothing(self) -> None:
        self.fail(SCANS[0])
        self.lose_a_line(SCANS[0])
        code, text, out = self.go()
        data = json.loads((out / "findings.json").read_text())
        line = f"UNREAD-SCAN {SCANS[0]} 12 lost tokens not confirmed: the reading failed or timed out on its only page"
        assert (code, line in text.splitlines(), "UNCONFIRMED" in text) == (1, True, False), text
        assert (data["rows"], data["run"], SCANS[0] in data["ok"]) == ([], [], False)

    def test_should_pass_a_scan_that_did_not_change_and_name_one_that_only_grew(self) -> None:
        self.fail(SCANS[0])
        for more, grew in ((0, False), (200, True)):
            with self.subTest(more=more):
                self.reads(SCANS[0], [*LINES, *(f"new{n} words{n}" for n in range(more))])
                code, text, _ = self.go()
                assert (code, f"GREW {SCANS[0]} " in text, "UNREAD-SCAN" in text) == (int(grew), grew, False), text

    def test_should_pass_when_ledger_lines_accept_every_lost_word(self) -> None:
        self.fail(SCANS[0])
        whole, now = "\n".join(LINES), "\n".join(LINES[:-1])
        want, held = CORPUS.words_of(whole), CORPUS.words_of(now)
        numbers, left = CORPUS.numbers_of(whole), CORPUS.numbers_of(now)
        pairs = [(w, n, held[w]) for w, n in want.items() if held[w] < n]
        pairs += [(w, n, left[w]) for w, n in numbers.items() if left[w] < n]
        self.ledger("\n".join(f"{SCANS[0]}\t{w}\t{n}\t{m}\tthe page fails" for w, n, m in pairs))
        self.lose_a_line(SCANS[0])
        code, text, _ = self.go()
        assert code == 0, text

    def test_should_count_what_the_other_pages_prove_and_name_the_page_that_failed(self) -> None:
        self.env |= SPOTS.ScanTests.scanned_pdf(self)
        failing = Path(self.env["FAKE_TESSERACT_PAGES"]) / "page-2.pgm.fail"
        failing.write_text("")
        reason = "lost tokens not confirmed: the reading failed or timed out on page 2 of 2"
        # the first line is on the page that is read; its words that the lost page can hold too stay unproven ~keep
        for gone, proven, unsure in ((0, "LOST b/two.pdf one x1", 9), (-1, "", 12)):
            with self.subTest(line=gone):
                self.reads("b/two.pdf", [ln for ln in LINES if ln is not LINES[gone]])
                code, text, _ = self.go()
                assert (code, "LOST " in text, proven in text) == (1, bool(proven), True), text
                assert f"UNREAD-SCAN b/two.pdf {unsure} {reason}" in text, text

    def two_pages(self, second: list[str]) -> Path:
        """A scan of two pages whose second page holds `second`; the return value makes that page fail."""
        self.env |= SPOTS.ScanTests.scanned_pdf(self)
        pages = Path(self.env["FAKE_TESSERACT_PAGES"])
        (pages / "page-2.pgm.ocr").write_text("\n".join(second))
        return pages / "page-2.pgm.fail"

    def test_should_not_call_a_text_repeated_that_the_failed_page_can_hold(self) -> None:
        failing = self.two_pages([*LINES[6:], *LINES[:6]])
        self.reads("b/two.pdf", [*LINES, *LINES[:6]])
        code, text, _ = self.go()
        assert (code, "REPEATED" in text) == (0, False), text
        failing.write_text("")
        code, text, out = self.go()
        data = json.loads((out / "findings.json").read_text())
        want = sum(CORPUS.words_of("\n".join(LINES)).values())
        line = "UNREAD-SCAN b/two.pdf new text not confirmed: the reading failed or timed out on page 2 of 2; "
        counts = f"twice, {want} words before, {want + want // 2} now; a ledger line for * accepts it, "
        assert (code, line in text, counts in text, "REPEATED" in text) == (1, True, True, False), text
        assert (data["rows"], "b/two.pdf" in data["ok"]) == ([], False)
        self.ledger(f"b/two.pdf\t*\t{want}\t{want + want // 2}\tthe page fails")
        assert self.go()[0] == 0

    def test_should_fail_growth_when_a_page_fails_and_the_read_part_does_not_repeat(self) -> None:
        failing = self.two_pages([*LINES[6:], *LINES[:6]])
        failing.write_text("")
        more = [f"new{n} words{n}" for n in range(50)]
        self.reads("b/two.pdf", [*LINES, *more])
        code, text, _ = self.go()
        assert (
            code,
            "UNREAD-SCAN b/two.pdf new text not confirmed: the reading failed or timed out on page 2 of 2" in text,
            "GREW" in text,
        ) == (1, True, False), text

    def test_should_keep_the_issue_of_a_repeat_while_a_page_fails(self) -> None:
        failing = self.two_pages(LINES[6:])
        self.reads("b/two.pdf", [*LINES, *LINES[:6]])
        self.night(env=self.env)
        number = self.one_group()
        before = self.issue(number)["body"]
        failing.write_text("")
        code, text, _ = self.night(commit=FLOW.H2, env=self.env)
        assert (code, self.issue(number)["state"], self.issue(number)["body"]) == (1, "open", before), text
        failing.unlink()
        self.reads("b/two.pdf", LINES)
        self.night(commit=FLOW.H3, env=self.env)
        assert self.issue(number)["state"] == "closed"

    def test_should_keep_a_recorded_word_that_a_failed_page_can_hold(self) -> None:
        failing = self.two_pages(LINES[6:])
        self.reads("b/two.pdf", LINES[1:-1])
        self.night(env=self.env)
        number = self.one_group()
        failing.write_text("")
        _, text, data = self.night(commit=FLOW.H2, env=self.env)
        assert self.rows(data)["b/two.pdf"]["partial"], text
        self.reads("b/two.pdf", LINES[:-1])  # the first line is back, the last one is not
        assert self.cli(self.ref, "--noise-passes", "1", env=self.env)[0] == 0
        (self.ref / "commit.txt").write_text(FLOW.NEWER_REF + "\n")
        self.night(commit=FLOW.H3, env=self.env)
        assert self.issue(number)["state"] == "open"

    def test_should_keep_a_recorded_sign_when_the_digits_are_lost_and_a_page_fails(self) -> None:
        def rebaseline(text: list[str]) -> None:
            self.reads("b/two.pdf", text)
            assert self.cli(self.ref, "--noise-passes", "1", env=self.env)[0] == 0

        plain = ["alder birch cedar dogwood elm", "fir ginkgo hazel ivy juniper", "larch maple oak pine rowan"]
        failing = self.two_pages(["-5.40"])
        (failing.parent / "page-1.pgm.ocr").write_text("\n".join([*plain, "+5.40"]))
        rebaseline([*plain, "-5.40"])
        self.reads("b/two.pdf", [*plain, "+5.40"])
        code, text, _ = self.night(env=self.env)
        assert (code, "LOST b/two.pdf -5.40 x1" in text) == (1, True), text
        number = self.one_group()
        failing.write_text("")
        self.reads("b/two.pdf", plain)
        code, text, _ = self.night(commit=FLOW.H2, env=self.env)
        assert (code, "LOST b/two.pdf 40 x1" in text, "-5.40" in text) == (1, True, False), text
        rebaseline(plain)
        (self.ref / "commit.txt").write_text(FLOW.NEWER_REF + "\n")
        for shown, state in (("+5.40", "open"), ("+5.40 -5.40", "closed")):
            with self.subTest(shown=shown):
                self.reads("b/two.pdf", [*plain, shown])
                self.night(commit=FLOW.H3, env=self.env)
                assert self.issue(number)["state"] == state

    def test_should_name_a_lost_sign_that_a_failed_page_can_hold(self) -> None:
        self.fail(SCANS[0])
        self.reads(SCANS[0], [LINES[0].replace("-", ""), *LINES[1:]])
        code, text, _ = self.go()
        assert (code, f"UNREAD-SCAN {SCANS[0]} 1 lost token not confirmed: " in text) == (1, True), text


class PartialRowTests(FLOW.Base):
    """An issue whose document a later run reads in part: its row names only the losses that the run can prove."""

    A = "books/a.epub"

    def partial(self, *words: tuple[str, int]) -> dict:
        return {**FLOW.row(self.A, words=words), "partial": True}

    def after(self, first: dict, *later: dict) -> tuple[int, dict]:
        """The number and the state of the issue after a run with each of these rows."""
        for row, commit in zip((first, *later), (FLOW.H1, FLOW.H2), strict=False):
            self.ok(FLOW.part([row]), commit=commit)
        number = self.group_of()
        return number, CORPUS.decode_state(self.issue(number)["body"])

    def rebaselined(self, number: int, **words: int) -> str:
        """The state of the issue after a run with a new reference that reads these words."""
        self.ok(FLOW.part([], ok=[self.A], ref=FLOW.NEWER_REF, _words={self.A: words}), commit=FLOW.H3)
        return self.issue(number)["state"]

    def test_should_change_nothing_when_the_row_names_fewer_of_the_recorded_words(self) -> None:
        number, _ = self.after(FLOW.lost(self.A, 4))
        since = self.mark()
        self.ok(FLOW.part([self.partial(("alpha", 1))]), commit=FLOW.H2)
        assert (self.comments(number, since), self.patches(number, since)) == ([], [])
        assert self.rebaselined(number, alpha=3) == "open"
        assert self.rebaselined(number, alpha=4) == "closed"

    def test_should_ask_for_a_new_lost_word_and_for_the_recorded_ones(self) -> None:
        for words, state in (({"alpha": 4}, "open"), ({"beta": 1}, "open"), ({"alpha": 4, "beta": 1}, "closed")):
            with self.subTest(words=words):
                self.seed(issues={}, parents={})
                number, held = self.after(FLOW.lost(self.A, 4), self.partial(("beta", 1)))
                assert held["counts"][self.A][0] == 4
                assert self.rebaselined(number, **words) == state

    def test_should_show_a_loss_that_grew_and_keep_the_recorded_words(self) -> None:
        number, held = self.after(FLOW.lost(self.A, 4), self.partial(("beta", 9)))
        assert held["counts"][self.A][0] == 9
        assert self.rebaselined(number, beta=9) == "open"

    def test_should_not_close_when_the_issue_recorded_no_word_list(self) -> None:
        whole = {**FLOW.lost(self.A, 4), "real_distinct": 10**6}  # the row does not give every lost word
        for count in (1, 9):
            with self.subTest(count=count):
                self.seed(issues={}, parents={})
                number, held = self.after(whole, self.partial(("alpha", count)))
                assert self.A not in held["back"]
                assert self.rebaselined(number, alpha=99) == "open"

    def test_should_keep_the_issue_open_when_a_partial_row_names_more_words_than_a_row_prints(self) -> None:
        """The second list does not fit in the text of an issue, so the issue then holds no list of the document."""
        for count, stored in ((CORPUS.WORDS_PER_ROW + 5, True), (4000, False)):
            with self.subTest(count=count):
                self.seed(issues={}, parents={})
                others = {hashlib.sha256(str(k).encode()).hexdigest()[:12]: 1 for k in range(count)}
                row = self.partial(*others.items())
                number, held = self.after(FLOW.lost(self.A, count + 1), row)
                assert len(held["back"].get(self.A, [])) == (count + 1 if stored else 0)
                assert (held["cut"], held["counts"][self.A][0]) == ([] if stored else [self.A], count + 1)
                since = self.mark()
                self.ok(FLOW.part([row]), commit=FLOW.H2)
                assert (self.comments(number, since), self.patches(number, since)) == ([], [])
                assert self.rebaselined(number, alpha=count + 1) == "open"
                assert self.rebaselined(number, alpha=count + 1, **others) == ("closed" if stored else "open")

    def test_should_say_that_a_document_is_read_again_after_a_failed_read(self) -> None:
        self.ok(FLOW.part([FLOW.lost(self.A, 4)]))
        self.ok(FLOW.part([FLOW.row(self.A, kind="fails")]), commit=FLOW.H2)
        self.ok(FLOW.part([self.partial(("alpha", 1))]), commit=FLOW.H3)
        state = CORPUS.decode_state(self.issue(self.group_of())["body"])
        assert (state["unread"], state["counts"][self.A][0]) == ({}, 4)

    def test_should_take_the_whole_row_of_a_later_run(self) -> None:
        _, held = self.after(self.partial(("alpha", 4)), FLOW.lost(self.A, 1))
        assert (held["counts"][self.A][0], held["back"][self.A][0][:2]) == (1, ["alpha", 1])


class StoredTests(Scans):
    def setUp(self) -> None:
        super().setUp()
        self.lose_a_line(SCANS[0])
        _, self.live, out = self.go()
        self.held = out / "readings"
        self.file = self.held / f"{SCANS[0]}.json"
        self.read_pages()

    def findings(self, text: str) -> list[str]:
        return [ln for ln in text.splitlines() if not ln.startswith("CHECKED ")]

    def again(self) -> tuple[str, list[str]]:
        """The output of a run with the stored readings, and the pages that it read."""
        _, text, _ = self.go("--readings", str(self.held))
        return text, self.read_pages()

    def test_should_find_the_same_with_a_stored_reading_as_with_a_new_one(self) -> None:
        text, pages = self.again()
        assert (self.findings(text), pages) == (self.findings(self.live), [])

    def test_should_read_again_when_the_stored_reading_does_not_fit(self) -> None:
        good = json.loads(self.file.read_text())
        cases = {
            "other bytes": json.dumps({**good, "sha256": "0" * 64}),
            "other rules": json.dumps({**good, "rules": good["rules"] + 1}),
            "other schema": json.dumps({**good, "schema": good["schema"] + 1}),
            "cut off": self.file.read_text()[:-20],
            "no object": "[]",
            "no pages": json.dumps({k: v for k, v in good.items() if k != "pages"}),
            "not text": b"\xff\xfe\x00",
            "a page that is no text": json.dumps({**good, "texts": {"1": None}}),
            "tries that are no number": json.dumps({**good, "texts": {}, "failed": {"1": "2"}}),
            "pages below zero": json.dumps({**good, "pages": -1}),
            "no version of the failures": json.dumps({k: v for k, v in good.items() if k != "failed_version"}),
        }
        for name, body in cases.items():
            with self.subTest(case=name):
                self.file.write_bytes(body if isinstance(body, bytes) else body.encode())
                text, pages = self.again()
                assert (self.findings(text), pages) == (self.findings(self.live), ["s0.scan"])

    def test_should_take_a_whole_reading_of_another_version_and_language(self) -> None:
        good = json.loads(self.file.read_text())
        self.file.write_text(json.dumps({**good, "version": "4.0.0", "language": "eng+deu"}))
        assert self.again()[1] == []

    def test_should_start_a_part_of_another_language_again(self) -> None:
        good = json.loads(self.file.read_text())
        self.file.write_text(json.dumps({**good, "language": "eng+deu", "pages": 2}))
        assert self.again()[1] == ["s0.scan"]
        assert json.loads((self.tmp / f"out-{self.runs}/readings/{SCANS[0]}.json").read_text()) == good

    def test_should_try_a_page_once_when_one_run_asks_twice(self) -> None:
        self.put(f"{SCANS[1]}.fail", "")
        readings = CORPUS.Readings(self.root, None, self.tmp / "twice")
        with mock.patch.object(CORPUS, "read_page", return_value=None) as read:
            first = readings.text(SCANS[1])
            assert readings.text(SCANS[1]) == first == ("", "the reading failed or timed out on its only page")
        assert read.call_count == 1

    def test_should_ask_for_no_version_of_tesseract_with_a_limit_of_zero(self) -> None:
        good = json.loads(self.file.read_text())
        self.file.write_text(json.dumps({**good, "texts": {}, "failed": {"1": CORPUS.PAGE_TRIES}}))
        readings = CORPUS.Readings(self.root, self.held, self.tmp / "none", limit=0)
        with mock.patch.object(CORPUS, "tesseract_version", return_value="5.0.0") as version:
            assert readings.text(SCANS[0]) == ("", "the reading failed or timed out on its only page")
        assert version.call_count == 0

    def test_should_end_at_the_limit_when_a_stored_reading_claims_too_many_pages(self) -> None:
        good = json.loads(self.file.read_text())
        self.file.write_text(json.dumps({**good, "pages": 10**9}))

        def few(*bounds: int) -> Iterator[int]:
            for number in range(*bounds):
                assert number < 10, "the run goes through all pages after the limit or before it"
                yield number

        readings = CORPUS.Readings(self.root, self.held, self.tmp / "far", limit=1e-9)
        counted = mock.patch.object(CORPUS, "range", few, create=True)
        with counted, mock.patch.object(CORPUS, "read_page", return_value="a word") as read:
            missing = readings.text(SCANS[0]).missing
        assert (missing, read.call_count) == ("the time for scans ended before page 3 of 1000000000", 1)

    def test_should_leave_the_last_page_when_the_run_is_stopped_while_it_writes(self) -> None:
        readings = CORPUS.Readings(self.root, None, self.held)
        before = self.file.read_text()
        stop = mock.patch.object(CORPUS.Path, "replace", side_effect=KeyboardInterrupt)
        with contextlib.suppress(KeyboardInterrupt), stop:
            readings.save(SCANS[0], {"pages": 1})
        assert self.file.read_text() == before

    def test_should_not_leave_a_reading_folder_when_the_copy_is_stopped(self) -> None:
        held = self.tmp / "held-copy"
        held.mkdir()
        good = json.loads(self.file.read_text())
        for rel in SCANS[:2]:
            reading = {**good, "sha256": hashlib.sha256((self.root / rel).read_bytes()).hexdigest()}
            (held / f"{rel}.json").parent.mkdir(parents=True, exist_ok=True)
            (held / f"{rel}.json").write_text(json.dumps(reading))
        out = self.tmp / "cancelled-copy"
        readings = CORPUS.Readings(self.root, held, out)
        original, writes = CORPUS.Path.write_text, []

        def stop_after_one(file: Path, data: str, *args: Any, **kwargs: Any) -> int:
            if writes:
                raise KeyboardInterrupt
            writes.append(file)
            return original(file, data, *args, **kwargs)

        with mock.patch.object(CORPUS.Path, "write_text", stop_after_one), contextlib.suppress(KeyboardInterrupt):
            readings.keep(SCANS[:2])
        assert (len(writes), out.exists(), list(out.parent.glob(f".{out.name}.*"))) == (1, False, [])

    def test_should_say_who_read_the_scan(self) -> None:
        good = json.loads(self.file.read_text())
        held = {k: v for k, v in good.items() if k not in ("sha256", "texts")}
        assert held == {
            "schema": 1,
            "rules": 1,
            "source": "tesseract",
            "version": "5.0.0",
            "failed_version": "5.0.0",
            "language": "eng",
            "pages": 1,
            "failed": {},
        }


class ReadingsCommandTests(Scans):
    def setUp(self) -> None:
        super().setUp()
        whole = "\n".join(LINES)
        names = ("c/one.png", "c/two.TIFF", "c/truth.png")
        for rel in names:
            self.put(rel, "image")
            self.put(f"{rel}.ocr", whole)
        self.put("ground_truth/c/truth.txt", whole)
        (self.root / "c/layer.pdf").write_bytes(GRADING.minimal_pdf(whole.replace("\n", " ")))
        subprocess.run(["git", "-C", str(self.root), "add", *names, "c/layer.pdf"], check=True)
        self.out = self.tmp / "made"

    def test_should_read_each_scan_that_has_no_other_reading(self) -> None:
        said = self.make(self.out)
        assert sorted(self.read_pages()) == ["one.png", "two.TIFF"]
        assert "READINGS 2 scans, 2 read now, 0 with no text" in said, said
        assert sorted(f.name for f in self.out.rglob("*") if f.is_file()) == ["one.png.json", "two.TIFF.json"]

    def test_should_read_nothing_the_second_time(self) -> None:
        self.make(self.out)
        self.read_pages()
        assert ("2 scans, 0 read now" in self.make(self.out), self.read_pages()) == (True, [])

    def test_should_go_on_after_a_stop(self) -> None:
        self.make(self.out, "--only", self.only("c/one.png"))
        assert self.read_pages() == ["one.png"]
        self.make(self.out)
        assert self.read_pages() == ["two.TIFF"]

    def test_should_read_again_for_another_version_or_language_or_other_bytes(self) -> None:
        self.make(self.out)
        self.read_pages()
        self.make(self.out, env={"FAKE_TESSERACT_VERSION": "5.9.9"})
        assert sorted(self.read_pages()) == ["one.png", "two.TIFF"]
        self.make(self.out, "--ocr-language", "eng+deu", env={"FAKE_TESSERACT_VERSION": "5.9.9"})
        assert sorted(self.read_pages()) == ["one.png", "two.TIFF"]
        self.put("c/one.png", "another image")
        self.make(self.out, "--ocr-language", "eng+deu", env={"FAKE_TESSERACT_VERSION": "5.9.9"})
        assert self.read_pages() == ["one.png"]

    def test_should_read_each_kind_of_image_that_a_run_takes_for_a_scan(self) -> None:
        names = [f"d/x.{ext}" for ext in ("heic", "heif", "avif", "mj2", "jp2", "pnm")]
        for rel in names:
            self.put(rel, "image")
        subprocess.run(["git", "-C", str(self.root), "add", *names], check=True)
        assert "READINGS 6 scans, 6 read now" in self.make(self.out, "--only", self.only(*names))

    def test_should_know_each_image_extension_of_the_extractor(self) -> None:
        table = (Path(__file__).parents[2] / "crates/xberg/src/core/mime.rs").read_text(encoding="utf-8")
        entries = re.findall(r'extensions: &\[([^\]]*)\],\s*mime_type: "image/([^"]+)"', table)
        known = {ext for held, mime in entries if mime != "svg+xml" for ext in re.findall(r'"(\w+)"', held)}
        assert len(known) > 20
        assert known - CORPUS.SCAN_EXT == set()

    def test_should_count_the_pages_of_a_pdf_in_two_runs_before_it_gives_up(self) -> None:
        pdf = self.root / "c/two.pdf"
        pdf.write_bytes(GRADING.minimal_pdf("a", "b"))
        none = ("", "poppler finds no page in the PDF")
        for good, want in ((True, (2, {})), (False, (0, {"0": 2}))):
            with self.subTest(good=good):
                tries = [0, CORPUS.page_count(pdf) if good else 0, 0]
                (self.out / "c/two.pdf.json").unlink(missing_ok=True)
                with mock.patch.object(CORPUS, "page_count", side_effect=tries) as count:
                    with mock.patch.object(CORPUS, "read_page", return_value=""):
                        said = [CORPUS.Readings(self.root, self.out, self.out).text("c/two.pdf") for _ in range(3)]
                kept = json.loads((self.out / "c/two.pdf.json").read_text())
                assert (count.call_count, (kept["pages"], kept["failed"])) == (2, want)
                assert said == [none, *[("\n", "") if good else none] * 2]

    def test_should_keep_why_a_scan_has_no_text(self) -> None:
        self.put("c/one.png.fail", "")
        assert "2 scans, 2 read now, 1 with no text" in self.make(self.out)
        kept = json.loads((self.out / "c/one.png.json").read_text())
        assert (kept["texts"], kept["failed"]) == ({}, {"1": 1})
        self.read_pages()
        for pages in (["one.png"], []):
            self.make(self.out)
            assert self.read_pages() == pages

    def test_should_stop_on_a_name_that_the_corpus_does_not_hold(self) -> None:
        args = ("readings", "--root", str(self.root), "--out", str(self.out), "--only", self.only("c/none.png"))
        done = FIXTURE.run_full(*args, "--tooling", str(self.tooling), env=self.with_tools(None))
        assert (done.returncode, "c/none.png" in done.stderr, self.out.exists()) == (1, True, False)

    def test_should_stop_when_a_scan_of_the_corpus_is_not_on_the_disk(self) -> None:
        (self.root / "c/one.png").unlink()
        args = ("readings", "--root", str(self.root), "--out", str(self.out), "--tooling", str(self.tooling))
        done = FIXTURE.run_full(*args, env=self.with_tools(None))
        said = "1 scans are not on the disk, first c/one.png"
        assert (done.returncode, said in done.stderr, self.out.exists()) == (1, True, False), done.stderr

    def only(self, *rels: str) -> str:
        file = self.tmp / "only.txt"
        file.write_text("\n".join(rels))
        return str(file)


class PageTests(unittest.TestCase):
    def test_should_say_which_pages_failed(self) -> None:
        for count, read, want in (
            (0, [], "poppler finds no page in the PDF"),
            (1, [1], ""),
            (1, [], "the reading failed or timed out on its only page"),
            (3, [1, 2, 3], ""),
            (3, [1, 3], "the reading failed or timed out on page 2 of 3"),
            (5, [2, 3], "the reading failed or timed out on pages 1, 4 and 5 of 5"),
        ):
            with self.subTest(pages=count, read=read):
                assert CORPUS.failed_pages({"pages": count, "texts": dict.fromkeys(map(str, read), "")}) == want

    def test_should_pass_the_language_to_tesseract(self) -> None:
        reply = subprocess.CompletedProcess(["tesseract"], 0, b"", b"")
        with mock.patch.object(CORPUS.subprocess, "run", return_value=reply) as run:
            CORPUS.read_page(Path("a.png"), 1, "eng+deu")
        (argv,), _ = run.call_args
        assert argv[argv.index("-l") + 1] == "eng+deu"

    def test_should_take_a_page_that_poppler_cannot_draw_for_failed_and_not_for_blank(self) -> None:
        for case, reply in (
            ("it times out", subprocess.TimeoutExpired("pdftoppm", 1)),
            ("it makes no image", subprocess.CompletedProcess(["pdftoppm"], 1, b"", b"")),
        ):
            with self.subTest(case), mock.patch.object(CORPUS.subprocess, "run", side_effect=[reply]) as run:
                assert CORPUS.read_page(Path("a.pdf"), 1, "eng") is None
                assert [call.args[0][0] for call in run.call_args_list] == ["pdftoppm"]

    def test_should_count_no_page_of_a_file_that_is_no_pdf(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            broken, whole = Path(folder, "broken.pdf"), Path(folder, "whole.pdf")
            broken.write_text("no pdf")
            whole.write_bytes(GRADING.minimal_pdf("a", "b", "c"))
            counts = [CORPUS.page_count(p) for p in (broken, whole, Path(folder, "a.png"))]
        assert counts == [0, 3, 1]


if __name__ == "__main__":
    unittest.main()

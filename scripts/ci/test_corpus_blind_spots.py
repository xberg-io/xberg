"""The faults that a count of words alone does not see: a scan that loses text, a number that changes, a text twice.

The tests run the real `run`, `since`, `merge` and `report` commands with a fake extractor, a fake `tesseract` and a
fake `gh`. A `.scan` document reads through OCR and has no ground truth here, so only Tesseract can be its second
reading: the file `<document>.ocr` holds what the fake `tesseract` reads.
"""

from __future__ import annotations

import importlib.util
import json
import re
import shutil
import subprocess
import unittest
from collections import Counter
from pathlib import Path
from typing import TYPE_CHECKING, Any
from unittest import mock

if TYPE_CHECKING:
    from collections.abc import Callable

HERE = Path(__file__).parent


def load(name: str, file: str) -> Any:
    spec = importlib.util.spec_from_file_location(name, HERE / file)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


GRADING = load("blind_spots_grading", "test_corpus_grading.py")
FLOW, FIXTURE = GRADING.FLOW, GRADING.FIXTURE
CORPUS = FLOW.CORPUS

NAMES = "one two three four five six seven eight nine ten eleven twelve".split()
LINES = [f"Account {n} closed the month at -{n}25.40 euro after {w} payments." for n, w in enumerate(NAMES, 11)]
TEXT, SCAN = "b/report.txt", "b/page.scan"
FAULTS: dict[str, Callable[[list[str]], list[str]]] = {
    "one word lost": lambda x: [x[0].replace("Account ", ""), *x[1:]],
    "last line lost": lambda x: x[:-1],
    "minus signs lost": lambda x: [s.replace("-", "") for s in x],
    "decimal point to comma": lambda x: [s.replace(".40", ",40") for s in x],
    "second half printed twice": lambda x: x + x[6:],
}


class BlindSpots(GRADING.Grading):
    """One text file and one scan with the same twelve lines, read whole by the reference build."""

    def setUp(self) -> None:
        super().setUp()
        whole = "\n".join(LINES)
        self.put(f"{SCAN}.ocr", whole)
        self.stage({TEXT: (whole, whole, None), SCAN: (whole, whole, None)})

    def reads(self, rel: str, lines: list[str]) -> None:
        """The later build reads `rel` as `lines`. The file stays whole, so a text file is its own reading."""
        self.read_as(rel, "\n".join(lines))

    def old_reference(self) -> None:
        """Make the reference one from before the newer rules: no `# grading` line and no list of numbers."""
        manifest = self.ref / "manifest.tsv"
        kept = [ln for ln in manifest.read_text().split("\n") if not ln.startswith("# grading ")]
        manifest.write_text("\n".join(kept))
        shutil.rmtree(self.ref / "numbers")

    def since(self, out: Path, *parts: Path, commit: str = FLOW.H1) -> tuple[int, str]:
        args = ["since", "--reference", str(self.ref), "--out", str(out), "--commit", commit]
        done = FIXTURE.run_full(*args, *map(str, parts))
        return done.returncode, done.stdout + done.stderr


class PlantedFaultTests(BlindSpots):
    def test_should_fail_each_planted_fault_in_a_text_file_and_in_a_scan(self) -> None:
        for fault, plant in FAULTS.items():
            for rel in (TEXT, SCAN):
                with self.subTest(fault=fault, document=rel):
                    self.reads(rel, plant(LINES))
                    code, text, data = self.night()
                    assert (code, list(self.rows(data))) == (1, [rel]), text
                    self.reads(rel, LINES)

    @unittest.expectedFailure  # a known gap: the check counts words and numbers, and does not compare their order ~keep
    def test_should_fail_a_document_whose_halves_are_swapped(self) -> None:
        self.reads(TEXT, LINES[6:] + LINES[:6])
        assert self.night()[0] == 1

    def test_should_pass_the_same_build_with_no_note(self) -> None:
        code, text, data = self.night()
        lines = [ln for ln in text.splitlines() if not ln.startswith(("READ ", "CHECKED "))]
        assert (code, lines, data["rows"]) == (0, [], [])


class ScanTests(BlindSpots):
    def lose(self, word: str, reading: str) -> tuple[int, str]:
        """The scan loses `word` of its first line, and Tesseract reads the page as `reading`."""
        self.put(f"{SCAN}.ocr", reading)
        self.reads(SCAN, [LINES[0].replace(word, "").replace("  ", " "), *LINES[1:]])
        code, text, _ = self.night()
        return code, text

    def test_should_count_only_a_word_that_tesseract_is_sure_of(self) -> None:
        whole = "\n".join(LINES)
        assert self.lose("Account", whole)[0] == 1
        code, text = self.lose("Account", whole.replace("Account", "Account~89"))
        assert (code, f"UNCONFIRMED {SCAN} reading=tesseract" in text) == (0, True), text
        assert self.lose("Account", whole.replace("Account", "Account~90"))[0] == 1

    def test_should_not_count_a_single_letter_that_tesseract_reads(self) -> None:
        whole = "\n".join(["e bullet", *LINES])
        self.put(f"{SCAN}.ocr", whole)
        self.stage({SCAN: (whole, whole, None)})
        self.reads(SCAN, ["bullet", *LINES])
        code, text, _ = self.night()
        assert (code, f"UNCONFIRMED {SCAN} reading=tesseract" in text) == (0, True), text

    def test_should_not_count_a_word_of_a_page_that_tesseract_mostly_guesses(self) -> None:
        words = " ".join(LINES).split()
        half = len(words) // 2 + 1
        page = " ".join([*words[: len(words) - half], *(f"{w}~40" for w in words[len(words) - half :])])
        code, text = self.lose("Account", page)
        assert (code, f"UNCONFIRMED {SCAN} reading=none" in text) == (0, True), text

    def test_should_pass_a_scan_that_tesseract_cannot_read(self) -> None:
        (self.root / f"{SCAN}.ocr").unlink()
        self.reads(SCAN, LINES[:-1])
        code, text, data = self.night()
        assert (code, data["rows"]) == (0, [])
        assert f"UNCONFIRMED {SCAN} reading=none" in text

    def scanned_pdf(self) -> dict[str, str]:
        """Put a scan of two pages in the reference as b/two.pdf; the return value makes a run read it by OCR."""
        pages = self.tmp / "pages"
        pages.mkdir()
        for n, half in ((1, LINES[:6]), (2, LINES[6:])):
            (pages / f"page-{n}.pgm.ocr").write_text("\n".join(half))
        pdf = self.root / "b/two.pdf"
        pdf.write_bytes(GRADING.minimal_pdf("a", "b"))  # fewer words than a text layer needs
        env = {"XBERG_FAKE_OCR": "two.pdf", "FAKE_TESSERACT_PAGES": str(pages)}
        subprocess.run(["git", "-C", str(self.root), "add", "b/two.pdf"], check=True)
        self.reads("b/two.pdf", LINES)
        assert self.cli(self.ref, "--noise-passes", "1", env=env)[0] == 0
        return env

    def test_should_read_every_page_of_a_scanned_pdf(self) -> None:
        env = self.scanned_pdf()
        for gone in (0, -1):
            with self.subTest(line=gone):
                self.reads("b/two.pdf", [ln for ln in LINES if ln is not LINES[gone]])
                code, text, data = self.night(env=env)
                assert (code, list(self.rows(data))) == (1, ["b/two.pdf"]), text

    def test_should_fail_a_scan_that_the_new_build_no_longer_reads_by_ocr(self) -> None:
        env = self.scanned_pdf()
        self.reads("b/two.pdf", [])
        code, text, data = self.night(env={**env, "XBERG_FAKE_OCR": ""})
        assert (code, list(self.rows(data))) == (1, ["b/two.pdf"]), text
        assert "LOST b/two.pdf Account x12" in text, text

    def test_should_stop_before_it_reads_when_tesseract_is_missing(self) -> None:
        bare = self.tmp / "bare"
        bare.mkdir()
        for tool in ("git", "pdftotext", "python3"):
            found = shutil.which(tool)
            assert found is not None
            (bare / tool).symlink_to(found)
        calls = self.tmp / "calls"
        env = {"PATH": str(bare), "FAKE_CALLS": str(calls)}
        done = self.cli_full(self.tmp / "bare-out", "--reference", str(self.ref), env=env)
        assert (done.returncode, "tesseract" in done.stderr, calls.exists()) == (1, True, False), done.stderr

    def test_should_ask_tesseract_for_a_table_with_no_config_file(self) -> None:
        # the pinned data folder holds no config files, and with the `tsv` config Tesseract then prints plain text ~keep
        reply = subprocess.CompletedProcess(["tesseract"], 0, b"", b"")
        with mock.patch.object(CORPUS.subprocess, "run", return_value=reply) as run:
            assert CORPUS.scan_page(Path("a.png")) == ""
        (argv,), _ = run.call_args
        assert argv[-2:] == ["-c", "tessedit_create_tsv=1"]

    def test_should_give_no_words_when_tesseract_fails_or_times_out(self) -> None:
        for failure in (subprocess.TimeoutExpired("tesseract", 1), FileNotFoundError("tesseract")):
            with self.subTest(failure=failure), mock.patch.object(CORPUS.subprocess, "run", side_effect=failure):
                assert CORPUS.scan_page(Path("a.png")) == ""

    def test_should_give_no_words_when_tesseract_prints_a_table_and_exits_with_an_error(self) -> None:
        table = "\t".join(["5", *"1111", "1", *"0000", "96", "Account"]).encode()
        for code, want in ((0, "Account"), (1, "")):
            reply = subprocess.CompletedProcess(["tesseract"], code, table, b"")
            with self.subTest(code=code), mock.patch.object(CORPUS.subprocess, "run", return_value=reply):
                assert CORPUS.scan_page(Path("a.png")) == want


class NumberTests(BlindSpots):
    def test_should_read_a_number_with_its_sign_and_its_separators(self) -> None:
        for text, want in {
            "at -1125.40 euro": ["-1125.40"],
            "at \u22121125.40 euro": ["-1125.40"],
            "at \u20131125.40 euro": ["-1125.40"],
            "REF 4574 -28,801.00 DR": ["-28,801.00"],
            "NEX-Act: - 10.7": ["-10.7"],
            "( \u2212 7+14x)": ["-7"],
            "-$5.00": ["-5.00"],
            "1'234.50 and 1\u2019234.50": ["1'234.50", "1'234.50"],
            "2.5kg": [],
            "pages 10-20, A-12, 2024-01-02": [],
            "- 7 apples": [],  # a bullet
            "x\n- 7.5 pears": ["7.5"],
            "(a)-7": [],
            "plain 42": [],
            "v1.2": [],
        }.items():
            with self.subTest(text=text):
                assert CORPUS.numbers_of(text) == Counter(want)

    def test_should_name_the_lost_number_in_the_finding_and_the_issue_and_close_it_when_it_is_back(self) -> None:
        self.reads(TEXT, FAULTS["minus signs lost"](LINES))
        code, text, data = self.night()
        row = self.rows(data)[TEXT]
        assert (code, f"LOST {TEXT} -1125.40 x1" in text) == (1, True)
        assert (row["lost_real"], row["lost_numbers"], ["-1125.40", 1] in row["real_words"]) == (12, 12, True)
        number = self.one_group()
        assert "12 real words (12 numbers) are lost" in self.issue(number)["body"]
        self.reads(TEXT, LINES)
        assert self.night(commit=FLOW.H2)[0] == 0
        assert self.issue(number)["state"] == "closed"

    def test_should_keep_the_issue_open_after_a_rebaseline_until_the_sign_is_back(self) -> None:
        self.reads(TEXT, FAULTS["minus signs lost"](LINES))
        self.night()
        number = self.one_group()
        code, _ = self.cli(self.ref, "--noise-passes", "1")
        assert code == 0
        (self.ref / "commit.txt").write_text(FLOW.NEWER_REF + "\n")
        self.night(commit=FLOW.H2)
        assert self.issue(number)["state"] == "open"
        self.reads(TEXT, LINES)
        self.night(commit=FLOW.H3)
        assert self.issue(number)["state"] == "closed"

    def test_should_count_a_number_once_when_its_digits_are_lost_too(self) -> None:
        self.reads(TEXT, [LINES[0].replace("-1125.40 ", ""), *LINES[1:]])
        _, _, data = self.night()
        assert self.rows(data)[TEXT]["real_words"] == [["1125", 1], ["40", 1]]

    def test_should_accept_a_lost_number_when_ledger_lines_accept_its_digits(self) -> None:
        self.reads(TEXT, [LINES[0].replace("-1125.40 ", ""), *LINES[1:]])
        self.ledger(f"{TEXT}\t1125\t1\t0\tintended", f"{TEXT}\t40\t12\t11\tintended")
        code, text, data = self.night()
        assert (code, data["rows"], text.count(f"ACCEPTED {TEXT} ")) == (0, [], 2), text

    def test_should_accept_a_lost_number_that_a_ledger_line_names(self) -> None:
        self.reads(TEXT, [LINES[0].replace("-", ""), *LINES[1:]])
        self.ledger(f"{TEXT}\t-1125.40\t1\t0\tintended")
        code, text, _ = self.night()
        assert (code, f"ACCEPTED {TEXT} -1125.40 1->0" in text) == (0, True), text

    def test_should_keep_the_words_of_the_lists_as_they_were(self) -> None:
        words = CORPUS.reference_words(self.ref, TEXT)
        assert (words["1125"], words["-1125.40"]) == (1, 0)
        assert CORPUS.reference_numbers(self.ref, TEXT)["-1125.40"] == 1


class RepeatTests(BlindSpots):
    def test_should_name_the_document_that_prints_its_text_twice_and_file_it(self) -> None:
        self.reads(TEXT, LINES + LINES[6:])
        code, text, data = self.night()
        assert (code, f"REPEATED {TEXT} " in text) == (1, True), text
        assert self.rows(data)[TEXT]["kind"] == "repeated"
        number = self.one_group()
        issue = self.issue(number)
        assert "prints text twice" in issue["title"]
        assert "no longer read" not in issue["body"]
        self.reads(TEXT, LINES)
        assert self.night(commit=FLOW.H2)[0] == 0
        assert self.issue(number)["state"] == "closed"

    def test_should_not_close_a_repeat_after_a_rebaseline(self) -> None:
        self.reads(TEXT, LINES + LINES[6:])
        self.night()
        number = self.one_group()
        assert self.cli(self.ref, "--noise-passes", "1")[0] == 0
        (self.ref / "commit.txt").write_text(FLOW.NEWER_REF + "\n")
        self.night(commit=FLOW.H2)
        assert self.issue(number)["state"] == "open"

    def test_should_report_a_repeat_of_a_document_that_lost_words_before(self) -> None:
        self.reads(TEXT, LINES[:-1])
        self.night()
        number = self.one_group()
        self.reads(TEXT, LINES + LINES[6:])
        assert self.night(commit=FLOW.H2)[0] == 1
        assert "prints text twice" in self.issue(number)["title"]
        assert any("Prints its text twice" in c["input"]["body"] for c in self.comments(number))

    def test_should_pass_a_repeat_of_less_than_a_third(self) -> None:
        self.reads(TEXT, LINES + LINES[9:])
        assert self.night()[0] == 0

    def test_should_pass_a_document_that_recovers_text_its_reference_lacked(self) -> None:
        # the reading is short, so the common words of the recovered lines look like copies; the new words do not ~keep
        more = [f"Account {w}x closed the {w}y month at {w}z euro." for w in NAMES]
        self.reads(TEXT, LINES + more)
        code, text, _ = self.night()
        assert code == 0, text

    def test_should_pass_a_repeat_of_a_document_with_no_second_reading(self) -> None:
        self.stage({"b/blob.dat": ("\n".join(LINES), "\n".join(LINES + LINES), None)})
        assert self.night()[0] == 0

    def test_should_accept_a_repeat_that_a_ledger_line_names(self) -> None:
        self.reads(TEXT, LINES + LINES[6:])
        want = sum(CORPUS.words_of("\n".join(LINES)).values())
        self.ledger(f"{TEXT}\t*\t{want}\t{want + want // 2}\tintended")
        code, text, _ = self.night()
        assert (code, f"ACCEPTED {TEXT} * " in text) == (0, True), text


class RepeatIssueTests(FLOW.Base):
    """The issue and the comment of a group in which one document prints its text twice: it was read, not lost."""

    A, B = "books/a.epub", "books/b.epub"

    def change(self, before: list[dict], after: list[dict], **more: Any) -> str:
        """The comment about the change between two runs."""
        self.ok(FLOW.part(before))
        self.ok(FLOW.part(after, **more), commit=FLOW.H2)
        (note,) = self.comments(self.group_of())
        return note["input"]["body"]

    def twice(self, path: str) -> dict:
        return FLOW.row(path, kind="repeated")

    def test_should_count_it_apart_from_the_lost_and_the_unread_documents(self) -> None:
        self.ok(FLOW.part([FLOW.lost(self.A, 2), self.twice(self.B)]))
        first = self.issue(self.group_of())["body"].split("\n\n")[0]
        assert "2 real words are lost. 1 document prints text twice." in first, first
        assert "no longer read" not in first

    def test_should_compare_it_as_a_document_that_both_runs_read(self) -> None:
        before = [FLOW.lost(self.A, 2), self.twice(self.B)]
        text = self.change(before, [FLOW.lost(self.A, 4), FLOW.lost(self.B, 3)])
        assert "not read in one of the two runs" not in text, text

    def test_should_say_what_a_recovered_document_did_before(self) -> None:
        before = [FLOW.lost(self.A, 2), self.twice(self.B)]
        text = self.change(before, [FLOW.lost(self.A, 1)], ok=[self.B])
        assert "- `b.epub` (printed its text twice before)" in text, text

    def test_should_not_take_it_for_a_failed_read(self) -> None:
        before = [FLOW.lost(self.A, 2), FLOW.lost(self.B, 2)]
        text = self.change(before, [FLOW.lost(self.A, 2), self.twice(self.B)])
        assert "could not read" not in text, text
        state = CORPUS.decode_state(self.issue(self.group_of())["body"])
        assert (state["docs"][self.B], state["unread"]) == ("repeated", {})

    def test_should_stay_open_after_a_run_that_graded_no_word(self) -> None:
        self.ok(FLOW.part([self.twice(self.B)]))
        self.ok(FLOW.part([], ok=[self.B], words_graded=False), commit=FLOW.H2)
        assert self.issue(self.group_of())["state"] == "open"


class FirstNightTests(BlindSpots):
    """The stored reference is from before the newer rules, and no night since was green."""

    def setUp(self) -> None:
        super().setUp()
        self.stage({"b/lossy.txt": (" ".join(NAMES), " ".join(NAMES[1:]), " ".join(NAMES))})  # an open loss
        self.old_reference()
        self.reads(SCAN, LINES[:-2])  # old differences that only the newer rules see
        self.unsigned = [*FAULTS["minus signs lost"](LINES[:6]), *LINES[6:]]
        self.reads(TEXT, self.unsigned)

    def first_night(self) -> tuple[str, dict, Path]:
        code, text, data = self.night()
        assert code == 1, text
        return text, data, self.tmp / f"out-{self.runs}"

    def test_should_grade_the_words_as_before_and_file_no_old_difference(self) -> None:
        text, data, _ = self.first_night()
        assert list(self.rows(data)) == ["b/lossy.txt"]
        assert text.count("NOTGRADED") == 1
        assert f"UNCONFIRMED {SCAN} reading=none" in text
        assert (len(self.groups()), data["words_graded"]) == (1, True)

    def test_should_need_no_tesseract_against_an_old_reference(self) -> None:
        with mock.patch.object(CORPUS.shutil, "which", side_effect=lambda tool: tool != "tesseract" or None):
            assert CORPUS.missing_tool(self.ref) is None
        assert CORPUS.newer_base(self.ref) is None

    def test_should_keep_the_old_reference_and_add_the_lists_of_the_night(self) -> None:
        _, _, part = self.first_night()
        out = self.tmp / "completed"
        code, text = self.since(out, part)
        assert code == 0, text
        assert (out / "commit.txt").read_text() == (self.ref / "commit.txt").read_text()
        assert (out / "manifest.tsv").read_text() == (self.ref / "manifest.tsv").read_text()
        assert CORPUS.reference_words(out, "b/lossy.txt") == CORPUS.words_of(" ".join(NAMES))
        assert (out / "since" / "commit.txt").read_text().strip() == FLOW.H1

    def second_night(self) -> int:
        """Put the completed reference in place; the return value is the issue of the first night."""
        _, _, part = self.first_night()
        out = self.tmp / "completed"
        assert self.since(out, part)[0] == 0
        self.ref = out
        return self.one_group()

    def test_should_find_only_the_open_loss_on_the_second_night_when_nothing_changed(self) -> None:
        number = self.second_night()
        code, text, data = self.night(commit=FLOW.H2)
        assert (code, list(self.rows(data))) == (1, ["b/lossy.txt"]), text
        assert "NOTGRADED" not in text
        assert (self.groups(), self.issue(number)["state"]) == ([number], "open")

    def test_should_grade_every_new_fault_on_the_second_night(self) -> None:
        self.second_night()
        for rel, before, after in (
            (SCAN, LINES[:-2], LINES[:-3]),
            (TEXT, self.unsigned, FAULTS["decimal point to comma"](self.unsigned)),
            (TEXT, self.unsigned, self.unsigned + LINES[6:]),
        ):
            with self.subTest(document=rel, lines=len(after)):
                self.reads(rel, after)
                code, text, data = self.night(commit=FLOW.H2)
                assert (code, sorted(self.rows(data))) == (1, sorted(["b/lossy.txt", rel])), text
                self.reads(rel, before)

    def test_should_count_only_the_new_loss_of_a_scan_that_lost_words_before_the_rules(self) -> None:
        self.second_night()
        self.reads(SCAN, LINES[:-3])
        _, text, _ = self.night(commit=FLOW.H2)
        assert f"LOST {SCAN} ten x1" in text
        assert not [w for w in ("eleven", "twelve") if f"LOST {SCAN} {w} " in text], text

    def test_should_change_nothing_when_the_reference_has_its_lists(self) -> None:
        self.second_night()
        _, _, _ = self.night(commit=FLOW.H2)
        again = self.tmp / "again"
        code, text = self.since(again, self.tmp / f"out-{self.runs}")
        assert (code, again.exists()) == (0, False), text

    def test_should_change_nothing_when_the_run_failed_as_a_whole(self) -> None:
        _, _, part = self.first_night()
        findings = part / "findings.json"
        data = json.loads(findings.read_text())
        out = self.tmp / "completed"
        findings.write_text(json.dumps({**data, "run": FLOW.UNREAD}))
        assert (self.since(out, part)[0], out.exists()) == (0, False)
        findings.unlink()
        assert (self.since(out, part)[0], out.exists()) == (0, False)

    def test_should_change_nothing_when_the_run_lacks_a_shard(self) -> None:
        _, _, part = self.first_night()
        findings = part / "findings.json"
        findings.write_text(json.dumps({**json.loads(findings.read_text()), "shard": "0/2"}))
        out = self.tmp / "completed"
        code, text = self.since(out, part)
        assert (code, "SKIP the run is not whole" in text, out.exists()) == (0, True, False), text

    def test_should_change_nothing_when_the_run_compared_no_words(self) -> None:
        manifest = self.ref / "manifest.tsv"
        lists = f"# words-format {CORPUS.WORDS_FORMAT}\n"
        assert lists in manifest.read_text()
        manifest.write_text(manifest.read_text().replace(lists, "# words-format 1\n"))
        _, text, data = self.night()
        assert ("NOTCOMPARED" in text, data["words_graded"], data["run"]) == (True, False, []), text
        out = self.tmp / "completed"
        assert (self.since(out, self.tmp / f"out-{self.runs}")[0], out.exists()) == (0, False)

    def test_should_change_nothing_when_the_run_compared_with_another_reference(self) -> None:
        _, _, part = self.first_night()
        (self.ref / "commit.txt").write_text(FLOW.NEWER_REF + "\n")
        out = self.tmp / "completed"
        assert (self.since(out, part)[0], out.exists()) == (0, False)

    def test_should_run_the_step_after_a_red_check_and_publish_only_what_it_wrote(self) -> None:
        workflow = (HERE.parents[1] / ".github/workflows/ci-corpus-baseline.yaml").read_text()
        found = re.search(r"\n  complete:\n(.*?)(?=\n  \w+:\n|\Z)", workflow, re.DOTALL)
        assert found is not None
        job = found[1]
        assert "needs.check.result == 'failure'" in job and "github.event_name == 'schedule'" in job
        assert "corpus-baseline.py since --reference reference --out corpus-words" in job
        upload = job[job.index("actions/upload-artifact") :]
        assert "hashFiles('corpus-words/manifest.tsv') != ''" in upload and "name: corpus-words\n" in upload
        # a re-run of a failed shard can pass, and `publish` then writes the same artifact of the same run ~keep
        publish = workflow[workflow.index("\n  publish:\n") : workflow.index("\n  complete:\n")]
        assert "overwrite: true" in upload and "overwrite: true" in publish


class ListTests(BlindSpots):
    def test_should_carry_the_numbers_and_the_grading_line_through_a_merge(self) -> None:
        parts = []
        for shard in ("0/2", "1/2"):
            part = self.tmp / f"part-{shard[0]}"
            assert self.cli(part, "--shard", shard, "--noise-passes", "1")[0] == 0
            parts.append(part)
        out = self.tmp / "merged"
        done = FIXTURE.run_full("merge", "--out", str(out), "--commit", FLOW.H1, *map(str, parts))
        assert done.returncode == 0, done.stderr
        assert CORPUS.newer_base(out) == out
        assert CORPUS.reference_numbers(out, TEXT) == CORPUS.reference_numbers(self.ref, TEXT)

    def test_should_keep_only_the_numbers_that_every_pass_read(self) -> None:
        runs = [{"a": {"numbers": Counter({"-1.5": 2, "2.5": 1})}}, {"a": {"numbers": Counter({"-1.5": 1})}}]
        assert CORPUS.stable_counts(runs, "a", "numbers") == Counter({"-1.5": 1})


if __name__ == "__main__":
    unittest.main()

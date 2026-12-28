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

    def test_should_find_a_lost_sign_that_tesseract_reads_as_a_word_of_its_own(self) -> None:
        whole = "\n".join(["amount: -5.40 euro", *LINES])
        self.stage({SCAN: (whole, whole, None)})
        self.reads(SCAN, ["amount: 5.40 euro", *LINES])
        for reading, red in {
            "amount: - 5.40 euro": True,
            "amount: \u2212 5.40 euro": True,
            "amount: -~40 5.40 euro": False,  # Tesseract is not sure of the sign
            "amount - 5.40 euro": False,  # a dash between two words
            "amount: x~40 - 5.40 euro": False,  # a dash after a word that Tesseract is not sure of
            "amount: ) - 5.40 euro": False,  # a dash after a bracket
            "amount:\n- 5.40 euro": False,  # a bullet
        }.items():
            with self.subTest(reading=reading):
                self.put(f"{SCAN}.ocr", "\n".join([reading, *LINES]))
                code, text, _ = self.night()
                assert (code, f"LOST {SCAN} -5.40 x1" in text) == (int(red), red), text

    def test_should_not_take_a_sign_for_a_word_that_tesseract_is_sure_of(self) -> None:
        cells = [("Account", "96"), ("-", "96"), ("+", "96"), ("month", "40"), ("euro", "40")]
        table = "\n".join("\t".join(["5", *"1111", "1", *"0000", sure, word]) for word, sure in cells)
        reply = subprocess.CompletedProcess(["tesseract"], 0, table.encode(), b"")
        with mock.patch.object(CORPUS.subprocess, "run", return_value=reply):
            assert CORPUS.scan_page(Path("a.png")) == ""

    def test_should_not_count_a_word_of_a_page_that_tesseract_mostly_guesses(self) -> None:
        words = " ".join(LINES).split()
        half = len(words) // 2 + 1
        page = " ".join([*words[: len(words) - half], *(f"{w}~40" for w in words[len(words) - half :])])
        code, text = self.lose("Account", page)
        assert (code, f"UNCONFIRMED {SCAN} reading=none" in text) == (0, True), text

    def test_should_pass_a_scan_on_which_tesseract_finds_no_word(self) -> None:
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

    def test_should_give_no_reading_when_tesseract_fails_or_times_out(self) -> None:
        for failure in (subprocess.TimeoutExpired("tesseract", 1), FileNotFoundError("tesseract")):
            with self.subTest(failure=failure), mock.patch.object(CORPUS.subprocess, "run", side_effect=failure):
                assert CORPUS.scan_page(Path("a.png")) is None

    def test_should_give_no_reading_when_tesseract_prints_a_table_and_exits_with_an_error(self) -> None:
        table = "\t".join(["5", *"1111", "1", *"0000", "96", "Account"]).encode()
        for code, want in ((0, "Account"), (1, None)):
            reply = subprocess.CompletedProcess(["tesseract"], code, table, b"")
            with self.subTest(code=code), mock.patch.object(CORPUS.subprocess, "run", return_value=reply):
                assert CORPUS.scan_page(Path("a.png")) == want


class NumberTests(BlindSpots):
    def test_should_read_a_number_with_its_sign_and_its_separators(self) -> None:
        for text, want in {
            "at -1125.40 euro": ["-1125.40"],
            "at \u22121125.40 euro": ["-1125.40"],
            "at \u20131125.40 euro": ["-1125.40"],
            "REF 4574 -28,801.00 DR": ["unsigned 4574", "-28,801.00"],
            "NEX-Act: - 10.7": ["-10.7"],
            "( \u2212 7+14x)": ["-7"],
            "-$5.00": ["-5.00"],
            "1'234.50 and 1\u2019234.50": ["1'234.50", "1'234.50"],
            "at +5.40 euro": ["+5.40"],
            "at (+ 7)": ["+7"],
            "10+20 and C++11": ["unsigned 10", "unsigned 20", "open 20", "unsigned 11", "open 11"],
            "2.5kg": ["unsigned 2"],
            "pages 10-20, A-12": ["unsigned 10", "unsigned 20", "open 20", "unsigned 12", "open 12"],
            "2024-01-02": ["unsigned 2024", "unsigned 01", "open 01", "unsigned 02", "open 02"],
            "- 7 apples": ["unsigned 7", "open 7"],  # a bullet
            "4c - 1 and 4c -$1": ["unsigned 1", "open 1", "-1"],
            "x\n- 7.5 pears": ["7.5", "open 7.5"],
            "(a)-7": ["unsigned 7", "open 7"],
            "plain 42": ["unsigned 42"],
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

    def test_should_keep_the_issue_open_when_a_lost_number_comes_back_without_its_sign(self) -> None:
        self.reads(TEXT, [LINES[0].replace("-1125.40 ", ""), *LINES[1:]])
        self.night()
        number = self.one_group()
        assert self.cli(self.ref, "--noise-passes", "1")[0] == 0
        (self.ref / "commit.txt").write_text(FLOW.NEWER_REF + "\n")
        self.reads(TEXT, [LINES[0].replace("-", ""), *LINES[1:]])
        self.night(commit=FLOW.H2)
        assert self.issue(number)["state"] == "open"
        self.reads(TEXT, LINES)
        self.night(commit=FLOW.H3)
        assert self.issue(number)["state"] == "closed"

    def test_should_keep_the_issue_open_until_every_copy_of_a_number_has_its_sign(self) -> None:
        tail = "\n" + "\n".join(LINES)
        whole = f"amount -5.40 and -5.40 euro{tail}"
        self.stage({"b/signs.txt": (whole, f"amount and 5.40 euro{tail}", whole)})
        self.night()
        number = self.one_group()
        assert self.cli(self.ref, "--noise-passes", "1")[0] == 0
        (self.ref / "commit.txt").write_text(FLOW.NEWER_REF + "\n")
        for text, commit, state in (
            (f"amount -5.40 and 5.40 euro{tail}", FLOW.H2, "open"),
            (whole, FLOW.H3, "closed"),
        ):
            self.read_as("b/signs.txt", text)
            self.night(commit=commit)
            assert self.issue(number)["state"] == state

    def test_should_ask_for_no_more_copies_of_a_number_than_the_reading_holds(self) -> None:
        tail = "\n" + "\n".join(LINES)
        whole = f"amount -5.40 and -5.40 and -5.40 euro{tail}"
        true = f"amount -5.40 and -5.40 euro{tail}"
        self.stage({"b/signs.txt": (whole, f"amount 5.40 euro{tail}", true)})
        _, _, data = self.night()
        assert ["-5.40", 2, 0] in self.rows(data)["b/signs.txt"]["back_at"]
        number = self.one_group()
        assert self.cli(self.ref, "--noise-passes", "1")[0] == 0
        (self.ref / "commit.txt").write_text(FLOW.NEWER_REF + "\n")
        for text, commit, state in (
            (f"amount -5.40 and 5.40 euro{tail}", FLOW.H2, "open"),
            (true, FLOW.H3, "closed"),
        ):
            self.read_as("b/signs.txt", text)
            self.night(commit=commit)
            assert self.issue(number)["state"] == state

    def test_should_give_the_target_of_a_word_that_the_row_does_not_print(self) -> None:
        words = {f"word{n}": 1 for n in range(CORPUS.WORDS_PER_ROW + 1)}
        targets = {w: (1, 0) for w in (*words, "-5.40")}
        row = CORPUS.regression_row(TEXT, {TEXT: {"mime": "text/plain", "words": 99}}, None, "lost", words, targets)
        assert (len(row["real_words"]), row["real_distinct"]) == (CORPUS.WORDS_PER_ROW, len(words))
        assert {t[0] for t in CORPUS.back_of([row])[TEXT]} == set(targets)

    def test_should_give_the_target_of_every_number_beside_the_words(self) -> None:
        numbers = {f"-{n}.5": (1, 0) for n in range(CORPUS.WORDS_PER_ROW + 1)}
        ref = {TEXT: {"mime": "text/plain", "words": 9}}
        row = CORPUS.regression_row(TEXT, ref, None, "lost", {"word": 1}, {"word": (1, 0), **numbers})
        assert {t[0] for t in CORPUS.back_of([row])[TEXT]} == {"word", *numbers}

    def test_should_count_a_number_once_when_its_digits_are_lost_too(self) -> None:
        self.reads(TEXT, [LINES[0].replace("-1125.40 ", ""), *LINES[1:]])
        _, _, data = self.night()
        assert self.rows(data)[TEXT]["real_words"] == [["1125", 1], ["40", 1]]

    def test_should_accept_a_lost_number_only_when_a_ledger_line_names_it_beside_its_digits(self) -> None:
        self.reads(TEXT, [LINES[0].replace("-1125.40 ", ""), *LINES[1:]])
        digits = (f"{TEXT}\t1125\t1\t0\tintended", f"{TEXT}\t40\t12\t11\tintended")
        self.ledger(*digits)
        code, _, data = self.night()
        assert (code, self.rows(data)[TEXT]["real_words"]) == (1, [["-1125.40", 1]])
        self.ledger(*digits, f"{TEXT}\t-1125.40\t1\t0\tintended")
        code, text, data = self.night()
        assert (code, data["rows"], text.count(f"ACCEPTED {TEXT} ")) == (0, [], 3), text

    def lost_in(self, before: str, after: str, *accepted: str) -> list[str]:
        """The losses that a run names when a document that held `before` now reads as `after`."""
        rel = "b/signs.txt"
        self.stage({rel: (before, after, before)})
        self.ledger(*(f"{rel}\t{line}\tintended" for line in accepted))
        code, text, _ = self.night()
        lines = [ln.removeprefix(f"LOST {rel} ") for ln in text.splitlines() if ln.startswith(f"LOST {rel} ")]
        assert code == bool(lines), text
        return sorted(ln.rsplit(" x", 1)[0] for ln in lines)

    def test_should_find_a_sign_that_is_lost_added_or_changed(self) -> None:
        for before, after, lost in (
            ("+5.40", "5.40", ["+5.40"]),
            ("+5.40", "-5.40", ["+5.40"]),
            ("42", "-42", ["unsigned 42"]),
            ("42", "+42", ["unsigned 42"]),
            ("-42", "42", ["-42"]),
            ("42 42", "-42", ["42", "unsigned 42"]),  # one copy is gone and the other one has a sign now
            ("42 42", "42", ["42"]),
            ("42 and 7", "42 and 7 and -7.5", []),
        ):
            with self.subTest(before=before, after=after):
                assert self.lost_in(f"amount {before} euro", f"amount {after} euro") == lost

    def test_should_not_let_the_digits_of_one_number_excuse_another_number(self) -> None:
        before, after = "amount -5.40 and -6.40", "amount and 6.40"
        digits = ("5\t1\t0", "40\t2\t1")
        for accepted, lost in (
            ((), ["-6.40", "40", "5"]),
            (digits, ["-5.40", "-6.40"]),
            ((*digits, "-5.40\t1\t0"), ["-6.40"]),
            ((*digits, "-6.40\t1\t0"), ["-5.40"]),
            ((*digits, "-5.40\t1\t0", "-6.40\t1\t0"), []),
        ):
            with self.subTest(accepted=accepted):
                assert self.lost_in(before, after, *accepted) == lost

    def test_should_take_the_number_that_the_ledger_names_as_the_one_that_left_with_its_digits(self) -> None:
        # the digits alone do not say which of the two numbers left, and `-40.5` comes first in the order ~keep
        accepted = ("5\t2\t1", "40\t2\t1", "-5.40\t1\t0")
        assert self.lost_in("amount -40.5 -5.40", "amount 40.5", *accepted) == ["-40.5"]

    def test_should_not_let_an_accepted_word_excuse_a_number_that_holds_it(self) -> None:
        for before, after, accepted, lost in (
            ("-5.40 for 40", "5.40 for", ["40\t2\t1"], ["-5.40"]),
            ("-5.40 for 5", "5.40 for", ["5\t2\t1"], ["-5.40"]),
            ("5.40 for 40", "5,40 for", ["40\t2\t1"], ["5.40"]),
            ("-5.40 for 40", "5 40 for", ["40\t2\t1"], ["-5.40"]),
            ("-5.40 for 5 or 40", "5.40 for or", ["5\t2\t1", "40\t2\t1"], ["-5.40"]),
            ("-42 for 42", "42 for", ["42\t2\t1"], ["-42"]),
            ("1125.40 for", "1125 for", ["40\t1\t0"], ["1125.40"]),
        ):
            with self.subTest(before=before, after=after):
                assert self.lost_in(f"pay {before} pears", f"pay {after} pears", *accepted) == lost

    def test_should_leave_out_a_number_only_when_all_its_digits_are_findings(self) -> None:
        for before, after, lost in (
            ("-5.40 for", "for", ["40", "5"]),
            ("1125.40 for", "1125 for", ["1125.40", "40"]),
            ("-1.40 -7.40 for", "1.40 for", ["-1.40", "40", "7"]),
            ("+5.40 -5.40 for", "5.40 for", ["-5.40", "40", "5"]),
            ("+5.5 -5.5 for 5", "5.5 for", ["-5.5", "5"]),
        ):
            with self.subTest(before=before, after=after):
                assert self.lost_in(f"pay {before} pears", f"pay {after} pears") == lost

    def test_should_not_take_a_space_that_comes_back_before_a_dash_for_a_new_sign(self) -> None:
        for before, after, lost in (
            ("8.5-1", "8.5 -1", []),
            ("8.5-1.5", "8.5 -1.5", []),
            ("8.5\u22121.5", "8.5 \u22121.5", []),
            ("7-1,200", "7 -1,200", []),
            ("7-$1.50", "7 -$1.50", []),
            ("(a)-7", "(a) -7", []),
            ("8.5-1-2", "8.5 -1 -2", []),
            ("10+20", "10 +20", []),
            ("4c - 1.5", "4c -1.5", []),
            ("4c -  1", "4c -1", []),
            ("4c -\u00a01", "4c -1", []),
            ("4c -\n1", "4c -1", []),
            ("8.5 -1.5", "8.5 1.5", ["-1.5"]),
            ("8.5-1.5 and 3.5", "8.5 -1.5 and -3.5", ["3.5"]),
            ("8.5-1 and 1", "8.5 -1 and -1", ["unsigned 1"]),
            ("8.5-1.5 and 1.5", "8.5 -1.5 and -1.5", ["1.5"]),
            ("1.5 and 8.5-1.5", "-1.5 and 8.5-1.5", ["1.5"]),
            ("8.5-1.5", "8.5-1,5", ["1.5"]),
        ):
            with self.subTest(before=before, after=after):
                assert self.lost_in(f"at {before} euro", f"at {after} euro") == lost

    def test_should_count_a_changed_number_only_when_the_other_reading_holds_it(self) -> None:
        rel = "b/signs.txt"
        for reading, lost in (("-5.40", ["LOST b/signs.txt -5.40 x1"]), ("5.40", [])):
            with self.subTest(reading=reading):
                self.stage({rel: ("amount -5.40 euro", "amount 5.40 euro", f"amount {reading} euro")})
                code, text, _ = self.night()
                assert (code, [ln for ln in text.splitlines() if ln.startswith("LOST ")]) == (bool(lost), lost), text

    def test_should_count_a_number_that_gets_a_sign_as_a_number_in_its_row(self) -> None:
        rel = "b/signs.txt"
        self.stage({rel: ("amount 42 euro", "amount -42 euro", "amount 42 euro")})
        _, _, data = self.night()
        row = self.rows(data)[rel]
        assert (row["real_words"], row["lost_real"], row["lost_numbers"]) == ([["unsigned 42", 1]], 1, 1)

    def test_should_not_let_digits_that_were_lost_earlier_excuse_a_number(self) -> None:
        def lists(text: str) -> Any:
            return CORPUS.Lists(CORPUS.words_of(text), CORPUS.other_readings(text), CORPUS.numbers_of(text))

        row = {"ocr": 0, "mime": "text/plain", "words": 1}
        old, base = "5 and 40 then -5.40", "and then -5.40"
        grade = CORPUS.grade_document(
            TEXT,
            {TEXT: row},
            row,
            lists("and then 5.40"),
            old=lists(old),
            base=lists(base),
            ledger=set(),
            read=lambda: ("source", old),
            scan=None,
            office=None,
        )
        assert grade.found == [f"LOST {TEXT} {word} x1" for word in ("-5.40", "40", "5")]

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

    def test_should_not_close_a_repeat_with_lost_words_after_a_rebaseline(self) -> None:
        both = LINES[:-1] + LINES[5:-1]
        for nights in ([both], [LINES[:-1], both]):  # both faults on one night, or the repeat a night later
            with self.subTest(nights=len(nights)):
                self.seed(issues={}, parents={})
                self.reads(TEXT, LINES)
                assert self.cli(self.ref, "--noise-passes", "1")[0] == 0
                (self.ref / "commit.txt").write_text(FLOW.REF + "\n")
                for lines, commit in zip(nights, (FLOW.H1, FLOW.H2), strict=False):
                    self.reads(TEXT, lines)
                    code, text, data = self.night(commit=commit)
                assert (code, f"REPEATED {TEXT} " in text, f"LOST {TEXT} " in text) == (1, True, True), text
                assert self.rows(data)[TEXT]["kind"] == "lost"
                number = self.one_group()
                body = self.issue(number)["body"]
                assert self.cli(self.ref, "--noise-passes", "1")[0] == 0
                (self.ref / "commit.txt").write_text(FLOW.NEWER_REF + "\n")
                self.reads(TEXT, LINES + LINES[5:])
                self.night(commit=FLOW.H3)
                assert self.issue(number)["state"] == "open"
                assert "1 document prints text twice." in body, body

    def test_should_not_close_a_repeat_of_a_scan_that_tesseract_cannot_read_that_night(self) -> None:
        self.reads(SCAN, LINES + LINES[6:])
        assert self.night()[0] == 1
        number = self.one_group()
        self.put(f"{SCAN}.fail", "")
        code, text, data = self.night(commit=FLOW.H2)
        assert (code, SCAN in data["ok"], self.issue(number)["state"]) == (1, False, "open"), text
        assert f"GREW {SCAN} " in text  # that night no reading can judge the longer text
        (self.root / f"{SCAN}.fail").unlink()
        self.reads(SCAN, LINES)
        self.night(commit=FLOW.H3)
        assert self.issue(number)["state"] == "closed"

    def test_should_say_that_the_repeat_of_a_scan_is_open_when_a_page_fails(self) -> None:
        env = ScanTests.scanned_pdf(self)
        self.reads("b/two.pdf", LINES[1:] + LINES[7:])
        for failing, want in ((False, None), (True, True)):
            if failing:
                (Path(env["FAKE_TESSERACT_PAGES"]) / "page-2.pgm.fail").write_text("")
            _, text, data = self.night(env=env)
            row = self.rows(data)["b/two.pdf"]
            assert (row["kind"], row.get("repeat_open")) == ("lost", want), text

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

    def test_should_report_a_repeat_of_a_document_with_no_second_reading_as_growth(self) -> None:
        self.stage({"b/blob.dat": ("\n".join(LINES), "\n".join(LINES + LINES), None)})
        code, text, _ = self.night()
        assert (code, "GREW b/blob.dat " in text, "REPEATED" in text) == (1, True, False), text

    def test_should_accept_a_repeat_that_a_ledger_line_names(self) -> None:
        self.reads(TEXT, LINES + LINES[6:])
        want = sum(CORPUS.words_of("\n".join(LINES)).values())
        self.ledger(f"{TEXT}\t*\t{want}\t{want + want // 2}\tintended")
        code, text, _ = self.night()
        assert (code, f"ACCEPTED {TEXT} * " in text) == (0, True), text


REPEAT_SHORT = LINES[:2]
REPEAT_LONG = [f"second{n} page{n}" for n in range(60)]
REPEAT_BOTH = REPEAT_SHORT + REPEAT_LONG


class ScanRepeatTests(ScanTests):
    """A repeat on a scanned page that Tesseract cannot read yet, run over several nights."""

    def prepare(self, reference: list[str], page1: list[str], page2: list[str]) -> None:
        self.env = self.scanned_pdf()
        second = Path(self.env["FAKE_TESSERACT_PAGES"]) / "page-2.pgm.ocr"
        second.with_name("page-1.pgm.ocr").write_text("\n".join(page1))
        second.write_text("\n".join(page2))
        self.reads("b/two.pdf", reference)
        assert self.cli(self.ref, "--noise-passes", "1", env=self.env)[0] == 0

    def play(self, nights: list[tuple[list[str], bool]]) -> list[tuple[int, str]]:
        second = Path(self.env["FAKE_TESSERACT_PAGES"]) / "page-2.pgm.ocr"
        failing = second.with_name("page-2.pgm.fail")
        lists = self.ref
        done = []
        for night, (text, reads) in enumerate(nights, 1):
            second.unlink(missing_ok=True)
            failing.unlink(missing_ok=True)
            if reads:
                second.write_text("\n".join(REPEAT_LONG))
            else:
                failing.write_text("")
            self.reads("b/two.pdf", text)
            out = self.tmp / f"repeat-night-{night}"
            code, log = self.cli(out, "--reference", str(lists), "--noise-passes", "1", env=self.env)
            lists = out if code == 0 else lists
            done.append((code, log))
        return done

    def test_should_report_a_repeat_on_a_page_that_failed_before_it_read(self) -> None:
        self.prepare(REPEAT_BOTH, REPEAT_SHORT, REPEAT_LONG)
        nights = self.play([(REPEAT_BOTH + REPEAT_LONG, False), (REPEAT_BOTH + REPEAT_LONG, True)])
        assert nights[0][0] == 1 and "UNREAD-SCAN b/two.pdf" in nights[0][1], nights[0][1]
        assert nights[1][0] == 1 and "REPEATED b/two.pdf" in nights[1][1], nights[1][1]

    def test_should_report_a_repeat_of_new_text_after_the_page_reads(self) -> None:
        self.prepare(REPEAT_SHORT, REPEAT_SHORT, REPEAT_LONG)
        nights = self.play([(REPEAT_BOTH + REPEAT_LONG, False), (REPEAT_BOTH + REPEAT_LONG, True)])
        assert nights[0][0] == 1 and "UNREAD-SCAN b/two.pdf" in nights[0][1], nights[0][1]
        assert nights[1][0] == 1 and "REPEATED b/two.pdf" in nights[1][1], nights[1][1]

    def test_should_keep_new_words_of_a_read_page_through_a_failed_page(self) -> None:
        self.prepare(REPEAT_SHORT, REPEAT_BOTH, REPEAT_SHORT)
        nights = self.play([(REPEAT_BOTH, False), (REPEAT_SHORT, False)])
        assert nights[0][0] == 0, nights[0][1]
        assert nights[1][0] == 1 and "LOST b/two.pdf page0 x1" in nights[1][1], nights[1][1]

    def grow(
        self, held: int, new: int, *, read: int = 0, copies: int = 1, lost: int = 0
    ) -> tuple[int, list[str], dict]:
        """A night in which a scan of `held` words has `new` more, and Tesseract fails on its second page.

        The first page holds half of the old words and `read` of the new ones, each of these `copies` times, and the
        text has lost `lost` old words.
        """
        old, more = [f"harbour{n}" for n in range(held)], [f"copper{n}" for n in range(new)]
        if not hasattr(self, "env"):
            self.env = self.scanned_pdf()
        pages = Path(self.env["FAKE_TESSERACT_PAGES"])
        (pages / "page-1.pgm.ocr").write_text(" ".join([*old[: held // 2], *more[:read] * copies]))
        (pages / "page-2.pgm.fail").write_text("")
        self.reads("b/two.pdf", [" ".join(old)])
        assert self.cli(self.ref, "--noise-passes", "1", env=self.env)[0] == 0
        self.reads("b/two.pdf", [" ".join([*old[: held - lost], *more])])
        code, text, data = self.night(env=self.env)
        return code, [ln for ln in text.splitlines() if ln.startswith(("UNREAD-SCAN ", "GREW ", "REPEATED "))], data

    def test_should_report_growth_that_the_pages_that_were_read_do_not_hold(self) -> None:
        for held, new, read, red in (
            (100, 30, 0, False),
            (100, 31, 0, True),
            (100, 31, 1, False),  # the page that was read holds one of the new words
            (100, 60, 29, True),
            (100, 60, 60, False),
            (6, 3, 0, False),  # under ten words
            (6, 4, 0, True),
        ):
            with self.subTest(held=held, new=new, read=read):
                code, found, data = self.grow(held, new, read=read)
                assert (code, len(found), "b/two.pdf" in data["ok"]) == (int(red), int(red), new <= 0.3 * held), found
                if red:
                    line = found[0]
                    assert line.startswith("UNREAD-SCAN b/two.pdf new text not confirmed: "), line
                    grew = f"{held} words before, {held + new} now"
                    assert f"{grew}, and the pages that were read do not hold all of the new text" in line, line

    def test_should_count_a_new_word_of_a_read_page_only_as_often_as_the_text_prints_it(self) -> None:
        for new, red in ((31, 0), (32, 1)):
            with self.subTest(new=new):
                code, found, _ = self.grow(100, new, read=1, copies=40)
                assert (code, [ln.split(" not confirmed")[0] for ln in found]) == (
                    red,
                    ["UNREAD-SCAN b/two.pdf new text"] * red,
                ), found

    def test_should_accept_growth_of_a_partly_read_scan_that_a_ledger_line_names(self) -> None:
        for now, code in ((131, 0), (132, 1)):
            with self.subTest(now=now):
                self.ledger(f"b/two.pdf\t*\t100\t{now}\tthe second page is read now")
                assert self.grow(100, 31)[0] == code

    def test_should_not_report_new_words_in_the_place_of_accepted_losses_of_a_partly_read_scan(self) -> None:
        for new, red in ((40, 0), (70, 0), (71, 1)):
            with self.subTest(new=new):
                self.ledger("\n".join(f"b/two.pdf\tharbour{n}\t1\t0\tnot on the page" for n in range(60, 100)))
                code, found, _ = self.grow(100, new, lost=40)
                assert (code, len(found)) == (red, red), found

    def test_should_name_a_lost_word_and_growth_of_a_partly_read_scan_once(self) -> None:
        code, found, _ = self.grow(100, 40, lost=1)
        assert (code, [ln.split(" not confirmed")[0] for ln in found]) == (1, ["UNREAD-SCAN b/two.pdf 1 lost token"])


class GrowthTests(BlindSpots):
    """A document that no independent reading can judge: a DOCX, and a scan that Tesseract cannot read."""

    LETTER = "b/letter.docx"

    def setUp(self) -> None:
        super().setUp()
        whole = "\n".join(LINES)
        self.stage({self.LETTER: (whole, whole, None), TEXT: (whole, whole, None), SCAN: (whole, whole, None)})

    def grown(self, rel: str, lines: list[str]) -> tuple[int, list[str], dict]:
        """The exit code, the findings on growth and on repeats, and `findings.json` of a night that reads `lines`."""
        self.reads(rel, lines)
        code, text, data = self.night()
        return code, [ln for ln in text.splitlines() if ln.startswith(("GREW ", "REPEATED "))], data

    def test_should_report_growth_that_no_reading_can_judge(self) -> None:
        held = CORPUS.words_of("\n".join(LINES)).total()
        line = f"GREW {self.LETTER} no independent reading of the new text: {held} words before, {2 * held} now"
        for lines, found in ((LINES, []), (LINES + LINES[9:], []), (LINES + LINES, [line])):
            with self.subTest(lines=len(lines)):
                assert self.grown(self.LETTER, lines)[:2] == (int(bool(found)), found)

    def test_should_report_growth_only_above_thirty_percent(self) -> None:
        before = "copper" + " harbour" * 99
        self.stage({self.LETTER: (before, before, None)})
        grew = f"GREW {self.LETTER} no independent reading of the new text: 100 words before, 131 now"
        for now, lines in ((130, []), (131, [grew])):
            with self.subTest(now=now):  # the lost word brings the document to the rule at 130 words too
                assert self.grown(self.LETTER, ["harbour " * now])[1] == lines

    def test_should_report_growth_by_new_words_too(self) -> None:
        more = [f"Account {w}x closed the {w}y month at {w}z euro." for w in NAMES]
        code, found, _ = self.grown(self.LETTER, LINES + more)
        assert (code, len(found)) == (1, 1), found

    def test_should_judge_a_document_that_has_a_reading_by_that_reading(self) -> None:
        for rel in (TEXT, SCAN):
            with self.subTest(document=rel):
                code, found, _ = self.grown(rel, LINES + LINES)
                assert (code, [ln.split()[0] for ln in found]) == (1, ["REPEATED"]), found
                self.reads(rel, LINES)

    def test_should_pass_a_document_that_now_reads_what_its_source_holds(self) -> None:
        whole = "\n".join(LINES)
        self.stage({TEXT: ("\n".join(LINES[:4]), "\n".join(LINES[:4]), None)})
        self.put(TEXT, whole)
        code, found, _ = self.grown(TEXT, LINES)
        assert (code, found) == (0, [])

    def test_should_report_growth_of_a_scan_that_tesseract_cannot_read(self) -> None:
        self.put(f"{SCAN}.fail", "")
        assert self.grown(SCAN, LINES)[:2] == (0, [])
        code, found, _ = self.grown(SCAN, LINES + LINES)
        assert (code, [ln.split()[:2] for ln in found]) == (1, [["GREW", SCAN]]), found

    def test_should_not_call_a_text_longer_when_new_words_take_the_place_of_lost_ones(self) -> None:
        other = [re.sub(r"(closed|month|euro|after|payments)", r"new\1", line) for line in LINES]
        held, now = (CORPUS.words_of("\n".join(lines)) for lines in (LINES, other))
        assert held.total() == now.total()
        assert (now - held).total() > CORPUS.REPEAT_LIMIT * held.total(), "the new words alone are over the limit"
        code, found, _ = self.grown(self.LETTER, other)
        assert (code, found) == (1, [])  # the lost words make the run red

    def test_should_not_report_growth_below_the_limit_in_a_document_that_lost_a_word(self) -> None:
        code, found, data = self.grown(self.LETTER, [line.replace("payments", "") for line in LINES + LINES[9:]])
        assert (code, found, list(self.rows(data))) == (1, [], [self.LETTER])

    def test_should_not_report_growth_of_a_text_of_under_ten_words(self) -> None:
        names = " ".join(NAMES)
        for before, after, grew in (
            ("nonlinear stays", "non-linear stays", False),
            ("", "one two", False),
            (names[:13], names[:13] + "\n" + names[:13], False),
            ("one two three four five six", " ".join(NAMES[:9]), False),
            ("one two three four five six seven", " ".join(NAMES[:10]), True),
            ("", " ".join(NAMES[:10]), True),
        ):
            with self.subTest(before=before, after=after):
                self.stage({self.LETTER: (before, after, None), TEXT: ("\n".join(LINES), "\n".join(LINES), None)})
                code, text, _ = self.night()
                assert (code, f"GREW {self.LETTER} " in text) == (int(grew), grew), text

    def test_should_accept_growth_that_a_ledger_line_names(self) -> None:
        held = CORPUS.words_of("\n".join(LINES)).total()
        for now, code in ((2 * held, 0), (2 * held - 1, 1)):
            with self.subTest(now=now):
                self.ledger(f"{self.LETTER}\t*\t{held}\t{now}\tthe tables are read now")
                assert self.grown(self.LETTER, LINES + LINES)[0] == code

    def test_should_not_file_growth_as_a_lost_word_or_a_repeat(self) -> None:
        _, _, data = self.grown(self.LETTER, LINES + LINES)
        assert (data["rows"], data["run"]) == ([], [])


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

    def test_should_say_that_it_could_not_read_it(self) -> None:
        fails = FLOW.row(self.A, kind="fails")
        text = self.change([self.twice(self.A)], [fails])
        assert "finds 1 document that it could not read.**" in text, text

    def test_should_say_that_it_could_not_read_it_next_to_a_loss(self) -> None:
        fails = FLOW.row(self.A, kind="fails")
        text = self.change([self.twice(self.A), FLOW.lost(self.B, 2)], [fails, FLOW.lost(self.B, 2)])
        assert ", and 1 document that it could not read.**" in text, text

    def test_should_not_take_it_for_a_failed_read(self) -> None:
        before = [FLOW.lost(self.A, 2), FLOW.lost(self.B, 2)]
        text = self.change(before, [FLOW.lost(self.A, 2), self.twice(self.B)])
        assert "could not read" not in text, text
        state = CORPUS.decode_state(self.issue(self.group_of())["body"])
        assert (state["docs"][self.B], state["unread"]) == ("repeated", {})

    def test_should_say_when_a_document_that_loses_words_starts_or_stops_to_print_its_text_twice(self) -> None:
        one, both = FLOW.lost(self.A, 2), {**FLOW.lost(self.A, 2), "twice": True}
        text = self.change([one], [both])
        assert "### Prints its text twice: 1 document\n\n- `a.epub` (and loses 2 words)" in text, text
        assert "Same count" not in text
        body = self.issue(self.group_of())["body"]
        assert "2 real words are lost. 1 document prints text twice." in body, body
        assert "`: real: alpha ×2; prints its text twice" in body, body
        self.ok(FLOW.part([one]), commit=FLOW.H3)
        text = self.comments(self.group_of())[-1]["input"]["body"]
        assert "### No longer prints its text twice: 1 document\n\n- `a.epub` (2)" in text, text
        assert "prints" not in self.issue(self.group_of())["body"]

    def test_should_say_once_that_a_repeat_ended_when_the_count_changes_too(self) -> None:
        both = {**FLOW.lost(self.A, 2), "twice": True}
        cases = {
            "worse": (both, 4, "### Worse: 1 document"),
            "better": (both, 1, "### Better, but words are still lost: 1 document"),
            "the repeat alone before": (self.twice(self.A), 3, ""),
            "the same count": (both, 2, ""),
        }
        for case, (before, now, section) in cases.items():
            with self.subTest(case=case):
                self.seed(issues={}, parents={})
                self.log_path.write_text("")
                text = self.change([before], [FLOW.lost(self.A, now)])
                line = f"### No longer prints its text twice: 1 document\n\n- `a.epub` ({now})"
                assert (text.count(line), section in text) == (1, True), text
                assert text.count("`a.epub`") == (1 if case == "the same count" else 2), text

    def test_should_keep_a_repeat_while_a_run_cannot_say_whether_it_is_gone(self) -> None:
        loss = {**FLOW.lost(self.A, 2), "repeat_open": True}
        for before, twice in (
            ({**FLOW.lost(self.A, 2), "twice": True}, [self.A]),
            (self.twice(self.A), [self.A]),
            (FLOW.lost(self.A, 2), []),
        ):
            with self.subTest(before=before["kind"], twice=twice):
                self.seed(issues={}, parents={})
                self.ok(FLOW.part([before]))
                self.ok(FLOW.part([loss]), commit=FLOW.H2)
                issue = self.issue(self.group_of())
                assert CORPUS.decode_state(issue["body"])["twice"] == twice
                assert ("prints text twice" in issue["body"]) == bool(twice), issue["body"]

    def rebaseline_after(self, *unread: dict) -> str:
        """The state of the issue when a document that loses words and prints its text twice is not read in the second
        night, and a new reference then finds every lost word again.
        """
        both = {**FLOW.lost(self.A, 2), "twice": True}
        self.ok(FLOW.part([both, FLOW.lost(self.B, 2)]))
        self.ok(FLOW.part([*unread, FLOW.lost(self.B, 4)]), commit=FLOW.H2)
        words = {path: {"alpha": 9} for path in (self.A, self.B)}
        self.ok(FLOW.part([], ok=[self.A, self.B], ref=FLOW.NEWER_REF, _words=words), commit=FLOW.H3)
        return self.issue(self.group_of())["state"]

    def test_should_keep_the_repeat_beside_a_loss_through_a_failed_read(self) -> None:
        assert self.rebaseline_after(FLOW.row(self.A, kind="fails")) == "open"

    def test_should_keep_the_repeat_beside_a_loss_through_a_run_without_the_document(self) -> None:
        assert self.rebaseline_after() == "open"

    def test_should_keep_a_repeat_with_no_loss_through_a_failed_read(self) -> None:
        self.ok(FLOW.part([self.twice(self.B)]))
        self.ok(FLOW.part([FLOW.row(self.B, kind="fails")]), commit=FLOW.H2)
        issue = self.issue(self.group_of())
        state = CORPUS.decode_state(issue["body"])
        assert (state["docs"], state["unread"]) == ({self.B: "repeated"}, {self.B: "fails"})
        assert "prints text twice" not in issue["body"].split("\n\n")[0], issue["body"]
        self.ok(FLOW.part([], ok=[self.B], ref=FLOW.NEWER_REF, _words={self.B: {"alpha": 9}}), commit=FLOW.H3)
        assert self.issue(self.group_of())["state"] == "open"

    def test_should_close_a_repeat_that_is_gone_after_a_failed_read(self) -> None:
        self.ok(FLOW.part([self.twice(self.B)]))
        number = self.group_of()
        self.ok(FLOW.part([FLOW.row(self.B, kind="fails")]), commit=FLOW.H2)
        self.ok(FLOW.part([], ok=[self.B]), commit=FLOW.H3)
        assert self.issue(number)["state"] == "closed"

    def test_should_count_an_unread_document_beside_one_with_both_faults(self) -> None:
        both = {**FLOW.lost(self.A, 2), "twice": True}
        self.change([both, FLOW.lost(self.B, 2)], [both, FLOW.row(self.B, kind="fails")])
        first = self.issue(self.group_of())["body"].split("\n\n")[0]
        assert "2 real words are lost. 1 document prints text twice. 1 document no longer read." in first, first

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

    def test_should_compare_growth_with_the_lists_of_the_first_night(self) -> None:
        rel, words = "b/letter.docx", " ".join(NAMES)
        lossy = (words, " ".join(NAMES[1:]), words)
        self.stage({"b/lossy.txt": lossy, rel: ("copper" + " harbour" * 99, "copper" + " harbour" * 139, None)})
        self.old_reference()
        self.second_night()
        grew = f"GREW {rel} no independent reading of the new text: 140 words before, 190 now"
        for now, lines in ((150, []), (190, [grew])):
            with self.subTest(now=now):
                self.reads(rel, ["harbour " * now])  # a lost word brings the document to the rules at 150 words too
                _, text, _ = self.night(commit=FLOW.H2)
                assert [ln for ln in text.splitlines() if ln.startswith("GREW ")] == lines, text

    def test_should_count_only_the_new_loss_of_a_scan_that_lost_words_before_the_rules(self) -> None:
        self.second_night()
        self.reads(SCAN, LINES[:-3])
        _, text, _ = self.night(commit=FLOW.H2)
        assert f"LOST {SCAN} ten x1" in text
        assert not [w for w in ("eleven", "twelve") if f"LOST {SCAN} {w} " in text], text

    def test_should_fail_a_scan_that_loses_again_a_word_that_a_red_run_recovered(self) -> None:
        rel, whole = "b/back.scan", "\n".join(LINES)
        without = [LINES[0].replace("one ", ""), *LINES[1:]]  # a word and no number
        self.put(f"{rel}.ocr", whole)
        lossy = (" ".join(NAMES), " ".join(NAMES[1:]), " ".join(NAMES))
        self.stage({rel: ("\n".join(without), whole, None), "b/lossy.txt": lossy})
        self.old_reference()
        self.second_night()
        self.reads(rel, without)
        _, text, data = self.night(commit=FLOW.H2)
        assert f"LOST {rel} one x1" in text, text
        assert rel in self.rows(data)
        (self.root / f"{rel}.ocr").unlink()
        _, text, _ = self.night(commit=FLOW.H3)
        assert f"UNCONFIRMED {rel} reading=none" in text, text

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

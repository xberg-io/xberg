"""The grading of a lost word in corpus-baseline.py: a lost word counts only where an independent reading holds it.

The tests run the real `run` and `report` commands, with a fake extractor and a fake `gh`. Each test builds a corpus of
made-up words, so no word list could know them. A `.scan` document reads through OCR and a `.dat` document does not.
"""

from __future__ import annotations

import importlib.util
import json
import re
import shutil
import subprocess
import unicodedata
import unittest
import zipfile
from collections import Counter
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


FIXTURE = load("grading_fixture", "test_corpus_baseline.py")
FLOW = load("grading_flow", "test_corpus_report_flow.py")
CORPUS = FLOW.CORPUS

SCRIPTS = {
    "latin": "abcdefghij",
    "cyrillic": "абвгдежзий",
    "greek": "αβγδεζηθικ",
    "arabic": "ابتثجحخدذر",
    "hebrew": "אבגדהוזחט",
    "devanagari": "कखगघचछजझट",
    "cjk": "日本語中文字漢語的",
    "thai": "กขคงจฉชซญ",
}
JUNK = ["xqzv", "Ie0", "w_N", "band_"]
STATE_MARK = re.compile(r"<!-- corpus-regression-state: .*? -->")


def vocab(script: str, n: int, start: int = 0) -> list[str]:
    """Return n distinct three-letter words of one script, none of them in a word list."""
    letters = SCRIPTS[script]
    k = len(letters)
    return [f"{letters[i // k**2 % k]}{letters[i // k % k]}{letters[i % k]}" for i in range(start, start + n)]


def minimal_pdf(*pages: str) -> bytes:
    r"""A PDF with a text layer of one string for each page, built by hand so that no PDF library is needed.

    A string is a PDF literal, so `\351` in it is the letter e with an acute accent (the font is WinAnsi).
    """
    font = 3 + 2 * len(pages)
    kids = " ".join(f"{3 + 2 * n} 0 R" for n in range(len(pages)))
    objects = ["<< /Type /Catalog /Pages 2 0 R >>", f"<< /Type /Pages /Kids [{kids}] /Count {len(pages)} >>"]
    for n, text in enumerate(pages):
        stream = f"BT /F1 12 Tf 20 700 Td ({text}) Tj ET"
        objects += [
            (
                f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 3000 800] /Contents {4 + 2 * n} 0 R "
                f"/Resources << /Font << /F1 {font} 0 R >> >> >>"
            ),
            f"<< /Length {len(stream)} >>\nstream\n{stream}\nendstream",
        ]
    objects.append("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>")
    out = "%PDF-1.4\n"
    offsets = []
    for n, body in enumerate(objects, 1):
        offsets.append(len(out))
        out += f"{n} 0 obj\n{body}\nendobj\n"
    xref = len(out)
    out += f"xref\n0 {len(objects) + 1}\n0000000000 65535 f \n"
    out += "".join(f"{o:010d} 00000 n \n" for o in offsets)
    out += f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    return out.encode("ascii")


class Grading(FIXTURE.CheckCase, FLOW.Reporting):
    """One corpus of made-up documents: a reference build, a later build, and the report of both."""

    def setUp(self) -> None:
        super().setUp()
        self.fake_gh()
        self.seed(lineage=[FLOW.H1, FLOW.H2, FLOW.H3, FLOW.H4])

    def stage(self, docs: dict[str, tuple[str, str, str | None]]) -> None:
        """Each document maps to (text of the reference build, text of the later build, ground truth or None)."""
        for rel, (before, _, truth) in docs.items():
            self.put(rel, before)
            if truth is not None:
                ext = rel.rsplit(".", 1)[-1]
                self.put(f"ground_truth/{ext}/{Path(rel).stem}.txt", truth)
        subprocess.run(["git", "-C", str(self.root), "add", *docs], check=True)
        code, text = self.cli(self.ref, "--noise-passes", "1")
        assert code == 0, text
        (self.ref / "commit.txt").write_text(FLOW.REF + "\n")
        self.now({rel: after for rel, (_, after, _) in docs.items()})

    def now(self, texts: dict[str, str]) -> None:
        for rel, text in texts.items():
            self.put(rel, text)

    def night(
        self, commit: str = FLOW.H1, env: dict[str, str] | None = None, *, reference_commit: str | None = None
    ) -> tuple[int, str, dict]:
        """Run the later build against the reference, then report its findings: (exit code, output, findings)."""
        self.runs += 1
        out = self.tmp / f"out-{self.runs}"
        pin = ("--reference-commit", reference_commit) if reference_commit else ()
        code, text = self.cli(out, "--reference", str(self.ref), "--noise-passes", "1", *pin, env=env or {})
        data = json.loads((out / "findings.json").read_text())
        self.ok({**data, "_lists": str(out)}, commit=commit)
        return code, text, data

    def rows(self, data: dict) -> dict[str, dict]:
        return {r["path"]: r for r in data["rows"]}

    def edit_issue(self, number: int, **changes: Any) -> None:
        issues = self.state()["issues"]
        issues[str(number)].update(changes)
        self.seed(issues=issues)

    def one_group(self) -> int:
        (found,) = self.groups()
        return found

    def drop_grading_mark(self, number: int) -> None:
        """Make the group look as one filed before the grading: its state lacks the `oracle` mark."""
        body = self.issue(number)["body"]
        state = CORPUS.decode_state(body)
        assert state.pop("oracle") == 1
        self.edit_issue(
            number, body=STATE_MARK.sub(f"<!-- corpus-regression-state: {CORPUS.encode_state(state)} -->", body)
        )


class FilingTests(Grading):
    """Which lost words make a row, and so file an issue."""

    def test_should_file_one_lost_word_of_each_script_from_an_ocr_document(self) -> None:
        docs = {}
        for script in SCRIPTS:
            words = vocab(script, 14)
            docs[f"scan/{script}.scan"] = (" ".join(words), " ".join(words[:5] + words[6:]), " ".join(words))
        self.stage(docs)
        code, _, data = self.night()
        rows = self.rows(data)
        assert code == 1
        assert sorted(rows) == sorted(docs), "every script files its one lost word"
        for script in SCRIPTS:
            assert rows[f"scan/{script}.scan"]["real_words"] == [[vocab(script, 14)[5], 1]], script

    def test_should_file_a_lost_word_of_a_document_that_no_build_read_through_ocr(self) -> None:
        words = vocab("latin", 14)
        self.stage({"p/a.dat": (" ".join(words), " ".join(words[1:]), " ".join(words))})
        code, _, data = self.night()
        assert (code, self.rows(data)["p/a.dat"]["real_words"]) == (1, [[words[0], 1]])

    def test_should_file_the_one_lost_word_of_a_document_of_three_hundred(self) -> None:
        words = vocab("latin", 300)
        self.stage({"p/big.scan": (" ".join(words), " ".join(words[:150] + words[151:]), " ".join(words))})
        _, _, data = self.night()
        assert self.rows(data)["p/big.scan"]["real_words"] == [[words[150], 1]]

    def test_should_file_a_lost_two_letter_word_and_a_lost_number(self) -> None:
        words = vocab("latin", 10)
        docs = {
            "p/two.scan": (" ".join([*words, "of"]), " ".join(words), " ".join([*words, "of"])),
            "p/num.scan": (" ".join([*words, "42"]), " ".join(words), " ".join([*words, "42"])),
        }
        self.stage(docs)
        _, _, data = self.night()
        rows = self.rows(data)
        assert rows["p/two.scan"]["real_words"] == [["of", 1]]
        assert (rows["p/num.scan"]["real_words"], rows["p/num.scan"]["lost_numbers"]) == ([["42", 1]], 1)

    def test_should_file_a_page_that_is_lost_whole(self) -> None:
        words = vocab("cyrillic", 12)
        self.stage({"p/whole.scan": (" ".join(words), "", " ".join(words))})
        _, _, data = self.night()
        assert self.rows(data)["p/whole.scan"]["lost_real"] == 12

    def test_should_file_nothing_and_not_fail_when_an_ocr_document_loses_only_junk(self) -> None:
        words = vocab("latin", 14)
        self.stage({"p/junk.scan": (" ".join(words + JUNK), " ".join(words), " ".join(words))})
        code, text, data = self.night()
        assert (code, data["rows"]) == (0, [])
        assert "UNCONFIRMED p/junk.scan" in text
        assert self.groups() == []

    def test_should_file_nothing_when_a_parser_loses_only_junk(self) -> None:
        words = vocab("latin", 14)
        self.stage({"p/junk.dat": (" ".join(words + ["band_"] * 3), " ".join(words), " ".join(words))})
        code, _, data = self.night()
        assert (code, data["rows"]) == (0, [])

    def test_should_list_the_real_word_and_none_of_the_junk_when_both_are_lost(self) -> None:
        words = vocab("latin", 14)
        self.stage({"p/mix.scan": (" ".join(words + JUNK[:3]), " ".join(words[1:]), " ".join(words))})
        code, text, data = self.night()
        row = self.rows(data)["p/mix.scan"]
        assert (code, row["real_words"], row["lost_real"]) == (1, [[words[0], 1]], 1)
        assert "noise" not in json.dumps(row) and "xqzv" not in json.dumps(row)
        body = self.issue(self.one_group())["body"]
        assert words[0] in body and "xqzv" not in body and "noise" not in body.lower()
        assert "LOST p/mix.scan xqzv" not in text, "a junk token is no finding of the gate"

    def test_should_count_each_copy_that_the_reading_holds_and_the_document_lost(self) -> None:
        words = vocab("latin", 10)
        self.stage({"p/twice.dat": (" ".join([*words, words[0]]), " ".join(words), " ".join([*words, words[0]]))})
        _, _, data = self.night()
        assert self.rows(data)["p/twice.dat"]["real_words"] == [[words[0], 1]]

    def test_should_not_count_copies_that_the_reading_does_not_hold(self) -> None:
        words = vocab("latin", 10)
        self.stage({"p/extra.scan": (" ".join(words + [words[0]] * 2), " ".join(words), " ".join(words))})
        code, _, data = self.night()
        assert (code, data["rows"]) == (0, [])

    def test_should_count_only_the_copies_that_the_reading_holds_when_more_are_lost(self) -> None:
        words = vocab("latin", 10)
        self.stage(
            {"p/part.scan": (" ".join(words + [words[0]] * 3), " ".join(words[1:]), " ".join([*words, words[0]]))}
        )
        _, _, data = self.night()
        assert self.rows(data)["p/part.scan"]["real_words"] == [[words[0], 2]]

    def test_should_file_nothing_for_words_that_are_only_gained_or_unchanged(self) -> None:
        words = vocab("latin", 10)
        self.stage(
            {
                "p/gain.dat": (" ".join(words), " ".join(words + vocab("latin", 3, 50)), " ".join(words)),
                "p/same.scan": (" ".join(words), " ".join(words), " ".join(words)),
            }
        )
        code, _, data = self.night()
        assert (code, data["rows"]) == (0, [])

    def test_should_file_nothing_and_print_unconfirmed_for_an_ocr_document_with_no_reading(self) -> None:
        words = vocab("latin", 10)
        self.stage({"p/blind.scan": (" ".join(words), " ".join(words[1:]), None)})
        code, text, data = self.night()
        assert (code, data["rows"]) == (0, [])
        assert "UNCONFIRMED p/blind.scan reading=none: 1 lost tokens" in text

    def test_should_treat_a_document_that_only_the_later_build_read_through_ocr_as_ocr(self) -> None:
        words = vocab("latin", 10)
        self.stage({"p/later.dat": (" ".join(words), " ".join(words[1:]), None)})
        code, text, data = self.night(env={"XBERG_FAKE_OCR": "later.dat"})
        assert (code, data["rows"]) == (0, [])
        assert "UNCONFIRMED p/later.dat" in text

    def test_should_treat_a_document_that_only_the_reference_read_through_ocr_as_ocr(self) -> None:
        words = vocab("latin", 10)
        self.stage({"p/first.dat": (" ".join(words), " ".join(words[1:]), None)})
        manifest = self.ref / "manifest.tsv"
        lines = manifest.read_text().split("\n")
        lines = [re.sub(r"^(p/first.dat\tok\t\d+\t)0", r"\g<1>1", ln) for ln in lines]
        manifest.write_text("\n".join(lines))
        code, text, data = self.night()
        assert (code, data["rows"]) == (0, [])
        assert "UNCONFIRMED p/first.dat" in text

    def test_should_file_a_lost_word_of_a_parsed_document_with_no_reading(self) -> None:
        words = vocab("latin", 10)
        self.stage({"p/witness.dat": (" ".join(words), " ".join(words[1:]), None)})
        code, _, data = self.night()
        assert (code, self.rows(data)["p/witness.dat"]["real_words"]) == (1, [[words[0], 1]])

    def test_should_file_nothing_for_a_word_that_the_reading_lacks(self) -> None:
        words = vocab("latin", 10)
        self.stage({"p/short.dat": (" ".join(words), " ".join(words[1:]), " ".join(words[1:]))})
        code, text, data = self.night()
        assert (code, data["rows"]) == (0, [])
        assert "UNCONFIRMED p/short.dat reading=ground-truth" in text

    def test_should_read_the_text_layer_of_a_pdf_when_no_ground_truth_exists(self) -> None:
        words = vocab("latin", 14)
        (self.root / "p").mkdir()
        (self.root / "p" / "layer.pdf").write_bytes(minimal_pdf(" ".join(words)))
        (self.root / "p" / "layer.pdf.out").write_text(" ".join(words))
        subprocess.run(["git", "-C", str(self.root), "add", "p/layer.pdf"], check=True)
        code, text = self.cli(self.ref, "--noise-passes", "1")
        assert code == 0, text
        (self.ref / "commit.txt").write_text(FLOW.REF + "\n")
        (self.root / "p" / "layer.pdf.out").write_text(" ".join(words[1:] + JUNK[:1]))
        code, _, data = self.night()
        assert (code, self.rows(data)["p/layer.pdf"]["real_words"]) == (1, [[words[0], 1]])

    def test_should_read_the_source_text_of_a_text_format(self) -> None:
        words = vocab("latin", 14)
        self.put("p/source.txt", " ".join(words))
        (self.root / "p" / "source.txt.out").write_text(" ".join(words + JUNK[:1]))
        subprocess.run(["git", "-C", str(self.root), "add", "p/source.txt"], check=True)
        code, text = self.cli(self.ref, "--noise-passes", "1")
        assert code == 0, text
        (self.ref / "commit.txt").write_text(FLOW.REF + "\n")
        (self.root / "p" / "source.txt.out").write_text(" ".join(words[1:]))
        code, _, data = self.night()
        row = self.rows(data)["p/source.txt"]
        assert (code, row["real_words"]) == (1, [[words[0], 1]]), "the lost junk word is not in the source text"

    def epub(self, words: list[str], read_before: str, read_after: str) -> None:
        """An epub whose XHTML members hold `words`; the fake extractor reads it as `read_before`, then `read_after`."""
        (self.root / "p").mkdir(exist_ok=True)
        path = self.root / "p" / "book.epub"
        with zipfile.ZipFile(path, "w") as book:
            book.writestr("mimetype", "application/epub+zip")
            half = len(words) // 2
            book.writestr("OEBPS/a.xhtml", f"<html><body><p>{' '.join(words[:half])}</p></body></html>")
            book.writestr(
                "OEBPS/b.xhtml", f"<html><body><p>{' '.join(words[half:])} &amp; <b>end</b></p></body></html>"
            )
        (self.root / "p" / "book.epub.out").write_text(read_before)
        subprocess.run(["git", "-C", str(self.root), "add", "p/book.epub"], check=True)
        code, text = self.cli(self.ref, "--noise-passes", "1")
        assert code == 0, text
        (self.ref / "commit.txt").write_text(FLOW.REF + "\n")
        (self.root / "p" / "book.epub.out").write_text(read_after)

    def test_should_read_the_xhtml_members_of_an_epub_and_file_nothing_for_parser_junk(self) -> None:
        words = vocab("latin", 14)
        self.epub(words, " ".join([*words, "band_", "Ie0"]), " ".join(words))
        code, text, data = self.night()
        assert (code, data["rows"]) == (0, []), "the members of the epub hold neither token"
        assert "UNCONFIRMED p/book.epub reading=source: 2 lost tokens" in text

    def test_should_count_a_word_that_the_xhtml_members_of_an_epub_hold(self) -> None:
        words = vocab("latin", 14)
        self.epub(words, " ".join([*words, "band_"]), " ".join(words[1:]))
        code, _, data = self.night()
        assert (code, self.rows(data)["p/book.epub"]["real_words"]) == (1, [[words[0], 1]])

    def test_should_prefer_the_ground_truth_to_the_text_layer(self) -> None:
        words = vocab("latin", 14)
        (self.root / "p").mkdir()
        (self.root / "p" / "both.pdf").write_bytes(minimal_pdf(" ".join(words)))
        (self.root / "p" / "both.pdf.out").write_text(" ".join(words))
        self.put("ground_truth/pdf/both.txt", " ".join(words[1:]))
        subprocess.run(["git", "-C", str(self.root), "add", "p/both.pdf"], check=True)
        code, text = self.cli(self.ref, "--noise-passes", "1")
        assert code == 0, text
        (self.ref / "commit.txt").write_text(FLOW.REF + "\n")
        (self.root / "p" / "both.pdf.out").write_text(" ".join(words[1:]))
        code, text, data = self.night()
        assert (code, data["rows"]) == (0, []), "the ground truth lacks the word, the layer holds it"

    def lose_a_word_beside_a_text_layer(self, layer_words: int) -> tuple[int, list[dict]]:
        """A parsed PDF whose text layer holds `layer_words` words but not the one word that the later build loses."""
        words = vocab("latin", 12)
        layer, lost = words[:layer_words], words[11]
        (self.root / "p").mkdir()
        (self.root / "p" / "thin.pdf").write_bytes(minimal_pdf(" ".join(layer)))
        (self.root / "p" / "thin.pdf.out").write_text(" ".join([*layer, lost]))
        subprocess.run(["git", "-C", str(self.root), "add", "p/thin.pdf"], check=True)
        code, text = self.cli(self.ref, "--noise-passes", "1")
        assert code == 0, text
        (self.ref / "commit.txt").write_text(FLOW.REF + "\n")
        (self.root / "p" / "thin.pdf.out").write_text(" ".join(layer))
        code, _, data = self.night()
        return code, data["rows"]

    def test_should_take_no_reading_from_a_text_layer_of_fewer_than_ten_words(self) -> None:
        code, rows = self.lose_a_word_beside_a_text_layer(9)
        assert (code, [(r["path"], r["lost_real"]) for r in rows]) == (1, [("p/thin.pdf", 1)]), (
            "a layer of nine words is no reading, so the earlier build is the witness of a parsed document"
        )

    def test_should_take_a_reading_from_a_text_layer_of_ten_words(self) -> None:
        code, rows = self.lose_a_word_beside_a_text_layer(10)
        assert (code, rows) == (0, []), "a layer of ten words is a reading, and it lacks the lost word"

    def test_should_not_move_the_digest_of_an_unread_document_when_only_its_reference_total_changes(self) -> None:
        row = {"path": "p/a.dat", "kind": "error", "lost_total": 10, "lost_real": 0, "real_words": []}
        assert CORPUS.row_digest(row) == CORPUS.row_digest({**row, "lost_total": 99})
        assert CORPUS.row_digest(row) != CORPUS.row_digest({**row, "lost_real": 1, "real_words": [["word", 1]]})

    def test_should_stop_with_the_install_command_when_pdftotext_is_missing(self) -> None:
        env = {"PATH": str(self.tmp / "empty-bin")}
        (self.tmp / "empty-bin").mkdir()
        done = self.cli_full(self.tmp / "out-x", "--reference", str(self.ref), "--noise-passes", "1", env=env)
        assert done.returncode != 0
        assert "pdftotext is missing" in done.stderr + done.stdout


class GateTests(Grading):
    """The exit status of the run: one grading decides it."""

    def test_should_fail_the_run_on_a_counted_word_and_name_it(self) -> None:
        words = vocab("latin", 10)
        self.stage({"p/a.dat": (" ".join(words), " ".join(words[1:]), " ".join(words))})
        code, text, _ = self.night()
        assert code == 1 and f"LOST p/a.dat {words[0]} x1" in text

    def test_should_pass_the_run_when_every_lost_word_is_uncounted(self) -> None:
        words = vocab("latin", 10)
        self.stage(
            {
                "p/j.dat": (" ".join(words + JUNK), " ".join(words), " ".join(words)),
                "p/o.scan": (" ".join(words), " ".join(words[1:]), None),
            }
        )
        code, text, _ = self.night()
        assert code == 0 and "UNCONFIRMED p/j.dat" in text and "UNCONFIRMED p/o.scan" in text
        assert "LOST " not in text


class ClosingTests(Grading):
    """One grading files, updates and closes an issue; a person who owns the issue keeps it."""

    def lose(self) -> list[str]:
        """Two documents that each lose one real word and two junk tokens; the reading holds the real words only."""
        words = vocab("latin", 60)
        full, lost = " ".join(words + JUNK[:3]), " ".join(words[1:] + JUNK[:1])
        self.stage({f"p/g{k}.dat": (full, lost, " ".join(words)) for k in (1, 2)})
        return words

    def group_state_of(self, number: int) -> dict:
        return CORPUS.decode_state(self.issue(number)["body"])

    def test_should_mark_a_new_group_with_the_grading(self) -> None:
        self.lose()
        self.night()
        assert self.group_state_of(self.one_group())["oracle"] == 1

    def test_should_close_the_group_when_every_listed_word_is_back(self) -> None:
        words = self.lose()
        self.night()
        n = self.one_group()
        self.now({f"p/g{k}.dat": " ".join(words + JUNK[:3]) for k in (1, 2)})
        self.night(commit=FLOW.H2)
        assert self.issue(n)["state"] == "closed"

    def test_should_close_the_group_when_the_real_words_are_back_and_junk_still_differs(self) -> None:
        words = self.lose()
        self.night()
        n = self.one_group()
        self.now({f"p/g{k}.dat": " ".join(words) for k in (1, 2)})
        self.night(commit=FLOW.H2)
        assert self.issue(n)["state"] == "closed"

    def test_should_write_nothing_when_only_the_junk_changes_between_nights(self) -> None:
        words = self.lose()
        self.night()
        n = self.one_group()
        before, at = self.issue(n), self.mark()
        self.now({f"p/g{k}.dat": " ".join(words[1:] + JUNK[1:2]) for k in (1, 2)})
        self.night(commit=FLOW.H2)
        assert self.issue(n) == before
        assert [w for w in self.writes(at) if re.fullmatch(rf"/issues/{n}(/comments)?", w["path"])] == []

    def test_should_comment_and_write_the_body_when_a_counted_word_changes_between_nights(self) -> None:
        words = self.lose()
        self.night()
        n = self.one_group()
        at = self.mark()
        self.now({f"p/g{k}.dat": " ".join(words[2:] + JUNK[:1]) for k in (1, 2)})
        self.night(commit=FLOW.H2)
        assert len(self.comments(n, since=at)) == 1 and len(self.patches(n, since=at)) == 1

    def test_should_keep_an_assigned_issue_open_when_every_word_is_back(self) -> None:
        words = self.lose()
        self.night()
        n = self.one_group()
        self.edit_issue(n, assignees=["somebody"])
        at = self.mark()
        self.now({f"p/g{k}.dat": " ".join(words + JUNK[:3]) for k in (1, 2)})
        self.night(commit=FLOW.H2)
        assert self.issue(n)["state"] == "open"
        assert self.comments(n, since=at) == []

    def test_should_keep_a_reopened_issue_open_when_every_word_is_back(self) -> None:
        words = self.lose()
        self.night()
        n = self.one_group()
        self.edit_issue(n, events=["closed", "reopened"])
        self.now({f"p/g{k}.dat": " ".join(words + JUNK[:3]) for k in (1, 2)})
        self.night(commit=FLOW.H2)
        assert self.issue(n)["state"] == "open"

    def test_should_keep_an_assigned_issue_open_when_the_reference_changes(self) -> None:
        self.lose()
        self.night()
        n = self.one_group()
        self.edit_issue(n, assignees=["somebody"])
        (self.ref / "commit.txt").write_text(FLOW.NEWER_REF + "\n")
        self.night(commit=FLOW.H2)
        assert self.issue(n)["state"] == "open"

    def rebaseline(self) -> None:
        """Replace the reference with a reading of the documents as they are now, as a rebaseline does."""
        self.ref = self.tmp / "rebaselined"
        code, text = self.cli(self.ref, "--noise-passes", "1")
        assert code == 0, text
        (self.ref / "commit.txt").write_text(FLOW.NEWER_REF + "\n")

    def test_should_keep_a_group_open_and_comment_when_a_rebaseline_takes_in_the_loss(self) -> None:
        self.lose()
        self.night()
        n = self.one_group()
        self.rebaseline()
        code, _, data = self.night(commit=FLOW.H2)
        assert code == 0 and data["rows"] == [], "the new reference holds the loss"
        assert self.issue(n)["state"] == "open"
        assert "2 documents still lose words" in self.issue(n)["comment_list"][-1]

    def test_should_close_a_group_when_its_words_come_back_after_a_rebaseline(self) -> None:
        words = self.lose()
        self.night()
        n = self.one_group()
        self.rebaseline()
        self.night(commit=FLOW.H2)
        self.now({f"p/g{k}.dat": " ".join(words + JUNK[:3]) for k in (1, 2)})
        self.night(commit=FLOW.H3)
        assert (self.issue(n)["state"], self.issue(n)["state_reason"]) == ("closed", "completed")
        assert "every lost word is back" in self.issue(n)["comment_list"][-1]

    def restored(self, before: str, after: str, later: str, truth: str | None = None) -> str:
        """The state of the issue of a document that read `before`, then `after` when the reference was replaced, then
        `later`. Each text follows the same twenty words.
        """
        pad = " ".join(vocab("latin", 20))
        self.stage({"p/h.dat": (f"{pad} {before}", f"{pad} {after}", truth and f"{pad} {truth}")})
        self.night()
        n = self.one_group()
        self.rebaseline()
        self.night(commit=FLOW.H2)
        assert self.issue(n)["state"] == "open", "the control: the loss is still there"
        self.now({"p/h.dat": f"{pad} {later}"})
        self.night(commit=FLOW.H3)
        return self.issue(n)["state"]

    def test_should_close_a_group_after_a_rebaseline_when_the_word_is_back_with_a_hyphen(self) -> None:
        assert self.restored("wellknown", "", "well-known") == "closed"

    def test_should_close_a_group_after_a_rebaseline_when_the_word_is_back_beside_a_hyphenated_copy(self) -> None:
        assert self.restored("wellknown well-known", "well-known", "wellknown well-known") == "closed"

    def test_should_close_a_group_after_a_rebaseline_when_the_word_is_back_and_the_hyphen_is_not(self) -> None:
        assert self.restored("wellknown well-known", "", "wellknown well known") == "closed"

    def test_should_keep_a_group_open_after_a_rebaseline_when_only_a_hyphenated_copy_of_before_is_there(self) -> None:
        assert self.restored("wellknown well-known", "well-known", "well-known again") == "open"

    def test_should_keep_a_group_open_after_a_rebaseline_when_only_the_hyphenated_copy_of_two_is_back(self) -> None:
        """The reference held the word and a hyphenated copy, and the document lost both."""
        assert self.restored("wellknown well-known", "", "well-known") == "open"

    def test_should_keep_a_group_open_when_a_hyphenated_copy_new_at_the_loss_stands_for_one_of_two(self) -> None:
        assert self.restored("wellknown wellknown", "well-known", "well-known again") == "open"

    def test_should_close_a_group_after_a_rebaseline_when_a_hyphenated_word_is_back_joined(self) -> None:
        assert self.restored("well-known", "", "wellknown") == "closed"

    def test_should_close_a_group_after_a_rebaseline_when_a_word_that_a_line_end_broke_is_back_parted(self) -> None:
        assert self.restored("well-\nknown", "", "well known") == "closed"

    def test_should_keep_a_group_open_after_a_rebaseline_when_one_of_two_hyphenated_words_is_back_joined(self) -> None:
        assert self.restored("well-known well-known", "", "wellknown") == "open"

    def test_should_keep_a_group_open_after_a_rebaseline_when_only_a_joined_copy_of_before_is_there(self) -> None:
        assert self.restored("wellknown well-known", "wellknown", "wellknown again") == "open"

    def test_should_close_a_group_after_a_rebaseline_when_the_copies_that_count_are_back(self) -> None:
        """Three copies are lost and the truth holds one, so one copy is enough and none is not."""
        assert self.restored("zorb zorb zorb", "", "zorb", truth="zorb") == "closed"

    def test_should_keep_a_group_open_after_a_rebaseline_when_the_copies_of_before_are_there_only(self) -> None:
        assert self.restored("zorb zorb zorb", "zorb", "zorb zorb") == "open"

    def test_should_follow_the_last_run_with_the_copies_that_bring_a_word_back(self) -> None:
        """The reference holds three copies and the truth two. A hyphenated copy stands for one until a later run
        loses it too: as many copies count as before, but two plain ones now bring them back.
        """
        pad, two = " ".join(vocab("latin", 20)), "wellknown wellknown"
        self.stage({"p/h.dat": (f"{pad} {two} wellknown", f"{pad} well-known", f"{pad} {two}")})
        self.night()
        n = self.one_group()
        assert self.group_state_of(n)["back"] == {"p/h.dat": [["wellknown", 3, 0]]}
        self.now({"p/h.dat": pad})
        at = self.mark()
        self.night(commit=FLOW.H2)
        assert self.group_state_of(n)["back"] == {"p/h.dat": [["wellknown", 2, 0]]}
        assert self.comments(n, since=at) == [], "no word that the issue shows changed"
        at = self.mark()
        self.night(commit=FLOW.H3)
        assert self.patches(n, since=at) == [], "the same run again writes nothing"
        self.rebaseline()
        self.now({"p/h.dat": f"{pad} {two}"})
        self.night(commit=FLOW.H4)
        assert self.issue(n)["state"] == "closed"

    def test_should_close_a_group_filed_before_the_grading_when_nothing_is_lost_now(self) -> None:
        words = self.lose()
        self.night()
        n = self.one_group()
        self.drop_grading_mark(n)
        self.now({f"p/g{k}.dat": " ".join(words + JUNK[:3]) for k in (1, 2)})
        self.night(commit=FLOW.H2)
        assert self.issue(n)["state"] == "closed"

    def test_should_close_a_group_filed_before_the_grading_when_only_junk_is_still_lost(self) -> None:
        words = self.lose()
        self.night()
        n = self.one_group()
        self.drop_grading_mark(n)
        self.now({f"p/g{k}.dat": " ".join(words) for k in (1, 2)})
        self.night(commit=FLOW.H2)
        assert self.issue(n)["state"] == "closed"

    def test_should_grade_a_group_filed_before_the_grading_again_and_keep_it_open_while_a_word_is_lost(self) -> None:
        self.lose()
        self.night()
        n = self.one_group()
        self.drop_grading_mark(n)
        at = self.mark()
        self.night(commit=FLOW.H2)
        assert self.issue(n)["state"] == "open"
        assert self.comments(n, since=at) == [], "the first grading rewrites the body with no comment"
        assert self.group_state_of(n)["oracle"] == 1

    def test_should_not_close_a_group_filed_before_the_grading_that_a_person_assigned(self) -> None:
        words = self.lose()
        self.night()
        n = self.one_group()
        self.drop_grading_mark(n)
        self.edit_issue(n, assignees=["somebody"])
        self.now({f"p/g{k}.dat": " ".join(words) for k in (1, 2)})
        self.night(commit=FLOW.H2)
        assert self.issue(n)["state"] == "open"


class UngradedTests(Grading):
    """A run that compares no word says nothing about a lost word, so it closes and changes no group of lost words."""

    lose = ClosingTests.lose
    rebaseline = ClosingTests.rebaseline

    def ungraded(self, line: str, new: str) -> None:
        """Change a line of the manifest of the reference, so that its words do not compare with the run."""
        manifest = self.ref / "manifest.tsv"
        text = manifest.read_text(encoding="utf-8")
        assert text.count(line) == 1
        manifest.write_text(text.replace(line, new), encoding="utf-8")

    def assert_the_group_stays(self, line: str, new: str, said: str, *, legacy: bool = False) -> None:
        words = self.lose()
        self.night()
        n = self.one_group()
        if legacy:
            self.drop_grading_mark(n)
        before = self.issue(n)
        self.ungraded(line, new)
        _, text, data = self.night(commit=FLOW.H2)
        assert said in text
        assert self.issue(n) == before, "no comment, no new body and no close"
        assert data["words_graded"] is False
        self.ungraded(new or "# output-format", line + ("" if new else "# output-format"))
        self.now({f"p/g{k}.dat": " ".join(words) for k in (1, 2)})
        _, _, data = self.night(commit=FLOW.H3)
        assert data["words_graded"] is True
        assert self.issue(n)["state"] == "closed", "the control: a run that grades the words closes the group"

    def test_should_keep_a_group_when_the_reference_has_an_older_word_format(self) -> None:
        self.assert_the_group_stays("# words-format 2\n", "", "NOTCOMPARED")

    def test_should_keep_a_group_when_the_reference_has_another_output_format(self) -> None:
        self.assert_the_group_stays("# output-format plain\n", "# output-format markdown\n", "FORMAT")

    def test_should_not_rewrite_a_group_filed_before_the_grading_when_no_word_is_graded(self) -> None:
        self.assert_the_group_stays("# words-format 2\n", "", "NOTCOMPARED", legacy=True)

    def test_should_keep_a_group_after_a_rebaseline_when_no_word_is_graded(self) -> None:
        words = self.lose()
        self.night()
        n = self.one_group()
        self.rebaseline()
        self.now({f"p/g{k}.dat": " ".join(words) for k in (1, 2)})
        line, other = "# output-format plain\n", "# output-format markdown\n"
        self.ungraded(line, other)
        self.night(commit=FLOW.H2)
        assert self.issue(n)["state"] == "open"
        self.ungraded(other, line)
        self.night(commit=FLOW.H3)
        assert self.issue(n)["state"] == "closed", "the control: a run that grades the words closes the group"

    def test_should_recover_a_document_that_reads_again_when_no_word_is_graded(self) -> None:
        text = " ".join(vocab("latin", 20))
        self.stage({f"p/o{k}.dat": (text, text, None) for k in range(10)})
        self.night(env={"XBERG_FAKE_FAIL": "p/o0.dat"})
        n = self.one_group()
        self.ungraded("# words-format 2\n", "")
        self.night(commit=FLOW.H2)
        assert self.issue(n)["state"] == "closed"

    def test_should_keep_a_group_when_one_shard_of_the_run_graded_no_word(self) -> None:
        self.ok(FLOW.part([FLOW.row("x/a.epub")]))
        n = self.one_group()
        shards = [FLOW.part(ok=[f"x/{f}.epub"], shard=f"{k}/2", words_graded=k == 1) for k, f in enumerate("ab")]
        self.ok(*shards, commit=FLOW.H2)
        assert self.issue(n)["state"] == "open"
        self.ok(*[{**s, "words_graded": True} for s in shards], commit=FLOW.H3)
        assert self.issue(n)["state"] == "closed", "the control: both shards graded their words"


class FailedReadTests(Grading):
    """A failed read grades no word, so the lost words of the document stay with the issue until a run grades them."""

    rebaseline = ClosingTests.rebaseline
    ungraded = UngradedTests.ungraded
    group_state_of = ClosingTests.group_state_of
    FAIL = {"XBERG_FAKE_FAIL": "p/g1.dat"}
    FORMAT_LINE = "# words-format 2\n"

    def lose_one(self) -> int:
        """One document that lost a word, beside enough others that one failed read does not fail the run as a whole."""
        words = vocab("latin", 60)
        self.full, same = " ".join(words), " ".join(vocab("latin", 20))
        docs = {f"p/o{k}.dat": (same, same, None) for k in range(11)}
        self.stage({"p/g1.dat": (self.full, " ".join(words[1:]), self.full), **docs})
        self.night()
        return self.one_group()

    def assert_the_word_is_still_owed(self, n: int, lost: dict) -> None:
        """The issue is open with the state of the loss, and closes only when a graded run finds the word again."""
        now = self.group_state_of(n)
        assert self.issue(n)["state"] == "open"
        assert {k: now[k] for k in ("docs", "rows", "counts", "back")} == lost
        self.now({"p/g1.dat": self.full})
        self.night(commit=FLOW.H4)
        assert self.issue(n)["state"] == "closed", "the control: a run that grades the word closes the issue"

    def loss_of(self, n: int) -> dict:
        state = self.group_state_of(n)
        assert (state["docs"], list(state["back"])) == ({"p/g1.dat": "lost"}, ["p/g1.dat"])
        return {k: state[k] for k in ("docs", "rows", "counts", "back")}

    def test_should_keep_the_lost_words_when_a_failed_and_a_later_read_grade_no_word(self) -> None:
        n = self.lose_one()
        lost = self.loss_of(n)
        manifest = self.ref / "manifest.tsv"
        graded = manifest.read_text(encoding="utf-8")
        self.ungraded(self.FORMAT_LINE, "")
        _, _, two = self.night(commit=FLOW.H2, env=self.FAIL)
        assert (two["words_graded"], [r["kind"] for r in two["rows"]]) == (False, ["fails"])
        _, _, three = self.night(commit=FLOW.H3)
        assert (three["words_graded"], three["rows"]) == (False, [])
        assert self.issue(n)["title"].endswith("1 DAT document loses words"), "the document reads again"
        manifest.write_text(graded, encoding="utf-8")
        self.assert_the_word_is_still_owed(n, lost)

    def test_should_keep_the_lost_words_when_a_graded_run_fails_and_a_later_read_grades_no_word(self) -> None:
        n = self.lose_one()
        lost = self.loss_of(n)
        manifest = self.ref / "manifest.tsv"
        graded = manifest.read_text(encoding="utf-8")
        _, _, two = self.night(commit=FLOW.H2, env=self.FAIL)
        assert (two["words_graded"], [r["kind"] for r in two["rows"]]) == (True, ["fails"])
        self.ungraded(self.FORMAT_LINE, "")
        self.night(commit=FLOW.H3)
        manifest.write_text(graded, encoding="utf-8")
        self.assert_the_word_is_still_owed(n, lost)

    def test_should_keep_the_lost_words_when_a_rebaseline_follows_a_failed_read(self) -> None:
        n = self.lose_one()
        lost = self.loss_of(n)
        self.night(commit=FLOW.H2, env=self.FAIL)
        self.rebaseline()
        self.night(commit=FLOW.H3)
        assert "1 document still loses words" in self.issue(n)["comment_list"][-1]
        self.assert_the_word_is_still_owed(n, lost)

    def test_should_show_a_failed_read_once_and_the_lost_words_again_when_the_document_reads(self) -> None:
        n = self.lose_one()
        title, listed = self.issue(n)["title"], self.listed(n)
        assert title.endswith("1 DAT document loses words"), title
        at = self.mark()
        self.night(commit=FLOW.H2, env=self.FAIL)
        issue = self.issue(n)
        assert issue["title"].endswith("1 DAT document now fails to read"), issue["title"]
        assert "| - | now fails to read |" in issue["body"] and "1 document no longer read" in issue["body"]
        assert self.listed(n) == listed, "the word list stays"
        (note,) = self.comments(n, since=at)
        assert "### Could not be read: 1 document\n\n" in note["input"]["body"]
        assert "| `g1.dat` | 1 | fails to read |" in note["input"]["body"]
        assert "The trend is worse: 1 got worse at " in issue["body"]
        at = self.mark()
        self.night(commit=FLOW.H3, env=self.FAIL)
        assert self.comments(n, since=at) == self.patches(n, since=at) == [], "the same failure again writes nothing"
        self.night(commit=FLOW.H4)
        (note,) = self.comments(n, since=at)
        assert "### Read again, and words are lost: 1 document\n\n" in note["input"]["body"]
        assert "| `g1.dat` | fails to read | **1** |" in note["input"]["body"]
        assert (self.issue(n)["title"], self.listed(n)) == (title, listed)

    def test_should_count_only_the_words_of_the_documents_that_the_table_shows_as_lost(self) -> None:
        a, b = FLOW.row("x/a.epub"), FLOW.row("x/b.epub", words=(("beta", 1), ("gamma", 1), ("delta", 1)))
        self.ok(FLOW.part([a, b]))
        n = self.one_group()
        assert " 5 real words are lost." in self.issue(n)["body"]
        self.ok(FLOW.part([a, FLOW.row("x/b.epub", kind="fails")]), commit=FLOW.H2)
        assert " 2 real words are lost. 1 document no longer read." in self.issue(n)["body"]

    def notes_of(self, n: int, *steps: tuple[str, dict]) -> list[str]:
        """The one change note of each run, or no text for a run that writes no comment."""
        notes = []
        for commit, findings in steps:
            at = self.mark()
            self.ok(findings, commit=commit)
            notes.append(" ".join(c["input"]["body"] for c in self.comments(n, since=at)))
        return notes

    def test_should_note_each_change_of_a_failed_read_once(self) -> None:
        a, b = FLOW.row("x/a.epub"), FLOW.row("x/b.epub", words=(("beta", 1),))
        self.ok(FLOW.part([a, b]))
        n = self.one_group()
        failed, slow = (FLOW.row("x/a.epub", kind=k) for k in ("fails", "timeout"))
        notes = self.notes_of(
            n,
            (FLOW.H2, FLOW.part([failed, b])),
            (FLOW.H3, FLOW.part([slow, b])),
            (FLOW.H4, FLOW.part([b])),  # the run names the document nowhere
        )
        first, second, third = notes
        assert "### Could not be read: 1 document\n\n" in first and "| `a.epub` | 2 | fails to read |" in first
        assert "| `a.epub` | fails to read | times out |" in second
        assert "b.epub" not in first + second
        assert third == ""
        state = self.group_state_of(n)
        assert (state["unread"], state["trend"]["sha"]) == ({"x/a.epub": "timeout"}, FLOW.H3[:7])

    def test_should_name_a_document_once_when_it_reads_again(self) -> None:
        a, b = FLOW.row("x/a.epub"), FLOW.row("x/b.epub", words=(("beta", 1),))
        self.ok(FLOW.part([a, b]))
        n = self.one_group()
        failed = FLOW.row("x/a.epub", kind="fails")
        more = FLOW.row("x/a.epub", words=(("alpha", 2), ("gamma", 1)))
        notes = self.notes_of(
            n,
            (FLOW.H2, FLOW.part([failed, b])),
            (FLOW.H3, FLOW.part([more, b])),
            (FLOW.H3, FLOW.part([failed, b])),
            (FLOW.H4, FLOW.part([b], ok=["x/a.epub"])),
        )
        assert "| `a.epub` | fails to read | **3** |" in notes[1]
        assert notes[1].count("a.epub") == 1
        assert "### No lost word left: 1 document\n\n- `a.epub` (could not be read before)\n\n" in notes[3]
        assert notes[3].count("a.epub") == 1 and "### Worse" not in notes[3]

    def test_should_follow_a_document_that_never_lost_a_word_by_its_last_failure(self) -> None:
        failed = FLOW.row("x/a.epub", kind="fails")
        self.ok(FLOW.part([failed]))
        n = self.one_group()
        at = self.mark()
        self.ok(FLOW.part([failed]), commit=FLOW.H2)
        assert self.comments(n, since=at) == self.patches(n, since=at) == [], "the same failure again writes nothing"
        self.ok(FLOW.part([{**failed, "kind": "timeout"}]), commit=FLOW.H3)
        assert self.group_state_of(n)["docs"] == {"x/a.epub": "timeout"}
        self.ok(FLOW.part(ok=["x/a.epub"], words_graded=False), commit=FLOW.H4)
        assert self.issue(n)["state"] == "closed"

    def test_should_not_rewrite_a_group_filed_before_the_grading_for_a_failed_read_that_grades_no_word(self) -> None:
        n = self.lose_one()
        self.drop_grading_mark(n)
        before = self.issue(n)
        self.ungraded(self.FORMAT_LINE, "")
        self.night(commit=FLOW.H2, env=self.FAIL)
        self.night(commit=FLOW.H3)
        assert self.issue(n) == before

    def failed_before_the_grading(self, *others: dict) -> int:
        """An issue as the report before the grading left it: a failed read of `a` replaced the kind `lost`."""
        self.ok(FLOW.part([FLOW.row("x/a.epub", kind="fails"), *others]))
        n = self.one_group()
        self.drop_grading_mark(n)
        return n

    def test_should_keep_an_issue_filed_before_the_grading_when_its_failed_document_reads_and_no_word_is_graded(
        self,
    ) -> None:
        n = self.failed_before_the_grading()
        before = self.issue(n)
        self.ok(FLOW.part(ok=["x/a.epub"], words_graded=False), commit=FLOW.H2)
        assert self.issue(n) == before
        self.ok(FLOW.part([FLOW.row("x/a.epub")], ok=["x/a.epub"]), commit=FLOW.H3)
        assert self.group_state_of(n)["docs"] == {"x/a.epub": "lost"}, "a graded run finds the lost word"
        self.ok(FLOW.part(ok=["x/a.epub"]), commit=FLOW.H4)
        assert self.issue(n)["state"] == "closed", "the control: a run that grades the word closes the issue"

    def test_should_keep_the_failed_document_of_a_group_filed_before_the_grading_when_no_word_is_graded(self) -> None:
        b = FLOW.row("x/b.epub")
        n = self.failed_before_the_grading(b)
        before = self.issue(n)
        self.ok(FLOW.part(ok=["x/a.epub", "x/b.epub"], words_graded=False), commit=FLOW.H2)
        assert self.issue(n) == before
        self.ok(FLOW.part([b], ok=["x/a.epub", "x/b.epub"]), commit=FLOW.H3)
        assert self.group_state_of(n)["docs"] == {"x/b.epub": "lost"}, "the control: a graded run drops it"

    def test_should_leave_an_issue_filed_before_the_grading_to_a_person_when_the_reference_changes(self) -> None:
        n = self.failed_before_the_grading()
        failed = FLOW.row("x/a.epub", kind="fails")
        self.ok(FLOW.part([failed], ref=FLOW.NEWER_REF), commit=FLOW.H2)
        assert "1 document still loses words: a." in self.issue(n)["comment_list"][-1], "it still fails to read"
        self.ok(FLOW.part(ok=["x/a.epub"], ref=FLOW.NEWER_REF), commit=FLOW.H3)
        issue = self.issue(n)
        assert issue["state"] == "open"
        note = issue["comment_list"][-1]
        assert "1 document cannot be graded: a." in note
        assert "An earlier version of the check filed this issue" in note
        assert note.endswith("every lost word is back. The issue stays open until a person closes it.")
        at = self.mark()
        self.ok(FLOW.part(ok=["x/a.epub"], ref=FLOW.NEWER_REF), commit=FLOW.H4)
        assert self.comments(n, since=at) == self.patches(n, since=at) == [], "the same result again writes nothing"

    def test_should_call_no_document_of_a_group_filed_before_the_grading_back_when_the_reference_changes(self) -> None:
        n = self.failed_before_the_grading(FLOW.row("x/b.epub"))
        self.ok(FLOW.part(ok=["x/a.epub", "x/b.epub"], ref=FLOW.NEWER_REF), commit=FLOW.H2)
        issue = self.issue(n)
        assert issue["state"] == "open"
        assert "2 documents cannot be graded: a and b." in issue["comment_list"][-1]
        assert "every lost word back" not in issue["comment_list"][-1]

    def test_should_close_a_graded_issue_when_its_failed_document_reads_after_the_reference_changes(self) -> None:
        self.ok(FLOW.part([FLOW.row("x/a.epub", kind="fails")]))
        n = self.one_group()
        self.ok(FLOW.part(ok=["x/a.epub"], ref=FLOW.NEWER_REF), commit=FLOW.H2)
        assert self.issue(n)["state"] == "closed"


class RewriteTests(Grading):
    def test_should_leave_no_other_reading_of_an_earlier_write_to_the_same_folder(self) -> None:
        self.stage({"p/a.dat": ("non-linear stays", "nonlinear stays", None)})
        assert (self.ref / "other" / "p" / "a.dat.tsv").is_file(), "the control: the first write leaves one"
        code, text = self.cli(self.ref, "--noise-passes", "1")
        assert code == 0, text
        assert not (self.ref / "other" / "p" / "a.dat.tsv").exists()
        self.now({"p/a.dat": "non-linear stays"})
        code, text, data = self.night()
        assert (code, data["rows"]) == (0, []), text

    def test_should_leave_no_list_of_an_earlier_merge_to_the_same_folder(self) -> None:
        def part(name: str, docs: dict[str, str]) -> Path:
            folder = self.tmp / name
            rows = []
            for rel, other in docs.items():
                for lists, text in (("words", "nonlinear\t1\n"), ("other", other)):
                    if text:
                        held = folder / lists / f"{rel}.tsv"
                        held.parent.mkdir(parents=True, exist_ok=True)
                        held.write_text(text)
                rows.append(f"{rel}\tok\t1\t0\t0\t1\ttext/plain")
            head = [f"# tokenizer {CORPUS.TOKENIZER_VERSION}", "# test_documents pin", CORPUS.WORDS_HEADER]
            head += ["# output-format plain", f"# documents {len(docs)}", "# universe 2"]
            (folder / "manifest.tsv").write_text("\n".join([*head, *rows]) + "\n")
            return folder

        def merged(*parts: Path) -> list[str]:
            out = self.tmp / "merged"
            done = FIXTURE.run_full("merge", "--out", str(out), "--commit", "c0ffee", *map(str, parts))
            assert done.returncode == 0, done.stdout + done.stderr
            return sorted(str(f.relative_to(out)) for lists in ("words", "other") for f in (out / lists).rglob("*.tsv"))

        first = [part("a1", {"p/a.dat": "non\t1\n"}), part("b1", {"p/b.dat": "non\t1\n"})]
        assert merged(*first) == ["other/p/a.dat.tsv", "other/p/b.dat.tsv", "words/p/a.dat.tsv", "words/p/b.dat.tsv"]
        second = [part("a2", {"p/a.dat": ""}), part("c2", {"p/c.dat": "non\t1\n"})]
        assert merged(*second) == ["other/p/c.dat.tsv", "words/p/a.dat.tsv", "words/p/c.dat.tsv"]


class NotebookTests(Grading):
    """The independent reading of a notebook is its cell sources and text outputs, never its binary data."""

    BLOB = "iVBORw0KGgo+Zq+Ex/31+AAAA"

    def book(self, words: list[str], lost: str) -> dict:
        """A notebook of `words` in a code cell, with a stream output, an image output and a markdown attachment."""
        return {
            "nbformat": 4,
            "cells": [
                {
                    "cell_type": "code",
                    "source": [f"{' '.join(words)}\n"],
                    "outputs": [
                        {"output_type": "stream", "name": "stdout", "text": [lost]},
                        {
                            "output_type": "display_data",
                            "data": {"image/png": self.BLOB, "text/plain": ["plain"], "text/html": "<td>cellword</td>"},
                        },
                    ],
                },
                {"cell_type": "markdown", "source": ["words"], "attachments": {"a.png": {"image/png": self.BLOB}}},
            ],
        }

    def notebook(self, book: dict | str, before: str, after: str) -> None:
        """Write `book` (a string is written as it is); the fake extractor reads it as `before`, then as `after`."""
        (self.root / "p").mkdir(exist_ok=True)
        (self.root / "p" / "book.ipynb").write_text(book if isinstance(book, str) else json.dumps(book))
        (self.root / "p" / "book.ipynb.out").write_text(before)
        subprocess.run(["git", "-C", str(self.root), "add", "p/book.ipynb"], check=True)
        code, text = self.cli(self.ref, "--noise-passes", "1")
        assert code == 0, text
        (self.ref / "commit.txt").write_text(FLOW.REF + "\n")
        (self.root / "p" / "book.ipynb.out").write_text(after)

    def test_should_file_nothing_for_short_tokens_that_only_the_binary_data_of_a_notebook_holds(self) -> None:
        words = vocab("latin", 14)
        held = [*words, "stream", "plain", "cellword"]
        self.notebook(self.book(words, "stream\n"), " ".join([*held, "Zq", "Ex", "31"]), " ".join(held))
        code, text, data = self.night()
        assert (code, data["rows"]) == (0, []), "the image output and the attachment hold the tokens, not the notebook"
        assert "UNCONFIRMED p/book.ipynb reading=source: 3 lost tokens" in text

    def test_should_count_a_word_that_a_cell_source_or_a_text_output_of_a_notebook_holds(self) -> None:
        words = vocab("latin", 14)
        before = " ".join([*words, "stream", "plain", "cellword", "Zq", "td"])
        self.notebook(self.book(words, "stream\n"), before, " ".join(words[1:]))
        code, _, data = self.night()
        row = self.rows(data)["p/book.ipynb"]
        counted = sorted([[words[0], 1], ["stream", 1], ["plain", 1]])
        assert (code, sorted(row["real_words"])) == (1, counted), "the html form is no word of a plain-format run"

    def test_should_read_the_input_and_the_text_output_of_a_notebook_of_the_third_format(self) -> None:
        words = vocab("latin", 14)
        outputs = [{"output_type": "pyout", "text": ["stream"]}, {"output_type": "display_data", "png": self.BLOB}]
        cell = {"cell_type": "code", "input": [" ".join(words)], "outputs": outputs}
        book = {"nbformat": 3, "worksheets": [{"cells": [cell]}]}
        self.notebook(book, " ".join([*words, "stream", "Zq"]), " ".join(words[1:]))
        code, _, data = self.night()
        counted = sorted([[words[0], 1], ["stream", 1]])
        assert (code, sorted(self.rows(data)["p/book.ipynb"]["real_words"])) == (1, counted)

    def own_text(self, make: Any) -> None:
        """The file is no notebook, so it is its own reading: the build loses a word it holds and `ghost`, which it lacks."""
        words = vocab("latin", 14)
        self.notebook(make(words), " ".join([*words, "ghost"]), " ".join(words[1:]))
        code, _, data = self.night()
        assert (code, self.rows(data)["p/book.ipynb"]["real_words"]) == (1, [[words[0], 1]])

    def test_should_give_no_reading_for_a_notebook_that_holds_only_images(self) -> None:
        words = vocab("latin", 14)
        output = {"output_type": "display_data", "data": {"image/png": self.BLOB}}
        book = {"nbformat": 4, "cells": [{"cell_type": "code", "source": [], "outputs": [output]}]}
        self.notebook(book, " ".join(words), " ".join(words[1:]))
        code, _, data = self.night()
        row = self.rows(data)["p/book.ipynb"]
        assert (code, row["real_words"]) == (1, [[words[0], 1]]), "no reading: the earlier build is the witness"

    def test_should_read_a_notebook_that_is_no_json_as_its_own_text(self) -> None:
        self.own_text(" ".join)

    def test_should_read_a_notebook_that_is_a_json_list_as_its_own_text(self) -> None:
        self.own_text(json.dumps)

    def test_should_read_a_notebook_whose_cells_are_null_as_its_own_text(self) -> None:
        self.own_text(lambda words: json.dumps({"cells": None, "note": " ".join(words)}))

    def test_should_read_a_notebook_whose_worksheets_are_a_number_as_its_own_text(self) -> None:
        self.own_text(lambda words: json.dumps({"worksheets": 5, "note": " ".join(words)}))


class SplitWordTests(Grading):
    """A word that a line end splits with a hyphen is one word, in every reading and in both builds."""

    def test_should_file_nothing_when_the_later_build_joins_a_word_that_the_reference_split(self) -> None:
        words = vocab("latin", 14)
        split = " ".join(words) + " con-\n\ntradictory feedback"
        self.stage({"p/join.dat": (split, " ".join(words) + " contradictory feedback", split)})
        code, text, data = self.night()
        assert (code, data["rows"]) == (0, []), "a repaired split is no loss"
        assert "GAINED" not in text, "a repaired split is no gain"

    def test_should_file_nothing_when_the_later_build_splits_a_word_that_the_reference_joined(self) -> None:
        words = vocab("latin", 14)
        joined = " ".join(words) + " contradictory feedback"
        self.stage({"p/split.dat": (joined, " ".join(words) + " con\u00ad\ntradictory feedback", joined)})
        code, _, data = self.night()
        assert (code, data["rows"]) == (0, [])

    def test_should_keep_a_hyphen_before_a_capital_letter_at_the_start_of_a_line(self) -> None:
        words = vocab("latin", 14)
        text = " ".join(words) + " north-\nSouth"
        self.stage({"p/capital.dat": (text, " ".join(words) + " north-", text)})
        code, _, data = self.night()
        assert (code, self.rows(data)["p/capital.dat"]["real_words"]) == (1, [["South", 1]])

    def test_should_not_join_a_hyphen_before_a_digit_at_the_start_of_a_line(self) -> None:
        words = vocab("latin", 14)
        text = " ".join(words) + " page-\n42"
        self.stage({"p/digit.dat": (text, " ".join(words) + " page", text)})
        code, _, data = self.night()
        assert (code, self.rows(data)["p/digit.dat"]["real_words"]) == (1, [["42", 1]])

    def test_should_not_join_a_hyphen_after_a_digit_at_the_end_of_a_line(self) -> None:
        words = vocab("latin", 14)
        text = " ".join(words) + " 2020-\nfoo"
        self.stage({"p/year.dat": (text, " ".join(words) + " 2020-", text)})
        code, _, data = self.night()
        assert (code, self.rows(data)["p/year.dat"]["real_words"]) == (1, [["foo", 1]])

    def test_should_still_count_a_word_next_to_a_split_word_that_the_later_build_lost(self) -> None:
        words = vocab("latin", 14)
        split = " ".join(words) + " con-\ntradictory"
        self.stage({"p/lost.dat": (split, " ".join(words[1:]) + " contradictory", split)})
        code, _, data = self.night()
        assert (code, self.rows(data)["p/lost.dat"]["real_words"]) == (1, [[words[0], 1]])


class ReadingTests(Grading):
    """Each independent reading, one input at a time: what it holds, what it lacks and how it fails."""

    def stage_files(self, docs: dict[str, tuple[bytes, str, str, str | None]]) -> None:
        """Each document maps to (its bytes, its text in the reference build, in the later build, ground truth)."""
        for rel, (content, before, _, truth) in docs.items():
            path = self.root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(content)
            path.with_name(path.name + ".out").write_text(before, encoding="utf-8")
            if truth is not None:
                self.put(f"ground_truth/{rel.rsplit('.', 1)[-1].lower()}/{path.stem}.txt", truth)
        subprocess.run(["git", "-C", str(self.root), "add", *docs], check=True)
        code, text = self.cli(self.ref, "--noise-passes", "1")
        assert code == 0, text
        (self.ref / "commit.txt").write_text(FLOW.REF + "\n")
        for rel, (_, _, after, _) in docs.items():
            (self.root / f"{rel}.out").write_text(after, encoding="utf-8")

    def stage_file(self, rel: str, content: bytes, before: str, after: str, truth: str | None = None) -> None:
        self.stage_files({rel: (content, before, after, truth)})

    def lose_first(self, rel: str, content: bytes, words: list[str], env: dict[str, str] | None = None) -> tuple:
        """Stage `rel`, whose reference build reads `words` and whose later build loses the first of them."""
        self.stage_file(rel, content, " ".join(words), " ".join(words[1:]))
        code, text, found = self.night(env=env)
        return code, text, self.rows(found)

    def test_should_find_the_ground_truth_of_a_document_whose_extension_has_capital_letters(self) -> None:
        words = vocab("latin", 14)
        self.stage_file("p/Upper.DAT", b"x", " ".join(words), " ".join(words[1:]), truth=" ".join(words[1:]))
        code, text, data = self.night()
        assert (code, data["rows"]) == (0, [])
        assert "UNCONFIRMED p/Upper.DAT reading=ground-truth" in text

    def test_should_read_the_source_text_of_a_document_whose_extension_has_capital_letters(self) -> None:
        words = vocab("latin", 14)
        self.stage_file("p/Upper.TXT", " ".join(words[1:]).encode(), " ".join(words), " ".join(words[1:]))
        code, text, data = self.night()
        assert (code, data["rows"]) == (0, [])
        assert "UNCONFIRMED p/Upper.TXT reading=source" in text

    def test_should_fall_through_to_the_next_reading_when_the_ground_truth_file_holds_no_word(self) -> None:
        words = vocab("latin", 14)
        self.stage_file("p/blank.txt", " ".join(words).encode(), " ".join(words), " ".join(words[1:]), truth="")
        code, text, data = self.night()
        assert (code, self.rows(data)["p/blank.txt"]["real_words"]) == (1, [[words[0], 1]]), text

    def test_should_give_no_reading_for_a_pdf_that_pdftotext_cannot_read_and_count_a_parsed_loss(self) -> None:
        words = vocab("latin", 14)
        code, _, rows = self.lose_first("p/broken.pdf", b"this is no pdf", words)
        assert (code, rows["p/broken.pdf"]["real_words"]) == (1, [[words[0], 1]])

    def test_should_give_no_reading_for_a_pdf_that_poppler_cannot_read_and_file_no_ocr_loss(self) -> None:
        words = vocab("latin", 14)
        code, text, rows = self.lose_first(
            "p/broken.pdf", b"this is no pdf", words, env={"XBERG_FAKE_OCR": "broken.pdf"}
        )
        assert (code, rows) == (1, {})
        assert "UNREAD-SCAN p/broken.pdf 1 lost token not confirmed: poppler finds no page in the PDF" in text

    def test_should_give_no_text_when_pdftotext_times_out_or_is_missing_or_exits_with_an_error(self) -> None:
        pdf = self.tmp / "layer.pdf"
        pdf.write_bytes(minimal_pdf(" ".join(vocab("latin", 14))))
        assert CORPUS.layer_text(pdf).split()[:1] == [vocab("latin", 14)[0]], "the real reader gives the text"
        failures = {
            "timeout": subprocess.TimeoutExpired("pdftotext", 1),
            "missing": FileNotFoundError("pdftotext"),
            "error": subprocess.CompletedProcess(["pdftotext"], 1, b"half a text of ten words or more", b"boom"),
        }
        for kind, failure in failures.items():
            with self.subTest(kind=kind), mock.patch.object(CORPUS.subprocess, "run") as run:
                if isinstance(failure, Exception):
                    run.side_effect = failure
                else:
                    run.return_value = failure
                assert CORPUS.layer_text(pdf) == ""

    def test_should_ask_pdftotext_for_utf8_text_to_standard_output(self) -> None:
        reply = subprocess.CompletedProcess(["pdftotext"], 0, "caf\u00e9".encode(), b"")
        with mock.patch.object(CORPUS.subprocess, "run", return_value=reply) as run:
            assert CORPUS.layer_text(Path("a.pdf")) == "caf\u00e9"
        (argv,), _ = run.call_args
        assert argv[:3] == ["pdftotext", "-enc", "UTF-8"], "the poppler default is UTF-8 too; the flag keeps it so"
        assert argv[-2:] == ["a.pdf", "-"]

    def test_should_read_the_text_layer_of_a_pdf_in_utf8(self) -> None:
        words = vocab("latin", 12)
        layer = " ".join(words) + " caf\\351s"
        self.stage_file("p/accent.pdf", minimal_pdf(layer), " ".join(words) + " caf\u00e9s", " ".join(words), None)
        code, _, data = self.night()
        assert (code, self.rows(data)["p/accent.pdf"]["real_words"]) == (1, [["caf\u00e9s", 1]])

    def test_should_join_a_word_that_a_hyphen_splits_across_two_pages_of_the_text_layer(self) -> None:
        words = vocab("latin", 12)
        pdf = minimal_pdf(" ".join(words) + " con-", "tradictory")
        self.stage_file("p/pages.pdf", pdf, " ".join(words) + " contradictory", " ".join(words))
        code, _, data = self.night()
        assert (code, self.rows(data)["p/pages.pdf"]["real_words"]) == (1, [["contradictory", 1]])

    def test_should_decode_the_character_references_of_an_html_or_xml_source(self) -> None:
        words = vocab("latin", 14)
        pages = {
            "p/page.html": f"<html><body><p>{' '.join(words)} caf&eacute; &#x4e16;</p></body></html>",
            "p/page.htm": f"<html><body><p>{' '.join(words)} caf&eacute;</p></body></html>",
            "p/page.xml": f"<doc><t>{' '.join(words)} caf&#233;</t></doc>",
        }
        self.stage_files(
            {rel: (page.encode(), " ".join(words) + " caf\u00e9", " ".join(words), None) for rel, page in pages.items()}
        )
        code, _, data = self.night()
        rows = self.rows(data)
        assert code == 1
        for rel in pages:
            assert rows[rel]["real_words"] == [["caf\u00e9", 1]], rel

    def test_should_decode_the_escapes_and_keep_the_keys_and_numbers_of_a_json_source(self) -> None:
        words = vocab("latin", 14)
        source = json.dumps({"keyword": [" ".join(words) + " caf\u00e9"], "count": 4217, "on": True, "none": None})
        assert "\\u00e9" in source
        before = " ".join(words) + " caf\u00e9 keyword 4217 true null"
        self.stage_file("p/page.json", source.encode(), before, " ".join(words))
        _, _, data = self.night()
        lost = sorted(w for w, _ in self.rows(data)["p/page.json"]["real_words"])
        assert lost == sorted(["caf\u00e9", "keyword", "4217", "true", "null"])

    def test_should_read_a_json_file_that_is_no_json_as_its_own_text(self) -> None:
        words = vocab("latin", 14)
        self.stage_file("p/lines.json", " ".join(words).encode(), " ".join(words), " ".join(words[1:]))
        _, _, data = self.night(env={"XBERG_FAKE_OCR": "lines.json"})
        assert self.rows(data)["p/lines.json"]["real_words"] == [[words[0], 1]], "an OCR document needs a reading"

    def zip_of(self, members: dict[str, str]) -> bytes:
        path = self.tmp / "member.zip"
        with zipfile.ZipFile(path, "w") as book:
            for name, body in members.items():
                book.writestr(name, body)
        return path.read_bytes()

    def test_should_read_each_html_member_of_an_epub_and_no_other_member(self) -> None:
        words = vocab("latin", 6)
        decoys = ["styledecoy", "navdecoy", "opfdecoy", "xmldecoy"]
        book = self.zip_of(
            {
                "OEBPS/a.xhtml": f"<p>{words[0]}</p>",
                "OEBPS/b.html": f"<p>{words[1]}</p>",
                "OEBPS/c.htm": f"<p>{words[2]}</p>",
                "OEBPS/D.XHTML": f"<p>{words[3]}</p>",
                "OEBPS/style.css": decoys[0],
                "OEBPS/toc.ncx": decoys[1],
                "OEBPS/content.opf": decoys[2],
                "META-INF/container.xml": decoys[3],
            }
        )
        self.stage_file("p/members.epub", book, " ".join([*words[:4], *decoys]), "remaining")
        _, text, data = self.night()
        row = self.rows(data)["p/members.epub"]
        assert sorted(w for w, _ in row["real_words"]) == sorted(words[:4]), "only the html members are read"
        assert "UNCONFIRMED" not in text

    def test_should_decode_the_character_references_of_an_epub_member(self) -> None:
        words = vocab("latin", 8)
        book = self.zip_of({"OEBPS/a.xhtml": f"<p>{' '.join(words)} caf&eacute; &amp; more</p>"})
        self.stage_file("p/refs.epub", book, " ".join(words) + " caf\u00e9", " ".join(words))
        _, _, data = self.night()
        assert self.rows(data)["p/refs.epub"]["real_words"] == [["caf\u00e9", 1]]

    def test_should_read_no_tag_name_or_attribute_of_an_epub_member(self) -> None:
        words = vocab("latin", 8)
        book = self.zip_of({"OEBPS/a.xhtml": f'<div class="wide"><span id="tag">{" ".join(words)}</span></div>'})
        self.stage_file("p/tags.epub", book, " ".join(words) + " div span class wide", " ".join(words))
        code, text, data = self.night()
        assert (code, data["rows"]) == (0, []), "a tag is no word of the book"
        assert "UNCONFIRMED p/tags.epub reading=source: 4 lost tokens" in text

    def test_should_give_no_reading_for_an_epub_that_is_no_zip_and_count_a_parsed_loss(self) -> None:
        words = vocab("latin", 14)
        code, _, rows = self.lose_first("p/torn.epub", b"not a zip file", words)
        assert (code, rows["p/torn.epub"]["real_words"]) == (1, [[words[0], 1]])

    def test_should_give_no_reading_for_an_epub_with_no_html_member_and_file_no_ocr_loss(self) -> None:
        words = vocab("latin", 14)
        book = self.zip_of({"mimetype": "application/epub+zip", "OEBPS/style.css": " ".join(words)})
        code, text, rows = self.lose_first("p/hollow.epub", book, words, env={"XBERG_FAKE_OCR": "hollow.epub"})
        assert (code, rows) == (0, {})
        assert "UNCONFIRMED p/hollow.epub reading=none" in text

    def test_should_count_a_parsed_loss_of_an_epub_with_no_html_member(self) -> None:
        words = vocab("latin", 14)
        book = self.zip_of({"mimetype": "application/epub+zip"})
        code, _, rows = self.lose_first("p/hollow.epub", book, words)
        assert (code, rows["p/hollow.epub"]["real_words"]) == (1, [[words[0], 1]])


class OldReferenceTests(Grading):
    """A reference that an earlier script wrote holds a word that a hyphen splits as two words."""

    SPLIT = "well-\nknown"

    def old_reference(self, rel: str, text: str) -> None:
        """Write the word list of `rel` as the earlier script did: no join, and no format line in the manifest."""
        old = Counter(CORPUS.WORD.findall(unicodedata.normalize("NFC", text)))
        (self.ref / "words" / f"{rel}.tsv").write_text(CORPUS.tsv_of(old), encoding="utf-8")
        manifest = self.ref / "manifest.tsv"
        lines = [ln for ln in manifest.read_text().split("\n") if not ln.startswith("# words-format")]
        manifest.write_text(
            "\n".join(re.sub(rf"^({re.escape(rel)}\tok\t)\d+", rf"\g<1>{sum(old.values())}", ln) for ln in lines)
        )

    def split_document(self) -> str:
        text = " ".join(vocab("latin", 14)) + " " + self.SPLIT
        self.stage({"p/hyphen.dat": (text, text, None)})
        return text

    def test_should_grade_no_word_and_say_so_against_a_reference_of_the_old_format(self) -> None:
        text = self.split_document()
        self.old_reference("p/hyphen.dat", text)
        code, out, data = self.night()
        assert (code, data["rows"]) == (0, []), "the build did not change; only the way of counting did"
        assert "NOTCOMPARED the word lists of the reference are of format 1, not 2" in out

    def test_should_fail_the_split_word_when_the_reference_names_the_current_format(self) -> None:
        text = self.split_document()
        self.old_reference("p/hyphen.dat", text)
        manifest = self.ref / "manifest.tsv"
        manifest.write_text("# words-format 2\n" + manifest.read_text())
        self.now({"p/hyphen.dat": " ".join(vocab("latin", 14))})  # the later build drops both halves of the word
        code, out, data = self.night()
        assert code == 1 and "NOTCOMPARED" not in out
        lost = sorted(w for w, _ in self.rows(data)["p/hyphen.dat"]["real_words"])
        assert lost == ["known", "well"], "the format line makes the lists comparable, so the lost word is graded"

    def test_should_write_the_lists_of_a_run_against_an_old_reference_in_the_current_format(self) -> None:
        text = self.split_document()
        self.old_reference("p/hyphen.dat", text)
        self.night()
        written = (self.tmp / f"out-{self.runs}" / "manifest.tsv").read_text()
        assert "# words-format 2\n" in written
        assert (self.tmp / f"out-{self.runs}" / "words" / "p" / "hyphen.dat.tsv").read_text().count("wellknown") == 1

    def test_should_name_the_current_format_in_the_manifest_that_a_merge_writes(self) -> None:
        merged = self.tmp / "merged"
        done = FIXTURE.run_full("merge", "--out", str(merged), "--commit", "c0ffee", str(self.ref))
        assert done.returncode == 0, done.stderr
        assert "# words-format 2\n" in (merged / "manifest.tsv").read_text()
        assert CORPUS.words_format(merged) == CORPUS.WORDS_FORMAT

    def test_should_still_fail_a_document_that_stopped_reading_against_an_old_reference(self) -> None:
        text = self.split_document()
        self.old_reference("p/hyphen.dat", text)
        code, out, _ = self.night(env={"XBERG_FAKE_FAIL": "hyphen.dat"})
        assert code == 1 and "STATUS p/hyphen.dat baseline=ok now=error" in out


class OutputFormatTests(Grading):
    """The reference run and the nightly run read the content at one output format, which the config file names."""

    def test_should_ship_a_config_that_names_the_output_format(self) -> None:
        shipped = json.loads((HERE / "corpus-baseline" / "config.json").read_text())
        assert shipped.get("output_format") == "plain"

    def test_should_pass_no_other_config_to_the_reference_run_or_the_nightly_run(self) -> None:
        root = HERE.parent.parent
        workflow = (root / ".github" / "workflows" / "ci-corpus-baseline.yaml").read_text()
        tasks = (root / "mise-tasks" / "corpus.toml").read_text()
        assert "corpus-baseline.py" in workflow and "corpus-baseline.py" in tasks, "the control: both name the script"
        assert "--config" not in workflow and "--config" not in tasks, "both runs read the one default config"

    def test_should_stop_a_run_whose_config_names_no_output_format(self) -> None:
        self.config.write_text("{}")
        done = self.cli_full(self.tmp / "unset")
        assert done.returncode != 0 and "sets no output_format" in done.stderr

    def test_should_stop_a_run_whose_config_is_no_json_object(self) -> None:
        for text in ("not json", "[]"):
            self.config.write_text(text)
            done = self.cli_full(self.tmp / "broken")
            assert done.returncode != 0 and "is not a JSON object" in done.stderr, text

    def test_should_fail_and_grade_no_word_when_the_reference_was_written_at_another_output_format(self) -> None:
        words = vocab("latin", 14)
        self.stage({"p/a.dat": (" ".join(words), " ".join(words[1:]), None)})
        self.merge_reference(FLOW.REF)
        self.config.write_text(json.dumps({"output_format": "markdown"}))
        code, out, data = self.night(reference_commit=FLOW.REF)
        assert code == 1 and "FORMAT the reference names the output format plain, this run reads markdown" in out
        assert data["rows"] == [], "a difference of format is no lost word"
        assert [f["kind"] for f in data["run"]] == ["FORMAT"], "the run fails as a whole"

    def test_should_keep_the_run_issue_open_while_the_reference_has_another_output_format(self) -> None:
        text = " ".join(vocab("latin", 14))
        self.stage({"p/a.dat": (text, text, None)})
        self.ok(FLOW.part([], run=FLOW.UNREAD))
        (n,) = self.by_title(FLOW.RUN_TITLE)
        self.merge_reference(FLOW.REF)
        self.config.write_text(json.dumps({"output_format": "markdown"}))
        code, _, data = self.night(commit=FLOW.H2, reference_commit=FLOW.REF)
        assert (code, self.issue(n)["state"]) == (1, "open")
        assert "FORMAT the reference names the output format plain" in self.issue(n)["comment_list"][-1]
        shards = [{**data, "shard": f"{k}/2"} for k in range(2)]
        self.ok(*shards, commit=FLOW.H3)
        assert self.issue(n)["comment_list"][-1].count("FORMAT the reference") == 1, "two shards, one finding"
        self.config.write_text(json.dumps({"output_format": "plain"}))
        self.night(commit=FLOW.H4)
        assert self.issue(n)["state"] == "closed", "the control: a run that is whole closes the issue"

    def test_should_grade_the_word_when_the_reference_and_the_run_read_one_output_format(self) -> None:
        words = vocab("latin", 14)
        self.stage({"p/a.dat": (" ".join(words), " ".join(words[1:]), None)})
        code, out, data = self.night()
        assert code == 1 and "FORMAT" not in out, "the control: the same document, one format on both sides"
        assert [r["path"] for r in data["rows"]] == ["p/a.dat"]

    def test_should_fail_when_the_reference_names_no_output_format(self) -> None:
        words = vocab("latin", 14)
        self.stage({"p/a.dat": (" ".join(words), " ".join(words), None)})
        manifest = self.ref / "manifest.tsv"
        manifest.write_text("".join(ln + "\n" for ln in manifest.read_text().split("\n") if "output-format" not in ln))
        code, out, _ = self.night()
        assert code == 1 and "FORMAT the reference names no output format, this run reads plain" in out

    def test_should_name_the_output_format_in_the_manifest_of_a_run_and_of_a_merge(self) -> None:
        self.stage({"p/a.dat": (" ".join(vocab("latin", 14)),) * 2 + (None,)})
        assert "# output-format plain\n" in (self.ref / "manifest.tsv").read_text()
        merged = self.tmp / "merged"
        done = FIXTURE.run_full("merge", "--out", str(merged), "--commit", "c0ffee", str(self.ref))
        assert done.returncode == 0, done.stderr
        assert "# output-format plain\n" in (merged / "manifest.tsv").read_text()

    def test_should_refuse_to_merge_parts_written_at_two_output_formats(self) -> None:
        self.stage({"p/a.dat": (" ".join(vocab("latin", 14)),) * 2 + (None,)})
        other = self.tmp / "other"
        shutil.copytree(self.ref, other)
        manifest = other / "manifest.tsv"
        manifest.write_text(manifest.read_text().replace("# output-format plain", "# output-format markdown"))
        done = FIXTURE.run_full(
            "merge", "--out", str(self.tmp / "merged"), "--commit", "c0ffee", str(self.ref), str(other)
        )
        assert done.returncode != 0 and "disagree on the output format" in done.stderr


if __name__ == "__main__":
    unittest.main()

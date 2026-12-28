"""The word check on Word, PowerPoint and OpenDocument files with pictures: which lost words count.

The files are generated here. The fake extractor prints `<document>.out`, and the fake `tesseract` reads each picture as
the text that the test gives it, whatever its pixels are.
"""

from __future__ import annotations

import importlib.util
import io
import itertools
import json
import subprocess
import tempfile
import unittest
import zipfile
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


READINGS = load("office_readings", "test_corpus_readings.py")
CORPUS, FIXTURE = READINGS.CORPUS, READINGS.FIXTURE
DOCX, PPTX = "o/letter.docx", "o/slides.pptx"
ODT, ODP = "o/notes.odt", "o/slides.odp"
TYPED = ["The harbour ledger lists copper", "Payment is due in November"]
SEEN = "Seventeen lanterns were delivered"
NOISE = "lantcrns"  # how the product misreads a word of the picture
MAIN = {".docx": "word/document.xml", ".pptx": "ppt/slides/slide1.xml", ".odt": "content.xml", ".odp": "content.xml"}
MEDIA = {".docx": "word/media", ".pptx": "ppt/media", ".odt": "Pictures", ".odp": "Pictures"}


def office_file(rel: str, body: str | None = None, **parts: bytes) -> bytes:
    """A file with the typed lines, or with `body` as its XML, and one picture. `parts` adds members by name."""
    ext = Path(rel).suffix
    if ext in {".odt", ".odp"}:
        lines = "".join(f"<text:p>{line}</text:p>" for line in TYPED)
        xml = (
            '<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
            'xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">'
            f"{lines if body is None else body}</office:document-content>"
        )
    else:
        lines = "".join(f"<a:p><a:r><a:t>{line}</a:t></a:r></a:p>" for line in TYPED)
        xml = f'<x xmlns:a="urn:a">{lines if body is None else body}</x>'
    file = io.BytesIO()
    with zipfile.ZipFile(file, "w") as book:
        book.writestr(MAIN[ext], xml)
        for name, content in ({f"{MEDIA[ext]}/image1.png": b"pixels"} | parts).items():
            book.writestr(name, content)
    return file.getvalue()


def runs(*texts: str) -> str:
    """The parts of a word, each in a run with a format of its own."""
    return "".join(f"<a:r><a:rPr><a:b/></a:rPr><a:t>{text}</a:t></a:r>" for text in texts)


def damaged(rel: str, name: str) -> bytes:
    """The file with its members packed by LZMA, and the settings of the member `name` overwritten."""
    packed = io.BytesIO()
    with zipfile.ZipFile(io.BytesIO(office_file(rel))) as book, zipfile.ZipFile(packed, "w", zipfile.ZIP_LZMA) as new:
        for part in book.namelist():
            new.writestr(part, book.read(part))
        start = new.getinfo(name).header_offset + 30 + len(name) + 4  # the local header, then the size of the settings
    raw = bytearray(packed.getvalue())
    raw[start : start + 5] = b"\xff" * 5
    return bytes(raw)


class Office(READINGS.Scans):
    def setUp(self) -> None:
        super().setUp()
        self.shown = self.tmp / "shown"
        self.shown.mkdir()
        self.env["FAKE_PICTURES"] = str(self.shown)
        self.picture(SEEN)

    def with_tools(self, env: dict[str, str] | None) -> dict[str, str]:
        """The fake `tesseract` finds the text of a picture by its name, because the picture lies in a new folder."""
        full = super().with_tools(env)
        folder = Path(full["PATH"].split(":")[0])
        tool = folder / "tesseract"
        plain = 'if pages and image.endswith(".pgm"):'
        named = 'if os.path.basename(image).startswith("picture-"):\n    pages = os.environ["FAKE_PICTURES"]\nif pages:'
        text = tool.read_text()
        if plain in text:
            tool.write_text(text.replace(plain, named))
        return full

    def picture(self, text: str, number: int = 1) -> None:
        (self.shown / f"picture-{number}.png.ocr").write_text(text)

    def place(self, rel: str, content: bytes, before: list[str]) -> Path:
        """Add a document that the reference build reads as `before`; the file with what the later build reads."""
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)
        side = path.with_name(path.name + ".out")
        side.write_text("\n".join(before))
        subprocess.run(["git", "-C", str(self.root), "add", rel], check=True)
        return side

    def lose(
        self,
        rel: str,
        before: list[str],
        after: list[str],
        *extra: str,
        content: bytes | None = None,
        beside: str | None = None,
    ) -> tuple:
        """The reference build reads `before` and the later one `after`: (exit code, output, folder of the run).

        `beside` names a second file, which holds the typed lines and loses the word `November`.
        """
        side = self.place(rel, office_file(rel) if content is None else content, before)
        other = self.place(beside, office_file(beside), TYPED) if beside else None
        code, text = self.cli(self.ref, "--noise-passes", "1", env=self.env)
        assert code == 0, text
        side.write_text("\n".join(after))
        if other:
            other.write_text("\n".join([TYPED[0], "Payment is due in"]))
        self.read_pages()
        return self.go(*extra)


class LossTests(Office):
    def test_should_fail_when_typed_text_is_lost_and_read_no_picture(self) -> None:
        for rel in (DOCX, PPTX, ODT, ODP):
            with self.subTest(document=rel):
                code, text, _ = self.lose(rel, [*TYPED, SEEN], [TYPED[0], SEEN])
                assert (code, f"LOST {rel} November x1" in text, self.read_pages()) == (1, True, []), text

    def test_should_fail_when_a_word_is_lost_that_tesseract_is_sure_of_on_a_picture(self) -> None:
        for rel in (DOCX, PPTX, ODT, ODP):
            with self.subTest(document=rel):
                code, text, _ = self.lose(rel, [*TYPED, SEEN], TYPED)
                assert (code, f"LOST {rel} lanterns x1" in text) == (1, True), text

    def test_should_take_the_entry_of_the_media_folder_for_no_picture(self) -> None:
        code, text, _ = self.lose(DOCX, [*TYPED, NOISE], TYPED, content=office_file(DOCX, **{"word/media/": b""}))
        assert (code, f"UNCONFIRMED {DOCX} reading=office" in text) == (0, True), text

    def test_should_count_a_lost_formula_and_a_lost_line_with_a_symbol(self) -> None:
        for body in (
            "<a:f><a:num><a:t>alpha</a:t></a:num><a:den><a:t>beta</a:t></a:den></a:f>",
            "<a:r><a:t>alpha</a:t><a:sym/><a:t>beta</a:t></a:r>",
        ):
            with self.subTest(body=body):
                code, text, _ = self.lose(DOCX, ["alpha beta"], [], content=office_file(DOCX, body))
                assert (code, [f"LOST {DOCX} {w} x1" in text for w in ("alpha", "beta")]) == (1, [True, True]), text

    def test_should_only_note_a_misread_word_of_a_picture(self) -> None:
        for rel in (DOCX, PPTX, ODT, ODP):
            with self.subTest(document=rel):
                code, text, _ = self.lose(rel, [*TYPED, SEEN, NOISE], [*TYPED, SEEN])
                assert (code, f"UNCONFIRMED {rel} reading=office: 1 lost token" in text) == (0, True), text

    def test_should_not_count_a_word_that_tesseract_is_not_sure_of(self) -> None:
        self.picture(SEEN.replace("lanterns", "lanterns~40"))
        code, text, _ = self.lose(DOCX, [*TYPED, SEEN], [*TYPED, SEEN.replace("lanterns ", "")])
        assert (code, f"UNCONFIRMED {DOCX} reading=office" in text) == (0, True), text

    def test_should_count_each_lost_copy_of_a_typed_word_that_also_stood_on_a_picture(self) -> None:
        self.picture("copper~40 lanterns")
        for rel in (DOCX, PPTX, ODT, ODP):
            with self.subTest(document=rel):
                before, after = [*TYPED, "copper copper lanterns"], [*TYPED, "lanterns"]
                code, text, _ = self.lose(rel, before, after)
                assert (code, f"LOST {rel} copper x2" in text, self.read_pages()) == (1, True, []), text

    def test_should_count_no_more_copies_of_a_picture_word_than_the_picture_holds(self) -> None:
        self.picture("lanterns lanterns")
        code, text, _ = self.lose(DOCX, [*TYPED, "lanterns lanterns lanterns"], [*TYPED, "lanterns"])
        assert (code, f"LOST {DOCX} lanterns x1" in text) == (1, True), text

    def test_should_name_only_the_proven_words_when_both_kinds_are_lost(self) -> None:
        code, text, _ = self.lose(DOCX, [*TYPED, NOISE], [TYPED[0], "Payment is due in"])
        assert (code, f"LOST {DOCX} November x1" in text, NOISE in text) == (1, True, False), text

    def test_should_always_count_a_lost_number(self) -> None:
        whole = (["1125"], []), (["-1125.40 euro"], ["1125.40 euro"])
        for (before, after), ocr in itertools.product(whole, ("", Path(DOCX).name)):
            self.env["XBERG_FAKE_OCR"] = ocr
            with self.subTest(before=before, ocr=ocr):
                code, text, _ = self.lose(DOCX, [*TYPED, *before], [*TYPED, *after])
                assert (code, f"LOST {DOCX} " in text) == (1, True), text

    def test_should_count_every_lost_word_of_a_file_that_has_no_whole_reading(self) -> None:
        cases = {
            "embeds a document": office_file(DOCX, **{"word/embeddings/sheet.xlsx": b"x"}),
            "a broken part": office_file(DOCX, "<a:p>"),
            "no picture": office_file(DOCX, **{"word/media/image1.png": b""}).replace(b"image1.png", b"image1.emf"),
            "an EMF beside a PNG": office_file(DOCX, **{"word/media/image2.emf": b"x"}),
            "a case-varied embeddings folder": office_file(DOCX, **{"word/Embeddings/sheet.xlsx": b"x"}),
            "an SVG beside a PNG": office_file(DOCX, **{"word/media/image2.svg": b"x"}),
            "a picture in another folder": office_file(DOCX, **{"media/image2.png": b"x"}),
        }
        for name, content in cases.items():
            with self.subTest(name):
                code, text, _ = self.lose(DOCX, [*TYPED, NOISE], TYPED, content=content)
                assert (code, f"LOST {DOCX} {NOISE} x1" in text) == (1, True), text

    def test_should_count_a_lost_word_in_each_form_in_which_the_product_prints_it(self) -> None:
        """A text box prints no hyphen and no symbol, and the body joins the words round a page break."""
        for name, element, printed in (
            ("a soft hyphen", "<a:softHyphen/>", "copperledger"),
            ("a hyphen that does not break, in a text box", "<a:noBreakHyphen/>", "copperledger"),
            ("a page break in the body", '<a:br a:type="page"/>', "copperledger"),
            ("a page break in a text box", '<a:br a:type="page"/>', "copper\nledger"),
            ("a symbol in a text box", '<a:sym a:font="Arial" a:char="00E9"/>', "copperledger"),
            ("a private symbol in a text box", '<a:sym a:font="Wingdings" a:char="F0FC"/>', "copperledger"),
            ("a symbol with a bad code", '<a:sym a:font="Arial" a:char="zz"/>', "copper\ufffdledger"),
            ("a symbol with too large a code", '<a:sym a:font="Arial" a:char="110000"/>', "copper\ufffdledger"),
            ("a symbol with no code", '<a:sym a:font="Arial"/>', "copper\ufffdledger"),
            ("a comment", '<a:commentReference a:id="4"/>', "copper[cmt:4]ledger"),
        ):
            with self.subTest(name):
                content = office_file(DOCX, f"{runs('cop', 'per')}{element}{runs('led', 'ger')}")
                code, text, _ = self.lose(DOCX, ["alpha", printed], ["alpha"], content=content)
                words = [w for w in ("copperledger", "copper", "ledger") if w in CORPUS.words_of(printed)]
                assert (code, [w for w in words if f"LOST {DOCX} {w} x1" in text]) == (1, words), text

    def test_should_count_a_lost_word_that_holds_two_marks(self) -> None:
        """The body and a text box print each mark in another way, so a reading that mixes them holds no such word.

        A column break ends a word in both.
        """
        page, comment = '<a:br a:type="page"/>', '<a:commentReference a:id="4"/>'
        soft, hyphen, symbol = "<a:softHyphen/>", "<a:noBreakHyphen/>", '<a:sym a:font="Arial" a:char="zz"/>'
        letter, column = '<a:sym a:font="Arial" a:char="00E9"/>', '<a:br a:type="column"/>'
        for place, first, second, printed in (
            ("body", soft, hyphen, "copperledger-dockyard"),
            ("body", hyphen, soft, "copper-ledgerdockyard"),
            ("body", page, hyphen, "copperledger-dockyard"),
            ("body", page, comment, "copperledger[cmt:4]dockyard"),
            ("body", symbol, page, "copper\ufffdledgerdockyard"),
            ("body", letter, column, "copper\u00e9ledger\ndockyard"),
            ("body without comments", letter, comment, "copper\u00e9ledgerdockyard"),
            ("text box", page, comment, "copper\nledgerdockyard"),
            ("text box", comment, page, "copperledger\ndockyard"),
            ("text box", page, symbol, "copper\nledgerdockyard"),
            ("text box", symbol, page, "copperledger\ndockyard"),
            ("text box", page, hyphen, "copper\nledgerdockyard"),
        ):
            with self.subTest(place=place, first=first, second=second):
                content = office_file(DOCX, f"{runs('copper')}{first}{runs('ledger')}{second}{runs('dockyard')}")
                code, text, _ = self.lose(DOCX, ["alpha", printed], ["alpha"], content=content)
                words = [w for w in CORPUS.words_of(printed) if w not in ("cmt", "4")]
                assert (code, [w for w in words if f"LOST {DOCX} {w} x1" not in text]) == (1, []), text

    def test_should_know_an_office_file_by_a_file_type_in_capitals(self) -> None:
        rel = "o/LETTER.DOCX"
        self.env["XBERG_FAKE_OCR"] = Path(rel).name
        content = office_file(DOCX, **{"word/media/image2.emf": b"x"})
        code, text, _ = self.lose(rel, [*TYPED, NOISE], TYPED, content=content)
        assert (code, f"LOST {rel} {NOISE} x1" in text) == (1, True), text

    def test_should_count_every_lost_word_when_an_excluded_office_file_reports_ocr(self) -> None:
        self.env["XBERG_FAKE_OCR"] = Path(DOCX).name
        content = office_file(DOCX, **{"word/media/image2.emf": b"x"})
        code, text, _ = self.lose(DOCX, [*TYPED, NOISE], TYPED, content=content)
        assert (code, f"LOST {DOCX} {NOISE} x1" in text) == (1, True), text

    def test_should_finish_the_run_when_a_part_has_an_unusual_encoding_or_is_damaged(self) -> None:
        def header(name: str, content: bytes) -> bytes:
            start = f'<?xml version="1.0" encoding="{name}"?>'.encode()
            return office_file(DOCX, **{"word/header1.xml": start + b"<x>kontor " + content + b"</x>"})

        named = office_file(DOCX, **{"word/h\u00e9.xml": b"<x/>"})
        whole, none = [True, False], [True, True]  # which of a typed word and a misread one count
        cases = {
            "GB2312": (header("GB2312", "\u6587".encode("gb2312")), whole),
            "Shift_JIS": (header("Shift_JIS", "\u6587".encode("shift_jis")), whole),
            "bytes that are not in the encoding": (header("GB2312", b"\xff"), none),
            "an unknown encoding": (header("no-such-encoding", b""), none),
            "a damaged LZMA part": (damaged(DOCX, MAIN[".docx"]), none),
            "a damaged name of a part": (named.replace(b"\xc3\xa9", b"\xc3("), none),
        }
        for name, (content, want) in cases.items():
            with self.subTest(name):
                before = [*TYPED, "kontor", NOISE]
                code, text, _ = self.lose(DOCX, before, TYPED, content=content, beside=PPTX)
                counted = [f"LOST {DOCX} {word} x1" in text for word in ("kontor", NOISE)]
                assert (code, counted, f"LOST {PPTX} November x1" in text) == (1, want, True), text

    def test_should_name_a_picture_in_a_damaged_lzma_member(self) -> None:
        content = damaged(DOCX, "word/media/image1.png")
        code, text, _ = self.lose(DOCX, [*TYPED, NOISE], TYPED, content=content, beside=PPTX)
        want = "1 lost token not confirmed: the reading failed or timed out on its only picture"
        assert (code, want in text, f"LOST {PPTX} November x1" in text) == (1, True, True), text


class LimitTests(Office):
    def test_should_fail_when_the_pictures_are_not_read_and_name_the_typed_loss(self) -> None:
        code, text, out = self.lose(DOCX, [*TYPED, NOISE], [TYPED[0], "Payment is due in"], "--scan-limit", "0")
        want = f"UNREAD-SCAN {DOCX} 1 lost token not confirmed: the time for scans ended before its first picture"
        assert (code, want in text, f"LOST {DOCX} November x1" in text) == (1, True, True), text
        assert DOCX not in json.loads((out / "findings.json").read_text())["ok"]

    def test_should_name_a_picture_that_fails(self) -> None:
        (self.shown / "picture-1.png.fail").write_text("")
        code, text, _ = self.lose(DOCX, [*TYPED, NOISE], TYPED)
        want = "1 lost token not confirmed: the reading failed or timed out on its only picture"
        assert (code, want in text) == (1, True), text

    def test_should_take_the_readings_of_the_command_and_read_no_picture(self) -> None:
        self.picture("copper lanterns", 2)
        content = office_file(DOCX, **{"word/media/image2.png": b"more"})
        code, _, _ = self.lose(DOCX, [*TYPED, "copper lanterns"], TYPED, content=content)
        made = self.tmp / "made"
        self.make(made)
        kept = json.loads((made / f"{DOCX}.json").read_text())
        assert (code, kept["texts"]) == (1, {"1": SEEN, "2": "copper lanterns"})
        self.read_pages()
        again, text, _ = self.go("--readings", str(made), "--scan-limit", "0")
        assert (again, f"LOST {DOCX} lanterns x1" in text, self.read_pages()) == (1, True, []), text

    def test_should_leave_an_office_file_without_a_picture_out_of_the_readings(self) -> None:
        content = office_file(DOCX, **{"word/embeddings/sheet.xlsx": b"x"})
        self.lose(DOCX, TYPED, TYPED, content=content)
        made = self.tmp / "made"
        self.make(made)
        assert not (made / f"{DOCX}.json").exists()


class PartTests(unittest.TestCase):
    def read(self, body: str, rel: str = DOCX, **parts: bytes) -> dict[str, int] | None:
        with tempfile.TemporaryDirectory() as folder:
            file = Path(folder, Path(rel).name)
            file.write_bytes(office_file(rel, body, **parts))
            return CORPUS.office_words(file)

    def test_should_join_the_runs_of_a_word_and_part_words_at_a_break(self) -> None:
        one, two, three = runs("o", "ne"), runs("t", "wo"), runs("th", "ree")
        for body, whole, pieces in (
            (runs("one"), "one", ""),
            (one, "one", "o ne"),
            (f"{one}<a:tab/>{two}<a:br/>{three}", "one two three", "o ne t wo th ree"),
            (f"<a:p>{one}</a:p><a:p>{two}</a:p>", "one two", "o ne t wo"),
            (f"<a:p>{one}<a:box><a:p>{two}</a:p></a:box>{three}</a:p>", "one two three", "o ne t wo th ree"),
            (f"{one}<a:cr/>{two}", "one two", "o ne t wo"),
            (f"{one}<a:noBreakHyphen/>{two}", "one two onetwo", "o ne t wo"),
            ("<a:v>Sales</a:v><a:v>Costs</a:v>", "SalesCosts", "Sales Costs"),
            (
                '<a:docPr id="1" name="Picture 1" descr="A cartoon duck"/>',
                "A cartoon duck",
                "",
            ),
            (f"{one}<a:ptab/>{two}", "one two", "o ne t wo"),
            (f"{one}<a:ptab></a:ptab>{two}", "one two", "o ne t wo"),
            (
                '<a:r><a:t>caf</a:t><a:sym a:font="Arial" a:char="00E9"/><a:t> au lait</a:t></a:r>',
                "café au lait",
                "caf au lait",
            ),
        ):
            with self.subTest(body=body):
                assert self.read(body) == dict.fromkeys(f"{whole} {pieces}".split(), 1)

    def test_should_hold_each_printed_word_with_two_marks(self) -> None:
        """Each pair of marks, in the body with comments on and off and in a text box, as the product prints it."""
        elements = {
            "soft hyphen": "<a:softHyphen/>",
            "hyphen": "<a:noBreakHyphen/>",
            "page break": '<a:br a:type="page"/>',
            "column break": '<a:br a:type="column"/>',
            "letter": '<a:sym a:font="Arial" a:char="00E9"/>',
            "bad code": '<a:sym a:font="Arial" a:char="-5"/>',
            "comment": '<a:commentReference a:id="4"/>',
        }
        body = dict(zip(elements, ("", "-", "", "\n", "\u00e9", "\ufffd", "[cmt:4]"), strict=True))
        places = {
            "body": body,
            "body without comments": body | {"comment": ""},
            "text box": dict.fromkeys(elements, "") | {"page break": "\n", "column break": "\n"},
        }
        for first, second in itertools.product(elements, repeat=2):
            held = self.read(f"copper{elements[first]}ledger{elements[second]}dockyard")
            for place, marks in places.items():
                with self.subTest(place=place, first=first, second=second):
                    printed = CORPUS.words_of(f"copper{marks[first]}ledger{marks[second]}dockyard")
                    assert held is not None
                    assert [w for w in printed if w not in ("cmt", "4") and not held.get(w)] == [], held

    def test_should_read_a_part_that_holds_a_symbol_with_a_negative_code(self) -> None:
        body = 'copper<a:sym a:font="Arial" a:char="-5"/>ledger'
        assert self.read(body) == {"copper": 1, "ledger": 1, "copperledger": 1}

    def test_should_read_opendocument_spans_spaces_and_breaks(self) -> None:
        body = (
            "<text:p>The <text:span>copper</text:span> ledger"
            '<text:s text:c="2"/>and<text:tab/>tables</text:p>'
            "<text:h>Second<text:line-break/>heading</text:h>"
        )
        words = ["The", "copper", "ledger", "and", "tables", "Second", "heading"]
        assert self.read(body, ODT) == dict.fromkeys(words, 1)

    def test_should_read_a_note_or_comment_apart_from_the_word_around_it(self) -> None:
        note = (
            '<text:note text:note-class="footnote"><text:note-citation>1</text:note-citation>'
            "<text:note-body><text:p>qua<text:span>rry</text:span></text:p></text:note-body></text:note>"
        )
        body = (
            f"<text:p>The gran<text:span>ite</text:span>{note} stands</text:p>"
            f"<text:p>The gran{note}ite stands</text:p>"
            "<text:p>The slate<office:annotation><text:p>quarry</text:p></office:annotation> stands</text:p>"
        )
        words = self.read(body, ODT)
        assert {word: words[word] for word in ("The", "granite", "slate", "stands", "quarry")} == {
            "The": 3,
            "granite": 2,
            "slate": 1,
            "stands": 3,
            "quarry": 3,
        }

    def test_should_read_an_embedded_opendocument_object(self) -> None:
        formula = (
            '<math xmlns="http://www.w3.org/1998/Math/MathML"><mrow><mi>velocity</mi><mo>=</mo>'
            "<mfrac><mi>distance</mi><mi>duration</mi></mfrac></mrow></math>"
        )
        with tempfile.TemporaryDirectory() as folder:
            file = Path(folder, Path(ODT).name)
            file.write_bytes(office_file(ODT, **{"Object 1/content.xml": formula.encode()}))
            words = CORPUS.office_words(file)
        typed = ["The", "harbour", "ledger", "lists", "copper", "Payment", "is", "due", "in", "November"]
        assert words == dict.fromkeys([*typed, "velocity", "distance", "duration"], 1)

    def test_should_read_an_opendocument_picture(self) -> None:
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(CORPUS, "scan_page", return_value=SEEN):
            file = Path(folder, Path(ODT).name)
            file.write_bytes(office_file(ODT))
            assert CORPUS.office_pictures(file) == ["Pictures/image1.png"]
            assert CORPUS.read_picture(file, 1, "eng") == SEEN

    def test_should_end_a_word_at_the_end_of_an_opendocument_heading(self) -> None:
        body = (
            "<text:p><text:box><text:h>har<text:span>bour</text:span></text:h></text:box>"
            "cop<text:span>per</text:span></text:p>"
        )
        assert self.read(body, ODT) == dict.fromkeys("harbour copper har bour cop per".split(), 1)

    def test_should_not_join_the_last_word_of_a_part_and_the_first_word_of_the_next(self) -> None:
        notes = b"<x>beta</x>"
        assert self.read("alpha", **{"word/footnotes.xml": notes}) == {"alpha": 1, "beta": 1}

    def test_should_give_no_text_for_parts_above_the_size_limit(self) -> None:
        assert self.read("<a:t>word</a:t>") is not None
        with mock.patch.object(CORPUS, "OFFICE_LIMIT", 10):
            assert self.read("<a:t>word</a:t>") is None

    def test_should_read_no_picture_above_the_size_limit(self) -> None:
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(CORPUS, "scan_page", return_value=SEEN):
            file = Path(folder, Path(DOCX).name)
            file.write_bytes(office_file(DOCX))
            for limit, text in ((len(b"pixels"), SEEN), (len(b"pixels") - 1, None)):
                with self.subTest(limit=limit), mock.patch.object(CORPUS, "OFFICE_LIMIT", limit):
                    assert CORPUS.read_picture(file, 1, "eng") == text


if __name__ == "__main__":
    unittest.main()

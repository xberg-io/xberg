"""Inputs of the grading in corpus-baseline.py that test_corpus_grading.py does not reach.

The word count of a text, the owner of an issue that has many events, a run with no reference and no pdftotext, the
source text of each text extension, the file that is the ground truth of a document, the encoding of each reading, the
form of a notebook output that the extractor prints, and the words of a hyphen. Each test pins one clause of the
product that no other test decides.
"""

from __future__ import annotations

import importlib.util
import json
import lzma
import shutil
import subprocess
import sys
import unittest
import zipfile
import zlib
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


GRADING = load("grading_inputs_base", "test_corpus_grading.py")
FLOW = GRADING.FLOW
CORPUS = FLOW.CORPUS
JUNK = GRADING.JUNK
vocab = GRADING.vocab
# Sentences in a script that one-byte or two-byte encodings write apart; the detector needs some text to tell them. ~keep
DETECTED_JA = (
    "\u65e5\u672c\u8a9e\u306e\u6587\u7ae0\u3092\u8aad\u3080\u3068\u304d\u3001\u6587\u5b57\u30b3\u30fc\u30c9\u304c"
    "\u5206\u304b\u3089\u306a\u3051\u308c\u3070\u3001\u6b63\u3057\u304f\u8aad\u3081\u307e\u305b\u3093\u3002"
    "\u3053\u306e\u6587\u66f8\u306f\u8a66\u9a13\u306e\u305f\u3081\u306b\u66f8\u304b\u308c\u307e\u3057\u305f\u3002"
)
DETECTED_RU = (
    "\u0412 \u044d\u0442\u043e\u043c \u0434\u043e\u043a\u0443\u043c\u0435\u043d\u0442\u0435 \u043d\u0435\u0442 "
    "\u043e\u0431\u044a\u044f\u0432\u043b\u0435\u043d\u0438\u044f \u043a\u043e\u0434\u0438\u0440\u043e\u0432\u043a\u0438, "
    "\u043f\u043e\u044d\u0442\u043e\u043c\u0443 \u0435\u0451 \u043d\u0443\u0436\u043d\u043e "
    "\u043e\u043f\u0440\u0435\u0434\u0435\u043b\u0438\u0442\u044c \u043f\u043e \u0431\u0430\u0439\u0442\u0430\u043c "
    "\u0441\u0430\u043c\u043e\u0433\u043e \u0442\u0435\u043a\u0441\u0442\u0430 \u0438 \u043f\u0440\u043e\u0447\u0438"
    "\u0442\u0430\u0442\u044c \u0441\u043b\u043e\u0432\u0430 \u043f\u0440\u0430\u0432\u0438\u043b\u044c\u043d\u043e."
)
DETECTED_FR = (
    "Le caf\u00e9 de la for\u00eat ouvre \u00e0 huit heures; le g\u00e2teau co\u00fbte trois \u20ac et "
    "l\u2019\u00e9t\u00e9 dernier on lisait \u00ab les mis\u00e9rables \u00bb pr\u00e8s du lac."
)
DETECTED_EN = "This document declares no encoding, so the reader finds it from the bytes of the text alone."
# Western text in Windows-1252 that other Latin code pages read as equally clean text: `Ø` as `Ř`, `ñ` as `ń`.
WESTERN_TIES = (
    "The station at \u00d8lstykke opened in 1879, and the line to the coast followed a year later.",
    "The webmaster of the site wrote about El Ni\u00f1o and La Ni\u00f1a in the summer report.",
)


class Readings(GRADING.Grading):
    """A corpus of real files: each test writes the bytes of a document and the text that each build reads from it."""

    stage_files = GRADING.ReadingTests.stage_files
    stage_file = GRADING.ReadingTests.stage_file
    lose_first = GRADING.ReadingTests.lose_first
    zip_of = GRADING.ReadingTests.zip_of

    def counted(self, data: dict, rel: str) -> list[str]:
        return sorted(w for w, _ in self.rows(data)[rel]["real_words"])


class WordCountTests(unittest.TestCase):
    def test_should_count_a_decomposed_letter_and_a_composed_letter_as_one_word(self) -> None:
        assert dict(CORPUS.words_of("cafe\u0301 caf\u00e9")) == {"caf\u00e9": 2}

    def test_should_join_a_word_that_a_hyphen_splits_across_a_crlf_line_end(self) -> None:
        assert dict(CORPUS.words_of("well-\r\nknown")) == {"wellknown": 1}

    def test_should_join_a_word_when_blanks_follow_the_hyphen_at_the_line_end(self) -> None:
        assert dict(CORPUS.words_of("well- \t\nknown")) == {"wellknown": 1}

    def test_should_join_a_word_when_the_next_line_is_indented(self) -> None:
        assert dict(CORPUS.words_of("well-\n    known")) == {"wellknown": 1}


class OtherReadingTests(unittest.TestCase):
    """`other_readings` gives the words of a hyphen that `words_of` does not count."""

    def test_should_give_the_two_halves_of_a_word_that_a_line_end_joined(self) -> None:
        assert dict(CORPUS.other_readings("well-\nknown")) == {"well": 1, "known": 1}
        assert dict(CORPUS.other_readings("well-\r\n    known")) == {"well": 1, "known": 1}
        assert dict(CORPUS.other_readings("well- \t\nknown")) == {"well": 1, "known": 1}

    def test_should_give_a_decomposed_letter_as_the_composed_letter(self) -> None:
        assert dict(CORPUS.other_readings("cafe\u0301-\nbar")) == {"caf\u00e9": 1, "bar": 1}
        assert dict(CORPUS.other_readings("cafe\u0301-bar")) == {"caf\u00e9bar": 1}

    def test_should_give_the_word_that_a_hyphen_in_a_line_makes(self) -> None:
        assert dict(CORPUS.other_readings("well-known")) == {"wellknown": 1}

    def test_should_give_the_word_that_a_line_end_did_not_join(self) -> None:
        assert dict(CORPUS.other_readings("north-\nSouth")) == {"northSouth": 1}, "a capital letter starts a word"
        assert dict(CORPUS.other_readings("2020-\nfoo")) == {"2020foo": 1}, "a digit before the hyphen"
        assert dict(CORPUS.other_readings("page-\n42")) == {"page42": 1}, "a digit after the hyphen"

    def test_should_give_nothing_when_no_hyphen_stands_between_two_words(self) -> None:
        assert dict(CORPUS.other_readings("one two -- three - ")) == {}
        assert dict(CORPUS.other_readings("one two")) == {}


class HyphenTests(GRADING.Grading):
    """A word that a hyphen at a line end splits is lost in neither build when the other build prints it unbroken."""

    def test_should_file_nothing_when_the_later_build_breaks_a_hyphenated_word_at_a_line_end(self) -> None:
        words = vocab("latin", 14)
        self.stage({"p/hy.dat": (" ".join(words) + " well-known", " ".join(words) + " well-\nknown", None)})
        code, text, data = self.night()
        assert (code, data["rows"]) == (0, []), text

    def test_should_file_nothing_when_the_later_build_prints_a_word_unbroken_that_the_reference_broke(self) -> None:
        words = vocab("latin", 14)
        self.stage({"p/hy.dat": (" ".join(words) + " well-\nknown", " ".join(words) + " well-known", None)})
        code, text, data = self.night()
        assert (code, data["rows"]) == (0, []), text

    def test_should_count_the_copies_that_the_other_reading_does_not_hold(self) -> None:
        words = vocab("latin", 14)
        before = " ".join(words) + " well-known" * 3
        self.stage({"p/hy.dat": (before, " ".join(words) + " well-known well-\nknown", None)})
        _, _, data = self.night()
        assert sorted(self.rows(data)["p/hy.dat"]["real_words"]) == [["known", 1], ["well", 1]]

    def test_should_count_no_more_copies_than_the_words_lost_when_the_other_reading_lost_some_too(self) -> None:
        """The reference holds `well` once as a word and once in the other reading of a joined word; both are gone."""
        words = vocab("latin", 14)
        truth = " ".join(words) + " well known well-known"
        self.stage({"p/hy.dat": (" ".join(words) + " well known well-\nknown", " ".join(words), truth)})
        _, text, data = self.night()
        assert sorted(self.rows(data)["p/hy.dat"]["real_words"]) == [["known", 1], ["well", 1]], text

    def test_should_file_a_word_lost_whole_beside_a_hyphenated_copy_of_it_that_both_builds_print(self) -> None:
        words = vocab("latin", 14)
        self.stage({"p/hy.dat": (" ".join(words) + " nonlinear non-linear", " ".join(words) + " non-linear", None)})
        code, text, data = self.night()
        assert (code, self.rows(data)["p/hy.dat"]["real_words"]) == (1, [["nonlinear", 1]]), text

    def test_should_still_file_a_hyphenated_word_that_the_later_build_lost_whole(self) -> None:
        words = vocab("latin", 14)
        self.stage({"p/hy.dat": (" ".join(words) + " well-known", " ".join(words), None)})
        code, _, data = self.night()
        assert (code, sorted(w for w, _ in self.rows(data)["p/hy.dat"]["real_words"])) == (1, ["known", "well"])

    def test_should_compare_the_other_reading_of_the_reference_with_the_words_of_the_later_build(self) -> None:
        """Each row: the text of the reference, the text of the later build, and the words that count as lost."""
        pair = [["known", 1], ["well", 1]]
        cases = {
            "a pair in a line, joined": ("well-known", "wellknown", []),
            "a pair at a line end, parted": ("well-\nknown", "well known", []),
            "two pairs that share a half": ("well-known well-being", "wellknown wellbeing", []),
            "two equal halves, joined": ("bora-bora", "borabora", []),
            "two equal halves, parted": ("bora-\nbora", "bora bora", []),
            "one of two equal halves": ("bora-\nbora", "bora", [["borabora", 1]]),
            "one half of a parted pair": ("well-\nknown", "well", [["wellknown", 1]]),
            "one of three pairs is gone": ("well-known " * 3, "wellknown well-known", pair),
            "a new pair counts once": ("well-known " * 3, "well-\nknown wellknown", pair),
            "a joined copy of before": ("wellknown well-known", "wellknown", pair),
            "more joined copies than pairs": ("well well well-known", "wellknown " * 3, [["well", 2]]),
            "a word that is no half": ("re red-o", "redo", [["re", 1]]),
        }
        words = " ".join(vocab("latin", 14))
        docs = {f"p/h{k}.dat": (f"{words} {a}", f"{words} {b}", None) for k, (a, b, _) in enumerate(cases.values())}
        self.stage(docs)
        _, _, data = self.night()
        rows = self.rows(data)
        for k, (name, (_, _, lost)) in enumerate(cases.items()):
            with self.subTest(name):
                assert sorted(rows.get(f"p/h{k}.dat", {"real_words": []})["real_words"]) == lost


class OwnerTests(GRADING.Grading):
    def test_should_keep_an_issue_open_when_a_person_reopened_it_after_its_first_hundred_events(self) -> None:
        words = vocab("latin", 60)
        self.stage({f"p/g{k}.dat": (" ".join(words + JUNK[:3]), " ".join(words[1:]), " ".join(words)) for k in (1, 2)})
        self.night()
        n = self.one_group()
        self.edit_issue(n, events=["labeled"] * 100 + ["reopened"])
        at = self.mark()
        self.now({f"p/g{k}.dat": " ".join(words) for k in (1, 2)})
        self.night(commit=FLOW.H2)
        assert self.issue(n)["state"] == "open"
        assert self.comments(n, since=at) == []


class RunTests(GRADING.Grading):
    def test_should_run_with_no_reference_and_no_pdftotext(self) -> None:
        bare = self.tmp / "bare-bin"
        bare.mkdir()
        (bare / "python3").symlink_to(sys.executable)  # the fake extractor needs python3 and git, nothing else
        git = shutil.which("git")
        assert git is not None
        (bare / "git").symlink_to(git)
        done = self.cli_full(self.tmp / "out-bare", "--noise-passes", "1", env={"PATH": str(bare)})
        assert done.returncode == 0, done.stderr + done.stdout
        assert "pdftotext is missing" not in done.stderr + done.stdout

    def test_should_stop_with_the_install_command_when_the_encoding_detector_is_missing(self) -> None:
        self.stage({"p/a.dat": ("alpha beta", "alpha", None)})
        argv = ["run", "--exe", str(self.exe), "--root", str(self.root), "--tooling", str(self.tooling)]
        argv += ["--config", str(self.config), "--ledger", str(self.ledger_path), "--out", str(self.tmp / "out-nd")]
        a = CORPUS.parser().parse_args([*argv, "--reference", str(self.ref)])
        real = CORPUS.importlib.util.find_spec
        hidden = mock.patch.object(
            CORPUS.importlib.util,
            "find_spec",
            side_effect=lambda name: None if name == "charset_normalizer" else real(name),
        )
        code = None
        with hidden:
            try:
                CORPUS.cmd_run(a)
            except SystemExit as stop:
                code = stop.code
        assert code == CORPUS.DETECTOR_HELP
        assert "python-requirements.txt" in CORPUS.DETECTOR_HELP


class SourceExtensionTests(Readings):
    def test_should_read_the_source_text_of_each_text_extension_that_has_no_decoder(self) -> None:
        words = vocab("latin", 14)
        source = " ".join(words).encode()
        docs = {}
        for ext in ("tex", "latex", "md", "markdown", "csv", "org", "tsv"):
            docs[f"p/doc.{ext}"] = (source, " ".join([*words, JUNK[0]]), " ".join(words[1:]), None)
        self.stage_files(docs)
        code, _, data = self.night()
        rows = self.rows(data)
        assert code == 1
        for rel in docs:
            assert rows[rel]["real_words"] == [[words[0], 1]], f"{rel}: the junk word is not in the source"

    def test_should_count_no_junk_word_of_a_html_htm_xml_or_json_source(self) -> None:
        words = vocab("latin", 14)
        text = " ".join(words)
        sources = {
            "p/doc.html": f"<html><body><p>{text}</p></body></html>",
            "p/doc.htm": f"<html><body><p>{text}</p></body></html>",
            "p/doc.xml": f"<doc><t>{text}</t></doc>",
            "p/doc.json": json.dumps({"t": text}),
        }
        before, after = " ".join([*words, JUNK[0]]), " ".join(words[1:])
        self.stage_files({rel: (page.encode(), before, after, None) for rel, page in sources.items()})
        code, _, data = self.night()
        rows = self.rows(data)
        assert code == 1
        for rel in sources:
            assert rows[rel]["real_words"] == [[words[0], 1]], f"{rel}: the junk word is not in the source"

    def counts_of_places(self, ext: str, places: dict[str, str]) -> dict[str, bool]:
        """Whether the loss of one word counts, for each place of the word `quillon` in a source.

        Each document loses `quillon` and one word of its text, so a document whose reading is broken stands out.
        """
        words = vocab("latin", 14)
        before, after = " ".join([*words, "quillon"]), " ".join(words[1:])
        files = {f"p/{name}.{ext}": source.replace("TEXT", " ".join(words)) for name, source in places.items()}
        self.stage_files({rel: (source.encode(), before, after, None) for rel, source in files.items()})
        code, text, data = self.night()
        assert code == 1, text
        counted = {name: self.counted(data, f"p/{name}.{ext}") for name in places}
        for name, found in counted.items():
            assert words[0] in found, f"{name}: the word of the text must count, got {found}"
        return {name: "quillon" in found for name, found in counted.items()}

    def test_should_count_a_lost_word_of_each_place_of_a_page_that_the_extractor_prints(self) -> None:
        places = {
            "text": "<p>TEXT quillon</p>",
            "split-by-an-inline-tag": "<p>TEXT <span>q</span>uil<b>lon</b></p>",
            "split-by-a-comment": "<p>TEXT quil<!-- note -->lon</p>",
            "alt": '<p>TEXT</p><img src="a.png" alt="quillon chart">',
            "alt-after-gt": '<p>TEXT</p><img src="a.png" alt="a > quillon">',
            "alt-reference": '<p>TEXT</p><img src="a.png" alt="quill&#111;n">',
            "src": '<p>TEXT</p><img src="quillon.png">',
            "svg-label": '<p>TEXT</p><svg aria-label="quillon"><path d="M0"/></svg>',
            "bare-less-than": "<p>TEXT</p><p>when a < b the quillon holds and c > d</p>",
            "equation": '<p>TEXT</p><p><script type="math/tex">a < b \\text{quillon}</script></p>',
            "display-equation": "<p>TEXT</p><p><script type='math/tex; mode=display'>quil&#108;on</script></p>",
            "after-script": "<script>var a = 1;</script><p>TEXT quillon</p>",
            "after-empty-style": "<style/><p>TEXT quillon</p>",
        }
        for ext in ("html", "htm"):
            assert self.counts_of_places(ext, places) == dict.fromkeys(places, True), ext

    def test_should_count_no_lost_word_of_a_place_of_a_page_that_the_extractor_never_prints(self) -> None:
        places = {
            "tag": "<p>TEXT <quillon>there</quillon></p>",
            "attribute-name": '<p quillon="1">TEXT</p>',
            "class": '<p class="quillon">TEXT</p>',
            "title-after-gt": '<p title="a > quillon">TEXT</p>',
            "link-address": '<p>TEXT <a href="https://example.com/quillon">there</a></p>',
            "alt-of-an-area": '<p>TEXT</p><map><area alt="quillon"></map>',
            "title-of-a-picture": '<p>TEXT</p><img src="a.png" title="quillon">',
            "label-of-a-button": '<p>TEXT</p><button aria-label="quillon">go</button>',
            "source-of-a-frame": '<p>TEXT</p><iframe src="quillon.html"></iframe>',
            "script": "<p>TEXT</p><script>if (a < b) { quillon(); }</script>",
            "style": "<style>.quillon { color: red }</style><p>TEXT</p>",
            "comment": "<p>TEXT</p><!-- a > quillon -->",
        }
        for ext in ("html", "htm"):
            assert self.counts_of_places(ext, places) == dict.fromkeys(places, False), ext

    def test_should_read_no_word_of_an_attribute_that_has_no_value(self) -> None:
        words = vocab("latin", 14)
        page = f"<p>{' '.join(words)}</p><img src alt>"
        self.stage_file("p/bare.html", page.encode(), " ".join([*words, "None"]), " ".join(words[1:]))
        _, text, data = self.night()
        assert self.counted(data, "p/bare.html") == [words[0]], text

    def test_should_count_a_lost_word_of_each_place_of_an_xml_file_that_the_extractor_prints(self) -> None:
        """The extractor writes an XML element as `name (attribute: value)`, then its text."""
        printed = {
            "text": "<d><t>TEXT</t><t>quillon</t></d>",
            "cdata": "<d><t>TEXT</t><t><![CDATA[a < b, quillon > c]]></t></d>",
            "attribute-value": '<d><t name="quillon">TEXT</t></d>',
            "attribute-name": '<d><t quillon="1">TEXT</t></d>',
            "element-name": "<d><quillon>TEXT</quillon></d>",
            "empty-element": "<d><t>TEXT</t><quillon/></d>",
            "prefixed-name": '<d xmlns:p="urn:x"><p:quillon>TEXT</p:quillon></d>',
            "element-named-script": "<d><t>TEXT</t><script>quillon</script></d>",
            "after-an-undeclared-reference": "<d><t>TEXT</t><t>caf&eacute; quillon</t></d>",
            "declared-in-another-encoding": "<?xml version='1.0' encoding='us-ascii'?><d><t>TEXT quillon</t></d>",
        }
        unprinted = {
            "comment": "<d><!-- a > quillon --><t>TEXT</t></d>",
            "namespace": '<d xmlns="urn:quillon"><t>TEXT</t></d>',
            "namespace-prefix": '<d xmlns:quillon="urn:x"><t>TEXT</t></d>',
            "name-of-an-empty-attribute": '<d><t quillon=" ">TEXT</t></d>',
            "instruction": "<?quillon quillon?><d><t>TEXT</t></d>",
        }
        expected = {**dict.fromkeys(printed, True), **dict.fromkeys(unprinted, False)}
        assert self.counts_of_places("xml", {**printed, **unprinted}) == expected

    def test_should_keep_the_case_of_the_names_of_an_xml_file_and_decode_its_references(self) -> None:
        words = vocab("latin", 14)
        source = f'<Doc><partNo unitName="A&amp;B">{" ".join(words)} caf&eacute; &lt;</partNo></Doc>'
        lost = ["partNo", "unitName", "Doc", "caf\u00e9"]
        self.stage_file("p/case.xml", source.encode(), " ".join([*words, *lost, JUNK[0]]), " ".join(words))
        _, text, data = self.night()
        assert self.counted(data, "p/case.xml") == sorted(lost), text  # the file has a reading, so the junk is out

    def test_should_count_every_lost_word_of_an_xml_file_that_is_not_well_formed(self) -> None:
        """The file has no reading, so the earlier build is the witness and no loss after the error hides."""
        words = vocab("latin", 14)
        sources = {
            "p/reference.xml": f"<d><t>{words[1]} & b</t><t>{' '.join(words)}</t></d>",
            "p/end-tag.xml": f"<d><t>{words[1]}</u><t>{' '.join(words)}</t></d>",
        }
        before, after = " ".join([*words, JUNK[0]]), " ".join(words[1:])
        self.stage_files({rel: (source.encode(), before, after, None) for rel, source in sources.items()})
        _, text, data = self.night()
        for rel in sources:
            assert self.counted(data, rel) == sorted([words[0], JUNK[0]]), text

    def test_should_part_a_word_of_an_xml_file_where_the_extractor_does(self) -> None:
        words = vocab("latin", 14)
        borders = {
            "tag": "quil<b>lon</b>",
            "end-tag": "<b>quil</b>lon",
            "comment": "quil<!-- note -->lon",
            "instruction": "quil<?note x?>lon",
            "cdata": "quil<![CDATA[lon]]>",
            "after-cdata": "<![CDATA[quil]]>lon",
        }
        before, after = " ".join([*words, "quil", "lon"]), " ".join(words)
        text = " ".join(words)
        self.stage_files(
            {f"p/{k}.xml": (f"<d>{text} {inner}</d>".encode(), before, after, None) for k, inner in borders.items()}
        )
        _, out, data = self.night()
        for name in borders:
            assert self.counted(data, f"p/{name}.xml") == ["lon", "quil"], out

    def test_should_not_join_the_words_that_a_tag_parts(self) -> None:
        words = vocab("latin", 14)
        page = f"<ul><li>{'</li><li>'.join(words)}</li></ul>"
        tree = f"<d><t>{'</t><t>'.join(words)}</t></d>"
        before, after = " ".join(words), " ".join(words[2:])
        self.stage_files({f"p/a.{e}": (s.encode(), before, after, None) for e, s in (("html", page), ("xml", tree))})
        _, text, data = self.night()
        for ext in ("html", "xml"):
            assert self.counted(data, f"p/a.{ext}") == sorted(words[:2]), text


class RstSourceTests(Readings):
    """An RST source is read as its plain output prints it: its markup names, options and comments are no words."""

    counts_of_places = SourceExtensionTests.counts_of_places

    def test_should_count_a_lost_word_of_each_place_of_an_rst_file_that_the_extractor_prints(self) -> None:
        places = {
            "text": "TEXT quillon\n",
            "directive-argument": ".. rubric:: quillon\n\nTEXT\n",
            "math-content": ".. math::\n\n   quillon = x\n\nTEXT\n",
            "option-value": ".. code-block:: python\n   :caption: quillon\n\n   TEXT\n",
            "csv-table-header": ".. csv-table::\n   :header: quillon, Cell\n\n   TEXT, cell\n",
            "verbatim-body": ".. code-block:: rst\n\n   .. quillon\n\nTEXT\n",
            "line-block-literal-body": ".. line-block::\n\n   .. quillon hidden\n\nTEXT\n",
            "math-literal-body": ".. math::\n\n   .. quillon\n\nTEXT\n",
            "inline-link-text": "See `quillon <https://example.com/x>`_. TEXT\n",
            "role-content": "See :math:`quillon`. TEXT\n",
            "reference-text": "See quillon_. TEXT\n\n.. _quillon: https://example.com\n",
            "target-source-line": ".. _quillon: https://example.com/quillon\n\nTEXT\n",
            "footnote-text": "Text [#]_\n\n.. [#] quillon TEXT\n",
            "footnote-reference-label": "Text [#quillon]_ here.\n\nTEXT\n",
            "table-cell": "=====  =====\nA      B\n=====  =====\nTEXT   quillon\n=====  =====\n",
            "table-header-dotted-first-cell": (
                "=====  =====\nA      B\n=====  =====\nTEXT   cell\n..     quillon\n=====  =====\n"
            ),
            "table-dotted-cell-under-blank-line": (
                "=====  =====\nA      B\n=====  =====\nTEXT   cell\n\n..     quillon\n=====  =====\n"
            ),
            "image-alt-value": ".. image:: photo.png\n   :alt: quillon\n\nTEXT\n",
            "figure-alt-value": ".. figure:: photo.png\n   :alt: quillon\n\nTEXT\n",
            "list-item": "- quillon TEXT\n",
            "parenthesized-continuation": "- item TEXT\n  (quillon) words\n",
            "unknown-directive-option": ".. unknown-name:: title\n   :whatever: quillon\n\nTEXT\n",
            "unaccepted-directive-option": ".. note:: title\n   :subtitle: quillon\n\nTEXT\n",
        }
        assert self.counts_of_places("rst", places) == dict.fromkeys(places, True)

    def test_should_count_no_lost_word_of_a_place_of_an_rst_file_that_the_extractor_never_prints(self) -> None:
        places = {
            "directive-name": ".. quillon:: title\n\n   TEXT\n",
            "option-value": ".. module:: mod\n   :synopsis: quillon\n\nTEXT\n",
            "comment": ".. quillon comment\n\n   hidden\n\nTEXT\n",
            "substitution-name": ".. |quillon| replace:: shown\n\nTEXT |quillon|\n",
            "link-address": "See `text <https://example.com/quillon>`_. TEXT\n",
            "footnote-definition-label": "Text [#]_\n\n.. [#quillon] cited TEXT\n",
            "list-table-caption": ".. list-table::\n   :header-rows: 1\n   :caption: quillon\n\n   * - TEXT\n",
            "csv-table-caption": ".. csv-table::\n   :header-rows: 1\n   :caption: quillon\n\n   TEXT, cell\n",
            "math-option-name": ".. math::\n   :name: quillon\n\n   TEXT = x\n",
            "table-border": "=====  =====\nTEXT   cell\n=====  =====\n",
            "image-alt": ".. image:: quillon.png\n   :alt: photo\n\nTEXT\n",
            "figure-alt": ".. figure:: quillon.png\n   :alt: photo\n\nTEXT\n",
            "underline-underscores": "TEXT\n___\n\nBody.\n",
        }
        assert self.counts_of_places("rst", places) == dict.fromkeys(places, False)

    def test_should_keep_a_target_source_line_and_a_footnote_reference_label_as_plain_prints_them(self) -> None:
        target = ".. _quillon: https://example.com/quillon\n\nTEXT\n"
        assert {"_quillon", "https", "example", "com", "quillon", "TEXT"} <= set(
            CORPUS.words_of(CORPUS.rst_text(target))
        )
        reference = "Text [#quillon]_ here.\n\nTEXT\n"
        assert "quillon" in CORPUS.words_of(CORPUS.rst_text(reference))
        definition = "Text [#]_\n\n.. [#quillon] cited TEXT\n"
        assert "quillon" not in CORPUS.words_of(CORPUS.rst_text(definition))

    def test_should_count_no_rst_markup_word_that_the_extractor_hides(self) -> None:
        source = (
            ".. module:: statsmodels\n"
            "   :synopsis: Mixed Linear Models\n\n"
            ".. plot::\n"
            "   :include-source:\n\n"
            "   x = 1\n\n"
            ".. autosummary::\n"
            "   :toctree: generated/\n\n"
            "   Text\n\n"
            "=====  ======\n"
            "name   isomath_\n"
            "=====  ======\n\n"
            ".. _isomath: https://example.com/isomath\n\n"
            ".. math::\n"
            "   :label: coherent-elastic-probability\n\n"
            "   x = 1\n\n"
            ".. only:: html\n\n"
            "   .. rubric:: References\n\n"
            "Text [#]_ here.\n"
        )
        reading = CORPUS.words_of(CORPUS.rst_text(source))
        for word in [
            "toctree",
            "synopsis",
            "include",
            "source",
            "Linear",
            "Mixed",
            "Models",
            "generated",
            "isomath_",
            "_",
            "math",
            "rubric",
            "probability",
        ]:
            assert word not in reading, word
        for word in ["References", "Text", "name", "isomath"]:
            assert word in reading, word

    def test_should_keep_words_of_a_multiline_inline_link_in_an_rst_source(self) -> None:
        source = "See `Wien's Law\n<https://example.com/wien>`_ and TEXT.\n"
        reading = CORPUS.words_of(CORPUS.rst_text(source))
        for word in ["Wien", "s", "Law", "TEXT"]:
            assert word in reading, word
        for word in ["https", "example", "wien"]:
            assert word not in reading, word

    def test_should_hide_a_multiline_target_title_of_an_rst_role(self) -> None:
        source = "The cosine is :ref:`smeared <incoherent elastic\nangle>` over the bins.\n"
        reading = CORPUS.words_of(CORPUS.rst_text(source))
        for word in ["cosine", "smeared", "over", "bins"]:
            assert word in reading, word
        for word in ["incoherent", "elastic", "angle"]:
            assert word not in reading, word

    def test_should_end_an_rst_comment_at_its_indent_across_a_blank_line(self) -> None:
        source = ".. comment\n\n   still comment\n\nTEXT\n"
        words = CORPUS.words_of(CORPUS.rst_text(source))
        assert "comment" not in words and "still" not in words and "TEXT" in words

    def test_should_count_no_lost_name_that_an_rst_target_source_line_now_holds(self) -> None:
        words = vocab("latin", 14)
        text = " ".join(words)
        source = (
            f"{text}\n\n.. [Cite] A book\n   from the quillon_.\n\n.. _quillon: https://example.com/page\n"
        ).encode()
        rest = " ".join(words[1:])
        self.stage_files(
            {
                "p/moved.rst": (source, f"{text} quillon_ quillon", f"{rest} quillon_ _quillon", None),
                "p/dropped.rst": (source, f"{text} quillon_ quillon", f"{rest} quillon_", None),
                "p/held-before.rst": (source, f"{text} quillon _quillon", f"{rest} _quillon", None),
            }
        )
        code, output, data = self.night()
        assert code == 1, output
        assert self.counted(data, "p/moved.rst") == [words[0]]
        assert self.counted(data, "p/dropped.rst") == sorted([words[0], "quillon"])
        assert self.counted(data, "p/held-before.rst") == sorted([words[0], "quillon"])


class ReadingDecidesTests(GRADING.Grading):
    """No rule about the shape of a word vetoes a word that the reading holds."""

    def test_should_file_a_lost_part_number_and_a_lost_inner_capital_name_that_the_reading_holds(self) -> None:
        words = vocab("latin", 14)
        names = ["x86", "m4a1", "iPhone", "eBay"]
        kept = (" ".join(words + names), " ".join(words), " ".join(words + names))
        docs = {"p/names.scan": kept, "p/names.dat": kept}
        self.stage(docs)
        code, _, data = self.night()
        assert code == 1
        for rel in docs:
            assert sorted(w for w, _ in self.rows(data)[rel]["real_words"]) == sorted(names), rel

    def test_should_file_a_lost_word_that_a_similar_gained_word_of_an_ocr_document_does_not_cancel(self) -> None:
        words = vocab("latin", 14)
        long, cut = "Commercial", "Commer"
        self.stage({"p/ocr.scan": (" ".join([*words, long]), " ".join([*words, cut]), " ".join([*words, long]))})
        code, _, data = self.night()
        assert (code, self.rows(data)["p/ocr.scan"]["real_words"]) == (1, [[long, 1]])


class CopiesTests(GRADING.Grading):
    """The copies of a word that count: the ones that the reading holds and the build no longer prints."""

    def test_should_count_neither_more_than_the_lost_copies_nor_more_than_the_reading_adds(self) -> None:
        filler = vocab("latin", 14)
        a, b = vocab("latin", 2, 50)
        docs = {
            "p/a.dat": (" ".join([*filler, a, a, a]), " ".join([*filler, a]), " ".join([*filler, a, a])),
            "p/b.dat": (" ".join([*filler, b, b]), " ".join([*filler, b]), " ".join([*filler, *[b] * 5])),
        }
        self.stage(docs)
        code, _, data = self.night()
        rows = self.rows(data)
        assert code == 1
        assert rows["p/a.dat"]["real_words"] == [[a, 1]], "3 copies before, 1 now, 2 in the reading: the build lost 1"
        assert rows["p/b.dat"]["real_words"] == [[b, 1]], "2 copies before, 1 now, 5 in the reading: 1 copy was lost"

    def test_should_count_each_of_forty_lost_copies_and_a_lost_part_number_and_brand_name(self) -> None:
        filler = vocab("latin", 14)
        word = vocab("latin", 1, 50)[0]
        held = [*filler, *[word] * 40, "PN1042", "GitHub"]
        self.stage({"p/many.dat": (" ".join(held), " ".join(filler), " ".join(held))})
        code, _, data = self.night()
        row = self.rows(data)["p/many.dat"]
        assert (code, row["lost_real"]) == (1, 42)
        assert sorted(row["real_words"]) == sorted([[word, 40], ["PN1042", 1], ["GitHub", 1]])


class FurnitureTests(unittest.TestCase):
    """A word that a later build moves from the body to a header, a footer or a footnote stays in the content."""

    def test_should_ship_a_config_that_keeps_headers_footers_and_footnotes_in_the_content(self) -> None:
        shipped = json.loads((HERE / "corpus-baseline" / "config.json").read_text())
        kept = {"include_headers": True, "include_footers": True, "include_footnotes": True}
        assert shipped.get("content_filter") == kept
        # With the plain output, the document structure changes the content itself, so the run never asks for it.
        assert "include_document_structure" not in shipped


class GroundTruthTests(Readings):
    """The ground-truth file of a document belongs to that document, never to another that has the same name."""

    def test_should_not_take_a_truth_file_that_a_second_document_of_the_corpus_could_take(self) -> None:
        first, second = vocab("latin", 14), vocab("latin", 14, 40)
        self.stage_files(
            {
                "one/x.dat": (" ".join(first).encode(), " ".join(first), " ".join(first), None),
                "two/x.dat": (" ".join(second).encode(), " ".join(second), " ".join(second[3:]), None),
            }
        )
        self.put("ground_truth/dat/x.txt", " ".join(first))
        code, text, data = self.night()
        assert code == 1, text
        assert self.counted(data, "two/x.dat") == sorted(second[:3]), "no truth: the earlier build is the witness"
        assert "one/x.dat" not in self.rows(data)

    def test_should_take_the_truth_file_in_the_folder_of_the_extension_when_no_other_document_shares_the_name(
        self,
    ) -> None:
        words = vocab("latin", 14)
        junk = JUNK[0]
        self.stage_files({"only/y.dat": (b"x", " ".join([*words, junk]), " ".join(words[1:]), None)})
        self.put("ground_truth/dat/y.txt", " ".join(words))
        code, text, data = self.night()
        assert code == 1, text
        assert self.counted(data, "only/y.dat") == [words[0]], "the truth lacks the junk word"

    def test_should_take_the_truth_file_in_the_folder_that_mirrors_the_folder_of_the_document(self) -> None:
        first, second = vocab("latin", 14), vocab("latin", 14, 40)
        self.stage_files(
            {
                "one/x.dat": (" ".join(first).encode(), " ".join(first), " ".join(first[1:]), None),
                "two/x.dat": (" ".join(second).encode(), " ".join([*second, JUNK[0]]), " ".join(second[3:]), None),
            }
        )
        self.put("ground_truth/dat/x.txt", " ".join(first))
        self.put("ground_truth/two/x.txt", " ".join(second))
        code, text, data = self.night()
        assert code == 1, text
        assert self.counted(data, "two/x.dat") == sorted(second[:3]), "its own truth holds the real words, not junk"
        assert self.counted(data, "one/x.dat") == [first[0]], "the shared truth is no truth of this document"

    def test_should_not_take_a_truth_file_of_the_mirrored_folder_that_a_second_document_could_take(self) -> None:
        first, second = vocab("latin", 14), vocab("latin", 14, 40)
        self.stage_files(
            {
                "two/x.dat": (b"one", " ".join(first), " ".join(first), None),
                "two/x.bin": (b"two", " ".join([*second, JUNK[0]]), " ".join(second[3:]), None),
            }
        )
        self.put("ground_truth/two/x.txt", " ".join(first))
        code, text, data = self.night()
        assert code == 1, text
        assert self.counted(data, "two/x.bin") == sorted([*second[:3], JUNK[0]]), "no truth: every lost word counts"

    def test_should_take_the_truth_file_that_only_copies_of_one_document_could_take(self) -> None:
        words = vocab("latin", 14)
        copies = {
            f"{folder}/y.dat": (b"same", " ".join([*words, JUNK[0]]), " ".join(words[1:]), None) for folder in "ab"
        }
        self.stage_files(copies)
        self.put("ground_truth/dat/y.txt", " ".join(words))
        code, text, data = self.night()
        assert code == 1, text
        for rel in copies:
            assert self.counted(data, rel) == [words[0]], f"{rel}: the truth of a copy is its truth"

    def test_should_take_the_truth_file_of_a_text_document_that_the_corpus_also_lists(self) -> None:
        words = vocab("latin", 14)
        self.stage_files({"p/z.txt": (b"x", " ".join([*words, JUNK[0]]), " ".join(words[1:]), None)})
        self.put("ground_truth/txt/z.txt", " ".join(words))
        subprocess.run(["git", "-C", str(self.root), "add", "ground_truth/txt/z.txt"], check=True)
        code, text, data = self.night()
        assert code == 1, text
        assert self.counted(data, "p/z.txt") == [words[0]], "the truth file is no second document named z"

    def test_should_read_the_truth_of_a_picture_from_the_images_folder_as_text_or_markdown(self) -> None:
        words = vocab("latin", 14)
        real, junk = vocab("latin", 2, 50), JUNK[:2]
        docs = {
            f"images/{name}.scan": (b"x", " ".join([*words, *real, *junk]), " ".join(words), None)
            for name in ("text", "mark", "both")
        }
        self.stage_files(docs)
        self.put("ground_truth/images/text.txt", " ".join([*words, *real]))
        self.put("ground_truth/images/mark.md", " ".join([*words, *real]))
        self.put("ground_truth/images/both.txt", " ".join([*words, *real]))
        self.put("ground_truth/images/both.md", " ".join(words))
        code, text, data = self.night()
        assert code == 1, text
        for rel in docs:
            assert self.counted(data, rel) == sorted(real), f"{rel}: read through its truth, junk dropped"

    def test_should_read_a_truth_file_that_is_not_utf8(self) -> None:
        words = vocab("latin", 14)
        self.stage_files({"p/gt.dat": (b"x", " ".join([*words, "caf\u00e9"]), " ".join(words), None)})
        (self.root / "ground_truth" / "dat").mkdir(parents=True)
        (self.root / "ground_truth" / "dat" / "gt.txt").write_bytes(" ".join([*words, "caf\u00e9"]).encode("latin-1"))
        code, _, data = self.night()
        assert (code, self.counted(data, "p/gt.dat")) == (1, ["caf\u00e9"])


class DecodeTests(Readings):
    """A reading is decoded at the encoding of its file, never as UTF-8 with the rest thrown away."""

    def lose_words_of(self, docs: dict[str, bytes], words: list[str], extra: str) -> dict:
        """Stage each file; the earlier build reads `words` and `extra`, the later one `words` less its first."""
        before = " ".join([*words, *extra.split()])
        self.stage_files({rel: (content, before, " ".join(words[1:]), None) for rel, content in docs.items()})
        code, text, data = self.night()
        assert code == 1, text
        return data

    def test_should_let_only_a_markup_file_declare_its_encoding(self) -> None:
        words = vocab("latin", 14)
        note = " ".join(words) + " charset=iso-8859-1 caf\u00e9"
        data = self.lose_words_of({"p/note.txt": note.encode("utf-8")}, words, "caf\u00e9")
        assert self.counted(data, "p/note.txt") == sorted([words[0], "caf\u00e9"])

    def test_should_read_a_text_file_of_the_windows_1252_family_as_such(self) -> None:
        words = vocab("latin", 14)
        old = (" ".join(words) + " caf\u00e9 for\u00eat \u201cquoted\u201d").encode("cp1252")
        data = self.lose_words_of({"p/old.txt": old}, words, "caf\u00e9 for\u00eat quoted")
        assert self.counted(data, "p/old.txt") == sorted([words[0], "caf\u00e9", "for\u00eat", "quoted"])

    def test_should_read_western_text_that_another_latin_code_page_reads_as_cleanly_as_windows_1252(self) -> None:
        for text in WESTERN_TIES:
            assert CORPUS.words_of(CORPUS.decode_text(text.encode("cp1252"))) == CORPUS.words_of(text), text

    def test_should_read_a_text_file_that_declares_no_encoding_at_the_encoding_that_its_bytes_show(self) -> None:
        texts = {
            "shift_jis": DETECTED_JA,
            "euc_jp": DETECTED_JA,
            "koi8_r": DETECTED_RU,
            "cp1251": DETECTED_RU,
            "cp1252": DETECTED_FR,
            "utf-16-le": DETECTED_EN,
            "utf-16-be": DETECTED_EN,
        }
        for codec, text in texts.items():
            assert CORPUS.words_of(CORPUS.decode_text(text.encode(codec))) == CORPUS.words_of(text), codec

    def test_should_read_a_declaration_only_in_the_first_bytes_of_a_markup_file(self) -> None:
        page = "<p>{}</p><meta charset=koi8-r><p>caf\u00e9 na\u00efve</p>"
        late = page.format("x " * CORPUS.DECLARATION_BYTES).encode("utf-8")
        assert "caf\u00e9" in CORPUS.decode_text(late, CORPUS.page_encoding)
        early = page.format("x").encode("utf-8")
        assert "caf\u00e9" not in CORPUS.decode_text(early, CORPUS.page_encoding), "the control: it is a declaration"
        declared = "<meta charset=koi8-r>"
        for end, taken in ((1024, True), (1025, False)):  # the last byte of the declaration
            raw = f"{' ' * (end - len(declared))}{declared}<p>caf\u00e9 na\u00efve</p>".encode()
            assert ("caf\u00e9" not in CORPUS.decode_text(raw, CORPUS.page_encoding)) is taken, end

    def words_of_file(self, ext: str, raw: bytes) -> Any:
        path = self.tmp / f"page.{ext}"
        path.write_bytes(raw)
        return CORPUS.words_of(CORPUS.source_text(path, ext))

    def test_should_take_no_encoding_from_words_that_only_look_like_a_declaration(self) -> None:
        pages = {
            "text": ("html", "<p>charset=iso-8859-1 caf\u00e9</p>"),
            "quoted text": ("html", "<p>set encoding='latin-1' for caf\u00e9</p>"),
            "script": ("html", "<script>var s = '<meta charset=iso-8859-1>';</script><p>caf\u00e9</p>"),
            "comment": ("htm", "<!-- <meta charset=iso-8859-1> --><p>caf\u00e9</p>"),
            "attribute": ("html", '<p data-x="charset=iso-8859-1">caf\u00e9</p>'),
            "charset of another tag": ("html", "<script charset=iso-8859-1 src=x></script><p>caf\u00e9</p>"),
            "another meta": ("html", '<meta name="x" content="charset=iso-8859-1"><p>caf\u00e9</p>'),
            "another header": ("html", '<meta http-equiv="refresh" content="1; charset=latin-1"><p>caf\u00e9</p>'),
            "content type with no charset": ("html", '<meta http-equiv="content-type" content="x"><p>caf\u00e9</p>'),
            "text of xml": ("xml", "<r><a>encoding='latin1' caf\u00e9</a></r>"),
            "attribute of xml": ("xml", "<?xml version='1.0'?><r encoding='latin1'>caf\u00e9</r>"),
            "meta of xml": ("xml", "<r><meta charset='latin1'/>caf\u00e9</r>"),
            "comment of xml": ("xml", "<!-- <?xml version='1.0' encoding='latin1'?> --><r>caf\u00e9</r>"),
            "a name with a zero byte": ("html", "<meta charset='a\0b'><p>caf\u00e9</p>"),
            "utf-16 in single bytes": ("html", "<?xml version='1.0' encoding='UTF-16'?><p>caf\u00e9 na\u00efve</p>"),
            "another name of utf-16": ("html", "<meta charset=utf_16_le><p>caf\u00e9 na\u00efve</p>"),
            "mainframe bytes": ("html", "<meta charset=cp037><p>caf\u00e9</p>"),
        }
        for name, (ext, page) in pages.items():
            for pad in ("", " "):  # bytes of an even and of an odd count
                raw = (page + pad).encode("utf-8")
                if "zero" not in name:
                    assert "caf\u00e9" in self.words_of_file(ext, raw), name
                else:
                    self.words_of_file(ext, raw)  # no error

    def test_should_take_the_encoding_of_each_form_of_a_declaration(self) -> None:
        """The bytes are valid UTF-8, so only a declaration that is taken gives another reading of the word."""
        header = 'http-equiv="Content-Type" content="text/html; charset=latin1"'
        pages = {
            "charset": ("html", '<meta charset="latin1">'),
            "bare charset": ("htm", "<META CHARSET=latin1>"),
            "content type": ("html", f"<meta {header}>"),
            "content type of xhtml": ("html", f"<meta {header} />"),
            "content first": ("html", "<meta content='text/html;charset=latin1' http-equiv=content-type>"),
            "no semicolon": ("html", "<meta http-equiv=content-type content='text/html charset=latin1'>"),
            "quoted label": ("html", "<meta http-equiv=content-type content=\"text/html; charset='latin1'\">"),
            "after a comment": ("html", "<!DOCTYPE html><!-- x --><title>t</title><meta charset=latin1>"),
            "after another meta": ("html", "<meta name=a content=b><meta charset=latin1><meta charset=utf-8>"),
            "after a blank charset": ("html", '<meta charset=" "><meta charset=latin1>'),
            "after a content type with none": (
                "html",
                "<meta http-equiv=content-type content=text/html><meta charset=latin1>",
            ),
            "declaration of xhtml": ("html", '<?xml version="1.0" encoding="latin1"?>'),
            "declaration before another meta": ("html", '<?xml version="1.0" encoding="latin1"?><meta charset=utf-8>'),
            "declaration": ("xml", '<?xml version="1.0" encoding="latin1"?>'),
            "declaration with blanks": ("xml", "<?xml version='1.0' encoding = 'latin1' ?>"),
        }
        path = self.tmp / "page"
        for name, (ext, page) in pages.items():
            path.write_bytes(f"{page}<p>caf\u00e9</p>".encode())
            assert "caf\u00c3\u00a9" in CORPUS.source_text(path, ext), name

    def test_should_read_a_notebook_at_the_encoding_of_its_file(self) -> None:
        book = {"cells": [{"cell_type": "markdown", "source": DETECTED_RU}], "nbformat": 4}
        for codec in ("utf-16", "cp1251"):
            path = self.tmp / f"{codec}.ipynb"
            path.write_bytes(json.dumps(book, ensure_ascii=False).encode(codec))
            assert CORPUS.words_of(CORPUS.notebook_text(path, plain=True)) == CORPUS.words_of(DETECTED_RU), codec

    def test_should_read_a_markup_file_at_the_encoding_that_it_declares(self) -> None:
        words = vocab("latin", 14)
        jp = "\u65e5\u672c\u8a9e"
        docs = {
            "p/sjis.html": f'<html><head><meta charset="Shift_JIS"></head><body>{" ".join(words)} {jp}</body></html>',
            "p/sjis.xml": f'<?xml version="1.0" encoding="Shift_JIS"?><d>{" ".join(words)} {jp}</d>',
            "p/liar.html": f'<meta charset="utf-8"><p>{" ".join(words)} caf\u00e9</p>',
            "p/odd.html": f'<meta charset="x-no-such-codec"><p>{" ".join(words)} caf\u00e9</p>',
        }
        encoded = {
            rel: text.encode("shift_jis" if "sjis" in rel else "utf-8" if "odd" in rel else "latin-1")
            for rel, text in docs.items()
        }
        data = self.lose_words_of(encoded, words, f"{jp} caf\u00e9")
        for rel in ("p/sjis.html", "p/sjis.xml"):
            assert self.counted(data, rel) == sorted([words[0], jp]) or jp in self.counted(data, rel), rel
        assert "caf\u00e9" in self.counted(data, "p/liar.html"), (
            "bytes that are not UTF-8 are read at the encoding they show"
        )
        assert "caf\u00e9" in self.counted(data, "p/odd.html"), "a name that Python does not know is ignored"

    def test_should_read_a_text_file_that_starts_with_a_byte_order_mark_of_utf16_or_utf32(self) -> None:
        words = vocab("latin", 14)
        text = " ".join(words)
        docs = {"p/u16.txt": text.encode("utf-16"), "p/u32.txt": text.encode("utf-32")}
        data = self.lose_words_of(docs, words, "")
        for rel in docs:
            assert self.counted(data, rel) == [words[0]], rel

    def test_should_decode_the_bytes_that_pdftotext_prints_even_when_they_are_not_utf8(self) -> None:
        reply = subprocess.CompletedProcess(["pdftotext"], 0, b"caf\xe9 day", b"")
        with mock.patch.object(CORPUS.subprocess, "run", return_value=reply):
            assert CORPUS.layer_text(Path("a.pdf")) == "caf\ufffd day"

    def test_should_read_each_member_of_an_epub_at_its_own_encoding(self) -> None:
        words = vocab("latin", 4)
        jp = "\u65e5\u672c\u8a9e"
        head = '<?xml version="1.0" encoding="{}"?><html><body><p>{}</p></body></html>'
        members = {
            "OEBPS/a.xhtml": head.format("iso-8859-1", f"{words[0]} caf\u00e9").encode("latin-1"),
            "OEBPS/b.xhtml": head.format("Shift_JIS", f"{words[1]} {jp}").encode("shift_jis"),
            "OEBPS/c.xhtml": f"<p>{words[2]} \u201cquoted\u201d</p>".encode("cp1252"),
            "OEBPS/d.xhtml": f"<p>{words[3]} dessin</p>".encode("utf-16"),
        }
        book = self.zip_of(members)
        before = " ".join([*words, "caf\u00e9", jp, "quoted", "dessin"])
        self.stage_file("p/mixed.epub", book, before, "remaining")
        _, text, data = self.night()
        assert self.counted(data, "p/mixed.epub") == sorted([*words, "caf\u00e9", jp, "quoted", "dessin"]), text


class EncryptedEpubTests(Readings):
    """An epub that encrypts a page of its text, or that cannot be read, has no reading."""

    ENC = (
        '<?xml version="1.0"?><encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container">'
        '<EncryptedData xmlns="http://www.w3.org/2001/04/xmlenc#"><CipherData><CipherReference URI="{}"/>'
        "</CipherData></EncryptedData></encryption>"
    )

    def test_should_give_no_reading_for_an_epub_whose_page_the_container_lists_as_encrypted(self) -> None:
        words = vocab("latin", 14)
        enc = self.ENC.format("OEBPS/my%20page.xhtml")
        book = self.zip_of({"META-INF/encryption.xml": enc, "OEBPS/my page.xhtml": " ".join([*words, "ghost"])})
        self.stage_file("p/sealed.epub", book, " ".join([*words, "ghost"]), " ".join(words))
        code, text, data = self.night(env={"XBERG_FAKE_OCR": "sealed.epub"})
        assert (code, data["rows"]) == (0, []), "the cipher holds no word of the book"
        assert "UNCONFIRMED p/sealed.epub reading=none" in text

    def test_should_read_an_epub_that_encrypts_only_its_fonts(self) -> None:
        words = vocab("latin", 14)
        book = self.zip_of(
            {"META-INF/encryption.xml": self.ENC.format("OEBPS/f.otf"), "OEBPS/a.xhtml": " ".join(words)}
        )
        self.stage_file("p/fonts.epub", book, " ".join([*words, "ghost"]), " ".join(words))
        code, text, data = self.night()
        assert (code, data["rows"]) == (0, []), "the reading is the page; `ghost` is not in it"
        assert "UNCONFIRMED p/fonts.epub reading=source" in text

    def test_should_give_no_text_for_an_epub_that_is_missing_or_that_the_zip_module_cannot_read(self) -> None:
        book = self.tmp / "ok.epub"
        book.write_bytes(self.zip_of({"OEBPS/a.xhtml": "<p>alpha</p>"}))
        assert CORPUS.epub_text(book).split() == ["alpha"], "the control: the real reader gives the text"
        assert CORPUS.epub_text(self.tmp / "missing.epub") == ""
        with mock.patch.object(zipfile.ZipFile, "read", side_effect=RuntimeError("encrypted")):
            assert CORPUS.epub_text(book) == ""

    def test_should_give_no_text_for_an_epub_whose_member_is_corrupt_cut_short_or_of_an_unknown_method(self) -> None:
        book = self.tmp / "ok.epub"
        book.write_bytes(self.zip_of({"OEBPS/a.xhtml": "<p>alpha</p>"}))
        damaged_name = UnicodeDecodeError("utf-8", b"\xc3(", 0, 1, "invalid continuation byte")
        for failure in (
            zlib.error("bad stream"),
            lzma.LZMAError("Corrupt input data"),
            EOFError(),
            NotImplementedError("compression type 99"),
            damaged_name,
        ):
            with mock.patch.object(zipfile.ZipFile, "read", side_effect=failure):
                assert CORPUS.epub_text(book) == "", type(failure).__name__

    def test_should_give_no_text_for_an_epub_that_seals_one_page_and_leaves_another_open(self) -> None:
        book = self.tmp / "half.epub"
        enc = self.ENC.format("OEBPS/b.xhtml")
        book.write_bytes(
            self.zip_of({CORPUS.EPUB_ENCRYPTION: enc, "OEBPS/a.xhtml": "<p>alpha</p>", "OEBPS/b.xhtml": "cipher"})
        )
        assert CORPUS.epub_text(book) == "", "the open page is only part of the book"

    def test_should_read_the_list_of_encrypted_pages_at_the_encoding_that_it_declares(self) -> None:
        book = self.tmp / "named.epub"
        enc = self.ENC.format("OEBPS/caf\u00e9.xhtml").replace("?>", " encoding='cp850'?>", 1).encode("cp850")
        book.write_bytes(self.zip_of({CORPUS.EPUB_ENCRYPTION: enc, "OEBPS/caf\u00e9.xhtml": "cipher"}))
        assert CORPUS.epub_text(book) == ""

    def test_should_read_the_text_of_the_pages_of_an_epub_apart(self) -> None:
        words = vocab("latin", 4)
        book = self.zip_of({"OEBPS/a.xhtml": words[0], "OEBPS/b.xhtml": f"{words[1]}<br/>{words[2]}</p>"})
        self.stage_file("p/tight.epub", book, " ".join(words[:3]), "remaining")
        _, text, data = self.night()
        assert self.counted(data, "p/tight.epub") == sorted(words[:3]), text

    def test_should_read_a_word_of_an_epub_whose_first_letter_has_a_tag_of_its_own(self) -> None:
        words = vocab("latin", 14)
        page = f'<html><body><p><span class="cap">q</span>uillon {" ".join(words)}</p></body></html>'
        book = self.zip_of({"OEBPS/a.xhtml": page})
        self.stage_file("p/cap.epub", book, " ".join([*words, "quillon"]), " ".join(words))
        _, text, data = self.night()
        assert self.counted(data, "p/cap.epub") == ["quillon"], text

    def test_should_read_the_alt_text_of_a_picture_of_an_epub_and_not_its_address(self) -> None:
        """The extractor prints the picture of an epub as `[Image: <alt>]`, so its address is no word of the book."""
        words = vocab("latin", 14)
        page = f'<p>{" ".join(words)}</p><img alt="quil&#108;on" src="zephyr.png"/><style>ghost</style>'
        book = self.zip_of({"OEBPS/a.xhtml": f"<html><body>{page}</body></html>"})
        self.stage_file("p/alt.epub", book, " ".join([*words, "quillon", "zephyr", "ghost"]), " ".join(words))
        _, text, data = self.night()
        assert self.counted(data, "p/alt.epub") == ["quillon"], text


class FloorTests(Readings):
    def test_should_take_a_text_layer_of_ten_words_that_are_one_word_ten_times_as_a_reading(self) -> None:
        pdf = GRADING.minimal_pdf(" ".join(["same"] * 12))
        self.stage_file("p/flat.pdf", pdf, " ".join(["same"] * 12 + [JUNK[0]]), " ".join(["same"] * 12))
        code, text, data = self.night()
        assert (code, data["rows"]) == (0, []), "the layer is the reading, and it lacks the junk"
        assert "UNCONFIRMED p/flat.pdf reading=text-layer" in text


class NotebookFormTests(GRADING.Grading):
    """The reading of a notebook output is the one form that the extractor prints for it."""

    notebook = GRADING.NotebookTests.notebook

    def book(self, outputs: list[dict]) -> dict:
        source = " ".join(vocab("latin", 14))
        shown = [{"output_type": "display_data", "data": data} for data in outputs]
        return {"nbformat": 4, "cells": [{"cell_type": "code", "source": [source], "outputs": shown}]}

    def lose_every_word(
        self, outputs: list[dict], held: list[str], *, reference_commit: str | None = None
    ) -> list[str]:
        words = vocab("latin", 14)
        self.notebook(self.book(outputs), " ".join([*words, *held]), " ".join(words))
        if reference_commit is not None:
            self.merge_reference(reference_commit)
        _, _, data = self.night(reference_commit=reference_commit)
        return sorted(w for w, _ in self.rows(data)["p/book.ipynb"]["real_words"])

    def test_should_read_only_the_plain_text_form_of_an_output_when_the_run_is_plain(self) -> None:
        data = {
            "text/plain": ["shown"],
            "text/latex": ["$latexonly$"],
            "text/html": ["<b>htmlonly</b>"],
            "text/markdown": ["mdonly"],
        }
        assert self.lose_every_word([data], ["shown", "latexonly", "htmlonly", "mdonly"]) == ["shown"]

    def test_should_read_the_one_form_that_the_extractor_prints_when_the_run_is_not_plain(self) -> None:
        self.config.write_text(json.dumps({"output_format": "markdown"}))
        outputs = [
            {
                "text/latex": ["latexone"],
                "text/html": ["<i>decoyaa</i>"],
                "text/markdown": ["decoybb"],
                "text/plain": ["decoycc"],
            },
            {
                "text/latex": ["  "],
                "text/html": ['<i title="titletwo">htmltwo</i>'],  # printed with its tags
                "text/markdown": ["decoydd"],
                "text/plain": ["decoyee"],
            },
            {"text/markdown": ["mdthree"], "text/plain": ["decoyff"]},
            {"text/plain": ["plainfour"]},
        ]
        held = ["latexone", "htmltwo", "mdthree", "plainfour", *[f"decoy{c * 2}" for c in "abcdef"]]
        shown = ["latexone", "htmltwo", "titletwo", "mdthree", "plainfour"]
        assert self.lose_every_word(outputs, [*held, "titletwo"], reference_commit=GRADING.FLOW.REF) == sorted(shown)

    def read_output(self, output: dict) -> dict:
        path = self.tmp / "one.ipynb"
        path.write_text(json.dumps({"nbformat": 4, "cells": [{"cell_type": "code", "outputs": [output]}]}))
        return dict(CORPUS.words_of(CORPUS.notebook_text(path, plain=True)))

    def test_should_count_the_lost_words_of_an_error_output(self) -> None:
        words = vocab("latin", 14)
        error = {
            "output_type": "error",
            "ename": "ZorbError",
            "evalue": "missing quxfile",
            "traceback": ["\x1b[0;31mZorbError\x1b[0m in \x1b[32mfrobnicate\x1b[0m", "plughline"],
        }
        held = ["ZorbError", "missing", "quxfile", "frobnicate", "plughline"]
        book = {"nbformat": 4, "cells": [{"cell_type": "code", "source": [" ".join(words)], "outputs": [error]}]}
        self.notebook(book, " ".join([*words, *held, "Traceback", "31mZorbError"]), " ".join(words))
        _, _, data = self.night()
        assert self.rows(data)["p/book.ipynb"]["real_words"] == [[w, 1] for w in sorted(held)]

    def test_should_read_an_error_output_that_lacks_a_field_or_holds_no_text_in_it(self) -> None:
        assert self.read_output({"output_type": "error", "evalue": "quux"}) == {"quux": 1}
        odd = {"output_type": "error", "ename": None, "evalue": 5, "traceback": [None, "corge"]}
        assert self.read_output(odd) == {"corge": 1}
        assert self.read_output({"output_type": "error", "ename": "grault", "traceback": "x"}) == {"grault": 1}
        assert self.read_output({"output_type": "stream", "ename": "garply", "text": "waldo"}) == {"waldo": 1}

    def test_should_drop_the_terminal_codes_of_an_output_and_no_word_beside_them(self) -> None:
        texts = {
            "colour": "\x1b[1;31mcaf\u00e9\x1b[0m bar",
            "eight-bit": "\x9b31mcaf\u00e9\x9b0m bar",
            "link that a bell ends": "\x1b]8;;http://zz.example\x07caf\u00e9 bar",
            "link that a string end ends": "\x1b]8;;http://zz.example\x1b\\caf\u00e9 bar",
            "two characters": "\x1bMcaf\u00e9 bar",
            "code that no letter ends": "\x1b[3~caf\u00e9 bar",
            "code inside a word": "ca\x1b[1mf\u00e9 bar",
            "code cut at the end": "caf\u00e9 bar \x1b[31",
            "link cut at the end": "caf\u00e9 bar \x1b]8;;zz",
        }
        for name, text in texts.items():
            for output in (
                {"output_type": "stream", "text": [text]},
                {"output_type": "execute_result", "data": {"text/plain": text}},
                {"output_type": "error", "evalue": text},
            ):
                assert self.read_output(output) == {"caf\u00e9": 1, "bar": 1}, (name, output["output_type"])

    def test_should_keep_the_codes_of_a_form_that_the_extractor_prints_as_it_is(self) -> None:
        for mime in ("text/latex", "text/html", "text/markdown"):
            assert CORPUS.output_text({"data": {mime: "\x1b[31mquux"}}, plain=False) == ["", "\x1b[31mquux"], mime
        assert CORPUS.output_text({"data": {"text/plain": "\x1b[31mquux"}}, plain=False) == ["", "quux"]

    def test_should_read_a_line_that_a_carriage_return_writes_again_as_the_terminal_shows_it(self) -> None:
        """Each expected text is what the extractor prints (`terminal_text` in `jupyter.rs`)."""
        texts = {
            "xxrld\rwo": "world",
            " 33%|###  | 1/3\r100%|#####| 3/3\ndone\r\n": "100%|#####| 3/3\ndone\n",
            "one\nabc\rX\nlast": "one\nXbc\nlast",
            "abc\r\x1b[1mXY\x1b[0m": "XYc",
            "abc\rde\rf": "fec",
            "\u4e2d\u6587\u5b57\rAB": "AB\u6587\u5b57",
            "\u4e2d\u6587\rA": "A \u6587",
            "ab\r\u4e2d": "\u4e2d",
            "e\u0301x\rAB": "AB",
            "ab\u0301\rX": "Xb\u0301",
            "\u4e2d\u0301\rA": "A ",
            "\u0301x\rA": "Ax",
        }
        for text, shown in texts.items():
            assert CORPUS.terminal_text(text) == shown, repr(text)
        for output in (
            {"output_type": "stream", "text": ["xxrld\r", "wo\n"]},
            {"output_type": "execute_result", "data": {"text/plain": "xxrld\rwo"}},
            {"output_type": "error", "evalue": "xxrld\rwo"},
            {"output_type": "error", "traceback": ["xxrld\rwo"]},
        ):
            assert self.read_output(output) == {"world": 1}, output

    def test_should_read_a_notebook_whose_output_has_no_data(self) -> None:
        words = vocab("latin", 14)
        cell = {
            "cell_type": "code",
            "source": [" ".join(words) + " caf\u00e9"],
            "outputs": [{"output_type": "display_data", "data": None}],
        }
        self.notebook({"nbformat": 4, "cells": [cell]}, " ".join([*words, "caf\u00e9"]), " ".join(words))
        _, _, data = self.night()
        assert self.rows(data)["p/book.ipynb"]["real_words"] == [["caf\u00e9", 1]], "the notebook is read as JSON"


class OutputFormatInputTests(GRADING.Grading):
    """A config that names no usable output format stops the run with a message and no traceback."""

    def test_should_stop_a_run_whose_config_names_an_empty_or_a_non_text_output_format(self) -> None:
        for text in ('{"output_format": ""}', '{"output_format": 5}', '{"output_format": ["plain"]}'):
            self.config.write_text(text)
            done = self.cli_full(self.tmp / "unusable")
            assert done.returncode != 0 and "sets no output_format" in done.stderr, text

    def test_should_stop_a_run_whose_config_file_cannot_be_read(self) -> None:
        self.config.unlink()
        self.config.mkdir()
        done = self.cli_full(self.tmp / "unreadable")
        assert done.returncode != 0 and "is not a JSON object" in done.stderr
        assert "Traceback" not in done.stderr


class ReportTextTests(GRADING.Grading):
    """The table and the trend sentence of a group issue."""

    def test_should_name_a_second_document_that_lost_the_same_words_only_when_it_lost_some(self) -> None:
        none = {"docs": {"p/a": "lost", "p/b": "lost"}, "counts": {"p/a": [0, [], 0, "dg"], "p/b": [0, [], 0, "dg"]}}
        some = {"docs": none["docs"], "counts": {"p/a": [2, ["x"], 0, "dg"], "p/b": [2, ["x"], 0, "dg"]}}
        assert "same as" not in CORPUS.group_table(none)
        assert "(same as p/a)" in CORPUS.group_table(some)

    def test_should_call_the_trend_flat_when_a_document_loses_other_words_but_as_many(self) -> None:
        words = vocab("latin", 60)
        full = " ".join(words)
        self.stage({f"p/g{k}.dat": (full, " ".join(words[1:]), full) for k in (1, 2)})
        self.night()
        n = self.one_group()
        self.now({f"p/g{k}.dat": " ".join([words[0], *words[2:]]) for k in (1, 2)})
        self.night(commit=FLOW.H2)
        body = self.issue(n)["body"]
        assert "The trend is flat: no document changed in its total" in body, body


if __name__ == "__main__":
    unittest.main()

#!/usr/bin/env python3
"""Whole-document word check of every test document. Standard library; `run` also needs pdftotext of poppler, Tesseract
and the charset-normalizer package (scripts/ci/corpus-baseline/python-requirements.txt).

  corpus-baseline.py run --exe E --root TD --out DIR [--reference DIR [--require-reference]] [--shard I/N] [--only F]
                         [--ledger F] [--jobs N] [--timeout S] [--retry-timeout S] [--retry-budget S] [--time-limit S]
                         [--readings DIR] [--scan-limit S] [--ocr-language L]
  corpus-baseline.py readings --root TD --out DIR [--only F] [--jobs N] [--ocr-language L]
  corpus-baseline.py merge --out DIR --commit SHA PART...
  corpus-baseline.py since --reference DIR --out DIR --commit SHA PART...
  corpus-baseline.py report --repo O/N --commit SHA --run-url URL [--limit N] [--pause S] [--expect N]
                            [--build-outcome O] [--read-outcome O] [--test-outcome O] DIR...

A document is one test file read whole. Its text reduces to a word multiset: NFC text, runs of unicode word
characters, no case folding. `run` reads the documents and writes their word lists to `--out`: `manifest.tsv`
(`path status words ocr noise cost_s mime`) and one `words/<path>.tsv` (`count<TAB>word`, sorted) per readable
document. `mime` is the MIME type the CLI detected, `-` when the document did not read. A manifest written before
that cell existed has six cells and still loads. `--only F` reads and compares the documents that the lines of the
file F name and no others: the floors count those documents, and a lost word of any other document is not read.
A name in F that neither the corpus nor the reference holds fails the run.
Optional `order/<path>.tsv` sidecars retain up to 512 ordered digests of singleton words from each stable read.
`ORDER-CHANGED` counts the minimum sampled words that moved relative to other shared words. Alternate reading orders
can also move words: this is a diagnostic on stderr, and never enters findings or changes the verdict. The `ORDER` summary
counts comparisons and unavailable documents. A reference with no order files still grades words normally, and the
next complete reference carries the new samples. The checker never derives order from sorted word counts or scan text.
Optional `structure/<path>.json` sidecars retain the tables and the headings of each stable read. `TABLES-CHANGED` names
the tables that a document gained or lost by shape, and the words that left or joined the words of their row.
`HEADINGS-CHANGED` names the headings that a document gained, lost or holds at another level; only Markdown shows headings.
Both are diagnostics on stderr like the order: they never enter findings or change the verdict. The `TABLES` and
`HEADINGS` summaries count the comparisons and the documents with nothing to compare.
The config file names the `output_format` at which the extractor writes the content, and `run` stops when it names none.
The manifest records that format. A reference of another format grades no word and fails the run with `FORMAT`.
Use `run --output-format markdown` to build separate Markdown lists. When comparing in this mode, supply the
merged Markdown reference and its full `--reference-commit`. The nightly Plain reference is separate.
After each pass over the documents, every document that did not read `ok` is read again, alone, with `--retry-timeout`
(default twice `--timeout`) and within `--retry-budget` seconds (default 1800) for that pass. A document that the
reference lists as failed is not read again. The second read waives no lost word and no changed read status.
With `--time-limit` (default none: the limit is opt-in) a retry phase also leaves the time that the passes still to
read need, each taken as long as the main read just done, so the main reads and the retry phases stay under the limit.
With `--reference` (the lists of an earlier run) it also compares the new lists with those. A lost word, a document that
read `ok` before and does not now, and a missing document fail the run (a lost word that no independent reading holds
does not: see below); a gained word, a document that reads now and a
new document print and pass. Every run prints the count of documents by read status and fails when it holds no
document or when fewer than 90% read `ok`, with or without a reference. It also fails when the documents that read
`ok` hold no words: against a reference, when fewer than 90% of the documents that held words still hold words or the
words of those documents fall under 90% of the reference's; with no reference, when under half hold a word. With a
reference it also fails when it holds fewer than 90% of the reference's documents for its shard, and a new document does
not count as held. `merge` fails when the parts do not add up to their own counts or hold
fewer than 90% of the documents of the corpus. Nothing is stored in the repository: the reference is the artifact of
the last good nightly run.

`run` also writes `findings.json` to `--out`: one row for each regressed document (its MIME type, the kind of the
regression and the first lost words), the documents that read `ok`, and the findings that fail a whole run. `report`
reads the `findings.json` of the shards and keeps the issues of the repository in step: one issue for each MIME type
and first red commit, listed under one epic. It writes only for a nightly, a manual (without `rebaseline`) or a post-push
run on main, and needs `GH_TOKEN` and the `gh` CLI. The issue format is in scripts/ci/README.md.

One grading decides what a lost word is: a failure of the run, a row of `findings.json`, a line of an issue, and the
close of an issue. A lost word counts only where an independent reading of the document (`oracle_of`) holds more copies
of it than the document now has, and the document does not hold it in the other reading of a hyphen. A document that
has no such reading counts all its lost words when no build read it through OCR, and none when one did: `run` prints
`UNCONFIRMED` for it and neither fails nor files.

Three newer rules see what a count of words does not. Tesseract alone is the reading of an image or a PDF that OCR read
and that has no other reading. A number is compared as it is printed, with its sign and its separators (`numbers/`). A
document that prints much of its text twice fails (`REPEATED`), and so does one that grew as much and has no reading
(`GREW`). A reference from before these rules has no lists for
them: `run` then grades the words as before and prints `NOTGRADED`. `since` adds the lists of a red run to such a
reference, so the rules grade from the next run on, and no difference from before them becomes an issue.

Tesseract is slow, so `run` keeps each reading that it made in `readings/` of `--out`, one file for each scan, saved
after each page. `--readings` names such a folder of an earlier run: `run` copies the readings of its documents at its
start, takes a complete one as it is and goes on with one that stops in the middle. `--scan-limit` (default none) is the time for all scans of the run: at the
limit the run keeps every other finding. A scan that changed and that nothing confirms, because the time ended or a page
failed, fails with `UNREAD-SCAN`, so the lists of the run never become the reference. `readings` reads every scan that
has no other reading.
"""

from __future__ import annotations

import argparse
import base64
import bisect
import codecs
import concurrent.futures as cf
import fnmatch
import functools
import hashlib
import heapq
import html
import importlib.util
import json
import lzma
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unicodedata
import zipfile
import zlib
from collections import Counter
from collections.abc import Callable, Iterator
from datetime import UTC, datetime
from html.parser import HTMLParser
from pathlib import Path
from typing import Any, NamedTuple
from urllib.parse import unquote
from xml.parsers import expat

# `\w` stops at the combining vowel and tone marks of Thai, Indic, Arabic and Hebrew text and at the Japanese prolonged
# sound mark, which would cut a word into fragments. Those marks stay inside the token, and only the marks: the Hebrew
# maqaf and punctuation, the Thai baht sign and the Indic symbols are not word characters. ~keep
MARK_BLOCKS = (
    (0x300, 0x36F),
    (0x591, 0x5C7),
    (0x600, 0x6FF),
    (0x900, 0xDFF),
    (0xE00, 0xEFF),
    (0xF00, 0xFFF),
    (0x1000, 0x109F),
    (0x1780, 0x17FF),
)
WORD_MARKS = "".join(
    re.escape(chr(c))
    for lo, hi in MARK_BLOCKS
    for c in range(lo, hi + 1)
    if unicodedata.category(chr(c)).startswith("M")
)
WORD = re.compile(rf"[\w{WORD_MARKS}\u3099\u309a\u30fc\uff70]+", re.UNICODE)
# The tokenizer that built a reference. A manifest records it in a `# tokenizer N` line, and `run` refuses a reference
# with another number or none (a reference from before the line existed), because tokens of two tokenizers differ for
# text that did not change. Raise it whenever `WORD` or the normalisation changes what a token is. ~keep
TOKENIZER_VERSION = 2
TOKENIZER_LINE = re.compile(r"# tokenizer (\d+)")
HERE = Path(__file__).resolve().parent
# the repository root comes from this file's path, so the default ledger is found from any working directory
DEFAULT_LEDGER = str(HERE.parents[1] / "crates/xberg/tests/fixtures/corpus_baseline/intended_losses.tsv")

# The floor, in percent, for three counts: the documents of a shard that read ok, the documents a shard holds
# against the reference, and the documents a merge holds against the corpus. ~keep
MIN_PERCENT = 90
# The seventh manifest cell of a document that did not read, or whose output names no MIME type.
NO_MIME = "-"
MANIFEST_WIDTHS = (6, 7)
# The findings that fail a whole run, named by the first word of their line. ~keep
RUN_KINDS = ("UNREAD", "EMPTY", "THIN", "SHRUNK", "MISSING", "INCOMPLETE", "FORMAT")
# The lost words that a row of findings.json, and so the issue, prints for one document. The counts that mean each
# word is back (`back_at`) have no such limit: `fitted` alone decides which of them an issue can store. ~keep
WORDS_PER_ROW = 50

# The floor, in percent, for the documents that read ok and hold a word, when there is no reference to compare with
# (the first run, a rebaseline, or a reference that holds no words). ~keep
MIN_WORDY_PERCENT = 50

Record = dict[str, Any]


# A hyphen or soft hyphen that ends a line, and the start of the next non-blank line. The letter that follows is kept
# apart, so the join below can leave a capital letter and a digit alone. ~keep
LINE_END_HYPHEN = re.compile(r"(?<=[^\W\d_])[-\u00ad][ \t]*(?:\r?\n[ \t]*)+(?P<next>[^\W\d_])")


def join_split(match: re.Match[str]) -> str:
    """Join a word that a hyphen at a line end splits, unless the next line starts with a capital letter."""
    return match.group(0) if match["next"].isupper() else match["next"]


def words_of(text: str) -> Counter[str]:
    """The words of a text, with each line-end hyphen joined the same way for every reading and both builds."""
    return Counter(WORD.findall(LINE_END_HYPHEN.sub(join_split, unicodedata.normalize("NFC", text))))


HYPHEN_GAP = re.compile(r"[-\u00ad](?P<blanks>[ \t]*)(?P<breaks>(?:\r?\n[ \t]*)*)")
LETTER = re.compile(r"[^\W\d_]")


def other_readings(text: str) -> Counter[str]:
    """The words of a hyphen that `words_of` does not count: the other reading of each pair of words round a hyphen.

    A hyphen at a line end may join a word that the line broke, or end a word of its own. `words_of` takes the first
    reading. A line-end hyphen that it joined gives the two halves here, and any other hyphen between two words gives
    the word that the two make. A word that a build holds only in its other reading is not lost.
    """
    text = unicodedata.normalize("NFC", text)
    found: Counter[str] = Counter()
    words = list(WORD.finditer(text))
    for left, right in zip(words, words[1:], strict=False):
        gap = HYPHEN_GAP.fullmatch(text, left.end(), right.start())
        if gap is None:
            continue
        letters = LETTER.fullmatch(text[left.end() - 1]) and LETTER.fullmatch(right[0][0])
        if gap["breaks"] and letters and not right[0][0].isupper():  # `words_of` joined these two
            found.update([left[0], right[0]])
        else:
            found.update([left[0] + right[0]])
    return found


# A number as it is printed: its sign and its digits with their separators. A dash or a plus is a sign when no letter,
# digit, dash, plus or closing bracket stands before it, so a range, a code and a date have none. One space may follow the
# sign, except at the start of a line, where the dash is a bullet. ~keep
SIGN = "-+\u2212\u2013"
NUMBER = re.compile(
    rf"(?<![\w.,])(?P<sign>(?<![-+\u2010-\u2015\u2212)\]])[{SIGN}]"
    rf"|(?<=[^\w\s)\]}}.,\-\u2010-\u2015\u2212][ ])[{SIGN}][ ]|(?<=[(\[=:;<>])[{SIGN}][ ])?"
    r"[$\u20ac\u00a3\u00a5]?(?P<body>\d+(?:[.,'\u2019]\d+)*)(?!\w)"
)
# Stands before a number that has no sign and no separator, because the bare digits are a word already. ~keep
UNSIGNED = "unsigned "
# Stands before a number that is listed a second time, because a dash or a plus stands before it and is no sign, as in
# `8.5-1.5` and `4c - 1`. A build that puts the missing space back prints that sign (`missing_numbers`). ~keep
OPEN = "open "
OPEN_SIGN = re.compile(r"[-+\u2010-\u2015\u2212]\s{0,2}[$\u20ac\u00a3\u00a5]?\Z")
PRINTED_NUMBER = re.compile(rf"(?:[-+]|{UNSIGNED})?\d+(?:[.,']\d+)*")
DIGITS = re.compile(r"\d+")


def numbers_of(text: str) -> Counter[str]:
    """The numbers of a text as they are printed, which `words_of` cannot tell apart. No word is one."""
    found: Counter[str] = Counter()
    text = unicodedata.normalize("NFC", text)
    for m in NUMBER.finditer(text):
        sign = "" if not m["sign"] else "+" if "+" in m["sign"] else "-"
        token = sign + m["body"].replace("\u2019", "'")
        found[UNSIGNED + token if token.isdigit() else token] += 1
        if not sign and OPEN_SIGN.search(text, max(0, m.start("body") - 4), m.start("body")):
            found[OPEN + token] += 1
    return found


def is_number(token: str) -> bool:
    return token.isdigit() or PRINTED_NUMBER.fullmatch(token) is not None


# The independent reading of a document, in this order: the ground-truth file of the document (`ground_truth_of`), the
# text layer of a PDF that holds at least this many words, the source text of a text format (for a notebook, its cell
# sources and the text form of each output that the extractor prints), the text of the XHTML members of an epub. An
# image or a PDF that OCR read and that has none of these is read by Tesseract alone (`Readings`). No earlier build is
# ever the reading. ~keep
GROUND_TRUTH = "ground_truth"
MIN_LAYER_WORDS = 10
LAYER_TIMEOUT = 120
SOURCE_EXT = frozenset(
    {"rst", "tex", "latex", "md", "markdown", "html", "htm", "txt", "json", "xml", "csv", "tsv", "org"}
)
# The word lists of a reference name how their words were counted. Format 2 joins a word that a hyphen at a line end
# splits. A list with no format line was written before that join and holds the two halves as two words. ~keep
WORDS_FORMAT = 2
WORDS_HEADER = "# words: NFC, \\w+, no case folding; noise 1 = stable core"
FORMAT_LINE = re.compile(r"# words-format (\d+)")
# The other readings of a hyphen (`other_readings`) of each document, beside its word list, in the same form. ~keep
OTHER_DIR = "other"
# The numbers (`numbers_of`) of each document, in the same form. A reference names the rules that its lists serve in a
# `# grading N` line: from 2 on it serves the numbers, the scans that only Tesseract reads and the repeats. Lists from
# before the line serve none of them. ~keep
NUMBERS_DIR = "numbers"
ORDER_DIR = "order"
ORDER_HEADER = "# order-format 1"
ORDER_LIMIT = 512
ORDER_ANCHOR = re.compile(r"[0-9a-f]{32}")
# The tables and headings of each document, for the report that fails no run. Reading stops at a limit, and the list that
# reached it is left out whole: a cut list shows a difference at its end that the document does not have. ~keep
STRUCTURE_DIR = "structure"
STRUCTURE_FORMAT = 1
STRUCTURE_LIMIT = 4096  # tables, row widths of all tables, and headings
ROW_WORD_LIMIT = 32_768  # different words in the tables of one document
HEADING_TEXT_LIMIT = 2**20  # characters, of all headings of one document
STRUCTURE_BYTES = 8 * 2**20
STRUCTURE_DETAILS = 5  # the changes that one line of the report names, of each kind
HEADING_CHARS = 200  # of one heading in a line of the report; the comparison takes the whole text
ATX_MARKS = re.compile(r"#{1,6}(?= |$)")
FENCE = re.compile(r"(?P<marks>`{3,}|~{3,})(?P<info>.*)")
LIST_MARKER = re.compile(r"(?:[-+*]|\d{1,9}[.)]) {1,4}(?! )")
# A character behind a backslash, or a run of one mark. ~keep
INLINE_MARK = re.compile(r"\\(?P<text>[!-/:-@\[-`{-~])|`+|\*+|_+|~+")
GRADING = 2
GRADING_LINE = re.compile(r"# grading (\d+)")
# The folder of a reference that holds the lists of a later run, for the rules that the reference does not serve. ~keep
SINCE_DIR = "since"
# A word that Tesseract reads is a witness from this confidence on, on a page where at least half of the words reach it.
# Over the public scans, a lower floor let misread words count. ~keep
TESSERACT = "tesseract"
SURE = 90
SCAN_TIMEOUT = 300
COUNT_TIMEOUT = 30
# A stored reading of a scan. It serves only the file with the same bytes. Raise SCAN_RULES when a page gives another
# text than before: the resolution, the page mode, `SURE` or the rule for a page that is mostly guessed. ~keep
READINGS_DIR = "readings"
READING_SCHEMA = 1
SCAN_RULES = 1
# A page that fails in this many runs has no text until the version of Tesseract changes. Else one page that always
# times out uses up the limit of every run. A run makes one try, so one overloaded runner does not settle a page. ~keep
PAGE_TRIES = 2
OCR_LANGUAGE = "eng"
# `readings` runs before any extraction, so it knows a scan by its extension: each one that `run` can take for a scan,
# also those that Tesseract cannot open. The reading then says so. ~keep
SCAN_EXT = frozenset(
    "pdf png jpg jpeg jpe tif tiff bmp gif webp jp2 jpg2 jpx jpm j2k j2c jpc mj2 "
    "jb2 jbig2 pnm pbm pgm ppm heic heics heif heifs hif avif avcs".split()
)
# A Word, PowerPoint or OpenDocument file with pictures: OCR reads the pictures, and `ocr_used` can be false. ~keep
OFFICE = "office"
OFFICE_EXT = frozenset("docx docm dotx dotm pptx pptm ppsx ppsm potx potm odt ott odp otp".split())
OFFICE_PICTURE = re.compile(r"(?:(?:word|ppt)/media/|Pictures/)[^/]+\.(?:png|jpe?g|tiff?|bmp|gif|webp)", re.IGNORECASE)
OFFICE_TEXT = re.compile(r"(?:(?:word|ppt)/.+|(?:.+?/)?content|styles)\.xml", re.IGNORECASE)
# the elements that end a word, however its runs are split ~keep
OFFICE_BREAKS = frozenset({"p", "h", "tab", "ptab", "br", "cr", "line-break"})
# Stands for a comment mark, which the config can turn off. XML cannot hold this character. ~keep
OFFICE_COMMENT = "\0"
OFFICE_SIGNS = {"noBreakHyphen": "-", "commentReference": OFFICE_COMMENT}
# Text inside a note or an annotation is read apart, never as part of the word it sits in or next to. ~keep
OFFICE_NOTES = frozenset({"note", "annotation"})
# MathML atoms are separate formula words. ~keep
OFFICE_FORMULA_ATOMS = frozenset({"mi", "mn", "mo", "mtext", "ms", "mspace"})
OFFICE_LIMIT = 256 * 2**20  # bytes, unpacked: of all text parts, and of one picture
# What the zipfile module raises for a file that it cannot read; RuntimeError holds NotImplementedError, and a damaged
# name of a member is a UnicodeError. ~keep
ZIP_ERRORS = (OSError, zipfile.BadZipFile, zlib.error, lzma.LZMAError, EOFError, RuntimeError, UnicodeError)
# The extra copies in a document, as a share of its text, above which it prints its text twice. Between two builds of the
# public corpus the true repeats are above 0.34, and every other document is under 0.25. ~keep
REPEAT_LIMIT = 0.3
# A shorter text is not graded for growth: there, one to three more words can be over the limit. ~keep
MIN_GROWN_WORDS = 10
FINDINGS = "findings.json"
# The reference and the run read the content at one output format: the config file names it, and the manifest of a
# reference records it. Without it the default of the extractor moves the comparison. ~keep
OUTPUT_FORMAT_LINE = re.compile(r"# output-format (\S+)")
NO_READING = "none"
PDFTOTEXT_HELP = (
    "pdftotext is missing. Install poppler: sudo apt-get install poppler-utils (macOS: brew install poppler)"
)
TESSERACT_HELP = "tesseract is missing. Install it: sudo apt-get install tesseract-ocr (macOS: brew install tesseract)"
DETECTOR_HELP = (
    "charset-normalizer is missing. Install it: pip install -r scripts/ci/corpus-baseline/python-requirements.txt"
)


Twins = dict[tuple[str, str, str], list[str]]


def twin_keys(rel: str) -> list[tuple[str, str, str]]:
    """The truth files that a document could take by its name: the one of its folder and stem, mirrored under
    `ground_truth/`, and the one of its stem in the folder of its extension.
    """
    path = Path(rel)
    return [("folder", str(path.parent), path.stem), ("extension", path.suffix.lstrip(".").lower(), path.stem)]


def twins_of(everyone: list[str]) -> Twins:
    """The documents of the corpus by each truth file that they could take. A file under `ground_truth/` is a truth
    file, not a document that could take one.
    """
    twins: Twins = {}
    for rel in everyone:
        if not rel.startswith(f"{GROUND_TRUTH}/"):
            for key in twin_keys(rel):
                twins.setdefault(key, []).append(rel)
    return twins


@functools.cache
def file_digest(path: Path) -> str:
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def sole_owner(root: Path, docs: list[str]) -> bool:
    """Whether one truth serves all these documents: there is one, or every copy holds the same bytes."""
    return len({file_digest(root / d) if (root / d).is_file() else d for d in docs}) == 1


def ground_truth_of(root: Path, rel: str, twins: Twins) -> Path | None:
    """The ground-truth file that belongs to this document and to no document that reads otherwise, else none.

    A truth file is found in the folder of the document, mirrored under `ground_truth/` (`images/a.png` has
    `ground_truth/images/a.txt`, else `a.md`), or in the folder of its extension (`ground_truth/pdf/a.txt`). A truth
    file that a second document of the corpus could take by its name (`twins`: `d/a.htm` beside `d/a.html`, or
    `x/a.pdf` beside `y/a.pdf`) is taken only when the documents hold the same bytes, because then one text is the
    truth of all of them. Where no file belongs to the document, the document has no ground truth.
    """
    path = Path(rel)
    folder = root / GROUND_TRUTH
    mirrored, by_extension = twin_keys(rel)
    own = sole_owner(root, twins.get(mirrored, [rel]))
    candidates = [folder / path.parent / f"{path.stem}.txt"] if own else []
    if sole_owner(root, twins.get(by_extension, [rel])):
        candidates.append(folder / by_extension[1] / f"{path.stem}.txt")
    if own:
        candidates.append(folder / path.parent / f"{path.stem}.md")
    return next((c for c in candidates if c.is_file()), None)


# A text file is read at the encoding that it declares, else the one that its first bytes show. Markup declares it in
# its first bytes (`xml_encoding`, `page_encoding`); a byte-order mark shows UTF-8, UTF-16 or UTF-32. With neither, text
# that is valid UTF-8 and holds no NUL byte is UTF-8 (UTF-16 with no mark is valid UTF-8 when it holds only ASCII
# letters, but every second byte is then a NUL). Any other text is read at the encoding that the charset-normalizer
# package detects; text that it finds no encoding for has no reading. The package picks among Latin code pages that read
# a text with the same mess, so Windows-1252, the default of undeclared web text, wins whenever the package accepts it
# with no more mess than its pick: Norwegian `Ø` and Spanish `ñ` then stay. ~keep
WESTERN = "cp1252"
BOMS = (
    (codecs.BOM_UTF8, "utf-8-sig"),
    (codecs.BOM_UTF32_LE, "utf-32"),
    (codecs.BOM_UTF32_BE, "utf-32"),
    (codecs.BOM_UTF16_LE, "utf-16"),
    (codecs.BOM_UTF16_BE, "utf-16"),
)
DECLARATION_BYTES = 1024
XML_DECLARATION = re.compile(r"""\s*<\?xml(?=\s)[^>]*?\sencoding\s*=\s*["']([^"'\s]+)["']""")
# The label in the `content` of a `<meta http-equiv="content-type">`, by the rule of the HTML standard, which also
# takes `text/html charset=x`. The header parser of the standard library finds no charset without the semicolon. ~keep
CONTENT_CHARSET = re.compile(r"""charset\s*=\s*["']?([^"'\s;]+)""", re.IGNORECASE)


class PageCharset(HTMLParser):
    """The encoding that the first `<meta>` with one names, as `charset` or as a content type. The same words in the
    text, a script, a comment, another attribute or another `<meta>` declare nothing.
    """

    def __init__(self) -> None:
        super().__init__()
        self.found: str | None = None

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        if tag != "meta" or self.found:
            return
        given = {name: value or "" for name, value in attrs}
        if given.get("charset"):
            self.found = given["charset"].strip()
        elif given.get("http-equiv", "").lower() == "content-type":
            named = CONTENT_CHARSET.search(given.get("content", ""))
            self.found = named[1] if named else None


def xml_encoding(start: str) -> str | None:
    """The encoding that the XML declaration at the start of a file names."""
    named = XML_DECLARATION.match(start)
    return named[1] if named else None


def page_encoding(start: str) -> str | None:
    """The encoding that an HTML or XHTML page names: in its XML declaration, else in a `<meta>`."""
    page = PageCharset()
    page.feed(start)
    return xml_encoding(start) or page.found


def decode_text(raw: bytes, declared: Callable[[str], str | None] | None = None) -> str:
    """The text of a file's bytes at its encoding; `declared` reads the encoding that the start of the file names."""
    for mark, codec in BOMS:
        if raw.startswith(mark):
            return raw.decode(codec, "replace")
    named = declared(raw[:DECLARATION_BYTES].decode("latin-1")) if declared else None
    if named:
        try:
            text = raw.decode(named)
            if named in text:  # an encoding that cannot read its own declaration is not true: UTF-16 in single bytes
                return text
        except (LookupError, ValueError):
            pass  # an encoding that Python does not know, or bytes that are not in it: read by the bytes instead
    if b"\0" not in raw:
        try:
            return raw.decode("utf-8")
        except UnicodeDecodeError:
            pass
    import charset_normalizer  # noqa: PLC0415 - only `run` reads text, so `merge` and `report` need no package

    best = charset_normalizer.from_bytes(raw).best()
    western = charset_normalizer.from_bytes(raw, cp_isolation=[WESTERN]).best()
    if western is not None and (best is None or western.chaos <= best.chaos):
        best = western
    return "" if best is None else str(best)


# The attribute values that the extractor prints at the config of the run, as (element, attribute). Read from its output
# for every HTML element with every attribute; no other value is in the content of a page. ~keep
PAGE_VALUES = frozenset({("img", "alt"), ("img", "src"), ("svg", "aria-label")})
EPUB_VALUES = frozenset({("img", "alt")})
# The elements that stand inside a word: `<span>W</span>ord` is one word on the page and in the content. ~keep
INLINE = frozenset(
    "a abbr acronym b bdi bdo big cite code data del dfn em font i ins kbd label mark nobr q rp rt ruby s samp small"
    " span strike strong sub sup time tt u var wbr".split()
)


class PageText(HTMLParser):
    """The text of an HTML page and the values of the attributes in `printed`. A tag that is not `INLINE` parts the
    words around it. A comment, a name, any other value and the body of a script or a style sheet are no text. The
    body of a `math/tex` script is: it holds the source of an equation, which the extractor prints.
    """

    def __init__(self, printed: frozenset[tuple[str, str]]) -> None:
        super().__init__()
        self.printed = printed
        self.parts: list[str] = []
        self.body = ""  # the kind of script or style sheet that the parser is in, `code` or `math`

    def part(self, tag: str) -> None:
        if tag not in INLINE:
            self.parts.append(" ")

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        self.part(tag)
        self.parts += [f"{value} " for name, value in attrs if value and (tag, name) in self.printed]
        if tag in ("script", "style"):
            kind = (dict(attrs).get("type") or "").strip().lower()
            self.body = "math" if kind.startswith("math/tex") else "code"

    def handle_endtag(self, tag: str) -> None:
        self.part(tag)
        self.body = ""

    def handle_data(self, data: str) -> None:
        if self.body != "code":
            self.parts.append(html.unescape(data) if self.body == "math" else data)


def html_text(markup: str, printed: frozenset[tuple[str, str]] = PAGE_VALUES) -> str:
    """The text of an HTML page, with each character reference decoded."""
    page = PageText(printed)
    page.feed(markup)
    page.close()
    return "".join(page.parts)


def xml_text(markup: str) -> str:
    """The text of an XML file as the extractor prints it: the name of each element, the name and the value of each
    attribute that is not blank and declares no namespace, the text and the CDATA sections. The extractor starts a new
    line at each tag, comment, instruction and border of a CDATA section, so each of them parts a word.

    A file that is not well-formed has no text, because a reading that ends at the error would hide each later loss.
    """
    parts: list[str] = []

    def start(name: str, attrs: dict[str, str]) -> None:
        shown = [f"{key} {value}" for key, value in attrs.items() if value.strip() and not key.startswith("xmlns")]
        parts.append(f"\n{' '.join([name, *shown])}\n")

    def part(*_: object) -> None:
        parts.append("\n")

    parser = expat.ParserCreate()
    parser.UseForeignDTD(True)  # a reference that the file does not declare (`&nbsp;`) is then no error ~keep
    parser.StartElementHandler = start
    parser.EndElementHandler = parser.CommentHandler = parser.ProcessingInstructionHandler = part
    parser.StartCdataSectionHandler = parser.EndCdataSectionHandler = part
    parser.CharacterDataHandler = parts.append
    parser.SkippedEntityHandler = lambda name, _: parts.append(html.unescape(f"&{name};"))
    try:
        parser.Parse(markup, True)
    except expat.ExpatError:
        return ""
    return "".join(parts)


def layer_text(pdf: Path) -> str:
    """The text layer of a PDF, read by the pdftotext of poppler, an extractor that is not ours.

    A reader that fails (a file that is no PDF, a non-zero exit, a timeout) gives no text. The document then has no
    reading, the outcome of a scan with no text layer: a parsed document counts every lost word, and an OCR document
    counts none and prints `UNCONFIRMED`.
    """
    try:
        done = subprocess.run(
            ["pdftotext", "-enc", "UTF-8", "-nopgbrk", str(pdf), "-"],
            capture_output=True,
            check=False,
            timeout=LAYER_TIMEOUT,
        )
    except (OSError, subprocess.TimeoutExpired):
        return ""
    return done.stdout.decode("utf-8", "replace") if done.returncode == 0 else ""


def scan_page(image: Path, language: str = OCR_LANGUAGE) -> str | None:
    """The words of one page that Tesseract is sure of, line by line; no text when it mostly guesses, none when it fails.

    A dot stands for a word that it is not sure of, so the words round it do not join. A sign can be a word of its own
    (`-` and `5.40`), so a word with no letter and no digit stays in its line for `numbers_of`, and is not counted here.
    The output is asked for with a variable, because the `tsv` config file is not in the pinned data folder and
    Tesseract then prints plain text.
    """
    try:
        done = subprocess.run(
            ["tesseract", str(image), "-", "-l", language, "--psm", "1", "-c", "tessedit_create_tsv=1"],
            capture_output=True,
            check=False,
            timeout=SCAN_TIMEOUT,
            env=dict(os.environ, OMP_THREAD_LIMIT="1"),
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    if done.returncode:
        return None
    lines: dict[tuple[str, ...], list[str]] = {}
    sure = every = 0
    for row in done.stdout.decode("utf-8", "replace").split("\n"):
        cells = row.split("\t")
        if len(cells) == 12 and cells[0] == "5" and cells[11].strip():  # level 5 is a word
            held = float(cells[10]) >= SURE
            if words_of(cells[11]):
                sure, every = sure + held, every + 1
            lines.setdefault(tuple(cells[1:5]), []).append(cells[11] if held else ".")
    return "\n".join(" ".join(line) for line in lines.values()) if sure * 2 >= every else ""


def is_office(path: Path) -> bool:
    return path.suffix.lower().removeprefix(".") in OFFICE_EXT


def office_pictures(path: Path) -> list[str]:
    """The pictures of a Word, PowerPoint or OpenDocument file that Tesseract can read, sorted by name.

    A file has none here when it embeds another document or when its media folder holds any other file: the product
    can read text from those (it reads an EMF without OCR) and no reading holds it, so each lost word of the file counts.
    """
    if not is_office(path):
        return []
    try:
        with zipfile.ZipFile(path) as book:
            names = sorted(set(book.namelist()))
    except ZIP_ERRORS:
        return []
    if any("/embeddings/" in f"/{name.lower()}" for name in names):
        return []
    odf = path.suffix.lower().removeprefix(".") in {"odt", "ott", "odp", "otp"}
    if odf:
        media = [name for name in names if name.lower().startswith("pictures/") and not name.endswith("/")]
    else:
        media = [name for name in names if "/media/" in f"/{name.lower()}" and not name.endswith("/")]
    return media if all(OFFICE_PICTURE.fullmatch(name) for name in media) else []


def read_picture(path: Path, number: int, language: str) -> str | None:
    """What Tesseract reads on one picture of an Office file; none when the file or the tool fails."""
    name = office_pictures(path)[number - 1]
    with tempfile.TemporaryDirectory(prefix="corpus-picture-") as folder:
        image = Path(folder) / f"picture-{number}{Path(name).suffix.lower()}"
        try:
            with zipfile.ZipFile(path) as book:
                if book.getinfo(name).file_size > OFFICE_LIMIT:
                    return None
                image.write_bytes(book.read(name))
        except ZIP_ERRORS:
            return None
        return scan_page(image, language)


def xml_part(raw: bytes) -> bytes | str:
    """An XML part for expat, which knows no encoding with more than one byte for a letter except UTF-8 and UTF-16.

    A part that names its encoding is decoded here, and expat then ignores the name. An encoding that Python does not
    know, and bytes that are not in the named one, are an error: a guess could lose a word, and its loss with it.
    """
    named = xml_encoding(raw[:DECLARATION_BYTES].decode("latin-1"))
    return raw.decode(named) if named else raw


def office_symbol(attrs: dict[str, str]) -> str:
    """The character a `w:sym` element names in its `w:char` attribute, or U+FFFD, as the product prints it."""
    raw = next((value for key, value in attrs.items() if key.rpartition(":")[2] == "char"), None)
    if raw is None:
        return "\ufffd"
    digits = raw.strip().removeprefix("0x").removeprefix("0X")
    try:
        code = int(digits, 16)
    except ValueError:
        return "\ufffd"
    if not 0 <= code <= 0x10FFFF or 0xD800 <= code <= 0xDFFF:
        return "\ufffd"
    return chr(code)


def office_words(path: Path) -> Counter[str] | None:
    """The words of every XML part of a Word, PowerPoint or OpenDocument file and of the text describing a picture.

    Three readings, one for each way in which the product prints a word, and the largest count of each word. Two join
    the runs of a word, which a change of format splits: `joined` is the body, where a page break does not end a word,
    and `bare` is a text box, where a page break does and no hyphen, symbol or comment mark is printed. `apart` ends a
    word at every element, as in a formula. The body counts in two forms, because a config can turn comments off: a
    comment mark ends a word, or it is not there. A fourth, `noted`, holds the notes and comments of an OpenDocument
    file, apart from the word they sit in. They hold more than the document shows (deleted text, a second form of a text
    box), so they can only confirm a loss.
    None when a part cannot be read, because the words of that part would look like words of a picture.
    """
    joined: list[str] = []
    bare: list[str] = []
    apart: list[str] = []
    noted: list[str] = []
    note_depth = 0

    def start(name: str, attrs: dict[str, str]) -> None:
        nonlocal note_depth
        local = name.rpartition(":")[2]
        apart.append(" ")
        if local in OFFICE_NOTES:
            if note_depth == 0:
                noted.append("\n")
            note_depth += 1
            return
        if note_depth and local == "note-body":
            return
        ends = local in OFFICE_BREAKS or local in OFFICE_FORMULA_ATOMS
        page = any(key.rpartition(":")[2] == "type" and value == "page" for key, value in attrs.items())
        body = noted if note_depth else joined
        body.append("\n" if ends and not page else OFFICE_SIGNS.get(local, ""))
        if not note_depth:
            bare.append("\n" if ends else "")
        if local == "sym":
            body.append(office_symbol(attrs))
        targets = (noted,) if note_depth else (joined, bare)
        if local == "s":
            count = next((value for key, value in attrs.items() if key.rpartition(":")[2] == "c"), "1")
            spaces = " " * min(int(count), 1024) if count.isdigit() and int(count) > 0 else " "
            for reading in (*targets, apart):
                reading.append(spaces)
        for reading in targets:
            reading.extend(f"\n{attrs[key]}\n" for key in ("descr", "title") if key in attrs)

    def end(name: str) -> None:
        nonlocal note_depth
        local = name.rpartition(":")[2]
        apart.append(" ")
        if local in OFFICE_NOTES:
            note_depth -= 1
            if note_depth == 0:
                noted.append("\n")
            return
        if note_depth and local == "note-body":
            return
        if local in ("p", "h") or local in OFFICE_FORMULA_ATOMS:
            for reading in (noted,) if note_depth else (joined, bare):
                reading.append("\n")

    def characters(text: str) -> None:
        for reading in (noted, apart) if note_depth else (joined, bare, apart):
            reading.append(text)

    try:
        with zipfile.ZipFile(path) as book:
            texts = [part for part in book.infolist() if OFFICE_TEXT.fullmatch(part.filename)]
            if sum(part.file_size for part in texts) > OFFICE_LIMIT:
                return None
            for part in texts:
                parser = expat.ParserCreate()
                parser.StartElementHandler, parser.EndElementHandler = start, end
                parser.CharacterDataHandler = characters
                parser.Parse(xml_part(book.read(part)), True)
                joined.append("\n")
                bare.append("\n")
    except (*ZIP_ERRORS, expat.ExpatError, LookupError, ValueError):
        return None
    body = "".join(joined)
    texts = [body.replace(OFFICE_COMMENT, mark) for mark in ("\n", "")]
    texts += ["".join(reading) for reading in (bare, apart, noted)]
    return functools.reduce(Counter.__or__, map(words_of, texts))


def page_count(path: Path) -> int:
    """The pages of a scan: one for an image, none for a PDF that poppler cannot open, the pictures of an Office file."""
    if is_office(path):
        return len(office_pictures(path))
    if path.suffix.lower() != ".pdf":
        return 1
    try:
        done = subprocess.run(["pdfinfo", str(path)], capture_output=True, check=False, timeout=COUNT_TIMEOUT)
    except (OSError, subprocess.TimeoutExpired):
        return 0
    found = re.search(rb"^Pages:\s+(\d+)", done.stdout, re.MULTILINE)
    return int(found[1]) if found else 0


def read_page(path: Path, page: int, language: str) -> str | None:
    """What Tesseract alone reads on an image, on one page of a PDF or on one picture of an Office file; none when a
    tool fails.
    """
    if is_office(path):
        return read_picture(path, page, language)
    if path.suffix.lower() != ".pdf":
        return scan_page(path, language)
    with tempfile.TemporaryDirectory(prefix="corpus-page-") as folder:
        only = ["-f", str(page), "-l", str(page)]
        try:
            cmd = ["pdftoppm", "-r", "300", "-gray", *only, str(path), f"{folder}/page"]
            subprocess.run(cmd, capture_output=True, check=False, timeout=SCAN_TIMEOUT)
        except (OSError, subprocess.TimeoutExpired):
            return None
        image = next(Path(folder).iterdir(), None)
        return scan_page(image, language) if image else None


@functools.cache
def tesseract_version() -> str:
    try:
        done = subprocess.run(["tesseract", "--version"], capture_output=True, check=False, timeout=COUNT_TIMEOUT)
    except (OSError, subprocess.TimeoutExpired):
        return "unknown"
    said = (done.stdout or done.stderr).decode("utf-8", "replace").split("\n")[0]
    return said.removeprefix("tesseract ").strip() or "unknown"


def page_settled(reading: Record, page: int) -> bool:
    """Whether the page has a text, or failed often enough with this version of Tesseract."""
    if str(page) in reading["texts"]:
        return True
    return reading["failed"].get(str(page), 0) >= PAGE_TRIES and reading["failed_version"] == tesseract_version()


def is_whole(reading: Record) -> bool:
    """Whether no page is left to read. The tries to count the pages of a PDF stand under the page 0."""
    return all(page_settled(reading, page) for page in range(min(1, reading["pages"]), reading["pages"] + 1))


def stored_reading(file: Path, scan: Path) -> Record | None:
    """The reading in `file` when it is one of these bytes under these rules, else none. A damaged file is none."""
    try:
        reading = json.loads(file.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    kinds = {"pages": int, "texts": dict, "failed": dict, "version": str, "failed_version": str, "language": str}
    if not isinstance(reading, dict) or any(not isinstance(reading.get(k), kind) for k, kind in kinds.items()):
        return None
    if (reading.get("schema"), reading.get("rules")) != (READING_SCHEMA, SCAN_RULES) or reading["pages"] < 0:
        return None
    values = ((reading["texts"], str), (reading["failed"], int))
    if any(not isinstance(value, kind) for held, kind in values for value in held.values()):
        return None
    return reading if reading.get("sha256") == file_digest(scan) else None


class ScanReading(NamedTuple):
    """What Tesseract read on a scan. `text` is none when the time ended before the last page. `missing` says why a part
    of the scan is not read, and is empty when Tesseract read every page.
    """

    text: str | None
    missing: str = ""


def failed_pages(reading: Record, unit: str = "page") -> str:
    """Which pages of a scan, or pictures of an Office file, have no reading, for a finding; empty when there is none."""
    count = reading["pages"]
    if not count:
        return "poppler finds no page in the PDF"
    failed = [str(page) for page in range(1, count + 1) if str(page) not in reading["texts"]]
    if not failed:
        return ""
    if count == 1:
        return f"the reading failed or timed out on its only {unit}"
    listed = failed[0] if len(failed) == 1 else f"{', '.join(failed[:-1])} and {failed[-1]}"
    return f"the reading failed or timed out on {unit if len(failed) == 1 else f'{unit}s'} {listed} of {count}"


class Readings:
    """What Tesseract alone reads on the scans of a run: from the files of `held`, else read now within `limit`.

    Each reading made now goes to `out`, also one that stops in the middle, so the next run goes on with it. `keep` puts
    the held ones there. A page under way at the limit is read to its end, and a scan that was started gets one page at
    least, so runs with any limit above zero finish every scan in the end. A limit of zero starts no Tesseract.
    """

    def __init__(
        self, root: Path, held: Path | None, out: Path, *, limit: float | None = None, language: str = OCR_LANGUAGE
    ) -> None:
        self.root, self.held, self.out = root, held, out
        self.limit, self.language = limit, language
        self.spent = 0.0
        self.read_now: list[str] = []

    def keep(self, files: list[str]) -> None:
        """Copy the held reading of each of `files` to `out`, so that a run that does not need it hands it on.

        Only the documents of this run: a shard that copied the reading of another one would write an old copy over the
        pages that the other shard reads now. The copy is built in a staging folder and takes its final name only after
        every file is copied, so a step cancelled during the copy uploads no partial folder over the earlier readings.
        """
        if not self.held or not files:
            return
        parent = self.out.parent
        parent.mkdir(parents=True, exist_ok=True)
        staging = Path(tempfile.mkdtemp(prefix=f".{self.out.name}.", dir=parent))
        try:
            for rel in files:
                if reading := stored_reading(self.held / f"{rel}.json", self.root / rel):
                    file = staging / f"{rel}.json"
                    file.parent.mkdir(parents=True, exist_ok=True)
                    file.write_text(json.dumps(reading, ensure_ascii=False, sort_keys=True) + "\n", encoding="utf-8")
            if not self.out.exists():
                staging.replace(self.out)
                return
            for file in staging.rglob("*.json"):
                target = self.out / file.relative_to(staging)
                target.parent.mkdir(parents=True, exist_ok=True)
                file.replace(target)
            shutil.rmtree(staging)
        except BaseException:
            shutil.rmtree(staging, ignore_errors=True)
            raise

    def text(self, rel: str, *, renew: bool = False) -> ScanReading:
        """The text of a scan, and why a part of it is missing.

        A page that has a text serves whatever version of Tesseract read it, unless `renew` asks for a reading of this
        version and language. A second call reads nothing more, so a run makes one try at a page.
        """
        unit = "picture" if is_office(self.root / rel) else "page"
        again = rel in self.read_now
        folder = self.out if again else self.held
        reading = stored_reading(folder / f"{rel}.json", self.root / rel) if folder else None
        if reading and renew and (reading["version"], reading["language"]) != (tesseract_version(), self.language):
            reading = None
        # the limit comes first: `is_whole` can start Tesseract to ask for its version ~keep
        if not again and (self.limit is None or self.spent < self.limit) and not (reading and is_whole(reading)):
            reading = self.read_on(rel, reading)
        if reading is None or not (reading["pages"] or "0" in reading["failed"]):
            return ScanReading(None, f"the time for scans ended before its first {unit}")
        numbers = range(1, reading["pages"] + 1)
        tried = {*reading["texts"], *reading["failed"]}
        if untried := next((page for page in numbers if str(page) not in tried), None):
            return ScanReading(None, f"the time for scans ended before {unit} {untried} of {reading['pages']}")
        return ScanReading(
            "\n".join(reading["texts"].get(str(page), "") for page in numbers), failed_pages(reading, unit)
        )

    def read_on(self, rel: str, reading: Record | None) -> Record:
        """Try each page that is not settled once, up to the limit.

        A reading of another language starts again. One of another version keeps its texts, and its failed pages get
        new tries.
        """
        begun, before, path = time.monotonic(), self.spent, self.root / rel
        self.read_now.append(rel)
        if reading is None or reading["language"] != self.language:
            reading = {
                "schema": READING_SCHEMA,
                "rules": SCAN_RULES,
                "sha256": file_digest(path),
                "source": TESSERACT,
                "version": tesseract_version(),
                "failed_version": tesseract_version(),
                "language": self.language,
                "pages": 0,
                "texts": {},
                "failed": {},
            }
            self.save(rel, reading)
        if reading["failed_version"] != tesseract_version():
            reading |= {"failed_version": tesseract_version(), "failed": dict.fromkeys(reading["failed"], 0)}
        if not reading["pages"]:
            reading["pages"] = page_count(path)
            if reading["pages"]:
                reading["failed"].pop("0", None)
            else:
                reading["failed"]["0"] = reading["failed"].get("0", 0) + 1
                self.save(rel, reading)
        for page in range(1, reading["pages"] + 1):  # no list: a damaged file can claim any number of pages
            if page_settled(reading, page):
                continue
            text = read_page(path, page, self.language)
            if text is None:
                reading["failed"][str(page)] = reading["failed"].get(str(page), 0) + 1
            else:
                reading["texts"][str(page)] = text
                reading["failed"].pop(str(page), None)
            self.save(rel, reading)
            self.spent = before + time.monotonic() - begun
            if self.limit is not None and self.spent >= self.limit:
                return reading
        self.spent = before + time.monotonic() - begun
        return reading

    def save(self, rel: str, reading: Record) -> None:
        """Write the file in one step, so a run that is stopped leaves the last page or this one, never half a file."""
        file = self.out / f"{rel}.json"
        file.parent.mkdir(parents=True, exist_ok=True)
        part = file.with_name(f"{file.name}.part")
        part.write_text(json.dumps(reading, ensure_ascii=False, sort_keys=True) + "\n", encoding="utf-8")
        part.replace(file)


def scan_words(text: str) -> Counter[str]:
    """The words of a Tesseract reading, without the single letters: a bullet or a rule reads as one."""
    return Counter({w: n for w, n in words_of(text).items() if len(w) > 1 or w.isdigit()})


CIPHER_URI = re.compile(r"""<(?:\w+:)?CipherReference\b[^>]*\bURI\s*=\s*["']([^"']*)["']""")
EPUB_ENCRYPTION = "META-INF/encryption.xml"


def encrypted_members(book: zipfile.ZipFile) -> set[str]:
    """The members that the container of an epub lists as encrypted (the fonts of a book are listed too)."""
    if EPUB_ENCRYPTION not in book.namelist():
        return set()
    return {unquote(uri) for uri in CIPHER_URI.findall(decode_text(book.read(EPUB_ENCRYPTION), xml_encoding))}


def epub_text(epub: Path) -> str:
    """The text of the XHTML members of an epub (`html_text`), read by the zipfile module and no extractor.

    A member is read at the encoding that it declares. An epub that encrypts one of those members, or that the module
    cannot read, has no text: the cipher is no reading, and no word of it is a word of the book.
    """
    parts = []
    try:
        with zipfile.ZipFile(epub) as book:
            sealed = encrypted_members(book)
            for name in sorted(book.namelist()):
                if name.lower().endswith((".xhtml", ".html", ".htm")):
                    if name in sealed:
                        return ""
                    parts.append(html_text(decode_text(book.read(name), page_encoding), EPUB_VALUES))
    except ZIP_ERRORS:
        return ""
    return "\n".join(parts)


def text_of(value: Any) -> str:
    """A notebook text field: a string, or a list of lines."""
    return "".join(value) if isinstance(value, list) else value if isinstance(value, str) else ""


# The codes that colour a terminal text, as the extractor drops them: a control sequence, an operating system command up
# to its end, or an escape and one letter. A code left in the text would join the word after it (`31mword`). ~keep
TERMINAL_CODE = re.compile(r"(?:\x1b\[|\x9b)[^@-~]*[@-~]?|\x1b\][\s\S]*?(?:\x07|\x1b\\|\Z)|\x1b[@-_]?")


def columns_of(text: str) -> list[str]:
    """One entry for each terminal column: a wide character takes its entry and an empty one, and a mark that has no
    width joins the character before it.
    """
    columns: list[str] = []
    for ch in text:
        if columns and unicodedata.category(ch) in ("Mn", "Me", "Cf"):
            columns[-1 if columns[-1] else -2] += ch
        else:
            columns += [ch, ""] if unicodedata.east_asian_width(ch) in "WF" else [ch]
    return columns


def shown_line(line: str) -> str:
    """The line as a terminal shows it: the text after a carriage return overwrites the columns that it reaches."""
    first, *later = line.split("\r")
    if not any(later):
        return first
    shown = columns_of(first)
    for part in later:
        over = columns_of(part)
        rest = shown[len(over) :]
        if rest and not rest[0]:
            rest[0] = " "  # the first half of this wide character is overwritten
        shown = over + rest
    return "".join(shown)


def terminal_text(value: Any) -> str:
    """A notebook text field that a kernel wrote for a terminal, as the extractor prints it: with no colour code, and
    with only the last state of a line that a carriage return writes again.
    """
    return "\n".join(shown_line(line) for line in TERMINAL_CODE.sub("", text_of(value)).split("\n"))


PLAIN_FORMAT = "plain"
OUTPUT_FORMAT_ALIASES = {"md": "markdown", "text": PLAIN_FORMAT}
OUTPUT_FORMS = ("text/latex", "text/html", "text/markdown", "text/plain")


def output_text(out: dict[str, Any], plain: bool) -> list[str]:
    """The text of one cell output: its stream text, the name, the message and the traceback of an error, and the one
    form of its data that the extractor prints.

    At the plain output format the extractor prints `text/plain`. At any other it prints the first of the forms in
    `OUTPUT_FORMS` that holds text (a `text/latex` form of blanks does not), and a second form of the same output is
    never in the content, so it is never a word of the reading. The extractor prints an HTML form with its tags.
    """
    parts = [terminal_text(out.get("text"))]
    if out.get("output_type") == "error":
        trace = out.get("traceback")
        lines = trace if isinstance(trace, list) else []
        parts += [terminal_text(line) for line in (out.get("ename"), out.get("evalue"), *lines)]
    data = out.get("data")
    if isinstance(data, dict):
        for mime in ("text/plain",) if plain else OUTPUT_FORMS:
            part = (terminal_text if mime == "text/plain" else text_of)(data.get(mime))
            if part.strip() if mime == "text/latex" else part:
                parts.append(part)
                break
    return parts


def cell_text(cell: dict[str, Any], plain: bool) -> list[str]:
    """The source of one cell (`input` in the third format) and the text of its outputs."""
    parts = [text_of(cell.get("source", cell.get("input")))]
    for out in cell.get("outputs", []):
        parts += output_text(out, plain)
    return parts


def notebook_text(path: Path, plain: bool) -> str:
    """The cell sources and the text outputs of a notebook; image data and attachments are binary and never read.

    A file that is no JSON notebook reads as its own text.
    """
    raw = decode_text(path.read_bytes())
    try:
        book = json.loads(raw)
        sheets = [book, *book.get("worksheets", [])]
        parts = [part for sheet in sheets for cell in sheet.get("cells", []) for part in cell_text(cell, plain)]
    except (ValueError, AttributeError, TypeError):
        return raw
    return "\n".join(parts)


def json_text(raw: str) -> str:
    """The keys, strings and numbers of a JSON text, one to a line, each escape decoded. Other text reads as it is."""

    def walk(node: Any) -> list[str]:
        if isinstance(node, dict):
            return [part for key, value in node.items() for part in (key, *walk(value))]
        if isinstance(node, list):
            return [part for item in node for part in walk(item)]
        return [node if isinstance(node, str) else json.dumps(node)]

    try:
        return "\n".join(walk(json.loads(raw)))
    except ValueError:
        return raw


# RST markup that the extractor does not print. A directive argument is text unless the directive names or points to
# something else. Options are metadata unless their value is shown as text. ~keep
RST_HIDDEN_ARGUMENT_DIRECTIVES = frozenset(
    {
        "class",
        "code",
        "code-block",
        "codeauthor",
        "container",
        "cssclass",
        "currentmodule",
        "default-domain",
        "default-role",
        "digraph",
        "doctest",
        "graph",
        "graphviz",
        "highlight",
        "highlightlang",
        "include",
        "index",
        "inheritance-diagram",
        "ipython",
        "literalinclude",
        "meta",
        "module",
        "moduleauthor",
        "only",
        "plot",
        "program",
        "productionlist",
        "py:currentmodule",
        "py:module",
        "raw",
        "role",
        "rst-class",
        "sectionauthor",
        "sourcecode",
        "tabularcolumns",
        "testcleanup",
        "testcode",
        "testoutput",
        "testsetup",
        "title",
        "toctree",
    }
)
RST_CODE_OPTIONS = frozenset(
    {
        "caption",
        "class",
        "dedent",
        "emphasize-lines",
        "force",
        "lineno-start",
        "linenos",
        "name",
        "number-lines",
    }
)
RST_DOCTEST_OPTIONS = frozenset(
    {"hide", "no-trim-doctest-flags", "options", "pyversion", "skipif", "trim-doctest-flags"}
)
RST_DIRECTIVE_OPTIONS: dict[str, frozenset[str]] = {
    "admonition": frozenset({"class", "collapsible", "name"}),
    "attention": frozenset({"class", "collapsible", "name"}),
    "caution": frozenset({"class", "collapsible", "name"}),
    "danger": frozenset({"class", "collapsible", "name"}),
    "error": frozenset({"class", "collapsible", "name"}),
    "hint": frozenset({"class", "collapsible", "name"}),
    "important": frozenset({"class", "collapsible", "name"}),
    "note": frozenset({"class", "collapsible", "name"}),
    "seealso": frozenset({"class", "collapsible", "name"}),
    "tip": frozenset({"class", "collapsible", "name"}),
    "todo": frozenset({"class", "collapsible", "name"}),
    "warning": frozenset({"class", "collapsible", "name"}),
    "compound": frozenset({"class", "name"}),
    "line-block": frozenset({"class", "name"}),
    "parsed-literal": frozenset({"class", "name"}),
    "topic": frozenset({"class", "name"}),
    "rubric": frozenset({"class", "heading-level", "name"}),
    "sidebar": frozenset({"class", "name", "subtitle"}),
    "hlist": frozenset({"columns"}),
    "glossary": frozenset({"sorted"}),
    "table": frozenset({"align", "class", "name", "width", "widths"}),
    "csv-table": frozenset(
        {
            "align",
            "class",
            "delim",
            "encoding",
            "escape",
            "file",
            "header",
            "header-rows",
            "keepspace",
            "name",
            "quote",
            "stub-columns",
            "url",
            "width",
            "widths",
        }
    ),
    "list-table": frozenset({"align", "class", "header-rows", "name", "stub-columns", "width", "widths"}),
    "contents": frozenset({"backlinks", "class", "depth", "local"}),
    "autosummary": frozenset({"caption", "class", "nosignatures", "recursive", "signatures", "template", "toctree"}),
    "code": RST_CODE_OPTIONS,
    "code-block": RST_CODE_OPTIONS,
    "sourcecode": RST_CODE_OPTIONS,
    "literalinclude": frozenset(
        {
            "append",
            "caption",
            "class",
            "dedent",
            "diff",
            "emphasize-lines",
            "encoding",
            "end-at",
            "end-before",
            "force",
            "language",
            "lineno-match",
            "lineno-start",
            "linenos",
            "lines",
            "name",
            "prepend",
            "pyobject",
            "start-after",
            "start-at",
            "tab-width",
        }
    ),
    "toctree": frozenset(
        {
            "caption",
            "class",
            "glob",
            "hidden",
            "includehidden",
            "maxdepth",
            "name",
            "numbered",
            "reversed",
            "titlesonly",
        }
    ),
    "digraph": frozenset({"align", "alt", "caption", "class", "graphviz_dot", "layout", "name"}),
    "graph": frozenset({"align", "alt", "caption", "class", "graphviz_dot", "layout", "name"}),
    "graphviz": frozenset({"align", "alt", "caption", "class", "graphviz_dot", "layout", "name"}),
    "inheritance-diagram": frozenset({"caption", "include-subclasses", "parts", "private-bases", "top-classes"}),
    "plot": frozenset(
        {
            "align",
            "alt",
            "caption",
            "class",
            "code-caption",
            "context",
            "filename-prefix",
            "format",
            "height",
            "include-source",
            "nofigs",
            "scale",
            "show-source-link",
            "width",
        }
    ),
    "ipython": frozenset({"doctest", "okexcept", "okwarning", "python", "suppress", "verbatim"}),
    "doctest": RST_DOCTEST_OPTIONS,
    "testcleanup": RST_DOCTEST_OPTIONS,
    "testcode": RST_DOCTEST_OPTIONS,
    "testoutput": RST_DOCTEST_OPTIONS,
    "testsetup": RST_DOCTEST_OPTIONS,
    "container": frozenset({"name"}),
    "index": frozenset({"name"}),
    "raw": frozenset({"class", "encoding", "file", "url"}),
    "module": frozenset(
        {
            "deprecated",
            "no-contents-entry",
            "no-index",
            "no-index-entry",
            "no-typesetting",
            "nocontentsentry",
            "noindex",
            "platform",
            "synopsis",
        }
    ),
    "py:module": frozenset(
        {
            "deprecated",
            "no-contents-entry",
            "no-index",
            "no-index-entry",
            "no-typesetting",
            "nocontentsentry",
            "noindex",
            "platform",
            "synopsis",
        }
    ),
    "class": frozenset(),
    "codeauthor": frozenset(),
    "cssclass": frozenset(),
    "currentmodule": frozenset(),
    "default-domain": frozenset(),
    "default-role": frozenset(),
    "highlightlang": frozenset(),
    "meta": frozenset(),
    "moduleauthor": frozenset(),
    "only": frozenset(),
    "productionlist": frozenset(),
    "program": frozenset(),
    "py:currentmodule": frozenset(),
    "role": frozenset(),
    "rst-class": frozenset(),
    "sectionauthor": frozenset(),
    "tabularcolumns": frozenset(),
    "title": frozenset(),
    "image": frozenset({"align", "alt", "class", "height", "name", "scale", "target", "width"}),
    "figure": frozenset(
        {"align", "alt", "class", "figclass", "figwidth", "height", "name", "scale", "target", "width"}
    ),
    "math": frozenset({"label", "nowrap"}),
    "include": frozenset(),
    "highlight": frozenset(),
}
RST_VERBATIM_DIRECTIVES = frozenset(
    {
        "code",
        "code-block",
        "doctest",
        "line-block",
        "literalinclude",
        "math",
        "parsed-literal",
        "raw",
        "sourcecode",
        "testcleanup",
        "testcode",
        "testoutput",
        "testsetup",
    }
)
RST_BODY_ON_DIRECTIVE_LINE = frozenset(
    {
        "attention",
        "caution",
        "compound",
        "danger",
        "epigraph",
        "error",
        "footer",
        "header",
        "highlights",
        "hint",
        "important",
        "line-block",
        "note",
        "pull-quote",
        "seealso",
        "tip",
        "todo",
        "warning",
    }
)
RST_ADMONITIONS = frozenset({"caution", "hint", "important", "note", "tip", "warning"})
RST_ADORNMENT = frozenset("=-~`'\"^_*+#<>:.\t ")
RST_OPTION = re.compile(r"^\s+:([A-Za-z0-9_-]+):(?:\s+(.*))?$")
RST_DIRECTIVE = re.compile(r"^\.\.\s+([A-Za-z0-9][A-Za-z0-9_:+-]*)\s*::(?:\s*(.*))?$")
RST_TARGET = re.compile(r"^\.\.\s+_(?:`([^`]+)`|([^:\s][^:]*?))\s*:")
RST_SUBSTITUTION = re.compile(r"^\.\.\s+\|([^|]+)\|\s+replace::\s*(.*)$")
RST_LABEL = re.compile(r"^\.\.\s+\[([^\]]+)\](.*)$")
RST_LIST_MARKER = re.compile(
    r"^(?:[*+\-\u2022\u2023\u2043]|\d+[.)]|#\.|[A-Za-z][.)]|\(\d+\)|\([A-Za-z]\)|\([ivxlcdmIVXLCD]+\)|\(#\))\s+"
)
RST_SIMPLE_REFERENCE = re.compile(r"(?<![\w])([A-Za-z0-9](?:[A-Za-z0-9]|[._:+-](?=[A-Za-z0-9]))*)_(?![\w])")


def rst_column(line: str) -> int:
    """The column of the first character of `line` that is not white space, with tabs of eight columns."""
    column = 0
    for char in line:
        if char == " ":
            column += 1
        elif char == "\t":
            column = (column // 8 + 1) * 8
        else:
            break
    return column


def rst_punctuation_line(line: str) -> bool:
    """A line of punctuation, such as a section underline, a transition or a table border; no word of a reading."""
    return all(char in RST_ADORNMENT for char in line) and not any(char.isalnum() for char in line)


def rst_block_end(lines: list[str], index: int, indent: int) -> int:
    """The first line after an explicit markup block that has text and is not indented deeper."""
    for next_index in range(index + 1, len(lines)):
        if lines[next_index].strip() and rst_column(lines[next_index]) <= indent:
            return next_index
    return len(lines)


def rst_item_content(line: str) -> tuple[str, bool]:
    """The text of a list item without its markers, and whether a marker was removed."""
    text = line.strip()
    found = False
    while match := RST_LIST_MARKER.match(text):
        found = True
        text = text[match.end() :].lstrip()
    return text, found


def rst_definitions(lines: list[str]) -> tuple[set[str], dict[str, str]]:
    """The link target names and the `replace::` substitution texts of an RST source."""
    targets: set[str] = set()
    substitutions: dict[str, str] = {}
    for index, line in enumerate(lines):
        stripped = line.strip()
        if not stripped.startswith(".. "):
            continue
        target = RST_TARGET.match(stripped)
        if target:
            name = target.group(1) or target.group(2) or ""
            if name.strip():
                targets.add(rst_normalize(name))
            continue
        substitution = RST_SUBSTITUTION.match(stripped)
        if not substitution:
            continue
        name = rst_normalize(substitution.group(1))
        parts = [substitution.group(2).strip()] if substitution.group(2).strip() else []
        indent = rst_column(line)
        for next_line in lines[index + 1 :]:
            if not next_line.strip() or rst_column(next_line) <= indent:
                break
            parts.append(next_line.strip())
        substitutions[name] = " ".join(parts)
    return targets, substitutions


def rst_normalize(name: str) -> str:
    """A reference name as docutils compares it: white space collapsed and case folded."""
    return " ".join(name.split()).lower()


def rst_role_text(match: re.Match[str]) -> str:
    """The text a role prints: its content without an explicit `<target>` title."""
    role, content = match.group(1).lower(), match.group(2)
    if role != "math":
        content = re.sub(r"\s*<[^<>]*>\s*$", "", content)
    return content


def rst_inline(text: str, targets: set[str], substitutions: dict[str, str]) -> str:
    """The text of an RST paragraph with its inline markup removed, keeping the words a reader sees."""
    # A role name is markup; its content is text (an equation for `:math:`), without a trailing target title.
    text = re.sub(r":([A-Za-z][A-Za-z0-9_+:.-]*):`([^`]*)`", rst_role_text, text)
    # An explicit link shows its text, not the address in angle brackets.
    text = re.sub(r"`([^`<]*?)\s*<[^<>]*>`_{0,2}", r"\1", text)
    # A named link or interpreted text shows only its content.
    text = re.sub(r"``([^`]*)``", r"\1", text)
    text = re.sub(r"`([^`]*)`_{0,2}", r"\1", text)
    if substitutions:

        def replace(match: re.Match[str]) -> str:
            name = rst_normalize(match.group(1))
            replacement = substitutions.get(name)
            return rst_inline(replacement, targets, {}) if replacement is not None else match.group(0)

        text = re.sub(r"\|([^|]+)\|_{0,2}", replace, text)
    # Plain output keeps every footnote or citation label and drops the trailing underscore.
    text = re.sub(r"\[([^\]]+)\]_+", r"[\1]", text)
    if targets:

        def replace_reference(match: re.Match[str]) -> str:
            name = match.group(1)
            return name if rst_normalize(name) in targets else match.group(0)

        text = RST_SIMPLE_REFERENCE.sub(replace_reference, text)
    return text


def rst_table_separator(line: str) -> bool:
    """Whether `line` is a simple-table separator line, as the extractor detects one."""
    trimmed = line.strip()
    return len(trimmed) >= 3 and "=" in trimmed and all(char in "= " for char in trimmed)


def rst_table_columns(separator: str) -> list[tuple[int, int]]:
    """The display-column start and end of each run of `=` in a table border."""
    columns: list[tuple[int, int]] = []
    index = 0
    while index < len(separator):
        if separator[index] != "=":
            index += 1
            continue
        start = index
        while index < len(separator) and separator[index] == "=":
            index += 1
        columns.append((start, index))
    return columns


def rst_char_width(char: str) -> int:
    """The display columns that `char` takes, as the extractor measures a table row."""
    if unicodedata.category(char) in ("Mn", "Me", "Cf"):
        return 0
    return 2 if unicodedata.east_asian_width(char) in "WF" else 1


def rst_fits_columns(line: str, columns: list[tuple[int, int]]) -> bool:
    """Whether `line` has only white space outside the table columns; the last column is unbounded."""
    at = 0
    for char in line:
        if not char.isspace() and at < columns[-1][0] and not any(start <= at < end for start, end in columns):
            return False
        at += rst_char_width(char)
    return True


def rst_is_comment(trimmed: str) -> bool:
    """Whether `trimmed` starts a comment: `..` with no directive, target, substitution or label."""
    if not trimmed.startswith(".."):
        return False
    rest = trimmed[2:]
    if not rest:
        return True
    if not rest.startswith(" "):
        return False
    return not any(pattern.match(trimmed) for pattern in (RST_DIRECTIVE, RST_TARGET, RST_SUBSTITUTION, RST_LABEL))


def rst_is_dotted_row(lines: list[str], row: int, gap: range) -> bool:
    """Whether `lines[row]` is a table row whose first cell is two dots, not a comment."""
    if lines[row].strip() == "..":
        next_line = lines[row + 1] if row + 1 < len(lines) else ""
        return bool(next_line.strip()) and rst_column(next_line) >= gap.stop
    cells = lines[row][gap.start : gap.stop]
    return all(char.isspace() for char in cells) and any(not char.isspace() for char in lines[row][gap.start :])


def rst_is_list_item(trimmed: str) -> bool:
    """Whether `trimmed` starts a list item marker, as the extractor reads one."""
    text = trimmed.lstrip()
    if text.startswith(("* ", "+ ", "- ", "*\t", "+\t", "-\t", "#. ", "#.\t", "(#) ", "(#)\t")):
        return True
    if text.startswith("(") and 1 < (close := text.find(")")) < 6:
        inner, after = text[1:close], text[close + 1 :]
        if after[:1] in {" ", "\t"} and (inner == "#" or inner.isalnum()):
            return True
    spaces = [pos for pos in (text.find(" "), text.find("\t")) if pos >= 0]
    space = min(spaces) if spaces else -1
    if 0 < space < 6:
        prefix = text[:space]
        if prefix.endswith((".", ")")):
            body = prefix[:-1]
            if all(char in "0123456789" for char in body):
                return True
            if body.isascii() and body.isalpha() and len(body) <= 3:
                return True
    return False


def rst_opens_literal_block(trimmed: str) -> bool:
    """Whether `trimmed` ends in `::` and opens a literal block."""
    if not trimmed.endswith("::") or trimmed.startswith(".."):
        return False
    content = trimmed
    if rst_is_list_item(trimmed):
        for marker in ("* ", "*\t", "+ ", "+\t", "- ", "-\t", "#. ", "#.\t", "(#) ", "(#)\t"):
            if trimmed.startswith(marker):
                content = trimmed[len(marker) :].lstrip()
                break
        else:
            spaces = [pos for pos in (trimmed.find(" "), trimmed.find("\t")) if pos >= 0]
            content = trimmed[(min(spaces) if spaces else 0) + 1 :].lstrip()
    elif trimmed.startswith(":") and ":" in trimmed[1:]:
        name, value = trimmed[1:].split(":", 1)
        if name:
            content = value.lstrip()
    if content.startswith(".. "):
        directive = RST_DIRECTIVE.match(content)
        if not directive:
            return False
        argument = (directive.group(2) or "").strip()
        return directive.group(1).lower() in RST_BODY_ON_DIRECTIVE_LINE and bool(argument) and argument.endswith("::")
    return True


def rst_section_underline(trimmed: str) -> bool:
    """Whether `trimmed` is an RST section underline rather than a table row."""
    if len(trimmed) < 3:
        return False
    first = trimmed[0]
    is_adornment = first in '=-~+^"`#*' or (first == ":" and len(trimmed) >= 4)
    return is_adornment and all(char == first for char in trimmed)


def rst_closes_below_blank_lines(lines: list[str], top: int, blank: int, closer: int) -> bool:
    """Whether `lines[closer]` closes the simple table at `lines[top]` across the blank line `blank`."""
    if (
        lines[closer].rstrip() != lines[top].rstrip()
        or rst_column(lines[closer]) != rst_column(lines[top])
        or (closer + 1 < len(lines) and bool(lines[closer + 1].strip()))
    ):
        return False
    columns = rst_table_columns(lines[top].rstrip())
    gap = range(columns[0][1], columns[1][0])
    for row in range(blank, closer):
        trimmed = lines[row].strip()
        if (
            (rst_is_comment(trimmed) and not rst_is_dotted_row(lines, row, gap))
            or not rst_fits_columns(lines[row], columns)
            or rst_is_list_item(trimmed)
            or rst_opens_literal_block(trimmed)
            or trimmed.startswith("::")
            or rst_section_underline(trimmed)
        ):
            return False
    return True


def rst_table_rows(lines: list[str]) -> set[int]:
    """The row indices of simple RST tables, through internal header borders to the closing border."""
    rows: set[int] = set()
    index = 0
    while index < len(lines):
        top = lines[index].strip()
        groups = top.split()
        is_border = len(groups) > 1 and all(group and set(group) == {"="} for group in groups)
        if not is_border:
            index += 1
            continue
        indent = rst_column(lines[index])
        cursor = index + 1
        while cursor < len(lines):
            if not lines[cursor].strip():
                closer = next(
                    (at for at in range(cursor + 1, len(lines)) if rst_table_separator(lines[at])),
                    None,
                )
                if closer is not None and rst_closes_below_blank_lines(lines, index, cursor, closer):
                    rows.update(at for at in range(cursor, closer + 1) if lines[at].strip())
                    cursor = closer + 1
                break
            rows.add(cursor)
            if rst_column(lines[cursor]) == indent and lines[cursor].strip() == top:
                next_line = lines[cursor + 1] if cursor + 1 < len(lines) else ""
                if not next_line.strip():
                    cursor += 1
                    break
            cursor += 1
        index = cursor
    return rows


# The extractor branches that read every leading option line of a directive and drop its value unless the branch
# prints it: image/figure/list-table/csv-table use `parse_image_options`, and math reads its option block itself. ~keep
RST_ALL_OPTION_DIRECTIVES = frozenset({"image", "figure", "list-table", "csv-table", "math"})


def rst_directive_options(
    body: list[str], name: str, targets: set[str], substitutions: dict[str, str]
) -> tuple[list[str], int, bool]:
    """The values of the options that show text, the first line that is no option, and whether `:alt:` is present."""
    accepted = RST_DIRECTIVE_OPTIONS.get(name)
    consumes_all = name in RST_ALL_OPTION_DIRECTIVES
    out: list[str] = []
    alt_present = False
    index = 0
    while index < len(body) and body[index].strip():
        line = body[index]
        option = RST_OPTION.match(line)
        if option is None:
            break
        option_name = option.group(1).lower()
        if not consumes_all and (accepted is None or option_name not in accepted):
            break
        if name in {"image", "figure"} and option_name == "alt":
            alt_present = True
        value = option.group(2) or ""
        values = [value.strip()] if value.strip() else []
        option_indent = rst_column(line)
        index += 1
        while (
            index < len(body)
            and body[index].strip()
            and rst_column(body[index]) > option_indent
            and not RST_OPTION.match(body[index])
        ):
            values.append(body[index].strip())
            index += 1
        if name in {"image", "figure"}:
            shows_text = option_name == "alt"
        elif name == "csv-table":
            shows_text = option_name == "header"
        elif name in {"list-table", "math"}:
            shows_text = False
        else:
            shows_text = option_name in {"caption", "subtitle"}
        if shows_text and values:
            out.append(rst_inline(" ".join(values), targets, substitutions))
    return out, index, alt_present


def rst_directive(
    lines: list[str],
    index: int,
    *,
    indent: int,
    content: str,
    targets: set[str],
    substitutions: dict[str, str],
) -> tuple[int, list[str]]:
    """Read the explicit markup at `index`: a directive, comment, target, substitution or label definition."""
    directive = RST_DIRECTIVE.match(content)
    if directive:
        name = directive.group(1).lower()
        argument = (directive.group(2) or "").strip()
        end = rst_block_end(lines, index, indent)
        body = lines[index + 1 : end]
        option_lines, body_index, alt_present = rst_directive_options(body, name, targets, substitutions)
        out: list[str] = [name] if name in RST_ADMONITIONS else []
        if (
            name not in RST_HIDDEN_ARGUMENT_DIRECTIVES
            and argument
            and not (name in {"image", "figure"} and alt_present)
        ):
            visible = rst_inline(argument, targets, substitutions)
            if visible.strip():
                out.append(visible)
        out.extend(option_lines)
        remainder = body[body_index:]
        if remainder:
            literal_body = name in RST_VERBATIM_DIRECTIVES or (
                name in RST_BODY_ON_DIRECTIVE_LINE and argument.endswith("::")
            )
            if literal_body:
                out.extend(line for line in remainder if line.strip())
            else:
                out.extend(rst_lines(remainder, targets, substitutions))
        return end, out
    if content == "..":
        next_is_blank = index + 1 >= len(lines) or not lines[index + 1].strip()
        return (index + 1 if next_is_blank else rst_block_end(lines, index, indent)), []
    target = RST_TARGET.match(content)
    if target:
        cursor = index + 1
        while cursor < len(lines) and lines[cursor].strip() and rst_column(lines[cursor]) > indent:
            cursor += 1
        # Plain output shows a target with an address as its source line; a target without one stays hidden.
        shown = [content] if content[target.end() :].strip() else []
        return cursor, shown
    if RST_SUBSTITUTION.match(content):
        return rst_block_end(lines, index, indent), []
    label = RST_LABEL.match(content)
    if label:
        name = label.group(1)
        prefix = "" if name.startswith(("#", "*")) else f"[{name}] "
        shown = rst_inline(f"{prefix}{label.group(2).strip()}".strip(), targets, substitutions)
        return index + 1, [shown]
    return rst_block_end(lines, index, indent), []


def rst_paragraph(
    lines: list[str],
    index: int,
    *,
    table_rows: set[int],
    content: str,
    trimmed: str,
    indent: int,
    is_item: bool,
    targets: set[str],
    substitutions: dict[str, str],
) -> tuple[int, list[str], int | None]:
    """Read a paragraph, table row or literal introduction, joining its lines so inline markup crosses line ends."""
    if index in table_rows or content.endswith("::"):
        raw_content = content
        stripped = rst_inline(content, targets, substitutions)
        literal_indent = None
        if raw_content.endswith("::") and not raw_content.startswith(".. "):
            literal_indent = indent if not is_item else indent + len(trimmed) - len(raw_content)
        return index + 1, ([stripped] if stripped.strip() else []), literal_indent
    block = [content]
    cursor = index + 1
    while cursor < len(lines) and cursor not in table_rows:
        next_trimmed = lines[cursor].strip()
        if not next_trimmed or next_trimmed.startswith(".. ") or next_trimmed == "..":
            break
        if rst_punctuation_line(next_trimmed):
            break
        _, next_is_item = rst_item_content(next_trimmed)
        if next_is_item:
            break
        block.append(next_trimmed)
        cursor += 1
    stripped = rst_inline("\n".join(block), targets, substitutions)
    return cursor, ([stripped] if stripped.strip() else []), None


def rst_lines(lines: list[str], targets: set[str], substitutions: dict[str, str]) -> list[str]:
    """The printed lines of an RST source, without its markup, comments or directive options."""
    out: list[str] = []
    table_rows = rst_table_rows(lines)
    literal_indent: int | None = None
    index = 0
    while index < len(lines):
        line = lines[index]
        trimmed = line.strip()
        indent = rst_column(line)
        if literal_indent is not None:
            if not trimmed:
                index += 1
                continue
            if indent > literal_indent:
                out.append(line)
                index += 1
                continue
            literal_indent = None
        if not trimmed:
            index += 1
            continue
        content, is_item = rst_item_content(trimmed)
        if index not in table_rows and (content == ".." or content.startswith(".. ")):
            index, explicit = rst_directive(
                lines, index, indent=indent, content=content, targets=targets, substitutions=substitutions
            )
            out.extend(explicit)
            continue
        if rst_punctuation_line(content):
            index += 1
            continue
        index, added, literal = rst_paragraph(
            lines,
            index,
            table_rows=table_rows,
            content=content,
            trimmed=trimmed,
            indent=indent,
            is_item=is_item,
            targets=targets,
            substitutions=substitutions,
        )
        out.extend(added)
        if literal is not None:
            literal_indent = literal
    return out


def rst_text(source: str) -> str:
    """The text of an RST source, with its markup parsed and the words that its extractor prints kept."""
    lines = source.replace("\r\n", "\n").replace("\r", "\n").split("\n")
    targets, substitutions = rst_definitions(lines)
    return "\n".join(rst_lines(lines, targets, substitutions))


# A text format that writes a character as an escape is read through its decoder, so the reading holds the character
# that an extractor prints. Markup is read through a parser, so the reading holds what the extractor prints of it and no
# other word of a tag. A format with no decoder is read as it is. ~keep
SOURCE_DECODERS = {"html": html_text, "htm": html_text, "rst": rst_text, "xml": xml_text, "json": json_text}
SOURCE_ENCODINGS = {"html": page_encoding, "htm": page_encoding, "xml": xml_encoding}


def source_text(path: Path, ext: str) -> str:
    """The source text of a text format, at its encoding, with its markup parsed and its escapes decoded."""
    return SOURCE_DECODERS.get(ext, str)(decode_text(path.read_bytes(), SOURCE_ENCODINGS.get(ext)))


def oracle_of(root: Path, rel: str, twins: Twins, *, plain: bool) -> tuple[str, str]:
    """(source, text) of the independent reading of one document, else (`none`, no text).

    `plain` is true when the run writes the content at the plain output format; it decides which form of a notebook
    output is the reading.
    """
    truth = ground_truth_of(root, rel, twins)
    if truth is not None:
        text = decode_text(truth.read_bytes())
        if words_of(text):
            return "ground-truth", text
    ext = rel.rsplit(".", 1)[-1].lower()
    if ext == "pdf":
        text = layer_text(root / rel)
        return ("text-layer", text) if words_of(text).total() >= MIN_LAYER_WORDS else (NO_READING, "")
    text = ""
    if ext == "epub":
        text = epub_text(root / rel)
    elif ext == "ipynb":
        text = notebook_text(root / rel, plain)
    elif ext in SOURCE_EXT:
        text = source_text(root / rel, ext)
    return ("source", text) if words_of(text) else (NO_READING, "")


def counted_loss(
    lost: dict[str, int], core: Counter[str], reading: Counter[str], source: str, ocr: bool
) -> dict[str, int]:
    """The lost words that count: a word counts as often as the reading holds more copies than the document now has.

    With no reading, the earlier build is the witness of a document that no build read through OCR, because a parser
    cannot make a word up. A document that OCR read has no witness, and nothing counts.
    """
    if source != NO_READING:
        return {w: min(n, reading[w] - core[w]) for w, n in lost.items() if reading[w] > core[w]}
    return {} if ocr else dict(lost)


def beyond_target_lines(
    lost: dict[str, int], want: Counter[str], core: Counter[str], reading: Counter[str]
) -> dict[str, int]:
    """The lost words of an RST document without the names that a target source line now holds.

    Plain output prints a link target as its source line, `.. _name: address`, so the first word of the name reads as
    `_name`. A copy of `_name` that the reference did not hold, up to the copies in the reading, is that word.
    """
    left = {w: n - min(max(core[f"_{w}"] - want[f"_{w}"], 0), reading[f"_{w}"]) for w, n in lost.items()}
    return {w: n for w, n in left.items() if n > 0}


class Office(NamedTuple):
    """The two readings of an Office or OpenDocument file with pictures: its text parts, and its pictures by Tesseract."""

    typed: Callable[[], Counter[str] | None]
    pictures: Callable[[], ScanReading]


class OfficeLoss(NamedTuple):
    counted: dict[str, int]
    unsure: int = 0
    missing: str = ""


def office_of(path: Path, pictures: Callable[[], ScanReading]) -> Office | None:
    return Office(functools.partial(office_words, path), pictures) if office_pictures(path) else None


def office_loss(lost: dict[str, int], core: Counter[str], office: Office) -> OfficeLoss:
    """The lost words of an Office file that count, and how many are open because a picture is not read.

    Every lost copy of a word counts when a text part holds the word: a copy beyond those of the text stood on a
    picture, and a word of the document is seldom a misread one. Another word counts when Tesseract is sure of it on a
    picture. The rest can be misread, because the product reads the pictures by OCR. A word with a digit always counts:
    a wrong number costs more than a red run. The pictures are read only for a word that is not proven without them.
    """
    typed = office.typed()
    if typed is None:
        return OfficeLoss(dict(lost))
    counted = {w: n for w, n in lost.items() if w in typed or any(c.isdigit() for c in w)}
    if counted == lost:
        return OfficeLoss(counted)
    seen, missing = office.pictures()
    sure = scan_words(seen or "")
    counted |= {w: min(n, sure[w] - core[w]) for w, n in lost.items() if w not in counted and sure[w] > core[w]}
    return OfficeLoss(counted, sum(lost.values()) - sum(counted.values()) if missing else 0, missing)


def tsv_of(counts: Counter[str]) -> str:
    return "".join(f"{n}\t{w}\n" for w, n in sorted(counts.items()))


def parse_tsv(text: str) -> Counter[str]:
    counts: Counter[str] = Counter()
    for line in filter(None, text.split("\n")):
        n, w = line.split("\t", 1)
        counts[w] = int(n)
    return counts


def tooling_rules(path: Path) -> dict[str, list[str]]:
    """The files of the corpus repository that are no test documents: a JSON file, no file is no rule."""
    return json.loads(path.read_text(encoding="utf-8")) if path.exists() else {}


def is_tooling(rel: str, rules: dict[str, list[str]]) -> bool:
    """A path with a dot component, a tooling folder, a root file of a tooling kind or a listed glob."""
    parts = rel.split("/")
    return (
        any(part.startswith(".") for part in parts)
        or parts[0] in rules.get("dirs", [])
        or (len(parts) == 1 and any(fnmatch.fnmatchcase(rel, g) for g in rules.get("root_globs", [])))
        or any(fnmatch.fnmatchcase(rel, g) for g in rules.get("globs", []))
    )


def universe(root: Path, rules: dict[str, list[str]]) -> list[str]:
    """Every tracked file and every lock-file object that is a test document, sorted.

    `ls-files -z` prints each name as it is on disk; without it git quotes a name with a non-ASCII character. A name
    with a tab or a newline cannot be a row of a TSV file, so it ends the run.
    """
    ls = subprocess.run(["git", "-C", str(root), "ls-files", "-z"], capture_output=True, check=True)
    lock = json.loads((root / "corpus.lock.json").read_text(encoding="utf-8"))["objects"]
    try:
        tracked = [name.decode("utf-8") for name in ls.stdout.split(b"\0") if name]
    except UnicodeDecodeError as err:
        sys.exit(f"a tracked file name is not UTF-8 ({err}); the word lists cannot name it")
    every = set(tracked) | set(lock)
    if bad := sorted(p for p in every if "\t" in p or "\n" in p):
        sys.exit(f"a file name with a tab or a newline cannot be a row of the word lists: {bad[0]!r}")
    return sorted(p for p in every if not is_tooling(p, rules))


def gitlink(root: Path) -> str:
    done = subprocess.run(["git", "-C", str(root), "rev-parse", "HEAD"], capture_output=True, text=True, check=False)
    return done.stdout.strip() or "unknown"


def extract_once(a: argparse.Namespace, rel: str, timeout: float) -> Record:
    """One `xberg extract` process for one document. Its cache folder is fresh and never empty-named."""
    if not a.cache or not Path(a.cache).is_dir():  # an empty XBERG_CACHE_DIR silently shares the user cache
        sys.exit("no private cache folder for the extractor")
    env = dict(os.environ, RUST_BACKTRACE="0", OMP_THREAD_LIMIT="1", XBERG_CACHE_DIR=a.cache)
    cmd = [a.exe, "extract", str(a.root / rel), "--config", str(a.config), "--format", "json"]
    cmd += ["--no-cache", "--ocr-no-cache"]
    if a.output_format is not None:
        cmd += ["--content-format", a.output_format]
    t0 = time.time()
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env, start_new_session=True)
    try:
        out, err = proc.communicate(timeout=timeout)
        status = "ok" if proc.returncode == 0 else "error"
        detail = f"rc={proc.returncode}"  # a negative code is the signal that ended the process
    except subprocess.TimeoutExpired:
        os.killpg(proc.pid, signal.SIGKILL)
        out, err = proc.communicate()
        status, detail = "timeout", f"timeout after {timeout:g}s"
    rec: Record = {"path": rel, "status": status, "cost": round(time.time() - t0), "ocr": 0, "words": Counter()}
    rec["other"] = Counter()
    rec["numbers"] = Counter()
    rec["structure"] = None
    rec["mime"] = NO_MIME
    if status == "ok":
        try:
            result = json.loads(out).get("result", {})
            if isinstance(result.get("content"), str):
                text = result["content"]
                rec["ocr"] = int(bool(result.get("metadata", {}).get("ocr_used")))
                rec["words"] = words_of(text)
                rec["other"] = other_readings(text)
                rec["numbers"] = numbers_of(text)
                rec["structure"] = structure_of(result.get("tables"), text if a.markdown else None)
                rec["mime"] = str(result.get("mime_type") or NO_MIME)
            else:
                rec["status"], detail = "error", "no text content in the output"
        except (ValueError, AttributeError):
            rec["status"], detail = "error", "output is not JSON"
    if rec["status"] != "ok":
        tail = " ".join(err.decode("utf-8", "replace").split())[-160:]
        rec["detail"] = f"{detail} stderr={tail}"
    return rec


def retry_budget(a: argparse.Namespace, elapsed: float, main_seconds: float, passes_left: int) -> float:
    """The seconds that the retry phase of one pass may use.

    `--retry-budget` caps the phase. With `--time-limit`, the phase also leaves the time that the passes still to
    read need, each taken as long as the main read just done, so the sum of main reads and retry phases stays under
    the limit whatever the limit and the main read are. The result is never negative.
    """
    budget = a.retry_budget
    if a.time_limit is not None:
        budget = min(budget, a.time_limit - elapsed - passes_left * main_seconds)
    return max(0.0, budget)


def retry_failed(
    a: argparse.Namespace, ref: dict[str, Record] | None, records: dict[str, Record], budget: float
) -> None:
    """The retry phase of one pass: each document that did not read ok is read again, one at a time.

    The pool is idle, so a process killed or starved by a busy machine reads alone, and a slow document gets
    `--retry-timeout`. A document that the reference lists as failed has no words to lose and is not read again.
    The phase has `budget` seconds; a retry starts only when `--timeout` seconds are left, and never runs
    past the budget. A retry that reads replaces the failed record; one that does not keeps its own status.
    """
    start = time.monotonic()
    for rel, first in list(records.items()):
        if first["status"] == "ok" or (ref is not None and rel in ref and ref[rel]["status"] != "ok"):
            continue
        left = budget - (time.monotonic() - start)
        if left < a.timeout:
            first["detail"] += " (retry budget spent)"
            continue
        again = extract_once(a, rel, min(a.retry_timeout, left))
        again["cost"] += first["cost"]
        if again["status"] == "ok":
            again["recovered"] = True
        else:
            again["detail"] = f"{again['detail']} (second try; first: {first['detail'][:120]})"
        records[rel] = again


def run_all(
    a: argparse.Namespace, files: list[str], ref: dict[str, Record] | None, begun: float, passes_left: int
) -> dict[str, Record]:
    """One pass: the main read of every document, then its retry phase. `begun` is the start of the whole run."""
    a.cache = tempfile.mkdtemp(prefix="corpus-baseline-cache-")
    main_start = time.monotonic()
    with cf.ThreadPoolExecutor(max_workers=a.jobs) as pool:
        records = {r["path"]: r for r in pool.map(lambda f: extract_once(a, f, a.timeout), files)}
    now = time.monotonic()
    retry_failed(a, ref, records, retry_budget(a, now - begun, now - main_start, passes_left))
    return records


def manifest_cells(line: str) -> list[str] | None:
    """The cells of a document row; none for a blank line or a header. A name may start with `#`; a header has no tab."""
    cells = line.split("\t")
    if len(cells) in MANIFEST_WIDTHS:
        return cells
    return None if not line.strip() or line.startswith("#") else cells


def load_manifest(folder: Path) -> dict[str, Record]:
    """The rows of a manifest. `mime` is none for a six-cell row, written before the seventh cell existed."""
    man: dict[str, Record] = {}
    for line in (folder / "manifest.tsv").read_text(encoding="utf-8").split("\n"):
        cells = manifest_cells(line)
        if cells is None:
            continue
        if len(cells) not in MANIFEST_WIDTHS:
            sys.exit(
                f"manifest {folder / 'manifest.tsv'}: expected six or seven cells split by tabs, got {line[:80]!r}"
            )
        p, status, words, ocr, noise, cost, *mime = cells
        man[p] = {"status": status, "words": int(words or 0), "ocr": int(ocr), "noise": int(noise), "cost": int(cost)}
        man[p]["mime"] = mime[0] if mime else None
    return man


def tokenizer_of(manifest: Path) -> int | None:
    """The tokenizer version a manifest records; none for a manifest written before the line existed."""
    for line in manifest.read_text(encoding="utf-8").split("\n"):
        if m := TOKENIZER_LINE.fullmatch(line):
            return int(m[1])
    return None


def load_reference(folder: Path | None) -> dict[str, Record] | None:
    """The manifest of the reference; none when no reference folder exists. A folder without a manifest is an error.

    A reference built by another tokenizer, or by one that did not record its version, is refused: its tokens differ
    from this run's for unchanged text, so the comparison would report losses that are no loss.
    """
    if not folder or not folder.exists():
        return None
    if not (folder / "manifest.tsv").exists():
        sys.exit(f"the reference folder {folder} has no manifest.tsv; it is not the lists of an earlier run")
    built = tokenizer_of(folder / "manifest.tsv")
    if built != TOKENIZER_VERSION:
        sys.exit(
            f"the reference {folder} was built by tokenizer {built if built is not None else 'unrecorded'}, "
            f"this checker uses tokenizer {TOKENIZER_VERSION}; its words are not comparable. "
            "Run the workflow with `rebaseline` to replace the reference."
        )
    return load_manifest(folder)


def header_number(folder: Path, line_form: re.Pattern[str]) -> int:
    """The number that a header line of a manifest names, else 1: a manifest from before the line existed."""
    for line in (folder / "manifest.tsv").read_text(encoding="utf-8").split("\n"):
        if m := line_form.fullmatch(line):
            return int(m[1])
    return 1


def words_format(folder: Path) -> int:
    """The format of the word lists of a reference: the number its manifest names, else 1."""
    return header_number(folder, FORMAT_LINE)


def newer_base(reference: Path | None) -> Path | None:
    """The lists that the newer rules (`GRADING`) compare with: those of the reference when they serve the rules, else
    the ones of a later run that `since` put beside them, else none.
    """
    for folder in (reference, reference / SINCE_DIR) if reference else ():
        if (folder / "manifest.tsv").is_file() and header_number(folder, GRADING_LINE) >= GRADING:
            return folder
    return None


def missing_tool(reference: Path, scan_limit: float | None = None) -> str | None:
    """The install command of a tool that this run needs and lacks. A missing reader would hide every loss that only it
    can confirm, so the run stops before it reads. Only the newer rules need Tesseract, and a run
    that reads no scan itself (a limit of zero) does not.
    """
    if shutil.which("pdftotext") is None:
        return PDFTOTEXT_HELP
    if importlib.util.find_spec("charset_normalizer") is None:
        return DETECTOR_HELP
    reads_scans = scan_limit != 0 and newer_base(reference) is not None
    return TESSERACT_HELP if reads_scans and shutil.which("tesseract") is None else None


def run_output_format(config: Path, override: str | None = None) -> str:
    """The explicit output override or configured format used by the extractor and the manifest."""
    try:
        named = json.loads(config.read_text(encoding="utf-8")).get("output_format")
    except (OSError, ValueError, AttributeError):
        sys.exit(f"the config file {config} is not a JSON object")
    if override is not None:
        named = override
    if not isinstance(named, str) or not named:
        sys.exit(f"the config file {config} sets no output_format; the words of two runs compare only at one format")
    return OUTPUT_FORMAT_ALIASES.get(named, named)


def reference_output_format(folder: Path) -> str | None:
    """The output format that the manifest of a reference names; none when it names no format."""
    for line in (folder / "manifest.tsv").read_text(encoding="utf-8").split("\n"):
        if m := OUTPUT_FORMAT_LINE.fullmatch(line):
            return OUTPUT_FORMAT_ALIASES.get(m[1], m[1])
    return None


def reference_words(folder: Path, rel: str) -> Counter[str]:
    return parse_tsv((folder / "words" / (rel + ".tsv")).read_text(encoding="utf-8"))


def reference_other(folder: Path, rel: str) -> Counter[str]:
    """The other readings of a hyphen (`other_readings`) that the reference holds; a document with none has no file."""
    return side_list(folder, OTHER_DIR, rel)


def reference_numbers(folder: Path, rel: str) -> Counter[str]:
    """The numbers (`numbers_of`) that the reference holds; a document with none has no file."""
    return side_list(folder, NUMBERS_DIR, rel)


def side_list(folder: Path, name: str, rel: str) -> Counter[str]:
    path = folder / name / (rel + ".tsv")
    return parse_tsv(path.read_text(encoding="utf-8")) if path.is_file() else Counter()


class Lists(NamedTuple):
    """What one build read in a document: its words, the other readings of its hyphens and its numbers."""

    words: Counter[str]
    other: Counter[str]
    numbers: Counter[str]


def lists_in(folder: Path | None, rel: str) -> Lists | None:
    """The lists of one document in a reference folder; none when the build of the folder did not read it."""
    if folder is None or not (folder / "words" / (rel + ".tsv")).is_file():
        return None
    return Lists(reference_words(folder, rel), reference_other(folder, rel), reference_numbers(folder, rel))


def shard_of(cost: dict[str, int], files: list[str], spec: str) -> list[str]:
    """Greedy longest-first assignment on the reference's cost column, so every shard holds about equal work."""
    index, count = (int(x) for x in spec.split("/"))
    load = [0] * count
    mine = []
    for f in sorted(files, key=lambda f: (-cost.get(f, 1), f)):
        k = min(range(count), key=lambda j: (load[j], j))
        load[k] += max(1, cost.get(f, 1))
        if k == index:
            mine.append(f)
    return sorted(mine)


def missing_files(root: Path, files: list[str]) -> list[str]:
    """A listed file that is not on disk is a finding, never a skip."""
    return [f for f in files if not (root / f).is_file()]


def stable_core(runs: list[dict[str, Record]], f: str) -> tuple[Record, Counter[str], bool]:
    """The words every pass produced, at their lowest count; the flag is true when the passes agree.

    A document reads `ok` only when every pass read it. The first pass that did not read gives the status and the
    detail, and the document has no words. The core compares successful reads only.
    """
    first = runs[0][f]
    failed = next((r[f] for r in runs if r[f]["status"] != "ok"), None)
    if failed is not None:
        merged = {**first, "status": failed["status"], "detail": failed.get("detail", ""), "words": Counter()}
        return merged, Counter(), all(r[f]["status"] == failed["status"] for r in runs)
    same = all(r[f]["words"] == first["words"] for r in runs)
    if same:
        return first, first["words"], True
    shared = [w for w in first["words"] if all(w in r[f]["words"] for r in runs)]
    return first, Counter({w: min(r[f]["words"][w] for r in runs) for w in shared}), False


def stable_counts(runs: list[dict[str, Record]], f: str, key: str) -> Counter[str]:
    """What every pass holds in its `other` readings of a hyphen or in its `numbers`, at the lowest count."""
    common = Counter(runs[0][f].get(key, Counter()))
    for r in runs[1:]:
        common &= r[f].get(key, Counter())
    return common


def order_anchors(words: Counter[str]) -> tuple[str, ...]:
    """Keep up to ORDER_LIMIT singleton words in their original order, sampled by digest, not by position."""
    # Counter retains the tokenizer's first occurrence order. Repeated words cannot identify a position. ~keep
    sampled = heapq.nsmallest(
        ORDER_LIMIT,
        (
            (hashlib.blake2b(word.encode("utf-8"), digest_size=16).hexdigest(), index)
            for index, (word, count) in enumerate(words.items())
            if count == 1
        ),
    )
    return tuple(anchor for anchor, _ in sorted(sampled, key=lambda entry: entry[1]))


def write_order(path: Path, runs: list[dict[str, Record]], f: str, first: Record) -> None:
    if first["status"] == "ok":
        anchors = order_anchors(first["words"])
        if len(anchors) >= 2 and all(order_anchors(run[f]["words"]) == anchors for run in runs[1:]):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("\n".join((ORDER_HEADER, *anchors)) + "\n", encoding="ascii")
            return
    path.unlink(missing_ok=True)


def read_order(folder: Path, rel: str) -> list[str]:
    """Read an optional bounded sidecar. A missing, unsupported or damaged sample has no order evidence."""
    bound = len(ORDER_HEADER) + 1 + ORDER_LIMIT * 33
    try:
        with (folder / ORDER_DIR / (rel + ".tsv")).open(encoding="ascii") as source:
            data = source.read(bound + 1)
    except (OSError, UnicodeError):
        return []
    header, *anchors = data.splitlines() or [""]
    if (
        len(data) > bound
        or header != ORDER_HEADER
        or len(anchors) > ORDER_LIMIT
        or len(set(anchors)) != len(anchors)
        or not all(ORDER_ANCHOR.fullmatch(anchor) for anchor in anchors)
    ):
        return []
    return anchors


def report_order(reference: Path | None, out: Path, files: list[str]) -> None:
    if reference is None:
        print(f"ORDER compared=0 changed=0 unavailable={len(files)}", file=sys.stderr)
        return
    compared = changed = 0
    for rel in files:
        previous = {anchor: rank for rank, anchor in enumerate(read_order(reference, rel))}
        ranks = [previous[anchor] for anchor in read_order(out, rel) if anchor in previous]
        if len(ranks) < 2:
            continue
        compared += 1
        # A longest increasing subsequence counts the shared anchors that keep their relative order. ~keep
        tails: list[int] = []
        for rank in ranks:
            end = bisect.bisect_left(tails, rank)
            if end == len(tails):
                tails.append(rank)
            else:
                tails[end] = rank
        if moved := len(ranks) - len(tails):
            changed += 1
            print(f"ORDER-CHANGED {rel} moved={moved} shared={len(ranks)}", file=sys.stderr)
    print(f"ORDER compared={compared} changed={changed} unavailable={len(files) - compared}", file=sys.stderr)


def headings_of(text: str) -> list[list[Any]] | None:
    """The level and the text of each ATX heading, the form that the extractor writes; none past a limit.

    Code holds no heading: neither fenced code, also inside a list item, nor code that four blanks set off from the text
    around it. `items` holds the columns where the text of the open list items starts.
    """
    found: list[list[Any]] = []
    size = 0
    fence, fence_column = "", 0
    items: list[int] = []
    for raw in text.split("\n"):
        line = raw.rstrip().expandtabs(4)
        if not line:
            continue
        at = indent = len(line) - len(line.lstrip(" "))
        if fence and indent >= fence_column:
            mark = FENCE.fullmatch(line, at)
            if mark and indent < fence_column + 4 and mark["marks"].startswith(fence) and not mark["info"]:
                fence = ""
            continue
        fence = ""  # a line left of the list item that holds the code ends the item and the code
        while items and indent < items[-1]:
            items.pop()
        if indent >= (items[-1] if items else 0) + 4:
            continue
        while marker := LIST_MARKER.match(line, at):
            at = marker.end()
            items.append(at)
        mark = FENCE.fullmatch(line, at)
        if mark and not (mark["marks"][0] == "`" and "`" in mark["info"]):
            fence, fence_column = mark["marks"], items[-1] if items else 0
        elif at == indent < 4 and (marks := ATX_MARKS.match(line, at)):
            title = line[marks.end() :].strip()
            bare = title.rstrip("#")
            if not bare or bare.endswith(" "):  # a closing run of signs is no text
                title = bare
            title = " ".join(title.split())
            size += len(title)
            if len(found) == STRUCTURE_LIMIT or size > HEADING_TEXT_LIMIT:
                return None
            found.append([len(marks[0]), title])
    return found


def table_rows(tables: Any) -> Iterator[list[list[Any]]]:
    """The rows of each table of the output. What has another form is left out: a diagnostic must not fail a read."""
    for table in tables if isinstance(tables, list) else []:
        cells = table.get("cells") if isinstance(table, dict) else None
        if isinstance(table, dict):
            yield [row for row in cells if isinstance(row, list)] if isinstance(cells, list) else []


def table_shapes(tables: Any) -> list[list[list[int]]] | None:
    """A shape is a list of `[cells, rows]`: how many rows of the table have so many cells. None past the limit."""
    shapes: list[list[list[int]]] = []
    widths = 0
    for rows in table_rows(tables):
        counts: Counter[int] = Counter()
        for row in rows:
            counts[len(row)] += 1
            if widths + len(counts) > STRUCTURE_LIMIT:
                return None
        widths += len(counts)
        if len(shapes) == STRUCTURE_LIMIT:
            return None
        shapes.append([list(pair) for pair in sorted(counts.items())])
    return shapes


def row_words(tables: Any) -> dict[str, int] | None:
    """The row of each word that stands in one table row only, by the digest of the word; none past the limit."""
    row_of: dict[str, int] = {}
    row_id = 0
    for rows in table_rows(tables):
        for row in rows:
            row_id += 1
            for cell in row:
                text = (
                    LINE_END_HYPHEN.sub(join_split, unicodedata.normalize("NFC", cell)) if isinstance(cell, str) else ""
                )
                for word in WORD.finditer(text):
                    digest = hashlib.blake2b(word[0].encode("utf-8", "replace"), digest_size=8).hexdigest()
                    if row_of.setdefault(digest, row_id) != row_id:
                        row_of[digest] = 0  # a word of two rows cannot tell which of them it left
                    if len(row_of) > ROW_WORD_LIMIT:
                        return None
    return {digest: row for digest, row in row_of.items() if row}


def structure_of(tables: Any, markdown: str | None) -> Record:
    """The shape of each table, the row of each word, and the headings, each none when it is not known.

    `headings` is none when the output format shows no heading.
    """
    return {
        "format": STRUCTURE_FORMAT,
        "tables": table_shapes(tables),
        "row_words": row_words(tables),
        "headings": None if markdown is None else headings_of(markdown),
    }


def stable_structure(runs: list[dict[str, Record]], f: str) -> Record:
    """The structure that every pass read alike, else an empty one: an unstable one is no evidence of a change."""
    held = runs[0][f]["structure"]
    return held if held and all(r[f]["status"] == "ok" and r[f]["structure"] == held for r in runs) else {}


def without_disk_faults(path: Path, act: Callable[[], object]) -> None:
    """Do one step for one sidecar. The report is optional, so a fault of the disk is a note and stops nothing."""
    try:
        act()
    except (OSError, UnicodeError) as error:
        print(f"STRUCTURE-UNWRITTEN {path} {type(error).__name__}", file=sys.stderr)


def write_structure(path: Path, held: Record) -> None:
    """Write the sidecar, or remove an older one."""

    def write() -> None:
        path.unlink(missing_ok=True)
        if held:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(json.dumps(held, ensure_ascii=False, separators=(",", ":")) + "\n", encoding="utf-8")

    without_disk_faults(path, write)


def join_structure(folders: list[Path], out: Path, *, owners: dict[str, Path] | None = None) -> None:
    """Copy the sidecars of `folders` to `out`, and remove those that an earlier join left there."""
    target = out / STRUCTURE_DIR
    sources: dict[Path, Path] = {}

    def look() -> None:
        for folder in folders:
            held = folder / STRUCTURE_DIR
            for path in held.rglob("*.json"):
                rel = path.relative_to(held)
                if (owners is None or owners.get(rel.as_posix().removesuffix(".json")) == folder) and path.is_file():
                    sources[rel] = path

    def copy(rel: Path) -> None:
        (target / rel).unlink(missing_ok=True)
        (target / rel).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(sources[rel], target / rel)

    def clean() -> None:
        for path in list(target.rglob("*.json")):
            if path.is_file() and path.relative_to(target) not in sources:
                without_disk_faults(path, path.unlink)

    without_disk_faults(target, look)
    without_disk_faults(target, clean)
    for rel in sources:
        without_disk_faults(target / rel, functools.partial(copy, rel))


def read_structure(folder: Path, rel: str) -> Record:
    """Read an optional bounded sidecar. A missing, unsupported or damaged one has no evidence, so it is empty.

    A sidecar that lacks a list holds none for it, so that list is unavailable and the others compare.
    """
    try:
        with (folder / STRUCTURE_DIR / (rel + ".json")).open("rb") as source:
            raw = source.read(STRUCTURE_BYTES + 1)
        held = json.loads(raw) if len(raw) <= STRUCTURE_BYTES else {}
    except (OSError, ValueError, RecursionError):
        return {}

    def is_count(value: Any) -> bool:
        return type(value) is int and value >= 0

    if not isinstance(held, dict) or held.get("format") != STRUCTURE_FORMAT:
        return {}
    tables, words, headings = (held.get(key) for key in ("tables", "row_words", "headings"))
    sound = (
        (tables is None or (isinstance(tables, list) and all(isinstance(t, list) for t in tables)))
        and all(isinstance(pair, list) and len(pair) == 2 for t in tables or [] for pair in t)
        and all(is_count(n) for t in tables or [] for pair in t for n in pair)
        and (words is None or (isinstance(words, dict) and all(is_count(row) for row in words.values())))
        and (headings is None or (isinstance(headings, list) and all(isinstance(h, list) for h in headings)))
        and all(len(h) == 2 and is_count(h[0]) and isinstance(h[1], str) for h in headings or [])
    )
    return {"tables": tables, "row_words": words, "headings": headings} if sound else {}


def moved_words(old: dict[str, int], new: dict[str, int]) -> tuple[int, int, int]:
    """The shared words that left the other words of their row, those that joined words of another row, and all shared."""
    shared = old.keys() & new.keys()

    def parted(rows: dict[str, int], other: dict[str, int]) -> int:
        groups: dict[int, Counter[int]] = {}
        for word in shared:
            groups.setdefault(rows[word], Counter())[other[word]] += 1
        return sum(group.total() - max(group.values()) for group in groups.values())

    return parted(old, new), parted(new, old), len(shared)


def shown(items: list[str]) -> str:
    more = [f"and {len(items) - STRUCTURE_DETAILS} more"] if len(items) > STRUCTURE_DETAILS else []
    return ", ".join([*items[:STRUCTURE_DETAILS], *more])


def shape_label(shape: tuple[tuple[int, int], ...]) -> str:
    """`4x3` for four rows of three cells, `1x2+3x3` when one more row has two."""
    parts = [f"{rows}x{cells}" for cells, rows in shape]
    more = [f"{len(parts) - STRUCTURE_DETAILS} more"] if len(parts) > STRUCTURE_DETAILS else []
    return "+".join([*parts[:STRUCTURE_DETAILS], *more]) or "0x0"


def table_changes(old: Record, new: Record) -> list[str]:
    def shapes(held: Record) -> Counter[tuple[tuple[int, int], ...]]:
        return Counter(tuple((cells, rows) for cells, rows in shape) for shape in held["tables"])

    parts = []
    if old.get("tables") is not None and new.get("tables") is not None:
        was, now = shapes(old), shapes(new)
        if was.total() != now.total():
            parts.append(f"count={was.total()}->{now.total()}")
        for name, differ in (("lost", was - now), ("gained", now - was)):
            if differ:
                parts.append(f"{name}=[{shown(sorted(map(shape_label, differ.elements())))}]")
    if old["row_words"] is None or new["row_words"] is None:
        return parts
    split, joined, shared = moved_words(old["row_words"], new["row_words"])
    if split or joined:
        parts.append(f"row-words split={split} joined={joined} shared={shared}")
    return parts


def heading_key(text: str) -> str:
    """What a heading says: its text with every sign, without the pairs of marks that set emphasis, a strike or code.

    A mark that has no partner is text, as in `C*`. Each mark is looked at once, so a long run costs no more than text.
    """
    text = unicodedata.normalize("NFC", text)
    marks = list(INLINE_MARK.finditer(text))
    ticks: dict[int, list[int]] = {}  # the runs of backticks by length, the last one first
    for index in range(len(marks) - 1, -1, -1):
        if marks[index][0][0] == "`":
            ticks.setdefault(len(marks[index][0]), []).append(index)
    parts: list[str] = []
    opened: dict[str, list[list[int]]] = {}  # for each mark, the parts that can open a pair: [part, marks left]
    openers: list[tuple[str, list[int]]] = []  # every such part, to write what is left of it once, at the end
    end = 0
    for index, mark in enumerate(marks):
        if mark.start() < end:
            continue  # inside code
        parts.append(text[end : mark.start()])
        end = mark.end()
        run, sign = mark[0], mark[0][0]
        if mark["text"]:
            parts.append(mark["text"])
        elif sign == "`":
            same = ticks[len(run)]
            while same and same[-1] <= index:
                same.pop()
            if same:
                close = marks[same.pop()]
                parts.append(text[end : close.start()])
                end = close.end()
            else:
                parts.append(run)
        elif sign == "~" and len(run) != 2:
            parts.append(run)
        else:
            before, after = text[mark.start() - 1 : mark.start()] or " ", text[end : end + 1] or " "
            inside = sign == "_"  # an underscore inside a word is text
            left = len(run)
            stack = opened.setdefault(sign, [])
            if not before.isspace() and not (inside and after.isalnum()):
                while left and stack:
                    paired = min(left, stack[-1][1])
                    left -= paired
                    stack[-1][1] -= paired
                    if not stack[-1][1]:
                        stack.pop()
            parts.append(sign * left)
            if left and not after.isspace() and not (inside and before.isalnum()):
                stack.append([len(parts) - 1, left])
                openers.append((sign, stack[-1]))
    for sign, (part, left) in openers:
        parts[part] = sign * left
    return " ".join("".join([*parts, text[end:]]).split()) or text


def heading_detail(text: str) -> str:
    cut = text if len(text) <= HEADING_CHARS else text[:HEADING_CHARS] + "..."
    return json.dumps(cut, ensure_ascii=False)


def heading_changes(old: Record, new: Record) -> list[str]:
    """The headings that only one of the runs holds, and those that both hold at another level."""
    levels: tuple[dict[str, Counter[int]], dict[str, Counter[int]]] = ({}, {})
    text_of: dict[str, str] = {}
    for held, found in zip((old, new), levels, strict=True):
        for level, text in held["headings"]:
            key = heading_key(text)
            text_of.setdefault(key, heading_detail(text))
            found.setdefault(key, Counter())[level] += 1
    lost, gained, relevelled = [], [], []
    for key, text in text_of.items():
        was, now = (found.get(key, Counter()) for found in levels)
        gone, come = sorted((was - now).elements()), sorted((now - was).elements())
        same = min(len(gone), len(come))
        relevelled += [f"{text} {a}->{b}" for a, b in zip(gone[:same], come[:same], strict=True)]
        lost += [f"{text} level {level}" for level in gone[same:]]
        gained += [f"{text} level {level}" for level in come[same:]]
    before, after = len(old["headings"]), len(new["headings"])
    parts = [f"count={before}->{after}"] if before != after else []
    named = (("level", relevelled), ("lost", lost), ("gained", gained))
    return parts + [f"{name}=[{shown(items)}]" for name, items in named if items]


def report_structure(reference: Path | None, runs: list[dict[str, Record]], files: list[str]) -> None:
    """Print the changed tables and headings of each document on stderr. No finding comes from here."""
    counts = {"tables": [0, 0], "headings": [0, 0]}
    wordless = shapeless = 0
    for rel in files if reference is not None else []:
        old, new = read_structure(reference, rel), stable_structure(runs, rel)
        shapes_available = old.get("tables") is not None and new.get("tables") is not None
        words_available = old.get("row_words") is not None and new.get("row_words") is not None
        table_available = shapes_available or words_available
        heading_available = old.get("headings") is not None and new.get("headings") is not None
        wordless += shapes_available and not words_available
        shapeless += words_available and not shapes_available
        for name, available, changes_of in (
            ("tables", table_available, table_changes),
            ("headings", heading_available, heading_changes),
        ):
            if not available:
                continue
            counts[name][0] += 1
            if changes := changes_of(old, new):
                counts[name][1] += 1
                print(f"{name.upper()}-CHANGED {rel} {' '.join(changes)}", file=sys.stderr)
    for name, (compared, changed) in counts.items():
        unavailable = len(files) - compared
        extra = ""
        if name == "tables":
            if wordless:
                extra += f" row-words-unavailable={wordless}"
            if shapeless:
                extra += f" shapes-unavailable={shapeless}"
        print(f"{name.upper()} compared={compared} changed={changed} unavailable={unavailable}{extra}", file=sys.stderr)


def write_lists(
    out: Path, files: list[str], runs: list[dict[str, Record]], pin: str, universe_size: int, *, output_format: str
) -> int:
    """Write the manifest rows and word files of `files`; the return value is the number of noisy documents.

    The header holds the rows of this manifest and the documents of the whole corpus, so `merge` can check the parts.
    """
    (out / "words").mkdir(parents=True, exist_ok=True)
    rows = [f"# tokenizer {TOKENIZER_VERSION}", f"# test_documents {pin}", WORDS_HEADER]
    rows += [f"# words-format {WORDS_FORMAT}", f"# grading {GRADING}"]
    rows += [f"# output-format {output_format}", f"# documents {len(files)}", f"# universe {universe_size}"]
    noisy = 0
    for f in files:
        first, core, same = stable_core(runs, f)
        write_order(out / ORDER_DIR / (f + ".tsv"), runs, f, first)
        write_structure(out / STRUCTURE_DIR / (f + ".json"), stable_structure(runs, f))
        noisy += not same
        if first["status"] == "ok":
            dst = out / "words" / (f + ".tsv")
            dst.parent.mkdir(parents=True, exist_ok=True)
            dst.write_text(tsv_of(core), encoding="utf-8")
            for name, key in ((OTHER_DIR, "other"), (NUMBERS_DIR, "numbers")):
                held = out / name / (f + ".tsv")
                if counts := stable_counts(runs, f, key):
                    held.parent.mkdir(parents=True, exist_ok=True)
                    held.write_text(tsv_of(counts), encoding="utf-8")
                else:
                    held.unlink(missing_ok=True)  # an earlier write to the same folder may have left one
        cells = [f, first["status"], str(sum(core.values())), str(first["ocr"]), str(int(not same)), str(first["cost"])]
        rows.append("\t".join([*cells, first["mime"]]))
    (out / "manifest.tsv").write_text("\n".join(rows) + "\n", encoding="utf-8")
    return noisy


Ledger = set[tuple[str, str, int, int]]


def read_ledger(path: str | Path | None) -> Ledger:
    """`path<TAB>word<TAB>count in the reference<TAB>count now<TAB>reason` lines; no file is an empty ledger.

    The word `*` stands for a whole document: its counts are the word total of the reference and the one now, which is 0
    for a document that left the corpus.
    """
    entries: Ledger = set()
    if path and Path(path).exists():
        for n, line in enumerate(Path(path).read_text(encoding="utf-8").split("\n"), 1):
            cells = line.split("\t")
            try:
                if len(cells) < 4:
                    raise ValueError
                entry = (cells[0], cells[1], int(cells[2]), int(cells[3]))
            except ValueError:
                # a name may start with `#`, so a `#` line is a comment only when it is not a row
                if line.strip() and not line.startswith("#"):
                    sys.exit(f"ledger {path} line {n}: expected path, word, count before, count now, split by tabs")
                continue
            entries.add(entry)
    return entries


def regression_row(
    f: str,
    ref: dict[str, Record],
    now: Record | None,
    kind: str,
    lost: dict[str, int],
    back_at: dict[str, tuple[Any, ...]] | None = None,
) -> Record:
    """One document that regressed. The MIME type is the one of this run, else the one of the reference, else none.

    `lost` holds the words that count, as `counted_loss` grades them. A word that the reading does not hold is no part
    of any row. `back_at` (`copies_back`) gives, for every lost word, the copies that mean the loss is back, so a
    later run can grade the loss against any reference. It can hold numbers that `lost` names by their digits alone.
    """
    also = sorted(set(back_at or {}) - set(lost))
    mime = next((m for m in (now and now["mime"], ref[f]["mime"]) if m and m != NO_MIME), None)
    ordered = sorted(lost.items(), key=lambda kv: (-kv[1], kv[0]))
    top = ordered[:WORDS_PER_ROW]
    return {
        "back_at": [[w, *back_at[w]] for w in (*dict(ordered), *also)] if back_at else [],
        "path": f,
        "mime": mime,
        "kind": kind,
        "lost_real": sum(lost.values()),
        "lost_numbers": sum(n for w, n in lost.items() if is_number(w)),
        "real_words": [list(w) for w in top],
        "real_distinct": len(lost),
        "lost_total": sum(lost.values()) if kind == "lost" else ref[f]["words"],
        "reference_commit": None,
    }


Halves = dict[str, list[str]]


def halves_of(want: Counter[str], was: Counter[str]) -> Halves:
    """For each word of the reference, the other readings (`was`) that it makes with another word of the reference."""
    found: Halves = {}
    for joined in was:
        for cut in range(1, len(joined)):
            left, right = joined[:cut], joined[cut:]
            if want[left] and want[right]:
                for half in {left, right}:
                    if joined not in found.setdefault(half, []):
                        found[half].append(joined)
    return found


def turned_pairs(w: str, want: Counter[str], was: Counter[str], halves: Halves) -> list[list[Any]]:
    """The hyphen pairs of the reference that hold `w` and that a later build can print in their other reading.

    `want` counts the words of the reference, `was` its other readings (`other_readings`), and `halves` is their
    `halves_of`. A half of `well-known` turns into `wellknown`, and a `wellknown` that a line end broke turns into its
    two halves. Each entry holds the copies of `w` in one pair, the count of such pairs, and for each word that the
    turned pair prints: the word, its copies in the reference and its copies in one pair.
    """
    found: list[list[Any]] = [
        [2 if joined == w + w else 1, was[joined], [[joined, want[joined], 1]]] for joined in halves.get(w, [])
    ]
    for cut in range(1, len(w)):
        parts = Counter([w[:cut], w[cut:]])
        if pairs := min(was[p] // n for p, n in parts.items()):
            found.append([1, pairs, [[p, want[p], n] for p, n in parts.items()]])
    return found


def missing_copies(w: str, target: Any, now: tuple[Counter[str], Counter[str]]) -> int:
    """The copies of `w` that the document now lacks; zero or less is none.

    `target` holds the copies of the reference, as a word and in the other reading of a hyphen (`other_readings`), then
    its `turned_pairs`. `now` holds the words of the document and their other readings. A turned pair counts only by
    the copies that the reference did not have. One new pair can show in both rules, so the rule that finds more wins.
    """
    want, was, *pairs = target
    core, other = now
    turned = sum(
        copies * max(0, min(most, *((core[p] - held) // n for p, held, n in words))) for copies, most, words in pairs
    )
    return min(want - core[w] - turned, want + was - core[w] - other[w])


def copies_back(
    want: Counter[str], was: Counter[str], lost: dict[str, int], counted: dict[str, int]
) -> dict[str, tuple[Any, ...]]:
    """For each counted word, the target with which `missing_copies` finds none once the loss is back: the counts of
    the reference, less the lost copies that do not count.
    """
    halves = halves_of(want, was)
    return {w: (want[w] - lost[w] + n, was[w], *turned_pairs(w, want, was, halves)) for w, n in counted.items()}


def lost_words(
    f: str,
    want: Counter[str],
    core: Counter[str],
    readings: tuple[Counter[str], Counter[str]],
    ledger: Ledger,
    accepted: list[str],
) -> dict[str, int]:
    """The words of the reference that the document now holds fewer times, by how many copies are missing.

    `readings` holds the other readings of a hyphen (`other_readings`) of the reference and of the document now. Both
    sides count them, so a word that one build breaks or joins at a line end is not missing, and a word that the
    document lost beside an unrelated hyphen pair that reads the same still is. A word that a ledger line names, with
    both counts, is accepted and listed in `accepted`.
    """
    was, other = readings
    halves = halves_of(want, was)
    lost: dict[str, int] = {}
    for w in sorted(want):
        missing = missing_copies(w, (want[w], was[w]), (core, other))
        if missing > 0:
            missing = missing_copies(w, (want[w], was[w], *turned_pairs(w, want, was, halves)), (core, other))
        if missing > 0:
            if (f, w, want[w], core[w]) in ledger:
                accepted.append(f"ACCEPTED {f} {w} {want[w]}->{core[w]} (ledger line)")
            else:
                lost[w] = missing
    return lost


def missing_numbers(want: Counter[str], now: Counter[str]) -> Counter[str]:
    """The numbers that the document now prints fewer times, by how many copies.

    A number with no sign and no separator is missing only when its digits now stand there with a sign. Any other
    loss of it is a lost word. A number with an open dash (`OPEN`) that now has a sign is not missing.
    """
    lost, new = want - now, now - want
    missing: Counter[str] = Counter()
    for number, n in lost.items():
        if number.startswith(OPEN):
            continue
        body = number.removeprefix(UNSIGNED)
        signed = new[f"-{body}"] + new[f"+{body}"]
        missing[number] = (n if body == number else min(n, signed)) - min(lost[OPEN + body], signed)
    return +missing


def beyond_digits(missing: dict[str, int], told: Counter[str]) -> Counter[str]:
    """The missing numbers, less the copies whose digits are all findings of this run (`told`, the lost words).

    Such a copy left the document with its digits, so it is not named a second time. Each lost copy of the digits stands
    for one number. An accepted word is no finding, so a ledger line never excuses another number.
    """
    left, told = Counter(missing), Counter(told)
    for number in sorted(left):
        if number.startswith(UNSIGNED):
            continue  # its digits are still there, with a sign
        digits = Counter(DIGITS.findall(number))
        copies = min(left[number], *(told[d] // n for d, n in digits.items()))
        left[number] -= copies
        told.subtract({d: n * copies for d, n in digits.items()})
    return +left


def lost_numbers(
    f: str, missing: Counter[str], want: Counter[str], now: Counter[str], ledger: Ledger, accepted: list[str]
) -> dict[str, int]:
    """The missing numbers that no ledger line accepts; a line accepts a number as it accepts a word."""
    lost = {}
    for number, n in sorted(missing.items()):
        if (f, number, want[number], now[number]) in ledger:
            accepted.append(f"ACCEPTED {f} {number} {want[number]}->{now[number]} (ledger line)")
        else:
            lost[number] = n
    return lost


def repeated_share(want: Counter[str], core: Counter[str], reading: Counter[str], *, partial: bool = False) -> float:
    """The share of a document that is a second copy of its text.

    A copy is extra when neither the reference nor the reading holds it. When the reading is partial, every word of
    the document counts, less one copy of each new word that neither side has, so a second copy on a page that the
    reading did not reach is seen. With a whole reading only words of the reading count, less the new words that
    neither side has: a document that now reads text that it did not read before has many of those, and a document
    that prints its text twice has more.
    """
    if partial:
        copies = sum(max(0, n - max(want[w], reading[w])) for w, n in core.items())
        fresh = sum(1 for w in core if w not in want and w not in reading)
    else:
        copies = sum(max(0, core[w] - max(want[w], n)) for w, n in reading.items())
        fresh = sum(n for w, n in core.items() if w not in want and w not in reading)
    return (copies - fresh) / max(want.total(), reading.total(), 1)


class Grade(NamedTuple):
    """What the grading of one document gives: its findings, its notes, its accepted losses and its row, if any."""

    found: list[str]
    notes: list[str]
    accepted: list[str]
    row: Record | None
    unread: bool = False  # a scan that changed, with a part that no reading confirms


def unread_scan(f: str, tokens: int, missing: str) -> str:
    """The finding of a scan that changed and that nothing confirms: a person can decide by this line alone."""
    return f"UNREAD-SCAN {f} {plural(tokens, 'lost token') if tokens else 'new text'} not confirmed: {missing}"


def grade_document(
    f: str,
    ref: dict[str, Record],
    first: Record,
    now: Lists,
    *,
    old: Lists,
    base: Lists | None,
    ledger: Ledger,
    read: Callable[[], tuple[str, str]],
    scan: Callable[[], ScanReading] | None,
    office: Office | None,
) -> Grade:
    """Grade one document that reads ok against the reference (`old`) and the lists of the newer rules (`base`).

    Growth that no reading can judge fails (`GREW`), because the text can stand there twice: a person compares it. In a
    scan with an unread page, growth that the other pages do not hold fails too (`UNREAD-SCAN`).

    `read` makes the independent reading and `scan` the one of Tesseract, for a scan that has no other. Both cost time,
    so a document that lost nothing and did not grow is not read. A loss that only Tesseract can confirm is a newer
    rule, so it is a loss against `base`, which can hold words that `old` lacks. A scan that Tesseract did not read to
    its end fails while a lost word is not confirmed: a green run would take that loss into the reference. `office`
    holds the readings of an Office file with pictures, which `office_loss` compares.
    """
    accepted: list[str] = []
    lost = lost_words(f, old.words, now.words, (old.other, now.other), ledger, accepted)
    absent = missing_numbers(base.numbers, now.numbers) if base else Counter()
    gone = lost_numbers(f, absent, base.numbers, now.numbers, ledger, accepted) if base else {}
    again: list[str] = []
    newly = lost_words(f, base.words, now.words, (base.other, now.other), ledger, again) if base and scan else {}
    # no document that grew by less can hold more extra copies than the limit
    grown = base is not None and (now.words - base.words).total() > REPEAT_LIMIT * base.words.total()
    if not (lost or gone or grown or newly):
        return Grade([], [], accepted, None)
    tokens = sum(lost.values()) or sum(gone.values())
    want = old
    source, text = read()
    reading = words_of(text)
    missing = ""
    if source == NO_READING and base and scan:
        tokens = tokens or sum(newly.values())
        if newly or gone or grown:
            seen_text, missing = scan()
            if seen_text is None:
                return Grade([unread_scan(f, tokens, missing)], [], accepted, None, unread=True)
            text = seen_text
            if seen := scan_words(text):
                source, reading, lost, want = TESSERACT, seen, newly, base
                accepted += [line for line in again if line not in accepted]
    witness = source
    ocr = bool(first["ocr"] or ref[f]["ocr"]) and not is_office(
        Path(f)
    )  # a lost number of an Office file always counts
    if source == NO_READING and office:
        witness = OFFICE
        counted, unsure, missing = office_loss(lost, now.words, office)
    else:
        named = beyond_target_lines(lost, want.words, now.words, reading) if f.lower().endswith(".rst") else lost
        counted = counted_loss(named, now.words, reading, source, ocr)
        unsure = sum(max(0, n - counted.get(w, 0)) for w, n in newly.items()) if missing else 0
    copies: dict[str, int] = {}  # each lost copy of a number, also one that is gone with its digits and no finding
    if base:
        told = +Counter({w: min(n, base.words[w] - now.words[w]) for w, n in counted.items()})
        changed = dict(beyond_digits(gone, told))
        counted |= counted_loss(changed, now.numbers, numbers_of(text), source, ocr)
        copies = counted_loss(gone, now.numbers, numbers_of(text), source, ocr)
        unsure = unsure or (sum(max(0, n - counted.get(w, 0)) for w, n in changed.items()) if missing else 0)
    found = [f"LOST {f} {w} x{n}" for w, n in sorted(counted.items())]
    if unsure:
        found.append(unread_scan(f, unsure, missing))
    notes, row = [], None
    if counted:
        held = want.words + base.numbers if base else want.words
        less = {**lost, **(base.numbers - now.numbers)} if base else lost
        back_at = copies_back(held, want.other, less, {**counted, **copies})
        row = regression_row(f, ref, first, "lost", counted, back_at)
        # a number that is gone with its digits is no finding of its own, and only a page can prove its sign ~keep
        if unsure or (missing and any(n > copies.get(w, 0) for w, n in gone.items())):
            row["partial"] = True  # it names only the losses that the pages that were read prove
    elif tokens and not unsure:
        notes.append(f"UNCONFIRMED {f} reading={witness}: {tokens} lost tokens, none counted")
    repeat_open = bool(grown and missing)  # a page that is not read can hold the text that stands there twice
    if base and grown and source != NO_READING:
        share = repeated_share(base.words, now.words, reading, partial=bool(missing))
        was, is_now = base.words.total(), now.words.total()
        read_new = sum(max(0, min(n, reading[w]) - base.words[w]) for w, n in now.words.items())
        if share > REPEAT_LIMIT and (f, "*", was, is_now) in ledger:
            accepted.append(f"ACCEPTED {f} * {was}->{is_now} (ledger line)")
        elif share > REPEAT_LIMIT and missing:  # the page that is not read can hold the second copy itself
            twice = f"the other pages show {share:.0%} of the text twice, {was} words before, {is_now} now"
            way_out = "a ledger line for * accepts it, and a new version of Tesseract tries the page again"
            found += [] if unsure else [unread_scan(f, 0, f"{missing}; {twice}; {way_out}")]
        elif share > REPEAT_LIMIT:
            found.append(f"REPEATED {f} prints {share:.0%} of its text twice: {was} words before, {is_now} now")
            row = {**row, "twice": True} if row else regression_row(f, ref, first, "repeated", {})
        # The rule of `GREW` below, less the new words that the pages that were read hold. ~keep
        elif missing and is_now >= MIN_GROWN_WORDS and is_now - was - read_new > REPEAT_LIMIT * was:
            if (f, "*", was, is_now) in ledger:
                accepted.append(f"ACCEPTED {f} * {was}->{is_now} (ledger line)")
            else:
                short = "the pages that were read do not hold all of the new text"
                grew = f"{was} words before, {is_now} now, and {short}"
                found += [] if unsure else [unread_scan(f, 0, f"{missing}; {grew}")]
    # No reading can judge this text. `grown` is not enough: a text of the same length with other words has it too. ~keep
    elif base and now.words.total() - base.words.total() > REPEAT_LIMIT * base.words.total():
        was, is_now = base.words.total(), now.words.total()
        if (f, "*", was, is_now) in ledger:
            accepted.append(f"ACCEPTED {f} * {was}->{is_now} (ledger line)")
        elif is_now >= MIN_GROWN_WORDS:
            found.append(f"GREW {f} no independent reading of the new text: {was} words before, {is_now} now")
    if repeat_open and row:
        row = {**row, "repeat_open": True}
    return Grade(found, notes, accepted, row, unread=bool(unsure) or repeat_open)


def word_comparability(a: argparse.Namespace) -> tuple[bool, list[str], list[str]]:
    """Whether the words of the reference and of this run compare, with the finding or note that says why not.

    A reference of an older word-list format gives a note, `NOTCOMPARED`. A reference that names another output format,
    or none, gives a finding, `FORMAT`, which fails the run.
    """
    counted = words_format(a.reference) >= WORDS_FORMAT
    named, now = reference_output_format(a.reference), run_output_format(a.config, a.output_format)
    if not counted:
        if now == "markdown":
            return False, [f"FORMAT the Markdown reference needs word-list format {WORDS_FORMAT}; rebuild it"], []
        note = (
            f"NOTCOMPARED the word lists of the reference are of format {words_format(a.reference)}, not "
            f"{WORDS_FORMAT}: their words are not comparable with this run, so no word is graded and no word fails"
        )
        return False, [], [note]
    if named != now:
        shown = f"the output format {named}" if named else "no output format"
        finding = (
            f"FORMAT the reference names {shown}, this run reads {now}: the words of two formats are not "
            "comparable, so no word is graded; write the reference again"
        )
        return False, [finding], []
    return True, [], []


def judge(
    ref: dict[str, Record],
    a: argparse.Namespace,
    ledger: Ledger,
    *,
    files: list[str],
    everyone: list[str],
    runs: list[dict[str, Record]],
    readings: Readings,
    unread: set[str],
    scope: set[str] | None = None,
    rows: list[Record] | None = None,
) -> tuple[list[str], list[str], list[str]]:
    """The findings of a run against its reference: (failures, accepted losses, notes that pass).

    `rows`, when given, receives one record for each document that regressed, for `findings.json`. `unread` receives
    each scan that changed and that nothing confirms.

    With a `scope` (the documents of `--only`) a reference document outside it is not read, so it is not stale either.

    A lost word fails unless a ledger line names its document, the word and both counts, so a line accepts the one loss
    it was written for and nothing later. A lost word that `counted_loss` does not count is a note, `UNCONFIRMED`, and
    neither fails the run nor makes a row. A document that read `ok` in the reference and reads `error` or `timeout` now
    fails, and so does one that left the corpus (it needs a `*` line); no ledger line accepts a changed status. A
    document that did not read in the reference and reads now, a gained word and a new document are notes. A reference
    whose word lists are of an older format (`words_format`) cannot be compared word by word: the run notes
    `NOTCOMPARED` once and grades no word, and every other finding stays. The newer rules (`grade_document`) compare with
    the lists of `newer_base`; with none, the run notes `NOTGRADED` once and grades by the words alone. ~keep
    """
    comparable, found, notes = word_comparability(a)
    newer = newer_base(a.reference)
    if comparable and newer is None:
        notes.append(
            "NOTGRADED the reference is from before the check compared numbers, repeated text and the scans that only "
            "Tesseract reads: this run compares the words alone, and its lists serve the next run"
        )
    twins = twins_of(everyone)
    plain = run_output_format(a.config, a.output_format) == PLAIN_FORMAT
    accepted: list[str] = []
    for f in files:
        if f not in ref:
            notes.append(f"NEW {f}")
            continue
        first, core, same = stable_core(runs, f)
        before = ref[f]["status"]
        if before != "ok":
            if first["status"] == "ok":
                notes.append(f"FIXED {f} baseline={before} now=ok")  # the next reference holds its words
            continue  # no words to lose; a document that still does not read is no loss
        if first["status"] != "ok":
            detail = first.get("detail", "")
            found.append(f"STATUS {f} baseline=ok now={first['status']} {detail}".rstrip())
            if rows is not None:
                rows.append(regression_row(f, ref, first, "fails" if first["status"] == "error" else "timeout", {}))
            continue
        if not (a.reference / "words" / (f + ".tsv")).exists():
            found.append(f"INCOMPLETE {f} the reference lists it as ok but holds no word list for it")
            continue
        want = reference_words(a.reference, f)
        if sum(want.values()) != ref[f]["words"]:
            held = sum(want.values())
            found.append(f"INCOMPLETE {f} the reference lists {ref[f]['words']} words but its word list holds {held}")
            continue
        if not comparable:
            continue
        scanned = (first["ocr"] or ref[f]["ocr"]) and (first["mime"].startswith("image/") or f.lower().endswith(".pdf"))
        grade = grade_document(
            f,
            ref,
            first,
            Lists(core, stable_counts(runs, f, "other"), stable_counts(runs, f, "numbers")),
            old=Lists(want, reference_other(a.reference, f), Counter()),
            base=lists_in(newer, f),
            ledger=ledger,
            read=functools.partial(oracle_of, a.root, f, twins, plain=plain),
            scan=functools.partial(readings.text, f) if scanned else None,
            office=office_of(a.root / f, functools.partial(readings.text, f)),
        )
        found += grade.found
        notes += grade.notes
        accepted += grade.accepted
        if grade.unread:
            unread.add(f)
        if grade.row and rows is not None:
            rows.append(grade.row)
        if same and not ref[f]["noise"]:
            notes += [f"GAINED {f} {w} x{core[w] - want[w]}" for w in sorted(core) if core[w] > want[w]]
    for f in sorted(f for f in set(ref) - set(everyone) if scope is None or f in scope):
        if (f, "*", ref[f]["words"], 0) in ledger:
            accepted.append(f"ACCEPTED {f} * {ref[f]['words']}->0 (ledger line)")
        else:
            found.append(f"STALE {f}")
            if rows is not None:
                rows.append(regression_row(f, ref, None, "removed", {}))
    return found, accepted, notes


def shrunk_shard(ref: dict[str, Record], slot: list[str], mine: list[str]) -> list[str]:
    """A shard that holds fewer than 90% of the reference documents of its slot lost documents from the corpus.

    Only a document that the reference lists counts as held, so a new document never stands in for a dropped one.
    With `--only` the slot holds the chosen documents alone, so the floor counts those.
    """
    want = sum(f in ref for f in slot)
    held = sum(f in ref for f in mine)
    if held * 100 < want * MIN_PERCENT:
        return [f"SHRUNK the shard holds {held} of the {want} reference documents of its slot; at least {MIN_PERCENT}%"]
    return []


def thin_output(ref: dict[str, Record] | None, mine: list[str], runs: list[dict[str, Record]]) -> list[str]:
    """Findings for a run whose documents read `ok` and hold no words, so it never becomes an empty reference.

    With a reference, the documents that held words there must still hold words (at least 90% of them), and together
    they must hold at least 90% of the reference's words. With no reference, or a reference that holds no words, at
    least half of the documents that read ok must hold a word.
    """
    now = {f: sum(stable_core(runs, f)[1].values()) for f in mine if stable_core(runs, f)[0]["status"] == "ok"}
    common = [f for f in now if ref is not None and f in ref and ref[f]["status"] == "ok"]
    before = sum(ref[f]["words"] for f in common) if ref is not None else 0
    if ref is not None and before:
        wordy_before = sum(ref[f]["words"] > 0 for f in common)
        wordy_now = sum(now[f] > 0 for f in common)
        total_now = sum(now[f] for f in common)
        found = []
        if wordy_now * 100 < wordy_before * MIN_PERCENT:
            found.append(f"EMPTY {wordy_now} of the {wordy_before} documents with words in the reference hold words")
        if total_now * 100 < before * MIN_PERCENT:
            found.append(f"THIN the documents of the reference hold {total_now} words, the reference holds {before}")
        return [f"{line}; at least {MIN_PERCENT}%" for line in found]
    wordy = sum(n > 0 for n in now.values())
    if wordy * 100 < len(now) * MIN_WORDY_PERCENT:
        return [f"EMPTY only {wordy} of {len(now)} documents that read ok hold words; at least {MIN_WORDY_PERCENT}%"]
    return []


def write_findings(
    a: argparse.Namespace, rows: list[Record], found: list[str], ok: list[str], *, words_graded: bool
) -> None:
    """`findings.json` beside the lists: what `report` files. A loss that the ledger accepts is in no row.

    `words_graded` is false when no word was compared (`word_comparability`): no row then says nothing about a word.
    """
    commit_file = a.reference / "commit.txt" if a.reference else None
    commit = commit_file.read_text(encoding="utf-8").strip() if commit_file and commit_file.exists() else None
    run_level = [{"kind": line.split()[0], "text": line} for line in found if line.split()[0] in RUN_KINDS]
    data = {
        "version": 1,
        "shard": a.shard,
        "reference": {"commit": commit},
        "scope": "only" if a.only else "all",
        "ok": ok,
        "words_graded": words_graded,
        "rows": sorted(({**r, "reference_commit": commit} for r in rows), key=lambda r: r["path"]),
        "run": run_level,
    }
    (a.out / FINDINGS).write_text(json.dumps(data), encoding="utf-8")


def require_reference_commit(folder: Path, expected: str) -> None:
    """Check both provenance records of a merged reference against its requested revision."""
    if not re.fullmatch(r"[a-f0-9]{40}", expected):
        sys.exit("--reference-commit requires a full 40-character lowercase Git commit")
    commit = folder / "commit.txt"
    manifest = (folder / "manifest.tsv").read_text(encoding="utf-8").splitlines()
    declared = [line for line in manifest if line.startswith("# commit ")]
    if (
        not commit.is_file()
        or commit.read_text(encoding="utf-8").strip() != expected
        or declared != [f"# commit {expected}"]
    ):
        sys.exit(f"the reference {folder} does not record the pinned commit {expected}")


def run_reference(a: argparse.Namespace, output_format: str) -> dict[str, Record] | None:
    if output_format == "markdown" and a.reference is not None and a.reference_commit is None:
        sys.exit("comparing Markdown with --reference requires --reference-commit")
    if a.reference and a.reference.resolve() == a.out.resolve():
        sys.exit(
            f"--out and --reference are the same folder ({a.out}); the run would overwrite the reference it compares"
        )
    ref = load_reference(a.reference)
    if ref is None and (a.require_reference or a.reference_commit is not None):
        sys.exit(f"no reference lists in {a.reference}; run the write task first, or restore the folder")
    if a.reference_commit is not None:
        require_reference_commit(a.reference, a.reference_commit)
    if ref is not None and (needed := missing_tool(a.reference, a.scan_limit)):
        sys.exit(needed)
    return ref


def cmd_run(a: argparse.Namespace) -> int:
    output_format = run_output_format(a.config, a.output_format)
    a.markdown = output_format == "markdown"
    default_ledger = DEFAULT_LEDGER if output_format == PLAIN_FORMAT else None
    ledger = read_ledger(a.ledger if a.ledger is not None else default_ledger)
    ref = run_reference(a, output_format)
    everyone = universe(a.root, tooling_rules(a.tooling))
    scope = {ln for ln in a.only.read_text(encoding="utf-8").split("\n") if ln} if a.only else None
    costs = {f: r["cost"] for f, r in (ref or {}).items()}
    # a reference document that left the corpus keeps its place in the split, so its leaving moves no other document
    # to another shard; the shard reads only the documents of its slot that are in the corpus today ~keep
    left = set(costs) - set(everyone)
    split = [f for f in [*everyone, *sorted(left)] if scope is None or f in scope]
    slot = shard_of(costs, split, a.shard) if a.shard else split
    mine = [f for f in slot if f not in left]
    gone = missing_files(a.root, mine)
    mine = [f for f in mine if f not in gone]
    if a.retry_timeout is None:
        a.retry_timeout = 2 * a.timeout
    readings = Readings(a.root, a.readings, a.out / READINGS_DIR, limit=a.scan_limit, language=a.ocr_language)
    readings.keep(mine)  # before the documents are read, so that a run that is stopped hands them on too ~keep
    passes = max(1, a.noise_passes)
    begun = time.monotonic()
    runs = [run_all(a, mine, ref, begun, passes - n - 1) for n in range(passes)]
    noisy = write_lists(a.out, mine, runs, gitlink(a.root), len(everyone), output_format=output_format)
    same_format = a.reference if ref is not None and reference_output_format(a.reference) == output_format else None
    report_order(same_format, a.out, mine)
    report_structure(same_format, runs, mine)
    rows: list[Record] = []
    found = [f"MISSING {f}" for f in gone]
    if scope is not None:
        found += [
            f"UNKNOWN {f} is in the --only file, and neither the corpus nor the reference holds it"
            for f in sorted(scope - {*everyone, *(ref or {})})
        ]
    reads = Counter(stable_core(runs, f)[0]["status"] for f in mine)
    print(f"READ ok={reads['ok']} error={reads['error']} timeout={reads['timeout']}")
    for f in sorted({f for run in runs for f, rec in run.items() if rec.get("recovered")}):
        print(f"RECOVERED {f}")  # a note, not a finding: the log shows which documents needed the second read ~keep
    # a broken extractor must never become the reference; a shard with no document reads nothing
    if not mine or reads["ok"] * 100 < len(mine) * MIN_PERCENT:
        found.append(f"UNREAD only {reads['ok']} of {len(mine)} documents read ok; at least {MIN_PERCENT}% must")
    found += thin_output(ref, mine, runs)
    if ref is not None:
        found += shrunk_shard(ref, slot, mine)
    unread: set[str] = set()
    if ref is None:
        print("NOREFERENCE no reference existed: the lists were written, nothing was compared")
    else:
        judged, accepted, notes = judge(
            ref,
            a,
            ledger,
            files=mine,
            everyone=everyone,
            runs=runs,
            readings=readings,
            unread=unread,
            scope=scope,
            rows=rows,
        )
        found += judged
        for line in (*notes, *accepted):
            print(line)
    if found:
        print("\n".join(found))
    # `report` takes a document that is in `ok` and has no row for a recovered one, and an unread scan is not that ~keep
    ok = sorted(f for f in mine if stable_core(runs, f)[0]["status"] == "ok" and f not in unread)
    write_findings(a, rows, found, ok, words_graded=ref is not None and word_comparability(a)[0])
    print(f"CHECKED {len(mine)} documents, {noisy} noisy, {len(found)} findings, lists in {a.out}")
    return 1 if found else 0


def cmd_readings(a: argparse.Namespace) -> int:
    """Read every scan, and the pictures of every Office file, that have no other reading. Keep what `--out` holds.

    A second call goes on where the first stopped. It reads a scan again when its bytes, the rules, the language or the
    version of Tesseract changed.
    """
    for tool, needed in (("pdftotext", PDFTOTEXT_HELP), ("tesseract", TESSERACT_HELP)):
        if shutil.which(tool) is None:
            sys.exit(needed)
    if importlib.util.find_spec("charset_normalizer") is None:
        sys.exit(DETECTOR_HELP)
    everyone = universe(a.root, tooling_rules(a.tooling))
    chosen = set(everyone)
    if a.only:
        chosen = {ln for ln in a.only.read_text(encoding="utf-8").split("\n") if ln}
        if unknown := sorted(chosen - set(everyone)):
            sys.exit(f"the corpus does not hold {len(unknown)} documents of the --only file, first {unknown[0]}")
    files = [f for f in everyone if f in chosen and f.rsplit(".", 1)[-1].lower() in SCAN_EXT | OFFICE_EXT]
    if gone := missing_files(a.root, files):
        sys.exit(f"{len(gone)} scans are not on the disk, first {sorted(gone)[0]}")
    files = [f for f in files if not is_office(a.root / f) or office_pictures(a.root / f)]
    twins = twins_of(everyone)
    readings = Readings(a.root, a.out, a.out, language=a.ocr_language)

    def read(rel: str) -> str | None:
        source, _ = oracle_of(a.root, rel, twins, plain=True)
        return readings.text(rel, renew=True).text if source == NO_READING else None

    with cf.ThreadPoolExecutor(max_workers=a.jobs) as pool:
        texts = [text for text in pool.map(read, files) if text is not None]
    empty = sum(not scan_words(text) for text in texts)
    print(f"READINGS {len(texts)} scans, {len(readings.read_now)} read now, {empty} with no text, in {a.out}")
    return 0


def cmd_merge(a: argparse.Namespace) -> int:
    """Join the lists of the shards into one folder: one manifest, the union of the word files, the commit.

    Nothing is written unless every part holds the rows its header declares, no document is in two parts, and the
    parts hold at least 90% of the documents of the corpus, so a cut-short shard never becomes the reference.
    """
    rows: list[str] = []
    owners: dict[str, Path] = {}
    pin = "unknown"
    sizes: set[int] = set()
    formats = {reference_output_format(part) for part in a.parts}
    if len(formats) != 1:
        sys.exit(f"the parts disagree on the output format: {sorted(map(str, formats))}")
    for part in a.parts:
        if (built := tokenizer_of(part / "manifest.tsv")) != TOKENIZER_VERSION:
            sys.exit(f"{part}: built by tokenizer {built}, this checker uses tokenizer {TOKENIZER_VERSION}")
        header: dict[str, int] = {}
        part_rows = []
        for line in (part / "manifest.tsv").read_text(encoding="utf-8").split("\n"):
            if (cells := manifest_cells(line)) is not None:
                part_rows.append(line)
                owners[cells[0]] = part
            elif line.startswith("# test_documents"):
                pin = line.split(" ", 2)[2]
            elif m := re.fullmatch(r"# (documents|universe) (\d+)", line):
                header[m[1]] = int(m[2])
        if header.get("documents") != len(part_rows) or "universe" not in header:
            sys.exit(f"{part}: the manifest holds {len(part_rows)} rows but its header declares {header}")
        rows += part_rows
        sizes.add(header["universe"])
    if len(sizes) != 1:
        sys.exit(f"the parts disagree on the number of documents of the corpus: {sorted(sizes)}")
    if len(owners) != len(rows):
        sys.exit("a document is listed by more than one part")
    total = sizes.pop()
    if not rows or len(rows) * 100 < total * MIN_PERCENT:
        sys.exit(f"the parts hold {len(rows)} of the {total} documents of the corpus; at least {MIN_PERCENT}% must")
    for lists in ("words", OTHER_DIR, NUMBERS_DIR, ORDER_DIR):
        for part in a.parts:
            if (part / lists).is_dir():
                shutil.copytree(part / lists, a.out / lists, dirs_exist_ok=True)
        for held in list((a.out / lists).rglob("*.tsv")):  # an earlier merge to the same folder may have left one
            if not any((part / lists / held.relative_to(a.out / lists)).is_file() for part in a.parts):
                held.unlink()
    a.out.mkdir(parents=True, exist_ok=True)
    grading = min(header_number(part, GRADING_LINE) for part in a.parts)
    head = [
        f"# commit {a.commit}",
        f"# tokenizer {TOKENIZER_VERSION}",
        f"# test_documents {pin}",
        WORDS_HEADER,
        f"# words-format {WORDS_FORMAT}",
        *([f"# grading {grading}"] if grading > 1 else []),
        *([f"# output-format {fmt}"] if (fmt := formats.pop()) else []),
    ]
    (a.out / "manifest.tsv").write_text("\n".join([*head, *sorted(rows)]) + "\n", encoding="utf-8")
    (a.out / "commit.txt").write_text(a.commit + "\n")
    join_structure(a.parts, a.out, owners=owners)
    print(f"MERGED {len(rows)} documents from {len(a.parts)} parts, commit {a.commit}")
    return 0


def cmd_since(a: argparse.Namespace) -> int:
    """Write the reference again, unchanged, with the lists of a red run beside it for the newer rules (`GRADING`).

    A red run publishes no reference, because the next run would then compare with the text that lost words. So a
    reference from before the newer rules would never get their lists while a loss is open. This keeps its words and its
    commit for the word rule, and puts the lists of the run in `since/`. It writes nothing when the reference has such
    lists, and nothing for a run that failed as a whole, lacks a shard, or compared with another reference.
    """
    if newer_base(a.reference):
        print(f"SKIP {a.reference} holds the lists of every rule")
        return 0
    data = [json.loads(f.read_text(encoding="utf-8")) for f in part_files(a.parts, FINDINGS)]
    shards = {d["shard"] for d in data}
    want = max([1, *(int(s.split("/")[1]) for s in shards if s)])
    commit = (a.reference / "commit.txt").read_text(encoding="utf-8").strip()
    whole = len(shards) == want and all(d["words_graded"] and not d["run"] for d in data)
    if not whole or {d["reference"]["commit"] for d in data} != {commit}:
        print(f"SKIP the run is not whole, or it compared with another reference than {commit}")
        return 0
    cmd_merge(argparse.Namespace(out=a.out / SINCE_DIR, commit=a.commit, parts=a.parts))
    top = os.fspath(a.reference)

    def optional(folder: str, names: list[str]) -> set[str]:
        return {STRUCTURE_DIR} & set(names) if os.fspath(folder) == top else set()

    shutil.copytree(a.reference, a.out, dirs_exist_ok=True, ignore=optional)
    join_structure([a.reference], a.out)
    print(f"KEPT the reference of {commit}, with the lists of {a.commit} in {SINCE_DIR}/")
    return 0


class GhError(RuntimeError):
    """A `gh api` call that failed; the text holds the command and its stderr."""


KIND_PHRASE = {
    "lost": ("loses words", "lose words"),
    "fails": ("now fails to read", "now fail to read"),
    "timeout": ("times out", "time out"),
    "removed": ("was removed", "were removed"),
    "repeated": ("prints text twice", "print text twice"),
}
EPIC_TITLE = "fix(ci): word regressions on main"
LEGACY_EPIC_TITLE = "bug(ci): word regressions on main"
# The labels of each issue kind, sent in the create call: the type and a severity (P1 wrong or degraded output,
# P2 tests and metadata). ~keep
FINDING_LABELS = ["bug", "testing", "P1"]
EPIC_LABELS = ["bug", "testing", "epic", "P2"]
# The title form of the validator of the issue template. A bot issue skips the validator, so `report` checks it. ~keep
TITLE_FORM = re.compile(r"^(bug|fix|feat|docs|chore|refactor|test|ci|perf|build)(\([a-z0-9._-]+\))?: .{8,}$")
# GitHub caps an issue body at 65,536 characters; the list of documents is cut to fit under this. ~keep
BODY_BUDGET = 58_000
STATE_MARK = re.compile(r"<!-- corpus-regression-state: (\S+) -->")


def encode_state(state: Record) -> str:
    return base64.b64encode(zlib.compress(json.dumps(state, sort_keys=True).encode())).decode()


def decode_state(body: str) -> Record:
    m = STATE_MARK.search(body)
    return json.loads(zlib.decompress(base64.b64decode(m[1]))) if m else {}


def title_scope(mime: str, paths: list[str]) -> str:
    """The most common file extension of the group; with none, the subtype of the MIME type."""
    exts = [p.rsplit(".", 1)[1].lower() for p in paths if "." in p.rsplit("/", 1)[-1]]
    label = max(set(exts), key=lambda e: (exts.count(e), e)) if exts else mime.partition("/")[2]
    return re.sub(r"[^a-z0-9._-]", "-", label.lower()) or "unknown"


MONTHS = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
]
# One summary issue for each day that files a regression. The reporter finds it by the day in its marker, never by
# its title, so a person may retitle it. ~keep
NIGHT_TITLE = "fix(ci): nightly corpus regressions of {day}"
# The marker names the day, the commit of the run that made the summary, and the id of that run. A summary of an older
# form has no run id. ~keep
NIGHT_MARK = re.compile(r"<!-- corpus-regression-night: (\d{4}-\d\d-\d\d) (\w+)(?: (\d+))? -->")
STILL_HEAD = "Still open from earlier nights:"
PARENT_URL = re.compile(r"/issues/(\d+)$")


def short_day(day: str) -> str:
    """`2026-12-17` as `17 Dec 2026`."""
    return f"{int(day[8:10])} {MONTHS[int(day[5:7]) - 1][:3]} {day[:4]}"


def day_month(day: str) -> str:
    """`2026-12-17` as `17 Dec`, for the body and the comments of a group, which sit by a commit."""
    return short_day(day)[:-5]


def night_day(issue: Record) -> str | None:
    """The day of a summary issue, from its marker, as `2026-12-17`; None for any other issue."""
    m = NIGHT_MARK.search(issue["body"])
    return m[1] if m else None


def parentless(issue: Record) -> bool:
    """Whether an issue has no parent. GitHub sends `parent_issue_url` as null or leaves the key out."""
    return not issue.get("parent_issue_url")


def commit_link(repo: str, sha: str) -> str:
    return f"[{sha[:7]}](https://github.com/{repo}/commit/{sha})"


def group_phrase(kinds: set[str], n: int) -> str:
    """The verb of a group title: `lose words` when every document lost words, else `regress`."""
    if len(kinds) == 1:
        return KIND_PHRASE[next(iter(kinds))][n != 1]
    return "regress" if n != 1 else "regresses"


def group_title(mime: str, docs: dict[str, str]) -> str:
    """`fix(pdf): 31 PDF documents lose words`: the format and the loss, never a commit. `docs` maps path to kind."""
    n = len(docs)
    scope = title_scope(mime, list(docs))
    noun = "document" if n == 1 else "documents"
    return f"fix({scope}): {n} {scope.upper()} {noun} {group_phrase(set(docs.values()), n)}"


def row_digest(r: Record) -> str:
    """The digest of what a row says about a document: only the counted words and a repeat move it."""
    flat = [r["path"], r["kind"], r["lost_real"], r["real_words"], *(["twice"] if r.get("twice") else [])]
    return hashlib.sha256(json.dumps(flat).encode()).hexdigest()[:16]


# The table shows this many documents, worst first; the rest are counted. The example words of a document: this many. ~keep
TABLE_ROWS = 10
EXAMPLE_WORDS = 5
NAMES_LISTED = 10


def back_of(rows: list[Record]) -> dict[str, list[list[Any]]]:
    """For each lost document, its words and the counts of each that mean the loss is back (`copies_back`). A document
    whose row does not give the counts of every lost word has none: a later run could not see each one come back.
    """
    return {
        r["path"]: r["back_at"] for r in rows if r["kind"] == "lost" and r["real_distinct"] <= len(r.get("back_at", []))
    }


def joined_targets(held: list[list[Any]] | None, new: list[list[Any]] | None) -> list[list[Any]] | None:
    """The targets (`back_of`) of a document that a run read in part: each one that the issue holds, and what the
    run adds. Of two targets for one word, the one that asks for more copies stays. None when one side has none:
    the rest alone would let the issue close too early.
    """
    if held is None or new is None:
        return None
    targets = {t[0]: t for t in held}
    for t in new:
        if t[0] not in targets or t[1] > targets[t[0]][1]:
            targets[t[0]] = t
    return list(targets.values())


def row_counts(r: Record) -> list[Any]:
    """What the table of the body keeps of a document: real words lost, example words, numbers lost, and a short
    digest of its word list, so that the table can find two documents that lost the same words.
    """
    same = hashlib.sha256(json.dumps(r["real_words"]).encode()).hexdigest()[:8]
    return [r["lost_real"], example_words(r["real_words"]), r["lost_numbers"], same]


def example_words(words: list[list[Any]]) -> list[str]:
    """The example words of a document, by count: words of 4 letters or more first, then shorter words, then numbers."""
    names = [w for w, _ in words]
    long = [w for w in names if not is_number(w) and len(w) >= 4]
    short = [w for w in names if not is_number(w) and len(w) < 4]
    return (long + short + [w for w in names if is_number(w)])[:EXAMPLE_WORDS]


def plural(n: int, one: str, many: str | None = None) -> str:
    return f"{n} {one if n == 1 else many or one + 's'}"


def word_list(words: list[list[Any]], distinct: int) -> str:
    """`Innovation ×2, the ×2, Action`: a word seen once has no count; the words that the row cut are counted."""
    if not words:
        return "none"
    shown = ", ".join(w if n == 1 else f"{w} ×{n}" for w, n in words)
    return shown + (f" and {distinct - len(words)} more" if distinct > len(words) else "")


def doc_line(r: Record) -> str:
    """The line of a document in the collapsed list of the body."""
    if r["kind"] != "lost":
        return f"- `{r['path']}`: {r['kind']}"
    twice = "; prints its text twice" if r.get("twice") else ""
    return f"- `{r['path']}`: real: {word_list(r['real_words'], r['real_distinct'])}{twice}"


def short_path(path: str, width: int = 44) -> str:
    """The path, with the middle of a long name cut out: `algebra_topology_…_math_deep.pdf`."""
    if len(path) <= width:
        return path
    keep = (width - 1) // 2
    return f"{path[:keep]}…{path[-(width - 1 - keep) :]}"


def names(paths: list[str]) -> str:
    """The names of documents in a sentence: the file name without its extension, else the path when two are alike."""
    stems = [p.rsplit("/", 1)[-1].rsplit(".", 1)[0] for p in paths]
    items = [s if stems.count(s) == 1 else p for s, p in zip(stems, paths, strict=True)]
    more = len(items) - NAMES_LISTED
    if more > 0:
        return ", ".join(items[:NAMES_LISTED]) + f" and {more} more"
    return items[0] if len(items) == 1 else f"{', '.join(items[:-1])} and {items[-1]}"


def code_span(text: str, *, cell: bool = False) -> str:
    """`text` as inline code that a backtick in it does not end; in a table `cell`, a `|` does not end the cell."""
    text = " ".join(text.splitlines())
    fence = "`"
    while fence in text:
        fence += "`"
    pad = " " if text.startswith("`") or text.endswith("`") else ""
    span = f"{fence}{pad}{text}{pad}{fence}"
    return span.replace("|", "\\|") if cell else span


def short_labels(paths: list[str]) -> dict[str, str]:
    """A short name for each path, no two alike: the file name, or the path when two files share a name, cut in the
    middle unless the cut would make two alike.
    """
    bases = Counter(p.rsplit("/", 1)[-1] for p in paths)
    named = {p: p.rsplit("/", 1)[-1] if bases[p.rsplit("/", 1)[-1]] == 1 else p for p in paths}
    shorts = Counter(short_path(n) for n in named.values())
    return {p: short_path(n) if shorts[short_path(n)] == 1 else n for p, n in named.items()}


def note_section(heading: str, items: list[tuple[Any, ...]], *, table: bool) -> list[str]:
    """One kind of change of a comment: its heading, and a table or a list of its documents, in the order of the first
    value of each item. An item is that value and then the cells of the table, or the line of the list. No document
    means no heading.
    """
    if not items:
        return []
    ordered = [item[2:] for item in sorted(items, key=lambda item: item[:2])]
    more = len(ordered) - NAMES_LISTED
    if table:
        rows = ["| Document | Before | Now |", "|---|---|---|"]
        rows += ["| " + " | ".join(cells) + " |" for cells in ordered[:NAMES_LISTED]]
        rows += [f"| … {more} more | | |"] if more > 0 else []
    else:
        rows = [f"- {line}" for (line,) in ordered[:NAMES_LISTED]]
        rows += [f"- … and {more} more"] if more > 0 else []
    return [f"### {heading}: {plural(len(items), 'document')}", "\n".join(rows)]


# the kinds of a document that the run did not read; a document of any other kind (`lost`, `repeated`) was read ~keep
UNREAD_NOW = {"fails": "fails to read", "timeout": "times out", "removed": "was removed"}
# What a run that read a document found on it. A later read that fails does not replace it. ~keep
GRADED_KINDS = ("lost", "repeated")


def verdict_of(
    lost_was: set[str],
    lost_now: set[str],
    more: int,
    *,
    gone: int,
    failed: int,
    compared: bool,
    alike: bool,
) -> str:
    """What the first line of the comment of a change says the run finds. `more` is the change of the words lost, and
    `alike` says that both runs read the same documents, so their numbers compare.
    """
    unread_phrase = f"{plural(failed, 'document')} that it could not read"
    if compared:
        verdict = f"{'more' if more > 0 else 'fewer' if more < 0 else 'the same number of'} lost words"
        if alike:
            if lost_was == lost_now:
                where = "the same document" if len(lost_now) == 1 else f"the same {len(lost_now)} documents"
            else:
                step = len(lost_now) - len(lost_was)
                where = f"{'more' if step > 0 else 'fewer' if step < 0 else 'as many'} documents"
            verdict += f" in {where}"
        if failed:
            verdict += f", and {unread_phrase}"
    else:
        parts = [f"{plural(gone, 'document')} with no lost word left"] if gone else []
        parts += [unread_phrase] if failed else []
        verdict = " and ".join(parts) or "a change"
    return verdict


def totals_table(
    columns: list[str], documents: tuple[int, int], words: tuple[int, int | str], *, compared: bool
) -> str:
    """The documents that lose words and the words lost, before and now; only now when nothing is compared."""
    rows = ["| | " + " | ".join(columns) + " |", "|---" * (len(columns) + 1) + "|"]
    for title, (before, after) in (("Documents that lose words", documents), ("Real words lost", words)):
        cells = [*([str(before)] if compared else []), f"**{after}**"]
        rows.append(f"| {title} | " + " | ".join(cells) + " |")
    return "\n".join(rows)


def twice_of(state: Record) -> set[str]:
    """The documents of a group that lose words and also print their text twice. One that only prints it twice has the
    kind `repeated`.
    """
    return set(state.get("twice", []))


def repeats_of(state: Record) -> set[str]:
    """Every document of a group that prints its text twice, with lost words or without."""
    return twice_of(state) | {p for p, kind in state["docs"].items() if kind == "repeated"}


def held_count(state: Record, path: str) -> int | None:
    """The real words that a document of a group lost, as its state records them; none when it records none."""
    held = state.get("counts", {}).get(path)
    return held[0] if held else None


def counts_key(state: Record) -> str:
    """A digest of the lost words that a state records for each document."""
    lost = {p: c[0] for p, c in state.get("counts", {}).items() if c}
    return hashlib.sha256(json.dumps(lost, sort_keys=True).encode()).hexdigest()[:12]


def counting_run(state: Record) -> str | None:
    """The run that counted the words of a state. An older reporter keeps the record and writes its own counts, so
    the record names a run only while the counts are the ones that it was written with.
    """
    commit, key = state.get("at") or (None, None)
    return commit if key == counts_key(state) else None


def comparison(old: Record, new: Record, *, graded: bool, read: set[str]) -> tuple[bool, set[str], set[str], set[str]]:
    """Whether the comment of a change compares the two runs, and the documents of its totals: those left out of
    both columns, those that lost words before and those that lose words now.

    The runs compare only when a document has a counted number in them: `graded` says that this run and the issue
    can hold one. A comparison leaves out a document that only one of the two runs read, and one that lost words and
    is not in `read`, the documents of this run. With no comparison, nothing is left out and there is no earlier
    column.
    """
    was, now = shown_kinds(old), shown_kinds(new)
    lost_now = {p for p, kind in now.items() if kind == "lost"}
    if not graded:
        return False, set(), set(), lost_now
    excluded = {p for p in was if (was[p] in UNREAD_NOW) != (now.get(p, "lost") in UNREAD_NOW)}
    lost_was = {p for p, kind in was.items() if kind == "lost"}
    excluded |= (lost_was | lost_now) - read
    uncounted = {p for p in lost_now if held_count(new, p) is None} | {
        p for p in lost_was if held_count(old, p) is None
    }
    if not (lost_was | lost_now) - excluded - uncounted:
        return False, set(), set(), lost_now
    return True, excluded, lost_was - excluded, lost_now - excluded


def counted_at(old: Record, new: Record, mine: list[Record], kept: list[str], commit: str) -> str | None:
    """The run that counted the words of a group that `commit` writes again; none when its counts are from two runs.

    A count that the run carries over, for a document that it did not read, is from an earlier run. The earlier name
    then stays only while the counts that the run did read are the same as before and no document left the group.
    A count that a failed read hides is carried over too: a later run can show it again.
    """
    was = shown_kinds(old)
    if not any(new["docs"][p] == "lost" and held_count(new, p) is not None for p in kept):
        return commit
    same = was.keys() <= new["docs"].keys() and all(
        was[r["path"]] == "lost" and held_count(old, r["path"]) == r["lost_real"] for r in mine if r["kind"] == "lost"
    )
    return counting_run(old) if same else None


def note_changes(
    old: Record,
    new: Record,
    gone: list[str],
    touched: set[str],
    *,
    read: set[str],
    label: dict[str, str],
    compared: bool,
) -> list[str]:
    """The sections of the comment of a change, one for each kind of change that has a document."""
    was, now = shown_kinds(old), shown_kinds(new)
    worse, better, same, again, unread, unknown, found, twice, once = [], [], [], [], [], [], [], [], []
    for p in gone:
        before = held_count(old, p) if was[p] == "lost" else None
        note = f" ({before} before)" if compared and before is not None else ""
        if compared and was[p] in UNREAD_NOW:
            note = " (could not be read before)"
        elif was[p] == "repeated":
            note = " (printed its text twice before)"
        found.append((-(before or 0), p, code_span(label[p]) + note))
    for p in touched - set(gone):
        before, after = held_count(old, p) if was[p] not in UNREAD_NOW else None, held_count(new, p)
        name = code_span(label[p], cell=True)
        ended = now[p] == "lost" and p in repeats_of(old) - repeats_of(new)
        if ended:
            once.append((-(after or 0), p, code_span(label[p]) + (f" ({after})" if after else "")))
        if now[p] == "repeated":
            twice.append((0, p, code_span(label[p]) + (f" ({before} lost words before)" if before else "")))
        elif now[p] != "lost":
            earlier = UNREAD_NOW.get(was[p]) or ("not recorded" if before is None else str(before))
            unread.append((0, p, name, earlier, UNREAD_NOW[now[p]]))
        elif p in twice_of(new) - twice_of(old):
            twice.append((0, p, code_span(label[p]) + f" (and loses {plural(after or 0, 'word')})"))
        elif was[p] in UNREAD_NOW:
            value = f"**{after}**" if p in read and after is not None else "not compared"
            again.append((-(after or 0), p, name, UNREAD_NOW[was[p]], value))
        elif not compared or before is None or after is None:
            unknown.append((-(after or 0), p, code_span(label[p]) + f" ({after} now)"))
        elif after > before:
            worse.append((-after, p, name, str(before), f"**{after}**"))
        elif after < before:
            better.append((-before, p, name, str(before), f"**{after}**"))
        elif not ended:
            same.append((-after, p, f"{code_span(label[p])} ({after})"))
    return [
        *note_section("Worse", worse, table=True),
        *note_section("Prints its text twice", twice, table=False),
        *note_section("Could not be read", unread, table=True),
        *note_section("Read again, and words are lost", again, table=True),
        *note_section("Better, but words are still lost", better, table=True),
        *note_section("No lost word left", found, table=False),
        *note_section("Same count, other words", same, table=False),
        *note_section("No longer prints its text twice", once, table=False),
        *note_section("Changed, with no earlier count", unknown, table=False),
    ]


def examples_cell(counts: list[Any] | None, kind: str) -> str:
    if counts is None:
        return "not read in this run"
    if kind != "lost":
        return KIND_PHRASE[kind][0]
    words = counts[1]
    if not words:
        return "none"
    return ("numbers " if all(is_number(w) for w in words) else "") + ", ".join(words)


def trend_sentence(trend: Record | None) -> str:
    """`The trend is better: 3 documents recovered at a1431fc (17 Dec).` The trend is that of the last change."""
    if not trend:
        return ""
    parts = []
    if trend["recovered"]:
        parts.append(f"{plural(trend['recovered'], 'document')} recovered")
    if trend["worse"]:
        parts.append(f"{trend['worse']} got worse")
    if trend["better"]:
        parts.append(f"{trend['better']} lost fewer words")
    good, bad = trend["recovered"] + trend["better"], trend["worse"]
    verdict = "mixed" if good and bad else "better" if good else "worse" if bad else "flat"
    what = ", ".join(parts) if parts else "no document changed in its total"
    return f" The trend is {verdict}: {what} at {trend['sha']} ({day_month(trend['day'])})."


DETAILS_OPEN = "<details><summary>Full word lists</summary>\n\n"
DETAILS_CLOSE = "\n\n</details>"


def listed_lines(body: str, paths: list[str]) -> dict[str, str]:
    """The lines that an earlier body lists for these documents; a document that the list cut has none."""
    listed = body.partition(DETAILS_OPEN)[2].partition(DETAILS_CLOSE)[0].split("\n")
    return {p: line for p in paths for line in listed if line.startswith(f"- `{p}`: ")}


def shown_kinds(state: Record) -> dict[str, str]:
    """The kind that an issue shows for each document. `docs` keeps `lost` or `repeated` for a document until a run
    grades it again; `unread` holds the failure of a later read beside it.
    """
    return {**state["docs"], **state.get("unread", {})}


def shown_counts(state: Record) -> list[list[Any]]:
    """The counts of the documents that an issue shows as lost."""
    return [c for p, k in shown_kinds(state).items() if k == "lost" and (c := state["counts"][p])]


def group_summary(a: argparse.Namespace, mime: str, state: Record) -> str:
    """The line of a group issue that tells a reader what broke, how much, since when, and which way it goes."""
    docs = shown_kinds(state)
    lost = [p for p, k in docs.items() if k == "lost"]
    counts = shown_counts(state)
    real, numbers = sum(c[0] for c in counts), sum(c[2] for c in counts)
    scope = title_scope(mime, list(docs))
    noun = f"{len(docs)} {scope.upper()} {'document' if len(docs) == 1 else 'documents'}"
    since = state["since"]
    verb = group_phrase(set(docs.values()), len(docs))
    text = f"**{noun} {verb} since {commit_link(a.repo, state['red'])} ({day_month(since)}).**"
    if lost:
        figures = f" ({plural(numbers, 'number')})" if numbers else ""
        text += f" {plural(real, 'real word')}{figures} {'is' if real == 1 else 'are'} lost."
    only = sum(k == "repeated" for k in docs.values())
    twice = only + len(twice_of(state).intersection(lost))
    if twice and only < len(docs):
        text += f" {plural(twice, 'document')} {KIND_PHRASE['repeated'][twice != 1]}."
    if len(lost) + only < len(docs):
        text += f" {plural(len(docs) - len(lost) - only, 'document')} no longer read."
    return text + trend_sentence(state.get("trend"))


def ranked(state: Record) -> list[str]:
    """The documents of a group, the one with the most real words lost first, then by path."""
    docs, counts = state["docs"], state["counts"]
    return sorted(docs, key=lambda p: (-(counts[p] or [0])[0], p))


def group_table(state: Record) -> str:
    docs, counts = shown_kinds(state), state["counts"]
    order = ranked(state)
    first: dict[str, str] = {}  # the digest of a word list, and the first document of the table that has it
    rows = ["| Document | Real words lost | Example real words |", "|---|---|---|"]
    for p in order[:TABLE_ROWS]:
        c = counts[p]
        lost = docs[p] == "lost" and c is not None
        example = examples_cell(c, docs[p])
        if lost and c[0]:
            other = first.setdefault(c[3], p)
            if other != p:
                example += f" (same as {short_path(other)})"
        cells = [f"`{p if len(order) == 1 else short_path(p)}`", str(c[0]) if lost else "-", example]
        rows.append("| " + " | ".join(cell.replace("|", "\\|") for cell in cells) + " |")
    if len(order) > TABLE_ROWS:
        rows.append(f"| … {len(order) - TABLE_ROWS} more | | |")
    return "\n".join(rows)


def fitted(state: Record) -> Record:
    """The state with the lost-word lists (`back`) of the largest documents left out until it takes at most half the
    budget of a body. A document left out cannot close its group after a rebaseline; a person closes it. The state names
    the documents that it leaves out (`cut`), so a later run does not write the same body again to add them back. A
    group too large for its counts keeps the example words of its top table rows and names the run artifacts for all.
    """
    if "back" not in state:
        return state
    full = state["back"]
    order = sorted(sorted(full, reverse=True), key=lambda p: len(full[p]))  # the largest last

    def trim_examples(candidate: Record) -> Record:
        counts = candidate.get("counts")
        if not counts:
            return candidate
        totals = sorted(counts, key=lambda p: (-((counts[p] or [0])[0]), p))
        shown = set(totals[:TABLE_ROWS])
        return {
            **candidate,
            "counts": {p: (c if p in shown or not c or len(c) < 2 else [c[0], [], *c[2:]]) for p, c in counts.items()},
        }

    def with_first(n: int) -> Record:
        back = {p: full[p] for p in order[:n]}
        cut = sorted(({*state.get("cut", []), *full} & state["docs"].keys()) - back.keys())
        return trim_examples({**state, "back": back, "cut": cut})

    # a search by halves: one try for each list took a minute for 300 lists of 1,000 words ~keep
    sizes = range(len(order) + 1)
    over = bisect.bisect_right(sizes, BODY_BUDGET // 2, key=lambda n: len(encode_state(with_first(n))))
    return with_first(max(0, over - 1))


def group_body(a: argparse.Namespace, mime: str, lines: dict[str, str], state: Record) -> str:
    """The body of a group issue, written again in place whenever the group changes.

    One summary line, a table of the worst documents, the full word lists in a collapsed block, and the steps to
    reproduce. The state names every document of the group; `lines` holds the line of each document that is listed.
    The list shrinks to fit the budget and counts the documents that it leaves out.
    """
    docs = len(state["docs"])
    listed = [lines[p] for p in sorted(lines)]
    count = state["between"]
    between = f"{count} commits are between the two" if isinstance(count, int) else "The commits between the two"
    ref, red = state["ref"], state["red"]
    start = f"{group_summary(a, mime, state)}\n\n{group_table(state)}\n\n"
    repro = (
        f"**To reproduce:** build the CLI at {commit_link(a.repo, red)}, then run "
        f"`xberg extract test_documents/{ranked(state)[0]} --config scripts/ci/corpus-baseline/config.json "
        f"--format json`.\n\n"
        f"The last commit without these losses is {commit_link(a.repo, ref)}. {between}: "
        f"https://github.com/{a.repo}/compare/{ref}...{red}. The run: {a.run_url}.\n"
    )
    state = fitted(state)
    tail = f"\n<!-- corpus-regression: {mime} {red} -->\n<!-- corpus-regression-state: {encode_state(state)} -->\n"
    for limit in range(len(listed), -1, -25):
        shown = listed[:limit]
        cut_list = docs > limit
        if cut_list:
            shown.append(f"- and {docs - limit} more documents")
        details = f"{DETAILS_OPEN}{chr(10).join(shown)}{DETAILS_CLOSE}\n\n" if shown else ""
        artifacts = (
            f"The full document list and word lists are in the run's `corpus-findings-part-*` artifacts: {a.run_url}.\n\n"
            if cut_list
            else ""
        )
        body = f"{start}{details}{artifacts}{repro}"
        if len(body) + len(tail) < BODY_BUDGET:
            return body + tail
    sys.exit("a group does not fit one issue body")


class Reporter:
    """Keeps the issues of one repository in step with the findings of one run, through `gh api`."""

    def __init__(
        self, a: argparse.Namespace, data: list[Record], *, push: bool = False, lists: list[Path] | None = None
    ) -> None:
        self.a = a
        self.lists = lists or []  # the folders of the shards: each holds the word lists of the run beside findings.json
        self.rows = [r for d in data for r in d["rows"]]
        self.ok = {p for d in data for p in d["ok"]}
        self.words_graded = all(d["words_graded"] for d in data)
        # A run over chosen documents (`scope: only`) only files new groups; whole runs change and close issues. ~keep
        self.partial = push or any(d.get("scope") == "only" for d in data)
        self.push = push
        self.checkpoint_issue = getattr(a, "checkpoint_issue", None)
        self.epic: Record | None = None
        self.opened: list[Record] = []
        self.newer_cache: dict[str, bool] = {}
        self.day = ""
        run = re.search(r"/runs/(\d+)", self.a.run_url)
        self.run_id = run[1] if run else ""
        self.nights: list[Record] = []  # the open summary issues, one for each day
        self.tonight: Record | None = None  # the summary issue of the day of this run
        self.created: Record | None = None  # the summary issue that this run created

    def call(self, method: str, path: str, payload: Record | None = None, *, paginate: bool = False) -> Any:
        cmd = ["gh", "api", "-X", method, f"repos/{self.a.repo}/{path}"]
        if paginate:
            cmd += ["--paginate", "--slurp"]
        if payload is not None:
            cmd += ["--input", "-"]
        stdin = json.dumps(payload) if payload is not None else None
        done = subprocess.run(cmd, input=stdin, capture_output=True, text=True, check=False)
        if done.returncode:
            raise GhError(f"gh {method} {path} failed: {done.stderr.strip()}")
        if method != "GET":
            time.sleep(self.a.pause)  # the secondary rate limit of GitHub asks for a pause between writes
        data = json.loads(done.stdout or "null")
        return [x for page in data for x in page] if paginate else data

    def open_issues(self, label: str, state: str = "open") -> list[Record]:
        found = self.call("GET", f"issues?state={state}&labels={label}&per_page=100", paginate=True)
        # GitHub sends `"body": null` for an issue that has no body
        return [{**i, "body": i.get("body") or ""} for i in found if "pull_request" not in i]

    def need_epic(self) -> Record:
        if self.epic is None:
            self.epic = self.call("POST", "issues", {"title": EPIC_TITLE, "body": "", "labels": EPIC_LABELS})
        return self.epic

    def run_day(self) -> str:
        """The UTC day on which the GitHub run was created, so a re-run keeps the day of its run.

        When the lookup fails, the day is that of the summary that this run made before, found by the run id in its
        marker. With no such summary the day is unknown: the report stops before it writes, and a later run of it
        files under the right day, where today could be the next day. A run URL with no run id has no such lookup, so
        its day is today.
        """
        run = None
        if self.run_id:
            try:
                run = self.call("GET", f"actions/runs/{self.run_id}")
            except GhError as err:
                marks = (NIGHT_MARK.search(n["body"]) for n in self.nights)
                made = next((m for m in marks if m and m[3] == self.run_id), None)
                if not made:
                    sys.exit(
                        f"the day of run {self.run_id} is unknown, so the report writes nothing; run it again: {err}"
                    )
                print(f"WARN the day of the run is unknown, so the report uses the day of its own summary: {err}")
                return made[1]
        created = run.get("created_at") if isinstance(run, dict) else None
        return str(created)[:10] if created else datetime.now(UTC).date().isoformat()

    def need_night(self) -> Record:
        """The summary issue of the day of this run; the first new issue of the day creates it under the root."""
        if self.tonight is None:
            title = NIGHT_TITLE.format(day=short_day(self.day))
            if not TITLE_FORM.match(title):
                sys.exit(f"the title does not follow the form of the issue template: {title}")
            run_id = f" {self.run_id}" if self.run_id else ""
            mark = f"<!-- corpus-regression-night: {self.day} {self.a.commit}{run_id} -->"
            # the end of the run rewrites the body once the sub-issues and the reference exist
            body = self.night_body(self.night_head(self.day, [], mark), [], mark)
            self.tonight = {
                **self.call("POST", "issues", {"title": title, "body": body, "labels": EPIC_LABELS}),
                "body": body,
            }
            self.created = self.tonight
            self.nights.append(self.tonight)
            self.attach(self.tonight, self.need_epic()["number"])
        return self.tonight

    def kids(self, number: int) -> list[Record]:
        found = self.call("GET", f"issues/{number}/sub_issues?per_page=100", paginate=True)
        return [{**k, "body": k.get("body") or ""} for k in found]

    def attach(self, issue: Record, parent: int) -> None:
        """Make the issue a sub-issue of `parent`. A failed attach keeps the issue filed; the next run attaches it."""
        try:
            try:
                self.call("POST", f"issues/{parent}/sub_issues", {"sub_issue_id": issue["id"]})
            except GhError as err:
                if "422" not in str(err):
                    raise
                # the parent is full: a closed sub-issue gives its place up, then the attach runs once more
                for kid in self.kids(parent):
                    if kid["state"] == "closed":
                        self.call("DELETE", f"issues/{parent}/sub_issue", {"sub_issue_id": kid["id"]})
                self.call("POST", f"issues/{parent}/sub_issues", {"sub_issue_id": issue["id"]})
        except GhError as err:
            print(f"WARN #{issue['number']} is filed but did not join #{parent}; the next run attaches it: {err}")

    def file(self, title: str, body: str) -> Record:
        if not TITLE_FORM.match(title):
            sys.exit(f"the title does not follow the form of the issue template: {title}")
        if self.checkpoint_issue is not None:
            return self.call("POST", "issues", {"title": title, "body": body, "labels": FINDING_LABELS})
        parent = self.need_night()["number"]  # the parent exists before its first child
        issue = self.call("POST", "issues", {"title": title, "body": body, "labels": FINDING_LABELS})
        self.attach(issue, parent)
        return issue

    def human_owned(self, issue: Record) -> bool:
        """Whether a person took the issue: it has an assignee, or a person reopened it after the report closed it."""
        if issue.get("assignees"):
            return True
        events = self.call("GET", f"issues/{issue['number']}/events?per_page=100", paginate=True)
        return any(e.get("event") == "reopened" for e in events)

    def close(self, issue: Record, text: str, reason: str) -> None:
        """Every close of the report passes here. An issue that a person owns stays open, with no comment."""
        if self.human_owned(issue):
            return
        self.call("POST", f"issues/{issue['number']}/comments", {"body": text})
        self.call("PATCH", f"issues/{issue['number']}", {"state": "closed", "state_reason": reason})

    def comment(self, issue: Record, text: str) -> None:
        self.call("POST", f"issues/{issue['number']}/comments", {"body": text})

    def filing_night(self, issue: Record) -> Record:
        """The summary that an issue belongs to: that of the day it was filed, else that of this run.

        A group records its filing day. An issue with no such day, or whose summary is gone, joins this run's summary.
        """
        day = decode_state(issue["body"]).get("night") if "<!-- corpus-regression: " in issue["body"] else None
        found = next((n for n in self.nights if night_day(n) == day), None) if day else None
        return found or self.need_night()

    def adopt_unattached(self, issues: list[Record]) -> None:
        """An issue with no parent, which a failed attach left, joins the summary of its day on the next run.

        An issue that has a parent keeps it, whichever issue that is, so no run moves a regression to another day.
        GitHub leaves `parent_issue_url` out of an issue with no parent, so a missing key means no parent.
        """
        for issue in issues:
            if parentless(issue):
                self.attach(issue, self.filing_night(issue)["number"])
        for night in self.nights:  # an open summary that a failed attach left joins the root
            # a closed one stays where it is: the root detached it on purpose when it was full
            if parentless(night) and night["state"] == "open":
                self.attach(night, self.need_epic()["number"])

    def earlier(self, issue: Record, day: str) -> bool:
        """Whether the issue was filed before `day`: its summary is of an earlier day, or its parent is no summary.

        An issue with no parent is not listed; the next run attaches it to the summary of its day.
        """
        m = PARENT_URL.search(issue.get("parent_issue_url") or "")
        if not m:
            return False
        parent = next((n for n in self.nights if n["number"] == int(m[1])), None)
        return parent is None or (night_day(parent) or "") < day

    def night_head(self, day: str, states: list[Record], mark: str) -> str:
        """The part of a summary that a run of its day writes: what was found, and the commits and run it read."""
        run = NIGHT_MARK.fullmatch(mark)
        sha = run[2] if run else self.a.commit
        found = (
            f"The corpus word check found new word regressions on main on {short_day(day)}. "
            "Each one is a sub-issue of this issue."
        )
        read = f"The nightly run ({self.a.run_url}) read main at commit {commit_link(self.a.repo, sha)}."
        refs = {s["ref"] for s in states if s.get("ref")}
        if len(refs) == 1:
            read += f" It compared the words with the reference at commit {commit_link(self.a.repo, refs.pop())}."
        return f"{found}\n\n{read}"

    def night_body(self, head: str, still: list[Record], mark: str) -> str:
        """A summary: its head, the open regressions of earlier nights as links, and the marker."""
        root = self.need_epic()["number"]
        parts = [head]
        if still:
            parts.append("\n".join([STILL_HEAD, "", *[f"- #{i['number']} {i['title']}" for i in still]]))
        parts.append(
            f"The open regressions of every night are on #{root}. This issue closes when all of its sub-issues are closed."
        )
        return "\n\n".join(parts) + f"\n\n{mark}\n"

    def refresh_nights(self, *, created_only: bool = False) -> None:
        """Keep the summary issues in step with their sub-issues.

        A whole run closes a summary of an earlier day that has no open sub-issue, and rewrites the list of every
        other open summary. A push, or a run that failed as a whole, rewrites only the summary that it created. No run
        changes a summary that a newer commit opened. ~keep
        """
        mine = self.created
        nights = [n for n in self.nights if n is mine] if created_only or self.partial else list(self.nights)
        nights = [n for n in nights if n.get("state") != "closed"]  # a summary that was closed stays as it is
        if not nights:
            return
        groups = [i for i in self.open_issues("bug,testing") if "<!-- corpus-regression: " in i["body"]]
        # a group that no summary holds yet, by the day it was filed: its summary stays open until it joins
        waiting = {decode_state(g["body"]).get("night") for g in groups if parentless(g)}
        for night in nights:
            mark = NIGHT_MARK.search(night["body"])
            day = mark[1]
            if night is not mine and self.newer_than_run(mark[2]):
                continue
            kids = self.kids(night["number"])
            done = all(k["state"] == "closed" for k in kids) and day not in waiting
            if night is not mine and day < self.day and done:
                self.close(night, "Every regression of this night is closed.", "completed")
                continue
            held = {k["number"] for k in kids}
            still = [g for g in groups if g["number"] not in held and self.earlier(g, day)]
            if night is mine:
                states = [decode_state(k["body"]) for k in kids if "<!-- corpus-regression: " in k["body"]]
                head = self.night_head(day, states, mark[0])
            else:
                head = night["body"].split("\n\n" + STILL_HEAD)[0].split("\n\nThe open regressions of every night")[0]
            body = self.night_body(head, still, mark[0])
            if body != night["body"]:
                self.call("PATCH", f"issues/{night['number']}", {"body": body})
                night["body"] = body

    def report_failure(self, failures: list[str], run_issues: list[Record]) -> None:
        """File each standalone failure once, or update the legacy run issue when its failure changes."""
        digest = hashlib.sha256("\n".join(sorted(failures)).encode()).hexdigest()[:16]
        text = "The word check run failed as a whole:\n\n" + "\n".join(f"- {f}" for f in failures)
        marker = f"<!-- corpus-regression-run: {self.a.commit} {digest} -->"
        matched = any(marker in issue["body"] for issue in run_issues)
        if self.checkpoint_issue is not None and not matched:
            closed = self.open_issues("bug,testing", "closed")
            if any(marker in issue["body"] for issue in closed):
                return
        if not run_issues or (self.checkpoint_issue is not None and not matched):
            title = f"fix(ci): the corpus word check failed on {short_day(self.day)}"
            run = f"The run ({self.a.run_url}) read main at commit {commit_link(self.a.repo, self.a.commit)}."
            self.file(title, f"{text}\n\n{run}\n\nRun: {self.a.run_url}\n{marker}\n")
        elif self.checkpoint_issue is None and f" {digest} -->" not in run_issues[0]["body"]:
            # A push never changes a run issue, and no report changes one that a newer commit filed. ~keep
            filed_at = re.search(r"corpus-regression-run: (\w+)", run_issues[0]["body"])[1]
            if not self.partial and not self.newer_than_run(filed_at):
                self.comment(run_issues[0], text)

    def update_group(self, issue: Record, state: Record, owner: dict[str, int], prev: str | None) -> None:
        """Close the group when no document has a counted lost word, or write its body again when a document changed.

        The rows hold counted words only, so the same grading files, updates and closes. A document that the run did
        not read keeps its last state and never counts as a change. The body is written in place and always shows the
        current state; the comment is a short note of what changed. A group filed before the grading has no `oracle`
        mark, so its body is written again in the new form with no comparison and no comment, unless a document
        recovered. A run that graded no word says nothing about a lost word, so it recovers only a document that did
        not read before. A failed read grades no word either: it goes into `unread`, and the lost words, their counts
        and their targets stay as the last graded read left them. The report before the grading wrote the failure over
        the lost words, so without the mark such a run recovers no document. A `partial` row names only the losses
        that the pages that were read prove. It takes no recorded target away, and it replaces the recorded words
        only when it names at least as many.
        """
        by_path = {r["path"]: r for r in self.rows}
        mine = [by_path[p] for p in by_path if owner.get(p) == issue["number"]]
        failed = {
            r["path"]: r["kind"] for r in mine if r["kind"] in UNREAD_NOW and state["docs"][r["path"]] in GRADED_KINDS
        }
        mine = [r for r in mine if r["path"] not in failed]
        # a run that could not read every page does not say that a repeat is gone ~keep
        still = {r["path"] for r in mine if r.get("repeat_open")} & repeats_of(state)
        mine = [{**r, "twice": True} if r["path"] in still else r for r in mine]
        legacy = "oracle" not in state
        held, cut = state.get("back", {}), state.get("cut", [])
        back = back_of(mine)
        partial = {r["path"] for r in mine if r.get("partial") and state["docs"][r["path"]] == "lost"}
        for p in partial:
            targets = joined_targets(held.get(p), back.pop(p, None))
            back |= {p: targets} if targets is not None else {}
        fewer = {
            r["path"] for r in mine if r["path"] in partial and r["lost_real"] < (held_count(state, r["path"]) or 0)
        }
        mine = [r for r in mine if r["path"] not in fewer]
        graded = {
            p
            for p, kind in state["docs"].items()
            if p in self.ok and (self.words_graded or (kind in UNREAD_NOW and not legacy))
        }
        gone = sorted(graded - by_path.keys())
        kept = sorted(p for p in state["docs"] if p not in gone and (p in failed or p in fewer or p not in by_path))
        was_unread = state.get("unread", {})
        unread = {p: kind for p, kind in was_unread.items() if p in kept and p not in self.ok and p not in fewer}
        unread |= failed
        before = {} if legacy else state["counts"]
        changed = [] if legacy else [r for r in mine if row_digest(r) != state["rows"].get(r["path"])]
        moved = set() if legacy else {p for p, _ in was_unread.items() ^ unread.items()} - set(gone)
        again = legacy and self.words_graded
        retarget = any(held.get(p) != targets for p, targets in back.items() if p not in cut)
        short = self.a.commit[:7]
        if not mine and not kept:
            low = prev or state["red"]
            link = f"https://github.com/{self.a.repo}/compare/{low}...{self.a.commit}"
            text = f"No lost word is left at {short}. The fix landed after {low[:7]} and up to {short}:"
            self.close(issue, f"{text} {link}", "completed")
        elif gone or changed or moved or again or retarget:
            docs = {**{p: state["docs"][p] for p in kept}, **{r["path"]: r["kind"] for r in mine}}
            counts = {p: before.get(p) for p in kept} | {r["path"]: row_counts(r) for r in mine}
            worse, better = [], []
            for r in changed:
                old = before.get(r["path"])
                now = row_counts(r)
                if old and now[0] > old[0]:
                    worse.append(r["path"])
                elif old and now[0] < old[0]:
                    better.append(r["path"])
            worse += [p for p in moved - {r["path"] for r in changed} if p in unread and p not in was_unread]
            trend = None
            if gone or changed or moved:
                trend = {
                    "sha": short,
                    "day": self.day,
                    "recovered": len(gone),
                    "worse": len(worse),
                    "better": len(better),
                }
            new = {**state, "docs": docs, "counts": counts, "trend": trend or state.get("trend"), "oracle": 1}
            new["unread"] = unread
            new["twice"] = sorted(twice_of(state).intersection(kept) | {r["path"] for r in mine if r.get("twice")})
            new["rows"] = {p: state["rows"][p] for p in kept if p in state["rows"]}
            new["rows"] |= {r["path"]: row_digest(r) for r in mine}
            new["back"] = {p: v for p, v in held.items() if p in kept} | back
            counted = counted_at(state, new, mine, kept, self.a.commit)
            new["at"] = [counted, counts_key(new)] if counted else None
            listed = {**listed_lines(issue["body"], kept), **{r["path"]: doc_line(r) for r in mine}}
            title = group_title(state["mime"], shown_kinds(new))
            # The comment comes first: a body that holds the change stops the next comment about it. ~keep
            if gone or changed or moved:
                touched = {r["path"] for r in changed} | moved
                read = {r["path"] for r in mine} | failed.keys()
                self.comment(issue, self.change_note(state, new, gone, touched, read, legacy=legacy))
            self.call(
                "PATCH",
                f"issues/{issue['number']}",
                {"title": title, "body": group_body(self.a, state["mime"], listed, new)},
            )

    def change_note(
        self,
        old: Record,
        new: Record,
        gone: list[str],
        touched: set[str],
        read: set[str],
        *,
        legacy: bool,
    ) -> str:
        """The comment of a change: the totals before and now, and the documents of each kind of change.

        `touched` are the documents that changed and `read` the ones that this run compared or failed to read. A group
        of the old form has no earlier counts, and a run that graded no word compared none: the comment then has no
        column of the earlier run and says nothing about more or fewer. The run that counted the earlier words (`at`)
        names that column and the link. When the issue records none, or it still lists a failed read, the column that
        it shows is not the one of a single run: it says `Before` and there is no link.
        """
        counted = counting_run(old)
        compared, excluded, lost_was, lost_now = comparison(
            old, new, graded=not legacy and self.words_graded, read=read | set(gone)
        )
        commit = self.a.commit
        low = counted if counted != commit and not old.get("unread") else None
        was, now = shown_kinds(old), shown_kinds(new)
        label = short_labels(sorted(was.keys() | now.keys()))
        newly_unread = [p for p in touched if was[p] in GRADED_KINDS and now.get(p, "lost") in UNREAD_NOW]
        uncounted = {p for p in lost_now if held_count(new, p) is None} | {
            p for p in lost_was if held_count(old, p) is None
        }
        words_now = sum(held_count(new, p) or 0 for p in lost_now - uncounted)
        words_was = sum(held_count(old, p) or 0 for p in lost_was - uncounted)

        finding = verdict_of(
            lost_was,
            lost_now,
            words_now - words_was,
            gone=len(gone),
            failed=len(newly_unread),
            compared=compared,
            alike=not excluded,
        )
        day = day_month(self.day)
        head = [f"{commit_link(self.a.repo, low) if low else 'Before'}"] if compared else []
        columns = [*head, f"{commit[:7]} ({day})"]
        documents = (len(lost_was), len(lost_now))
        unknown = not compared and lost_now <= uncounted
        totals = totals_table(columns, documents, (words_was, "unknown" if unknown else words_now), compared=compared)
        out = [f"**The nightly check of {commit_link(self.a.repo, commit)} ({day}) finds {finding}.**"]
        # with nothing compared and no document that loses words, a table would state zeros that no run counted ~keep
        out += [totals] if compared or lost_now else []
        # with nothing compared, the one column keeps the documents that this run did not read ~keep
        stale = 0 if compared else len(lost_now - read - set(self.ok))
        if stale:
            out.append(
                f"{plural(stale, 'document')} in the column {'was' if stale == 1 else 'were'} not read in this run "
                f"and {'keeps' if stale == 1 else 'keep'} what an earlier run found."
            )
        if compared and counted is None:
            out.append("The earlier counts can come from different runs.")
        if excluded:
            n = len(excluded)
            out.append(
                f"{plural(n, 'document')} {'was' if n == 1 else 'were'} not read in one of the two runs, so "
                f"{'it is' if n == 1 else 'they are'} in neither column."
            )
        if uncounted:
            n = len(uncounted)
            out.append(
                f"{plural(n, 'document')} {'has' if n == 1 else 'have'} no recorded count, so the word totals leave "
                f"{'it' if n == 1 else 'them'} out."
            )
        if low and compared:
            out.append(f"[Commits between the two runs](https://github.com/{self.a.repo}/compare/{low}...{commit})")
        out += note_changes(old, new, gone, touched, read=read, label=label, compared=compared)
        end = []
        if compared:
            rest = now.keys() - touched
            unchanged, skipped = len(rest & read), len(rest - read)
            if unchanged:
                end.append(f"The other {plural(unchanged, 'document')} did not change.")
            if skipped:
                were = "was" if skipped == 1 else "were"
                end.append(f"{plural(skipped, 'document')} {were} not compared in this run.")
        elif legacy:
            end.append("The earlier counts of this issue were not recorded, so this comment compares none.")
        elif not self.words_graded:
            end.append("This run compared no words.")
        else:
            end.append("No document has a count from both runs, so this comment compares none.")
        end.append("The issue text has the full word lists.")
        return "\n\n".join([*out, " ".join(end)])

    def open_groups(self, fresh: dict[str, list[Record]], ref: str) -> list[str]:
        """File one issue for each MIME type with a new regression, largest group first; return the types left over."""
        order = sorted(fresh.items(), key=lambda kv: (-len(kv[1]), kv[0]))
        limit = len(order) if self.checkpoint_issue is not None else self.a.limit
        for mime, group in order[:limit]:
            between, since = self.compare_info(ref, self.a.commit)
            state = {
                "mime": mime,
                "ref": ref,
                "red": self.a.commit,
                "between": between,
                "night": self.day,
                "since": since or self.day,
                "docs": {r["path"]: r["kind"] for r in group},
                "rows": {r["path"]: row_digest(r) for r in group},
                "counts": {r["path"]: row_counts(r) for r in group},
                "back": back_of(group),
                "twice": sorted(r["path"] for r in group if r.get("twice")),
                "trend": None,
                "oracle": 1,
            }
            state["at"] = [self.a.commit, counts_key(state)]
            title = group_title(mime, state["docs"])
            listed = {r["path"]: doc_line(r) for r in group}
            self.opened.append(self.file(title, group_body(self.a, mime, listed, state)))
        return sorted(m for m, _ in order[limit:])

    def group_state(self, body: str) -> Record:
        """The state of a group issue, with `since` filled in when an older reporter did not write it.

        Every reporter wrote `mime`, `ref`, `red`, `between`, `docs` and `rows`. The first form lacks `night`, `since`,
        `counts` and `trend`; the second lacks `since`. A group with no day is dated by the compare of its two commits,
        as a new group is; with no date there, by the day of this run. A group filed before the grading has no
        `oracle` mark, and its state stays as it was: that absence is how `update_group` knows to write the body again
        with no comparison. `rows` is read with a default that no reporter needed.
        """
        state = decode_state(body)
        since = state.get("since") or state.get("night") or self.compare_info(state["ref"], state["red"])[1]
        return {"rows": {}, **state, "since": since or self.day}

    def compare_info(self, low: str, high: str) -> tuple[Any, str | None]:
        """The number of commits between two commits, and the day of the newest one when the compare lists them all."""
        try:
            data = self.call("GET", f"compare/{low}...{high}")
        except GhError:
            return "unknown", None
        total, commits = data["total_commits"], data.get("commits") or []
        day = commits[-1]["commit"]["committer"]["date"][:10] if commits and len(commits) == total else None
        return total, day

    def refresh_epic(
        self, fresh: dict[str, list[Record]], left: list[str], applied: str | None, latest_epic: Record | None
    ) -> None:
        """Write the epic. `applied` is the last commit that a whole run applied; a push leaves it as it was."""
        if self.epic is None and not self.opened and not left:
            return
        groups = [i for i in self.open_issues("bug,testing") if "<!-- corpus-regression: " in i["body"]]
        lines = [f"- #{i['number']} {i['title']}" for i in groups]
        cap = f"limit of {self.a.limit} new issues for a run"
        overflow: dict[str, str] = {}
        if self.partial:
            # Partial results cannot establish that an existing overflow entry is complete or resolved. ~keep
            for epic in (latest_epic, self.epic):
                if epic is None:
                    continue
                for line in epic["body"].splitlines():
                    match = re.fullmatch(
                        r"- not filed yet [(]limit of [0-9]+ new issues for a run[)]: (.+), [0-9]+ documents", line
                    )
                    if match:
                        overflow.setdefault(match[1], line)
        for mime in left:
            overflow.setdefault(mime, f"- not filed yet ({cap}): {mime}, {len(fresh[mime])} documents")
        lines.extend(overflow.values())
        body = "Open word regressions of main.\n\n" + "\n".join(lines) + "\n"
        if applied:
            body += f"\nLast checked: {applied[:7]}\n<!-- corpus-regression-epic: last {applied} -->\n"
        parent = self.need_epic()
        if parent["body"] != body:
            self.call("PATCH", f"issues/{parent['number']}", {"body": body})

    def descends_from(self, last: str) -> bool:
        """Whether this run's commit is the last applied commit or one after it, by the graph of the repository.

        Two runs of main reach the report in any order, so a run that finished late must not undo a newer one.
        A failed lookup stops the report with no write, because the order is then unknown.
        """
        return self.call("GET", f"compare/{last}...{self.a.commit}")["status"] in ("ahead", "identical")

    def newer_than_run(self, sha: str) -> bool:
        """Whether the commit is after the commit of this run, by the graph of the repository."""
        if sha not in self.newer_cache:
            self.newer_cache[sha] = self.call("GET", f"compare/{self.a.commit}...{sha}")["status"] == "ahead"
        return self.newer_cache[sha]

    def run_words(self, path: str) -> tuple[Counter[str], Counter[str]] | None:
        """The words and numbers that this run read for a document, and the other readings of its hyphens, from the
        lists beside the findings; none when the run did not read it, or graded no word because its words do not compare.
        """
        held = [folder for folder in self.lists if (folder / "words" / (path + ".tsv")).is_file()]
        if path not in self.ok or not held or not self.words_graded:
            return None
        return reference_words(held[0], path) + reference_numbers(held[0], path), reference_other(held[0], path)

    def grade_back(self, state: Record) -> tuple[list[str], list[str], list[str]]:
        """The documents of a group whose lost words are all back in this run, those that still lose one, and those
        that this run cannot grade: not read, or a group that recorded no lost word list for the document. In a group
        filed before the grading, a failed read may have replaced the lost words, so a read alone brings nothing back.
        A document that printed its text twice cannot be graded either: the new reference can hold the text twice too.
        """
        back, still, unknown = [], [], []
        for path, kind in sorted(state["docs"].items()):
            targets = state.get("back", {}).get(path)
            if kind == "repeated" or path in twice_of(state):
                unknown.append(path)
            elif kind != "lost" and path not in self.ok:
                still.append(path)
            elif kind != "lost":
                (back if "oracle" in state else unknown).append(path)
            elif targets is None or (now := self.run_words(path)) is None:
                unknown.append(path)
            elif all(missing_copies(w, target, now) <= 0 for w, *target in targets):
                back.append(path)
            else:
                still.append(path)
        return back, still, unknown

    def regrade(self, issue: Record, state: Record, ref: str) -> None:
        """Grade a group after a rebaseline replaced its reference.

        The new reference holds the words of a later build, so it no longer shows the loss. The group closes only
        when every document holds each of its lost words again in this run, as many times as the group recorded. Else
        a comment gives the result, once for each result, and the group stays open for a person to close. A group
        filed before the grading recorded no such counts, so its comment says that only a person closes it.
        """
        back, still, unknown = self.grade_back(state)
        short, old = self.a.commit[:7], str(state.get("ref"))[:7]
        head = f"The reference changed to {ref[:7]}, so the check no longer compares with {old}."
        if not still and not unknown:
            self.close(issue, f"{head} At {short} every lost word is back in each document.", "completed")
            return
        parts = [f"{head} At {short} ({day_month(self.day)}):"]
        if back:
            parts.append(f"{plural(len(back), 'document')} {'has' if len(back) == 1 else 'have'} every lost word back:")
            parts.append(f"{names(back)}.")
        if still:
            parts.append(f"{plural(len(still), 'document')} still {'loses' if len(still) == 1 else 'lose'} words:")
            parts.append(f"{names(still)}.")
        if unknown:
            parts.append(f"{plural(len(unknown), 'document')} cannot be graded: {names(unknown)}.")
        if "oracle" in state:
            parts.append("The issue stays open until every lost word is back, or until a person closes it.")
        else:
            parts.append("An earlier version of the check filed this issue and did not record how many copies of each")
            parts.append("word were lost, so no run can show that every lost word is back.")
            parts.append("The issue stays open until a person closes it.")
        digest = hashlib.sha256(json.dumps([ref, back, still, unknown]).encode()).hexdigest()[:16]
        if state.get("regraded") == digest:
            return
        new = {**state, "regraded": digest}
        mark = f"<!-- corpus-regression-state: {encode_state(new)} -->"
        body = STATE_MARK.sub(lambda _: mark, issue["body"])
        # The comment comes first: the digest stops the next one, so it must not stand for a comment that failed. ~keep
        self.comment(issue, " ".join(parts))
        self.call("PATCH", f"issues/{issue['number']}", {"body": body})

    def closed_since(self, ref: str) -> dict[tuple[str, str], int]:
        """The documents of each group that closed after the checked commit was made: path and row digest to the issue.

        A run can take hours. A fix that merges in that time closes the issue, and this run still finds the loss,
        because its commit is older than the fix. GitHub closes the issue a few seconds after it makes the merge commit,
        so the time alone does not say that the commit lacks the fix. When main had no newer commit than the checked one
        at the closing, this run holds everything that could have closed the issue, and the loss is filed.
        """
        try:
            made = self.call("GET", f"commits/{self.a.commit}")["commit"]["committer"]["date"]
        except GhError as err:
            print(f"WARN the date of {self.a.commit[:7]} is unknown, so the report files each loss: {err}")
            return {}
        found: dict[tuple[str, str], int] = {}
        for issue in self.open_issues("bug,testing", f"closed&since={made}"):
            # GitHub lists by the last update, so an issue that closed before the commit can be in the list ~keep
            if "<!-- corpus-regression: " not in issue["body"] or issue["closed_at"] <= made:
                continue
            state = decode_state(issue["body"])
            if state.get("ref") != ref:
                continue
            try:
                newest = self.call("GET", f"commits?sha=main&until={issue['closed_at']}&per_page=1")[0]["sha"]
            except GhError as err:
                at = f"the commit at the closing of #{issue['number']}"
                print(f"WARN {at} is unknown, so the report files its losses: {err}")
                continue
            if newest != self.a.commit:
                found |= dict.fromkeys(state.get("rows", {}).items(), issue["number"])
        return found

    def sync(self, failures: list[str], ref: str) -> None:
        listing = self.open_issues("bug,testing")
        groups = [i for i in listing if "<!-- corpus-regression: " in i["body"]]
        run_issues = [i for i in listing if "<!-- corpus-regression-run: " in i["body"]]
        labelled = self.open_issues("epic")
        epics = [i for i in labelled if i["title"] in (EPIC_TITLE, LEGACY_EPIC_TITLE)]
        checkpoint = None
        if self.checkpoint_issue is not None:
            checkpoint = self.call("GET", f"issues/{self.checkpoint_issue}")
            checkpoint = {**checkpoint, "body": checkpoint.get("body") or ""}
            if not re.search(r"<!-- corpus-regression-epic: last (\w+) -->", checkpoint["body"]):
                raise GhError(f"checkpoint #{self.checkpoint_issue} has no applied commit marker")
            # A reverted reporter may have advanced an open legacy tracker after the checkpoint. ~keep
            epics.append(checkpoint)
        else:
            # Prefer the original umbrella even if a newer duplicate was updated more recently.
            self.epic = min(epics, key=lambda issue: issue["number"], default=None)
        applied, latest_epic = None, None
        commits = {}
        for epic in sorted(epics, key=lambda issue: issue["number"]):
            if marker := re.search(r"<!-- corpus-regression-epic: last (\w+) -->", epic["body"]):
                commits.setdefault(marker[1], epic)
        for commit, epic in commits.items():
            if not self.descends_from(commit):
                print(f"SKIP {self.a.commit[:7]} is older than {commit[:7]}, which the issues already follow")
                return
            if applied is None:
                applied, latest_epic = commit, epic
                continue
            status = self.call("GET", f"compare/{applied}...{commit}")["status"]
            if status == "ahead":
                applied, latest_epic = commit, epic
            elif status not in ("behind", "identical"):
                raise GhError(f"cannot order corpus regression markers {applied[:7]} and {commit[:7]}")
        # one summary for each day: every run of the day, push or nightly, re-run or not, uses the same one ~keep
        # A closed summary still names its day and its run, so a later report of that day finds it and makes no second. ~keep
        if self.checkpoint_issue is None:
            self.nights = [i for i in self.open_issues("epic", "all") if night_day(i)]
        self.day = self.run_day()
        if self.checkpoint_issue is None:
            self.tonight = next((i for i in self.nights if night_day(i) == self.day), None)
            self.adopt_unattached([*groups, *run_issues])
        if failures:
            self.report_failure(failures, run_issues)
            if self.checkpoint_issue is None:
                self.refresh_nights(created_only=True)
            return
        # Whole runs reach this point in commit order, by the marker; a push does not. So a push files only the groups
        # that no open issue holds, and no run changes an issue that a newer commit filed. ~keep
        for issue in [] if self.partial else run_issues:
            if not self.newer_than_run(re.search(r"corpus-regression-run: (\w+)", issue["body"])[1]):
                self.close(issue, f"The run at {self.a.commit[:7]} is whole again.", "completed")
        active, held = [], []
        for issue in groups:
            state = self.group_state(issue["body"])
            if self.partial or self.newer_than_run(state["red"]):
                held.append(state)
            elif state.get("ref") == ref:
                active.append((issue, state))
            else:  # the reference was replaced: the words of this run, not the new reference, decide ~keep
                self.regrade(issue, state, ref)
        owner = {p: i["number"] for i, s in active for p in s["docs"]}
        for issue, state in active:
            self.update_group(issue, state, owner, applied)
        taken = owner.keys() | {p for s in held for p in s["docs"]}
        fresh: dict[str, list[Record]] = {}
        new = [r for r in self.rows if r["path"] not in taken]
        closed = self.closed_since(ref) if new else {}
        for r in new:
            if number := closed.get((r["path"], row_digest(r))):
                print(f"SKIP {r['path']}: #{number} held the same loss and closed after {self.a.commit[:7]} was made")
            else:
                fresh.setdefault(r["mime"] or NO_MIME, []).append(r)
        left = self.open_groups(fresh, ref)
        if checkpoint is not None:
            body = checkpoint["body"]
            if not self.partial:
                # The historical tracker remains intact; only its ordering marker advances. ~keep
                body = re.sub(
                    r"<!-- corpus-regression-epic: last \w+ -->",
                    lambda _: f"<!-- corpus-regression-epic: last {self.a.commit} -->",
                    body,
                    count=1,
                )
            if body != checkpoint["body"]:
                self.call("PATCH", f"issues/{self.checkpoint_issue}", {"body": body})
            return
        self.refresh_epic(fresh, left, applied if self.partial else self.a.commit, latest_epic)
        self.refresh_nights()


def part_files(parts: list[Path], name: str) -> list[Path]:
    """The files called `name` among the parts, each once: a folder holds it, and a part can be the file itself."""
    named = (p if p.is_file() else p / name for p in parts)
    return list(dict.fromkeys(f for f in named if f.name == name and f.is_file()))


def unread_shards(files: list[Path], written: set[str | None]) -> list[str]:
    """The shards that recorded a skipped or cancelled read step and wrote no findings, as `I/N`, in order.

    A line of `read-outcome.txt` is the name of the shard, a space and the outcome of its read step. A line of any
    other form is ignored.
    """
    pattern = re.compile(r"(\d+/\d+) (skipped|cancelled)")
    lines = (line.strip() for f in files for line in f.read_text(encoding="utf-8").splitlines())
    found = (m.group(1) for m in map(pattern.fullmatch, lines) if m)
    return sorted({s for s in found if s not in written})


def missing_shard_failures(a: argparse.Namespace, data: list[dict], want: int, outcomes: list[Path]) -> list[str]:
    """What the run issue says when a shard wrote no findings and neither the tests nor the build failed.

    A shard whose read step was skipped or cancelled is named from its own `read-outcome.txt`; any other lost shard is
    counted. `--read-outcome` serves a run with no outcome file, as a push run is. ~keep
    """
    unread = unread_shards(outcomes, {d["shard"] for d in data})
    failures = [f"the documents of shard {s} were not read, see {a.run_url}" for s in unread]
    if not outcomes and a.read_outcome in ("skipped", "cancelled") and not data:
        failures.append(f"the documents were not read, see {a.run_url}")
    elif len(data) + len(unread) < want:
        failures.append(f"only {len(data)} of {want} shards wrote findings")
    return failures


def cmd_report(a: argparse.Namespace) -> int:
    """File, update and close the issues of the word regressions that the findings of the shards name.

    Only a nightly, a manual or a post-push run on main files anything. A manual run counts as a nightly run, because
    it is a complete run that compares with the reference, unless it rebaselines: a rebaseline run compares nothing,
    so it files nothing. Only a complete run reconciles the issues; a push run only adds. The shards of the run, whole,
    are the ones that wrote `findings.json`; a run that lacks a shard, reads nothing or compares with two references
    fails as a whole.
    """
    on_main = os.environ.get("GITHUB_REF") == "refs/heads/main"
    event = os.environ.get("GITHUB_EVENT_NAME")
    rebaseline = os.environ.get("REBASELINE") == "true"
    if event not in ("schedule", "workflow_dispatch", "push") or not on_main:
        print("SKIP the report files only for a nightly, manual or post-push run on main")
        return 0
    if event == "workflow_dispatch" and rebaseline:
        print("SKIP a rebaseline run compares nothing, so it files nothing")
        return 0
    if not os.environ.get("GH_TOKEN"):
        sys.exit("GH_TOKEN is not set; the report writes issues with the token of the workflow")
    # download-artifact keeps one folder for each artifact, except when the pattern matches a single artifact: it then
    # unpacks the artifact straight into `parts`, so the glob `parts/*` names each file itself, beside the word
    # lists of the shard. ~keep
    files = part_files(a.parts, FINDINGS)
    data = [json.loads(f.read_text(encoding="utf-8")) for f in files]
    refs = {d["reference"]["commit"] for d in data}
    failures = list(dict.fromkeys(f["text"] for d in data for f in d["run"]))  # shards can share a finding
    want = max([a.expect, *[int(d["shard"].split("/")[1]) for d in data if d["shard"]]])
    if len(data) < want:
        # The workflow reports how the test job, the build step and the read step ended. A run that stopped before
        # it read one document wrote no findings, and the count of shards would hide the step that failed. ~keep
        if a.test_outcome == "failure":
            failures.append(f"the tests of the word check failed, see {a.run_url}")
        elif a.build_outcome == "failure":
            failures.append(f"the CLI did not build, see {a.run_url}")
        else:
            failures.extend(missing_shard_failures(a, data, want, part_files(a.parts, "read-outcome.txt")))
    if len(refs) > 1:
        failures.append("the shards compared with different references")
    if not failures and refs == {None}:  # a run that failed as a whole files its failure, whatever the survivors hold
        print("SKIP no reference: nothing was compared")
        return 0
    try:
        lists = [f.parent for f in files]
        reporter = Reporter(a, data, push=event == "push", lists=lists)
        reporter.sync(failures, "" if failures else refs.pop())
        if a.checkpoint_issue is not None and (summary := os.environ.get("GITHUB_STEP_SUMMARY")):
            with Path(summary).open("a", encoding="utf-8") as out:
                out.write(
                    f"## Corpus word report\n\nRevision: `{a.commit}`\n\n"
                    f"Finding rows: {len(reporter.rows)} · New format issues: {len(reporter.opened)} · "
                    f"Run failures: {len(failures)}\n"
                )
    except GhError as err:
        sys.exit(str(err))
    return 0


def parser() -> argparse.ArgumentParser:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    s = sub.add_parser("run")
    s.add_argument("--exe", required=True)
    s.add_argument("--root", required=True, type=Path, help="the test_documents folder")
    s.add_argument("--out", required=True, type=Path, help="the folder that receives the new lists")
    s.add_argument("--reference", type=Path, help="the lists of the last good run; none: write only")
    s.add_argument("--require-reference", action="store_true", help="end the run at once when no reference lists exist")
    s.add_argument("--reference-commit", help="full Git commit recorded in a merged reference")
    s.add_argument("--ledger", help="intended losses (the shipped ledger applies to Plain only)")
    s.add_argument("--config", type=Path, default=HERE / "corpus-baseline" / "config.json")
    s.add_argument("--output-format", choices=("plain", "markdown"), help="override the config's output format")
    s.add_argument("--tooling", type=Path, default=HERE / "corpus-baseline" / "tooling.json")
    s.add_argument("--jobs", type=int, default=4)
    s.add_argument("--timeout", type=float, default=900)
    s.add_argument("--retry-timeout", type=float, help="timeout of the second read; default 2 x --timeout")
    s.add_argument("--retry-budget", type=float, default=1800, help="seconds for the second reads of one pass")
    s.add_argument("--time-limit", type=float, help="seconds for all passes; the second reads keep the passes to come")
    s.add_argument("--readings", type=Path, help="the readings of scans that an earlier run or `readings` wrote")
    s.add_argument("--scan-limit", type=float, help="seconds for all scans that Tesseract reads; 0 reads none")
    s.add_argument("--ocr-language", default=OCR_LANGUAGE, help="the languages of Tesseract, for example eng+deu")
    s.add_argument("--shard", help="I/N: this process reads shard I of N")
    s.add_argument("--noise-passes", type=int, default=2)
    s.add_argument("--only", type=Path, help="a file with one document path on each line: read and compare only these")
    t = sub.add_parser("readings")
    t.add_argument("--root", required=True, type=Path, help="the test_documents folder")
    t.add_argument("--out", required=True, type=Path, help="the folder that keeps the readings")
    t.add_argument("--only", type=Path, help="a file with one document path on each line: read only these")
    t.add_argument("--tooling", type=Path, default=HERE / "corpus-baseline" / "tooling.json")
    t.add_argument("--jobs", type=int, default=4)
    t.add_argument("--ocr-language", default=OCR_LANGUAGE, help="the languages of Tesseract, for example eng+deu")
    m = sub.add_parser("merge")
    m.add_argument("--out", required=True, type=Path)
    m.add_argument("--commit", required=True)
    m.add_argument("parts", nargs="+", type=Path)
    n = sub.add_parser("since")
    n.add_argument("--reference", required=True, type=Path, help="the reference that the run compared with")
    n.add_argument("--out", required=True, type=Path, help="the folder that receives the reference and the new lists")
    n.add_argument("--commit", required=True, help="the commit of the run")
    n.add_argument("parts", nargs="+", type=Path, help="the folders that hold the lists and findings of the shards")
    r = sub.add_parser("report")
    r.add_argument("--repo", required=True, help="OWNER/NAME of the repository that receives the issues")
    r.add_argument("--commit", required=True, help="the commit of this run")
    r.add_argument("--run-url", required=True)
    r.add_argument(
        "--checkpoint-issue", type=int, help="use this issue only for the applied commit marker; file standalone issues"
    )
    r.add_argument(
        "--limit",
        type=int,
        default=10,
        help="maximum new issues in legacy tracker mode (standalone checkpoint mode files all groups)",
    )
    r.add_argument("--pause", type=float, default=1.0, help="seconds between two writes")
    r.add_argument("--expect", type=int, default=1, help="the shards that the run holds; fewer is a failed run")
    outcomes = "success, failure, skipped or cancelled"
    r.add_argument("--build-outcome", default="", help=f"how the job or step that builds the CLI ended: {outcomes}")
    r.add_argument("--read-outcome", default="", help=f"how the step that reads the documents ended: {outcomes}")
    r.add_argument("--test-outcome", default="", help=f"how the job that tests the word check ended: {outcomes}")
    r.add_argument("parts", nargs="*", type=Path, help="the folders that hold findings.json")
    return ap


def main() -> None:
    a = parser().parse_args()
    commands = {"run": cmd_run, "readings": cmd_readings, "merge": cmd_merge, "since": cmd_since, "report": cmd_report}
    sys.exit(commands[a.cmd](a))


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Whole-document word check of every test document. Standard library, and wordfreq for `run`.

  corpus-baseline.py run --exe E --root TD --out DIR [--reference DIR [--require-reference]] [--shard I/N] [--only F]
                         [--ledger F] [--jobs N] [--timeout S] [--retry-timeout S] [--retry-budget S] [--time-limit S]
  corpus-baseline.py merge --out DIR --commit SHA PART...
  corpus-baseline.py report --repo O/N --commit SHA --run-url URL [--limit N] [--pause S] [--expect N]
                            [--build-outcome O] [--read-outcome O] [--test-outcome O] DIR...

A document is one test file read whole. Its text reduces to a word multiset: NFC text, runs of unicode word
characters, no case folding. `run` reads the documents and writes their word lists to `--out`: `manifest.tsv`
(`path status words ocr noise cost_s mime`) and one `words/<path>.tsv` (`count<TAB>word`, sorted) per readable
document. `mime` is the MIME type the CLI detected, `-` when the document did not read. A manifest written before
that cell existed has six cells and still loads. `--only F` reads and compares the documents that the lines of the
file F name and no others: the floors count those documents, and a lost word of any other document is not read.
A name in F that neither the corpus nor the reference holds fails the run.
After each pass over the documents, every document that did not read `ok` is read again, alone, with `--retry-timeout`
(default twice `--timeout`) and within `--retry-budget` seconds (default 1800) for that pass. A document that the
reference lists as failed is not read again. The second read waives no lost word and no changed read status.
With `--time-limit` (default none: the limit is opt-in) a retry phase also leaves the time that the passes still to
read need, each taken as long as the main read just done, so the main reads and the retry phases stay under the limit.
With `--reference` (the lists of an earlier run) it also compares the new lists with those. A lost word, a document that
read `ok` before and does not now, and a missing document fail the run; a gained word, a document that reads now and a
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
run on main, and needs `GH_TOKEN` and the `gh` CLI. A row counts the real words and the noise tokens that a document
lost apart (`is_noise`, with the word lists of the wordfreq package). The issue format is in scripts/ci/README.md.
"""

from __future__ import annotations

import argparse
import base64
import concurrent.futures as cf
import fnmatch
import functools
import hashlib
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unicodedata
import zlib
from collections import Counter
from collections.abc import Callable
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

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
RUN_KINDS = ("UNREAD", "EMPTY", "THIN", "SHRUNK", "MISSING", "INCOMPLETE")
# The lost words that a row of findings.json lists for one document. ~keep
WORDS_PER_ROW = 50

# The floor, in percent, for the documents that read ok and hold a word, when there is no reference to compare with
# (the first run, a rebaseline, or a reference that holds no words). ~keep
MIN_WORDY_PERCENT = 50

Record = dict[str, Any]


def words_of(text: str) -> Counter[str]:
    return Counter(WORD.findall(unicodedata.normalize("NFC", text)))


# A short Latin token is a word only when one of these languages rates it at this Zipf level. Longer Latin tokens and
# every other script need no list, so a page in any language files. ~keep
WORD_LANGUAGES = ("en", "de", "fr", "es", "it", "pt", "nl")
SHORT_MIN_ZIPF = 4.0
SHORT_LETTERS = 3
WORDFREQ_HELP = "wordfreq is missing. Run: python3 -m pip install -r scripts/ci/corpus-baseline/python-requirements.txt"


@functools.cache
def frequency() -> Callable[[str, str], float]:
    """The `zipf_frequency` of the wordfreq package. The tests of this script replace this function with a stand-in."""
    try:
        from wordfreq import zipf_frequency
    except ImportError:
        sys.exit(WORDFREQ_HELP)
    return zipf_frequency


# A script that writes no spaces between words has one token for a whole sentence. Such a token counts as one word for
# each this many characters, and one lone character of it is a word. ~keep
UNSEGMENTED_CHARS_PER_WORD = 4
UNSEGMENTED_SCRIPTS = ("CJK ", "HIRAGANA ", "KATAKANA ", "THAI ", "LAO ", "KHMER ", "MYANMAR ", "TIBETAN ")
# The prolonged sound mark belongs to the Japanese runs, and the combining marks to the Thai, Lao, Khmer and Myanmar ones.
UNSEGMENTED_MARKS = "ー\u3099\u309a\uff70"


def is_unsegmented(word: str) -> bool:
    """Whether a token is a run of an unsegmented script (Chinese, Japanese, Thai, Lao, Khmer, Myanmar, Tibetan)."""
    return any(
        unicodedata.name(c, "").startswith(UNSEGMENTED_SCRIPTS) and unicodedata.category(c).startswith("L")
        for c in word
    ) and all(
        unicodedata.name(c, "").startswith(UNSEGMENTED_SCRIPTS)
        or c in UNSEGMENTED_MARKS
        or unicodedata.category(c).startswith("M")
        for c in word
    )


def is_noise(word: str) -> bool:
    """Whether a lost token is noise: an underscore, a token without a letter or digit, a repeated letter, or a
    short Latin token the word lists do not know. A number is real, and so is a token with a letter beside a digit
    (a part number, unit or identifier) and a mixed-case name (GitHub, PostgreSQL); digit mixing and case changes
    are not noise.
    """
    if word.isdigit():
        return False
    if is_unsegmented(word):
        return False
    cleaned = re.sub(r"(?<=\w)['’-](?=\w)", "", word)
    if any(c == "_" or not (c.isalpha() or c.isdigit() or unicodedata.category(c)[0] == "M") for c in cleaned):
        return True
    if any(c.isdigit() for c in cleaned) and any(c.isalpha() for c in cleaned):
        return False
    if re.search(r"(.)\1\1", word.lower()):
        return True
    letters = sum(c.isalpha() for c in word)
    if letters == 0 or (letters == 1 and is_latin(word)):
        return True
    if is_latin(word) and letters <= SHORT_LETTERS:
        zipf = frequency()
        return not any(zipf(word.lower(), lang) >= SHORT_MIN_ZIPF for lang in WORD_LANGUAGES)
    return False


def is_latin(word: str) -> bool:
    return all(unicodedata.name(c, "").startswith("LATIN") for c in word if c.isalpha())


def counted_weight(word: str) -> int:
    """How many counted tokens one occurrence of a lost token is worth: none for noise, a run of an unsegmented
    script by length, else one.
    """
    if is_noise(word):
        return 0
    if is_unsegmented(word):
        return max(1, len(word) // UNSEGMENTED_CHARS_PER_WORD)
    return 1


# A document that lost words is filed, or kept in a group, only when it lost this many counted tokens, net of what an OCR
# document gained. ~keep
MIN_COUNTED_LOSS = 1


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
    cmd += ["--no-cache", "true", "--ocr-no-cache", "true"]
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
    rec["mime"] = NO_MIME
    if status == "ok":
        try:
            result = json.loads(out).get("result", {})
            if isinstance(result.get("content"), str):
                rec["ocr"] = int(bool(result.get("metadata", {}).get("ocr_used")))
                rec["words"] = words_of(result["content"])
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


def reference_words(folder: Path, rel: str) -> Counter[str]:
    return parse_tsv((folder / "words" / (rel + ".tsv")).read_text(encoding="utf-8"))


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


def write_lists(out: Path, files: list[str], runs: list[dict[str, Record]], pin: str, universe_size: int) -> int:
    """Write the manifest rows and word files of `files`; the return value is the number of noisy documents.

    The header holds the rows of this manifest and the documents of the whole corpus, so `merge` can check the parts.
    """
    (out / "words").mkdir(parents=True, exist_ok=True)
    rows = [
        f"# tokenizer {TOKENIZER_VERSION}",
        f"# test_documents {pin}",
        "# words: NFC, \\w+, no case folding; noise 1 = stable core",
    ]
    rows += [f"# documents {len(files)}", f"# universe {universe_size}"]
    noisy = 0
    for f in files:
        first, core, same = stable_core(runs, f)
        noisy += not same
        if first["status"] == "ok":
            dst = out / "words" / (f + ".tsv")
            dst.parent.mkdir(parents=True, exist_ok=True)
            dst.write_text(tsv_of(core), encoding="utf-8")
        cells = [f, first["status"], str(sum(core.values())), str(first["ocr"]), str(int(not same)), str(first["cost"])]
        rows.append("\t".join([*cells, first["mime"]]))
    (out / "manifest.tsv").write_text("\n".join(rows) + "\n", encoding="utf-8")
    return noisy


Ledger = set[tuple[str, str, int, int]]


def read_ledger(path: str | Path | None) -> Ledger:
    """`path<TAB>word<TAB>count in the reference<TAB>count now<TAB>reason` lines; no file is an empty ledger.

    The word `*` stands for a whole document that left the corpus: its counts are the word total of the reference and 0.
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


MAX_MATCH_WORK = 200_000


class MatchBudgetExceeded(Exception):
    pass


def within_two_edits(a: str, b: str) -> bool:
    """Whether `a` and `b` are at most two edits (insert, delete, substitute) apart, by a band of width 5 that stops as
    soon as every cell of a row exceeds two.
    """
    if abs(len(a) - len(b)) > 2:
        return False
    prev = {j: j for j in range(min(len(b), 2) + 1)}
    for i, x in enumerate(a, 1):
        cur: dict[int, int] = {}
        for j in range(max(0, i - 2), min(len(b), i + 2) + 1):
            if j == 0:
                best = i
            else:
                best = prev.get(j - 1, 3) + (x != b[j - 1])
                best = min(best, prev.get(j, 3) + 1, cur.get(j - 1, 3) + 1)
            if best <= 2:
                cur[j] = best
        if not cur:
            return False
        prev = cur
    return prev.get(len(b), 3) <= 2


def same_word(lost: str, gained: str) -> bool:
    """Whether OCR plausibly read a lost token as a gained one: one is a prefix or suffix of the other, or they are two
    edits apart at most.
    """
    a, b = lost.lower(), gained.lower()
    short, long = sorted((a, b), key=len)
    letters = sum(c.isalpha() for c in short)  # a combining mark is no letter, so marks never reach a minimum
    if letters >= 3 and (long.startswith(short) or long.endswith(short)):
        return True
    return letters >= 4 and within_two_edits(a, b)


def matched_gain(lost: dict[str, int], gained: dict[str, int], max_work: int | None = None) -> int:
    """The counted tokens of `gained` that stand for counted lost tokens, each token paired at most once and each
    pair credited for at most the occurrences that both sides hold.

    The pairing is a maximum bipartite matching over the `same_word` pairs, so a lost token that could take two gained
    tokens never starves another lost token of its only partner. The work (pair comparisons plus edges walked) is capped
    at `max_work`, in sorted order; past the cap, or on any failure, nothing is credited, so the loss stays filed.
    """
    try:
        return _matched_gain(lost, gained, MAX_MATCH_WORK if max_work is None else max_work)
    except Exception:  # noqa: BLE001 - a failed matching must never lose the shard; no credit files the loss
        return 0


def _matched_gain(lost: dict[str, int], gained: dict[str, int], max_work: int) -> int:
    free = sorted(w for w in gained if counted_weight(w))
    lost_words = sorted(w for w in lost if counted_weight(w))
    work = 0
    edges: dict[str, list[str]] = {}
    for w in lost_words:
        found = []
        for g in free:
            work += 1
            if work > max_work:
                raise MatchBudgetExceeded
            if same_word(w, g):
                found.append(g)
        edges[w] = found
    partner: dict[str, str] = {}
    for root in lost_words:
        seen: set[str] = set()
        path: list[tuple[str, int]] = [(root, 0)]
        chosen: list[str] = []
        while path:
            w, i = path[-1]
            if i >= len(edges[w]):
                path.pop()
                if chosen:
                    chosen.pop()
                continue
            path[-1] = (w, i + 1)
            work += 1
            if work > max_work:
                raise MatchBudgetExceeded
            g = edges[w][i]
            if g in seen:
                continue
            seen.add(g)
            chosen.append(g)
            if g not in partner:
                for (u, _), gg in zip(path, chosen, strict=True):
                    partner[gg] = u
                break
            path.append((partner[g], 0))
    return sum(min(lost[w], gained[g]) * min(counted_weight(w), counted_weight(g)) for g, w in partner.items())


def regression_row(
    f: str,
    ref: dict[str, Record],
    now: Record | None,
    kind: str,
    lost: dict[str, int],
    gained: dict[str, int] | None = None,
) -> Record:
    """One document that regressed. The MIME type is the one of this run, else the one of the reference, else none.

    `gained` holds the words that an OCR document gained against its reference. OCR cuts and joins the same text
    differently from one build to the next (`Commer` for `Commercial`), so a gained token offsets a lost one only when it
    plausibly is the same word; any other document passes none.
    """
    mime = next((m for m in (now and now["mime"], ref[f]["mime"]) if m and m != NO_MIME), None)
    real = {w: n for w, n in lost.items() if not is_noise(w)}
    noise = {w: n for w, n in lost.items() if w not in real}

    def top(words: dict[str, int]) -> list[list[Any]]:
        return [list(w) for w in sorted(words.items(), key=lambda kv: (-kv[1], kv[0]))[:WORDS_PER_ROW]]

    return {
        "path": f,
        "mime": mime,
        "kind": kind,
        "lost_real": sum(real.values()),
        "lost_noise": sum(noise.values()),
        "lost_counted": sum(n * counted_weight(w) for w, n in lost.items()),
        "gained_counted": matched_gain(lost, gained or {}) if gained else 0,
        "lost_numbers": sum(n for w, n in real.items() if w.isdigit()),
        "real_words": top(real),
        "noise_words": top(noise),
        "real_distinct": len(real),
        "noise_distinct": len(noise),
        "lost_total": sum(lost.values()) if kind == "lost" else ref[f]["words"],
        "reference_commit": None,
    }


def net_counted(row: Record) -> int:
    return row.get("lost_counted", row["lost_total"]) - row.get("gained_counted", 0)


def filed(row: Record) -> bool:
    """Whether a regressed document reaches an issue: a lost-words row needs `MIN_COUNTED_LOSS` counted tokens, net of
    the counted tokens that an OCR document gained.

    The other kinds (does not read, times out, removed) are never noise. A row without the count keeps its words.
    """
    return row["kind"] != "lost" or net_counted(row) >= MIN_COUNTED_LOSS


def judge(
    ref: dict[str, Record],
    a: argparse.Namespace,
    ledger: Ledger,
    *,
    files: list[str],
    everyone: list[str],
    runs: list[dict[str, Record]],
    scope: set[str] | None = None,
    rows: list[Record] | None = None,
) -> tuple[list[str], list[str], list[str]]:
    """The findings of a run against its reference: (failures, accepted losses, notes that pass).

    `rows`, when given, receives one record for each document that regressed, for `findings.json`.

    With a `scope` (the documents of `--only`) a reference document outside it is not read, so it is not stale either.

    A lost word fails unless a ledger line names its document, the word and both counts, so a line accepts the one loss
    it was written for and nothing later. A document that read `ok` in the reference and reads `error` or `timeout` now
    fails, and so does one that left the corpus (it needs a `*` line); no ledger line accepts a changed status. A
    document that did not read in the reference and reads now, a gained word and a new document are notes. ~keep
    """
    found: list[str] = []
    accepted: list[str] = []
    notes: list[str] = []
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
        lost: dict[str, int] = {}
        for w in sorted(want):
            if core[w] < want[w]:
                if (f, w, want[w], core[w]) in ledger:
                    accepted.append(f"ACCEPTED {f} {w} {want[w]}->{core[w]} (ledger line)")
                else:
                    found.append(f"LOST {f} {w} x{want[w] - core[w]}")
                    lost[w] = want[w] - core[w]
        if lost and rows is not None:
            gained = (
                {w: core[w] - want[w] for w in core if core[w] > want[w]} if ref[f].get("ocr") or first["ocr"] else None
            )
            rows.append(regression_row(f, ref, first, "lost", lost, gained))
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


def write_findings(a: argparse.Namespace, rows: list[Record], found: list[str], ok: list[str]) -> None:
    """`findings.json` beside the lists: what `report` files. A loss that the ledger accepts is in no row."""
    commit_file = a.reference / "commit.txt" if a.reference else None
    commit = commit_file.read_text(encoding="utf-8").strip() if commit_file and commit_file.exists() else None
    run_level = [{"kind": line.split()[0], "text": line} for line in found if line.split()[0] in RUN_KINDS]
    data = {
        "version": 1,
        "shard": a.shard,
        "reference": {"commit": commit},
        "scope": "only" if a.only else "all",
        "ok": ok,
        "rows": sorted(({**r, "reference_commit": commit} for r in rows), key=lambda r: r["path"]),
        "run": run_level,
    }
    (a.out / "findings.json").write_text(json.dumps(data), encoding="utf-8")


def cmd_run(a: argparse.Namespace) -> int:
    ledger = read_ledger(a.ledger)  # a malformed line ends the run before any document is read
    if a.reference and a.reference.resolve() == a.out.resolve():
        sys.exit(
            f"--out and --reference are the same folder ({a.out}); the run would overwrite the reference it compares"
        )
    ref = load_reference(a.reference)
    if ref is None and a.require_reference:
        sys.exit(f"no reference lists in {a.reference}; run the write task first, or restore the folder")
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
    passes = max(1, a.noise_passes)
    begun = time.monotonic()
    runs = [run_all(a, mine, ref, begun, passes - n - 1) for n in range(passes)]
    noisy = write_lists(a.out, mine, runs, gitlink(a.root), len(everyone))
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
    if ref is None:
        print("NOREFERENCE no reference existed: the lists were written, nothing was compared")
    else:
        judged, accepted, notes = judge(
            ref, a, ledger, files=mine, everyone=everyone, runs=runs, scope=scope, rows=rows
        )
        found += judged
        for line in (*notes, *accepted):
            print(line)
    if found:
        print("\n".join(found))
    ok = sorted(f for f in mine if stable_core(runs, f)[0]["status"] == "ok")
    write_findings(a, rows, found, ok)
    print(f"CHECKED {len(mine)} documents, {noisy} noisy, {len(found)} findings, lists in {a.out}")
    return 1 if found else 0


def cmd_merge(a: argparse.Namespace) -> int:
    """Join the lists of the shards into one folder: one manifest, the union of the word files, the commit.

    Nothing is written unless every part holds the rows its header declares, no document is in two parts, and the
    parts hold at least 90% of the documents of the corpus, so a cut-short shard never becomes the reference.
    """
    rows: list[str] = []
    pin = "unknown"
    sizes: set[int] = set()
    for part in a.parts:
        if (built := tokenizer_of(part / "manifest.tsv")) != TOKENIZER_VERSION:
            sys.exit(f"{part}: built by tokenizer {built}, this checker uses tokenizer {TOKENIZER_VERSION}")
        header: dict[str, int] = {}
        part_rows = []
        for line in (part / "manifest.tsv").read_text(encoding="utf-8").split("\n"):
            if manifest_cells(line) is not None:
                part_rows.append(line)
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
    if len({r.split("\t", 1)[0] for r in rows}) != len(rows):
        sys.exit("a document is listed by more than one part")
    total = sizes.pop()
    if not rows or len(rows) * 100 < total * MIN_PERCENT:
        sys.exit(f"the parts hold {len(rows)} of the {total} documents of the corpus; at least {MIN_PERCENT}% must")
    for part in a.parts:
        if (part / "words").is_dir():
            shutil.copytree(part / "words", a.out / "words", dirs_exist_ok=True)
    a.out.mkdir(parents=True, exist_ok=True)
    head = [
        f"# commit {a.commit}",
        f"# tokenizer {TOKENIZER_VERSION}",
        f"# test_documents {pin}",
        "# words: NFC, \\w+, no case folding; noise 1 = stable core",
    ]
    (a.out / "manifest.tsv").write_text("\n".join([*head, *sorted(rows)]) + "\n", encoding="utf-8")
    (a.out / "commit.txt").write_text(a.commit + "\n")
    print(f"MERGED {len(rows)} documents from {len(a.parts)} parts, commit {a.commit}")
    return 0


class GhError(RuntimeError):
    """A `gh api` call that failed; the text holds the command and its stderr."""


KIND_PHRASE = {
    "lost": ("loses words", "lose words"),
    "fails": ("now fails to read", "now fail to read"),
    "timeout": ("times out", "time out"),
    "removed": ("was removed", "were removed"),
}
EPIC_TITLE = "bug(ci): word regressions on main"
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
NIGHT_TITLE = "bug(ci): nightly corpus regressions of {day}"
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


def only_noise(docs: dict[str, str], counts: dict[str, list[Any] | None] | None) -> bool:
    """Whether every document of a group lost words and none of them lost a real word, only OCR noise."""
    if not counts or set(docs.values()) != {"lost"}:
        return False
    return all(counts.get(p) is not None and counts[p][0] == 0 for p in docs)


def group_phrase(kinds: set[str], n: int, *, noise_only: bool = False) -> str:
    """The verb of a group title: `lose words` when every document lost words, else `regress`."""
    if noise_only:
        return "loses only OCR noise" if n == 1 else "lose only OCR noise"
    if len(kinds) == 1:
        return KIND_PHRASE[next(iter(kinds))][n != 1]
    return "regress" if n != 1 else "regresses"


def group_title(mime: str, docs: dict[str, str], counts: dict[str, list[Any] | None] | None = None) -> str:
    """`bug(pdf): 31 PDF documents lose words`: the format and the loss, never a commit. `docs` maps path to kind."""
    n = len(docs)
    scope = title_scope(mime, list(docs))
    noun = "document" if n == 1 else "documents"
    verb = group_phrase(set(docs.values()), n, noise_only=only_noise(docs, counts))
    return f"bug({scope}): {n} {scope.upper()} {noun} {verb}"


def row_digest(r: Record) -> str:
    flat = [r["path"], r["kind"], r["lost_total"], r["lost_real"], r["lost_noise"], r["real_words"], r["noise_words"]]
    return hashlib.sha256(json.dumps(flat).encode()).hexdigest()[:16]


# The table shows this many documents, worst first; the rest are counted. The example words of a document: this many. ~keep
TABLE_ROWS = 10
EXAMPLE_WORDS = 5
NAMES_LISTED = 10


def row_counts(r: Record) -> list[Any]:
    """What the table of the body keeps of a document: real words lost, noise lost, example words, numbers lost, and
    a short digest of its word lists, so that the table can find two documents that lost the same words.
    """
    same = hashlib.sha256(json.dumps([r["real_words"], r["noise_words"]]).encode()).hexdigest()[:8]
    return [r["lost_real"], r["lost_noise"], example_words(r["real_words"]), r["lost_numbers"], same]


def example_words(words: list[list[Any]]) -> list[str]:
    """The example words of a document, by count: words of 4 letters or more first, then shorter words, then numbers."""
    names = [w for w, _ in words]
    long = [w for w in names if not w.isdigit() and len(w) >= 4]
    short = [w for w in names if not w.isdigit() and len(w) < 4]
    return (long + short + [w for w in names if w.isdigit()])[:EXAMPLE_WORDS]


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
    real = word_list(r["real_words"], r["real_distinct"])
    return f"- `{r['path']}`: real: {real}; noise: {word_list(r['noise_words'], r['noise_distinct'])}"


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


def examples_cell(counts: list[Any] | None, kind: str) -> str:
    if counts is None:
        return "not read in this run"
    if kind != "lost":
        return KIND_PHRASE[kind][0]
    words = counts[2]
    if not words:
        return "none"
    return ("numbers " if all(w.isdigit() for w in words) else "") + ", ".join(words)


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


def group_summary(a: argparse.Namespace, mime: str, state: Record) -> str:
    """The line of a group issue that tells a reader what broke, how much, since when, and which way it goes."""
    docs = state["docs"]
    counts = state["counts"]
    real = sum(c[0] for c in counts.values() if c)
    noise = sum(c[1] for c in counts.values() if c)
    numbers = sum(c[3] for c in counts.values() if c)
    scope = title_scope(mime, list(docs))
    noun = f"{len(docs)} {scope.upper()} {'document' if len(docs) == 1 else 'documents'}"
    since = state["since"]
    quiet = only_noise(docs, counts)
    verb = group_phrase(set(docs.values()), len(docs), noise_only=quiet)
    text = f"**{noun} {verb} since {commit_link(a.repo, state['red'])} ({day_month(since)}).**"
    lost = [p for p, k in docs.items() if k == "lost"]
    if quiet:
        text += f" {plural(noise, 'noise token')} {'is' if noise == 1 else 'are'} lost."
    elif lost:
        figures = f" ({plural(numbers, 'number')})" if numbers else ""
        text += f" {plural(real, 'real word')}{figures} and {plural(noise, 'noise token')} are lost."
    if len(lost) < len(docs):
        text += f" {plural(len(docs) - len(lost), 'document')} no longer read."
    return text + trend_sentence(state.get("trend"))


def ranked(state: Record) -> list[str]:
    """The documents of a group, the one with the most real words lost first, then by noise, then by path."""
    docs, counts = state["docs"], state["counts"]
    return sorted(docs, key=lambda p: (-(counts[p] or [0])[0], -(counts[p] or [0, 0])[1], p))


def group_table(state: Record) -> str:
    docs, counts = state["docs"], state["counts"]
    order = ranked(state)
    first: dict[str, str] = {}  # the digest of a word list, and the first document of the table that has it
    rows = ["| Document | Real words lost | Noise lost | Example real words |", "|---|---|---|---|"]
    for p in order[:TABLE_ROWS]:
        c = counts[p]
        lost = docs[p] == "lost" and c is not None
        example = examples_cell(c, docs[p])
        if lost and len(c) > 4 and c[0] + c[1]:
            other = first.setdefault(c[4], p)
            if other != p:
                example += f" (same as {short_path(other)})"
        cells = [
            f"`{p if len(order) == 1 else short_path(p)}`",
            str(c[0]) if lost else "-",
            str(c[1]) if lost else "-",
            example,
        ]
        rows.append("| " + " | ".join(cell.replace("|", "\\|") for cell in cells) + " |")
    if len(order) > TABLE_ROWS:
        rows.append(f"| … {len(order) - TABLE_ROWS} more | | | |")
    return "\n".join(rows)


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
    tail = f"\n<!-- corpus-regression: {mime} {red} -->\n<!-- corpus-regression-state: {encode_state(state)} -->\n"
    for limit in range(len(listed), -1, -25):
        shown = listed[:limit]
        if docs > limit:
            shown.append(f"- and {docs - limit} more documents")
        details = f"{DETAILS_OPEN}{chr(10).join(shown)}{DETAILS_CLOSE}\n\n" if shown else ""
        body = f"{start}{details}{repro}"
        if len(body) + len(tail) < BODY_BUDGET:
            return body + tail
    sys.exit("a group does not fit one issue body")


class Reporter:
    """Keeps the issues of one repository in step with the findings of one run, through `gh api`."""

    def __init__(self, a: argparse.Namespace, data: list[Record], *, push: bool = False) -> None:
        self.a = a
        self.rows = [r for d in data for r in d["rows"] if filed(r)]
        # A document under the filter still fails the check, so an open issue keeps it and never calls it recovered. ~keep
        self.lost = {r["path"] for d in data for r in d["rows"]}
        self.ok = {p for d in data for p in d["ok"]} - self.lost
        # A run over chosen documents (`scope: only`) only files new groups; whole runs change and close issues. ~keep
        self.partial = push or any(d.get("scope") == "only" for d in data)
        self.push = push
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
        parent = self.need_night()["number"]  # the parent exists before its first child
        issue = self.call("POST", "issues", {"title": title, "body": body, "labels": FINDING_LABELS})
        self.attach(issue, parent)
        return issue

    def close(self, issue: Record, text: str, reason: str) -> None:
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
        """A run that failed as a whole files one run issue, and one comment when the failure changes."""
        digest = hashlib.sha256("\n".join(sorted(failures)).encode()).hexdigest()[:16]
        text = "The word check run failed as a whole:\n\n" + "\n".join(f"- {f}" for f in failures)
        if not run_issues:
            mark = f"\n<!-- corpus-regression-run: {self.a.commit} {digest} -->\n"
            title = f"bug(ci): the corpus word check failed on {short_day(self.day)}"
            run = f"The run ({self.a.run_url}) read main at commit {commit_link(self.a.repo, self.a.commit)}."
            self.file(title, f"{text}\n\n{run}\n\nRun: {self.a.run_url}{mark}")
        elif f" {digest} -->" not in run_issues[0]["body"]:
            # A push never changes a run issue, and no report changes one that a newer commit filed. ~keep
            filed_at = re.search(r"corpus-regression-run: (\w+)", run_issues[0]["body"])[1]
            if not self.partial and not self.newer_than_run(filed_at):
                self.comment(run_issues[0], text)

    def update_group(self, issue: Record, state: Record, owner: dict[str, int], prev: str | None) -> None:
        """Close the group when every document reads again, or write its body again when a read document changed.

        A document that the run did not read keeps its last state and never counts as a change. The body is written
        in place and always shows the current state; the comment is a short note of what changed. A group filed in
        an earlier form has no counts, so its body is written again in the new form with no comparison and no
        comment, unless a document recovered.
        """
        by_path = {r["path"]: r for r in self.rows}
        mine = [by_path[p] for p in by_path if owner.get(p) == issue["number"]]
        gone = sorted(p for p in state["docs"] if p in self.ok and p not in by_path)
        kept = sorted(p for p in state["docs"] if p not in gone and p not in by_path)
        legacy = "counts" not in state
        before = state.get("counts", {})
        changed = [] if legacy else [r for r in mine if row_digest(r) != state["rows"].get(r["path"])]
        short = self.a.commit[:7]
        if not mine and not kept:
            low = prev or state["red"]
            link = f"https://github.com/{self.a.repo}/compare/{low}...{self.a.commit}"
            text = f"Every document reads its words again at {short}. The fix landed after {low[:7]} and up to {short}:"
            self.close(issue, f"{text} {link}", "completed")
        elif gone or changed or legacy:
            docs = {**{p: state["docs"][p] for p in kept}, **{r["path"]: r["kind"] for r in mine}}
            counts = {p: before.get(p) for p in kept} | {r["path"]: row_counts(r) for r in mine}
            worse, better, other = [], [], []
            for r in changed:
                old = before.get(r["path"])
                now = row_counts(r)
                if not old or old[:2] == now[:2]:
                    other.append(r["path"])
                elif now[:2] > old[:2]:
                    worse.append(r["path"])
                else:
                    better.append(r["path"])
            trend = None
            if gone or changed:
                trend = {
                    "sha": short,
                    "day": self.day,
                    "recovered": len(gone),
                    "worse": len(worse),
                    "better": len(better),
                }
            new = {**state, "docs": docs, "counts": counts, "trend": trend or state.get("trend")}
            new["rows"] = {p: state["rows"][p] for p in kept if p in state["rows"]}
            new["rows"] |= {r["path"]: row_digest(r) for r in mine}
            listed = {**listed_lines(issue["body"], kept), **{r["path"]: doc_line(r) for r in mine}}
            title = group_title(state["mime"], docs, counts)
            self.call(
                "PATCH",
                f"issues/{issue['number']}",
                {"title": title, "body": group_body(self.a, state["mime"], listed, new)},
            )
            if gone or changed:
                self.comment(issue, self.change_note(new, gone, worse, better, other, compared=not legacy))

    def change_note(
        self, state: Record, gone: list[str], worse: list[str], better: list[str], other: list[str], *, compared: bool
    ) -> str:
        """The comment of a change: what recovered and what got worse, and where the group stands now.

        A group of the old form has no earlier counts, so `compared` is false and the note does not say that none
        got worse.
        """
        parts = []
        if gone:
            verb = "reads all its words" if len(gone) == 1 else "read all their words"
            parts.append(f"{plural(len(gone), 'document')} {verb} again: {names(gone)}.")
        if worse:
            parts.append(f"{plural(len(worse), 'document')} got worse: {names(worse)}.")
        elif gone and compared:
            parts.append("None got worse.")
        if better:
            parts.append(f"{plural(len(better), 'document')} lost fewer words: {names(better)}.")
        if other:
            parts.append(f"{plural(len(other), 'document')} changed: {names(other)}.")
        real = sum(c[0] for c in state["counts"].values() if c)
        now = f"Now {plural(len(state['docs']), 'document')}, {plural(real, 'real word')}."
        return f"At {self.a.commit[:7]} ({day_month(self.day)}): {' '.join(parts)} {now}"

    def open_groups(self, fresh: dict[str, list[Record]], ref: str) -> list[str]:
        """File one issue for each MIME type with a new regression, largest group first; return the types left over."""
        order = sorted(fresh.items(), key=lambda kv: (-len(kv[1]), kv[0]))
        for mime, group in order[: self.a.limit]:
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
                "trend": None,
            }
            title = group_title(mime, state["docs"], state["counts"])
            listed = {r["path"]: doc_line(r) for r in group}
            self.opened.append(self.file(title, group_body(self.a, mime, listed, state)))
        return sorted(m for m, _ in order[self.a.limit :])

    def group_state(self, body: str) -> Record:
        """The state of a group issue, with `since` filled in when an older reporter did not write it.

        Every reporter wrote `mime`, `ref`, `red`, `between`, `docs` and `rows`. The first form lacks `night`, `since`,
        `counts` and `trend`; the second lacks `since`. A group with no day is dated by the compare of its two commits,
        as a new group is; with no date there, by the day of this run. The counts stay absent, because their absence
        is how `update_group` knows to write the body again with no comparison. `rows` is read with a default
        that no reporter needed.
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

    def refresh_epic(self, fresh: dict[str, list[Record]], left: list[str], applied: str | None) -> None:
        """Write the epic. `applied` is the last commit that a whole run applied; a push leaves it as it was."""
        if self.epic is None and not self.opened and not left:
            return
        groups = [i for i in self.open_issues("bug,testing") if "<!-- corpus-regression: " in i["body"]]
        lines = [f"- #{i['number']} {i['title']}" for i in groups]
        cap = f"limit of {self.a.limit} new issues for a run"
        overflow: dict[str, str] = {}
        if self.partial and self.epic:
            # Partial results cannot establish that an existing overflow entry is complete or resolved. ~keep
            for line in self.epic["body"].splitlines():
                match = re.fullmatch(
                    r"- not filed yet [(]limit of [0-9]+ new issues for a run[)]: (.+), [0-9]+ documents", line
                )
                if match:
                    overflow[match[1]] = line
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

    def sync(self, failures: list[str], ref: str) -> None:
        listing = self.open_issues("bug,testing")
        groups = [i for i in listing if "<!-- corpus-regression: " in i["body"]]
        run_issues = [i for i in listing if "<!-- corpus-regression-run: " in i["body"]]
        labelled = self.open_issues("epic")
        epics = [i for i in labelled if i["title"] == EPIC_TITLE]
        self.epic = epics[0] if epics else None
        marker = re.search(r"<!-- corpus-regression-epic: last (\w+) -->", self.epic["body"]) if self.epic else None
        if marker and not self.descends_from(marker[1]):
            print(f"SKIP {self.a.commit[:7]} is older than {marker[1][:7]}, which the issues already follow")
            return
        # one summary for each day: every run of the day, push or nightly, re-run or not, uses the same one ~keep
        # A closed summary still names its day and its run, so a later report of that day finds it and makes no second. ~keep
        self.nights = [i for i in self.open_issues("epic", "all") if night_day(i)]
        self.day = self.run_day()
        self.tonight = next((i for i in self.nights if night_day(i) == self.day), None)
        self.adopt_unattached([*groups, *run_issues])
        if failures:
            self.report_failure(failures, run_issues)
            self.refresh_nights(created_only=True)
            return
        applied = marker[1] if marker else None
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
            else:  # the reference was replaced, so the check no longer compares with the commit of this group
                old = str(state.get("ref"))[:7]
                text = f"The reference changed to {ref[:7]}; the check no longer compares with {old}."
                self.close(issue, text, "not_planned")
        owner = {p: i["number"] for i, s in active for p in s["docs"]}
        for issue, state in active:
            self.update_group(issue, state, owner, applied)
        taken = owner.keys() | {p for s in held for p in s["docs"]}
        fresh: dict[str, list[Record]] = {}
        for r in self.rows:
            if r["path"] not in taken:
                fresh.setdefault(r["mime"] or NO_MIME, []).append(r)
        self.refresh_epic(fresh, self.open_groups(fresh, ref), applied if self.partial else self.a.commit)
        self.refresh_nights()


def part_files(parts: list[Path], name: str) -> list[Path]:
    """The files called `name` among the parts: a folder holds it, and a part that is a file is it by its name."""
    named = (p if p.is_file() else p / name for p in parts)
    return [f for f in named if f.name == name and f.is_file()]


def unread_shards(files: list[Path], written: set[str | None]) -> list[str]:
    """The shards that recorded a read step that never started and wrote no findings, as `I/N`, in order.

    A line of `read-outcome.txt` is the name of the shard, a space and the outcome of its read step. A line of any
    other form is ignored.
    """
    pattern = re.compile(r"(\d+/\d+) (skipped|cancelled)")
    lines = (line.strip() for f in files for line in f.read_text(encoding="utf-8").splitlines())
    found = (m.group(1) for m in map(pattern.fullmatch, lines) if m)
    return sorted({s for s in found if s not in written})


def missing_shard_failures(a: argparse.Namespace, data: list[dict], want: int, outcomes: list[Path]) -> list[str]:
    """What the run issue says when a shard wrote no findings and no step before the read step is to blame.

    A shard whose read step never started names itself from its own `read-outcome.txt`. The result of a matrix job is
    one value for all shards, so it names a shard only when no shard recorded its outcome, as in a push run. ~keep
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
    # unpacks the files straight into `parts`, so the glob `parts/*` names each file itself. ~keep
    files = part_files(a.parts, "findings.json")
    data = [json.loads(f.read_text(encoding="utf-8")) for f in files]
    refs = {d["reference"]["commit"] for d in data}
    failures = [f["text"] for d in data for f in d["run"]]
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
        Reporter(a, data, push=event == "push").sync(failures, "" if failures else refs.pop())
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
    s.add_argument("--ledger", default=DEFAULT_LEDGER, help="intended losses, see README")
    s.add_argument("--config", type=Path, default=HERE / "corpus-baseline" / "config.json")
    s.add_argument("--tooling", type=Path, default=HERE / "corpus-baseline" / "tooling.json")
    s.add_argument("--jobs", type=int, default=4)
    s.add_argument("--timeout", type=float, default=900)
    s.add_argument("--retry-timeout", type=float, help="timeout of the second read; default 2 x --timeout")
    s.add_argument("--retry-budget", type=float, default=1800, help="seconds for the second reads of one pass")
    s.add_argument("--time-limit", type=float, help="seconds for all passes; the second reads keep the passes to come")
    s.add_argument("--shard", help="I/N: this process reads shard I of N")
    s.add_argument("--noise-passes", type=int, default=2)
    s.add_argument("--only", type=Path, help="a file with one document path on each line: read and compare only these")
    m = sub.add_parser("merge")
    m.add_argument("--out", required=True, type=Path)
    m.add_argument("--commit", required=True)
    m.add_argument("parts", nargs="+", type=Path)
    r = sub.add_parser("report")
    r.add_argument("--repo", required=True, help="OWNER/NAME of the repository that receives the issues")
    r.add_argument("--commit", required=True, help="the commit of this run")
    r.add_argument("--run-url", required=True)
    r.add_argument("--limit", type=int, default=10, help="new issues for one run; the epic lists the rest")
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
    sys.exit({"run": cmd_run, "merge": cmd_merge, "report": cmd_report}[a.cmd](a))


if __name__ == "__main__":
    main()

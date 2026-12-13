#!/usr/bin/env python3
"""Whole-document word check of every test document. Standard library only.

  corpus-baseline.py run --exe E --root TD --out DIR [--reference DIR [--require-reference]] [--shard I/N] [--ledger F] [--jobs N]
                         [--timeout S] [--retry-timeout S] [--retry-budget S] [--time-limit S]
  corpus-baseline.py merge --out DIR --commit SHA PART...

A document is one test file read whole. Its text reduces to a word multiset: NFC text, runs of unicode word
characters, no case folding. `run` reads the documents and writes their word lists to `--out`: `manifest.tsv`
(`path status words ocr noise cost_s`) and one `words/<path>.tsv` (`count<TAB>word`, sorted) per readable document.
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
"""

from __future__ import annotations

import argparse
import concurrent.futures as cf
import fnmatch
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
from collections import Counter
from pathlib import Path
from typing import Any

WORD = re.compile(r"\w+", re.UNICODE)
HERE = Path(__file__).resolve().parent
# the repository root comes from this file's path, so the default ledger is found from any working directory
DEFAULT_LEDGER = str(HERE.parents[1] / "crates/xberg/tests/fixtures/corpus_baseline/intended_losses.tsv")

# The floor, in percent, for three counts: the documents of a shard that read ok, the documents a shard holds
# against the reference, and the documents a merge holds against the corpus. ~keep
MIN_PERCENT = 90

# The floor, in percent, for the documents that read ok and hold a word, when there is no reference to compare with
# (the first run, a rebaseline, or a reference that holds no words). ~keep
MIN_WORDY_PERCENT = 50

Record = dict[str, Any]


def words_of(text: str) -> Counter[str]:
    return Counter(WORD.findall(unicodedata.normalize("NFC", text)))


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
    if status == "ok":
        try:
            result = json.loads(out).get("result", {})
            if isinstance(result.get("content"), str):
                rec["ocr"] = int(bool(result.get("metadata", {}).get("ocr_used")))
                rec["words"] = words_of(result["content"])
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
    if len(cells) == 6:
        return cells
    return None if not line.strip() or line.startswith("#") else cells


def load_manifest(folder: Path) -> dict[str, Record]:
    man: dict[str, Record] = {}
    for line in (folder / "manifest.tsv").read_text(encoding="utf-8").split("\n"):
        cells = manifest_cells(line)
        if cells is None:
            continue
        if len(cells) != 6:
            sys.exit(f"manifest {folder / 'manifest.tsv'}: expected six cells split by tabs, got {line[:80]!r}")
        p, status, words, ocr, noise, cost = cells
        man[p] = {"status": status, "words": int(words or 0), "ocr": int(ocr), "noise": int(noise), "cost": int(cost)}
    return man


def load_reference(folder: Path | None) -> dict[str, Record] | None:
    """The manifest of the reference; none when no reference folder exists. A folder without a manifest is an error."""
    if not folder or not folder.exists():
        return None
    if not (folder / "manifest.tsv").exists():
        sys.exit(f"the reference folder {folder} has no manifest.tsv; it is not the lists of an earlier run")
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
    rows = [f"# test_documents {pin}", "# words: NFC, \\w+, no case folding; noise 1 = stable core"]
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
        rows.append("\t".join(cells))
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


def judge(
    ref: dict[str, Record],
    a: argparse.Namespace,
    ledger: Ledger,
    *,
    files: list[str],
    everyone: list[str],
    runs: list[dict[str, Record]],
) -> tuple[list[str], list[str], list[str]]:
    """The findings of a run against its reference: (failures, accepted losses, notes that pass).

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
            continue
        if not (a.reference / "words" / (f + ".tsv")).exists():
            found.append(f"INCOMPLETE {f} the reference lists it as ok but holds no word list for it")
            continue
        want = reference_words(a.reference, f)
        if sum(want.values()) != ref[f]["words"]:
            held = sum(want.values())
            found.append(f"INCOMPLETE {f} the reference lists {ref[f]['words']} words but its word list holds {held}")
            continue
        for w in sorted(want):
            if core[w] < want[w]:
                if (f, w, want[w], core[w]) in ledger:
                    accepted.append(f"ACCEPTED {f} {w} {want[w]}->{core[w]} (ledger line)")
                else:
                    found.append(f"LOST {f} {w} x{want[w] - core[w]}")
        if same and not ref[f]["noise"]:
            notes += [f"GAINED {f} {w} x{core[w] - want[w]}" for w in sorted(core) if core[w] > want[w]]
    for f in sorted(set(ref) - set(everyone)):
        if (f, "*", ref[f]["words"], 0) in ledger:
            accepted.append(f"ACCEPTED {f} * {ref[f]['words']}->0 (ledger line)")
        else:
            found.append(f"STALE {f}")
    return found, accepted, notes


def shrunk_shard(ref: dict[str, Record], slot: list[str], mine: list[str]) -> list[str]:
    """A shard that holds fewer than 90% of the reference documents of its slot lost documents from the corpus.

    Only a document that the reference lists counts as held, so a new document never stands in for a dropped one.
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
    costs = {f: r["cost"] for f, r in (ref or {}).items()}
    # a reference document that left the corpus keeps its place in the split, so its leaving moves no other document
    # to another shard; the shard reads only the documents of its slot that are in the corpus today ~keep
    left = set(costs) - set(everyone)
    split = [*everyone, *sorted(left)]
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
    found = [f"MISSING {f}" for f in gone]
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
        judged, accepted, notes = judge(ref, a, ledger, files=mine, everyone=everyone, runs=runs)
        found += judged
        for line in (*notes, *accepted):
            print(line)
    if found:
        print("\n".join(found))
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
        f"# test_documents {pin}",
        "# words: NFC, \\w+, no case folding; noise 1 = stable core",
    ]
    (a.out / "manifest.tsv").write_text("\n".join([*head, *sorted(rows)]) + "\n", encoding="utf-8")
    (a.out / "commit.txt").write_text(a.commit + "\n")
    print(f"MERGED {len(rows)} documents from {len(a.parts)} parts, commit {a.commit}")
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
    m = sub.add_parser("merge")
    m.add_argument("--out", required=True, type=Path)
    m.add_argument("--commit", required=True)
    m.add_argument("parts", nargs="+", type=Path)
    return ap


def main() -> None:
    a = parser().parse_args()
    sys.exit(cmd_run(a) if a.cmd == "run" else cmd_merge(a))


if __name__ == "__main__":
    main()

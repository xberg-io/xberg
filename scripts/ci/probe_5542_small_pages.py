#!/usr/bin/env python3
"""Compare native and automatic page readings for the two smallest pinned cases."""

import argparse
import hashlib
import json
import os
import runpy
import selectors
import signal
import subprocess
import sys
import tempfile
import time
from collections import Counter
from pathlib import Path

SOURCE = "9360b7cae9612659617813d13b8784dcb189914e"
REFERENCE = "1c0f457ec35307984aee079fe07e6aa892f68e1f"
CORPUS = "44dc82d9f7596d83f134a92646ff4ac06007cc6d"
SELECTION_BLOB = "81b690a133f06020459a5648f94ec944bdf060e5"
MAX_OUTPUT = 128 * 1024 * 1024
PHASE = "preflight"
CASE = 0


class ProofFailure(ValueError):
    def __init__(self, reason):
        super().__init__()
        self.reason = reason


def require(condition, reason):
    if not condition:
        raise ProofFailure(reason)


def git(repo, *args):
    return subprocess.check_output(
        ["git", "-C", str(repo), *args], stderr=subprocess.DEVNULL, timeout=30
    ).decode().strip()


def select(selection, reference, grader):
    data = selection.read_bytes()
    blob = hashlib.sha1(f"blob {len(data)}\0".encode() + data).hexdigest()
    require(blob == SELECTION_BLOB, "selection_pin")
    require((reference / "commit.txt").read_text().strip() == REFERENCE, "reference_pin")
    names = data.decode().splitlines()
    require(len(names) == len(set(names)) == 5, "selection_count")
    manifest = grader["load_manifest"](reference)
    require(all(name in manifest and manifest[name]["status"] == "ok" and
                manifest[name]["words"] > 0 for name in names), "reference_rows")
    return sorted(names, key=lambda name: (manifest[name]["words"], name))[:2]


def verify_fixture(corpus, name):
    manifest = json.loads((corpus / "corpus.lock.json").read_text(encoding="utf-8"))
    entry = manifest["objects"][name]
    file = corpus / name
    require(file.is_file() and file.stat().st_size == int(entry["size"]), "fixture_size")
    digest = hashlib.sha256()
    with file.open("rb") as stream:
        while chunk := stream.read(1024 * 1024):
            digest.update(chunk)
    require(digest.hexdigest() == entry["sha256"], "fixture_hash")


def read_pages(cli, file, config, cache, native):
    flags = ["--no-cache", "--ocr-no-cache"]
    if native:
        flags.append("--no-ocr")
    env = dict(os.environ, RUST_BACKTRACE="0", OMP_THREAD_LIMIT="1", XBERG_CACHE_DIR=str(cache))
    proc = subprocess.Popen(
        [str(cli), "extract", str(file), "--config", str(config), "--format", "json", *flags],
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=env, start_new_session=True,
    )
    output = bytearray()
    deadline = time.monotonic() + 480
    try:
        with selectors.DefaultSelector() as selector:
            selector.register(proc.stdout, selectors.EVENT_READ)
            while selector.get_map():
                remaining = deadline - time.monotonic()
                require(remaining > 0, "timeout")
                for key, _ in selector.select(remaining):
                    chunk = os.read(key.fd, 65536)
                    if chunk:
                        require(len(output) + len(chunk) <= MAX_OUTPUT, "output_limit")
                        output.extend(chunk)
                    else:
                        selector.unregister(key.fileobj)
        require(proc.wait(timeout=max(0.1, deadline - time.monotonic())) == 0, "cli_exit")
        doc = json.loads(output)["result"]
        if isinstance(doc, list):
            require(len(doc) == 1, "result_count")
            doc = doc[0]
        require(isinstance(doc["content"], str), "content_type")
        return doc
    finally:
        if proc.poll() is None:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait()
        proc.stdout.close()


def lists(grader, content):
    return grader["Lists"](grader["words_of"](content), grader["other_readings"](content),
                           grader["numbers_of"](content))


def page_lists(grader, doc):
    pages = doc["pages"]
    require(pages and [page["page_number"] for page in pages] == list(range(1, len(pages) + 1)),
            "page_numbers")
    readings = [lists(grader, page["content"]) for page in pages]
    require(sum((page.words for page in readings), Counter()) == grader["words_of"](doc["content"]),
            "page_content_parity")
    return readings


def losses(grader, name, old, new, number_reference):
    lost = grader["lost_words"](name, old.words, new.words, (old.other, new.other), set(), [])
    numbers = grader["missing_numbers"](old.numbers, new.numbers) if number_reference else {}
    return sum(lost.values()), sum(numbers.values())


def page_comparison(grader, name, original, current, number_reference):
    require(len(original) == len(current), "page_count_parity")
    counts = [losses(grader, name, old, new, number_reference)
              for old, new in zip(original, current, strict=True)]
    words = sorted((count[0] for count in counts), reverse=True)
    numbers = [count[1] for count in counts]
    return (len(counts), sum(count > 0 for count in words), sum(words), words[0],
            sum(words[:4]), sum(numbers))


def main():
    global PHASE, CASE
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("select", "measure"))
    for name in ("repo", "selection", "reference", "selected"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--corpus", type=Path)
    parser.add_argument("--cli", type=Path)
    args = parser.parse_args()
    require(git(args.repo, "rev-parse", "HEAD") == SOURCE, "source_pin")
    grader = runpy.run_path(str(args.repo / "scripts/ci/corpus-baseline.py"))
    require(grader["TOKENIZER_VERSION"] == 2 and
            grader["reference_output_format"](args.reference) == "plain", "reference_format")
    names = select(args.selection, args.reference, grader)
    if args.mode == "select":
        args.selected.write_text("".join(name + "\n" for name in names), encoding="utf-8")
        print("selected_documents=2 selection_pin=1 reference_pin=1", flush=True)
        return
    require(args.corpus and args.cli, "arguments")
    require(git(args.corpus, "rev-parse", "HEAD") == CORPUS, "corpus_pin")
    require(args.selected.read_text(encoding="utf-8").splitlines() == names, "selected_parity")
    for name in names:
        verify_fixture(args.corpus, name)
    print("selected_documents=2 fixture_hash_ok=2 reference_pin_ok=1 preflight=1", flush=True)
    number_folder = grader["newer_base"](args.reference)
    config = json.loads(git(args.repo, "show", "HEAD:scripts/ci/corpus-baseline/config.json"))
    require(config.get("output_format") == "plain", "config_format")
    with tempfile.TemporaryDirectory(prefix="xberg-5542-pages-") as directory:
        private = Path(directory)
        cache = private / "cache"
        cache.mkdir()
        tracked = private / "tracked.json"
        tracked.write_text(json.dumps({**config, "pages": {**(config.get("pages") or {}), "extract_pages": True}}))
        for CASE, name in enumerate(names, 1):
            PHASE = "reference"
            reference = grader["lists_in"](args.reference, name)
            newer = grader["lists_in"](number_folder, name)
            require(reference is not None, "reference_words")
            number_reference = newer is not None
            if number_reference:
                reference = grader["Lists"](reference.words, reference.other, newer.numbers)
            readings = []
            for mode in ("native", "auto"):
                PHASE = "read_" + mode
                doc = read_pages(args.cli, args.corpus / name, tracked, cache, mode == "native")
                PHASE = "parity_" + mode
                pages = page_lists(grader, doc)
                ocr_used = doc.get("metadata", {}).get("ocr_used") is True
                require(mode != "native" or not ocr_used, "native_used_ocr")
                whole = lists(grader, doc["content"])
                lost, numbers = losses(grader, name, reference, whole, number_reference)
                readings.append(pages)
                print(f"case={CASE} mode={mode} pages={len(pages)} words={sum(whole.words.values())} "
                      f"reference_lost_words={lost} reference_lost_numbers={numbers} "
                      f"number_reference={int(number_reference)} ocr_used={int(ocr_used)} parity=1", flush=True)
            PHASE = "page_comparison"
            pages, affected, words, top, top_four, numbers = page_comparison(
                grader, name, readings[0], readings[1], True)
            print(f"case={CASE} native_to_auto=1 pages={pages} pages_with_loss={affected} "
                  f"lost_word_copies={words} top_page_lost_word_copies={top} "
                  f"top_four_page_lost_word_copies={top_four} lost_number_copies={numbers}", flush=True)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, TypeError, KeyError, AttributeError, IndexError, subprocess.SubprocessError) as error:
        if isinstance(error, ProofFailure):
            reason = error.reason
        elif isinstance(error, subprocess.TimeoutExpired):
            reason = "timeout"
        elif isinstance(error, subprocess.SubprocessError):
            reason = "subprocess"
        elif isinstance(error, OSError):
            reason = "io"
        elif isinstance(error, json.JSONDecodeError):
            reason = "json"
        elif isinstance(error, (KeyError, AttributeError, IndexError)):
            reason = "shape"
        elif isinstance(error, TypeError):
            reason = "type"
        else:
            reason = "value"
        print(f"case={CASE} phase={PHASE} reason={reason} comparable=0", flush=True)
        sys.exit(1)

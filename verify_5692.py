#!/usr/bin/env python3
"""Compare one pinned PDF without emitting selectors or extracted content."""
import argparse
import hashlib
import json
import runpy
import shlex
import subprocess
import sys
import tempfile
from pathlib import Path

REFERENCE = "1c0f457ec35307984aee079fe07e6aa892f68e1f"
DOCUMENT = 'pdf/a_comprehensive_study_of_convergent_and_commutative_replicated_data_types.pdf'
READ_SECONDS = 480


def verify_fixture(corpus):
    manifest = json.loads((corpus / "corpus.lock.json").read_text(encoding="utf-8"))
    entry = manifest["objects"][DOCUMENT]
    file = corpus / DOCUMENT
    if not file.is_file() or file.stat().st_size != int(entry["size"]):
        return False
    digest = hashlib.sha256()
    with file.open("rb") as stream:
        while chunk := stream.read(1024 * 1024):
            digest.update(chunk)
    return digest.hexdigest() == entry["sha256"]


def measure(args, private, selection, mode, grader, old, newer):
    wrapper = private / (mode + "-cli")
    flags = " --no-ocr" if mode == "native" else ""
    wrapper.write_text(f'#!/bin/sh\nexec {shlex.quote(str(args.cli.resolve()))} "$@"{flags}\n')
    wrapper.chmod(0o700)
    out = private / mode
    command = [
        sys.executable, str(args.repository.resolve() / "scripts/ci/corpus-baseline.py"), "run",
        "--exe", str(wrapper), "--root", str(args.corpus.resolve()), "--out", str(out),
        "--only", str(selection), "--jobs", "1", "--timeout", str(READ_SECONDS),
        "--retry-budget", "0", "--noise-passes", "1", "--ledger", str(private / "no-ledger.tsv"),
        "--time-limit", str(READ_SECONDS), "--scan-limit", "0",
    ]
    result = subprocess.run(command, cwd=args.repository, stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL, check=False)
    record = grader["load_manifest"](out).get(DOCUMENT)
    current = grader["lists_in"](out, DOCUMENT)
    if not record or record["status"] != "ok" or current is None or result.returncode:
        status = {"ok": 0, "error": 1, "timeout": 2}.get((record or {}).get("status"), 3)
        print(f"case=1 mode={mode} status={status} runner_exit={result.returncode} compared=0", flush=True)
        return False
    accepted = []
    words = grader["lost_words"](DOCUMENT, old.words, current.words, (old.other, current.other), set(), accepted)
    numbers = grader["lost_numbers"](
        DOCUMENT, grader["missing_numbers"](newer.numbers, current.numbers),
        newer.numbers, current.numbers, set(), accepted,
    )
    print(f"case=1 mode={mode} status=0 runner_exit=0 compared=1 "
          f"words={record['words']} ocr={record['ocr']} "
          f"lost_word_types={len(words)} lost_word_copies={sum(words.values())} "
          f"lost_number_types={len(numbers)} lost_number_copies={sum(numbers.values())}", flush=True)
    return True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--selection-file", type=Path)
    for name in ("cli", "corpus", "reference", "repository"):
        parser.add_argument("--" + name, type=Path)
    args = parser.parse_args()
    if args.selection_file:
        args.selection_file.write_text(DOCUMENT + "\n", encoding="utf-8")
        return 0
    if not all((args.cli, args.corpus, args.reference, args.repository)):
        return 2
    if (args.reference / "commit.txt").read_text().strip() != REFERENCE or not verify_fixture(args.corpus):
        print("case=1 preflight=0")
        return 1
    grader = runpy.run_path(str(args.repository / "scripts/ci/corpus-baseline.py"))
    old = grader["lists_in"](args.reference, DOCUMENT)
    newer = grader["lists_in"](grader["newer_base"](args.reference), DOCUMENT)
    reference = grader["load_manifest"](args.reference).get(DOCUMENT)
    if old is None or newer is None or not reference or reference["status"] != "ok":
        print("case=1 reference_comparable=0")
        return 1
    print("case=1 selected_documents=1 fixture_hash_ok=1 reference_pin_ok=1 preflight=1", flush=True)
    with tempfile.TemporaryDirectory(prefix="xberg-5692-") as directory:
        private = Path(directory)
        selection = private / "only.txt"
        selection.write_text(DOCUMENT + "\n", encoding="utf-8")
        results = [measure(args, private, selection, mode, grader, old, newer) for mode in ("native", "auto")]
    return int(not all(results))


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, TypeError, KeyError, AttributeError):
        print("case=1 wrapper_error=1")
        sys.exit(1)

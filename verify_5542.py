#!/usr/bin/env python3
"""Measure only issue #5542 case 2 against the pinned graded reference."""

import argparse
import json
import shlex
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REFERENCE = "1c0f457ec35307984aee079fe07e6aa892f68e1f"
DOCUMENT = 'pdf/intel_64_and_ia_32_architectures_software_developer_s_manual_combined_volumes_1_4_june_2021_325462_sdm_vol_1_2abcd_3abcd.pdf'
ROUTES = (("native", 900), ("auto", 2700))
SCAN_SECONDS = 240


def record(directory):
    for line in (directory / "manifest.tsv").read_text(encoding="utf-8").splitlines():
        cells = line.split("\t")
        if len(cells) in (6, 7) and cells[0] == DOCUMENT:
            return cells
    return None


def count(value):
    return value if type(value) is int and value >= 0 else None


def grade(args, private, selection, mode, timeout, reference_words):
    cli = args.cli.resolve()
    if mode == "native":
        wrapper = private / "native-only"
        wrapper.write_text(f'#!/bin/sh\nexec {shlex.quote(str(cli))} "$@" --no-ocr\n')
        wrapper.chmod(0o700)
        cli = wrapper

    out = private / mode
    command = [
        sys.executable, str(args.repository.resolve() / "scripts/ci/corpus-baseline.py"), "run",
        "--exe", str(cli), "--root", str(args.corpus.resolve()),
        "--reference", str(args.reference.resolve()), "--require-reference",
        "--out", str(out), "--only", str(selection), "--jobs", "1",
        "--timeout", str(timeout), "--retry-budget", "0", "--noise-passes", "1",
        "--ledger", str(private / "no-acceptances.tsv"),
        "--time-limit", str(timeout), "--scan-limit", str(SCAN_SECONDS),
    ]
    print(f"case=2 mode={mode} started=1 read_cap_seconds={timeout} passes=1 ledger_enabled=0", flush=True)
    begun = time.monotonic()
    result = subprocess.run(
        command, cwd=args.repository, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False,
    )
    elapsed = round(time.monotonic() - begun)
    try:
        measured = record(out)
        findings = json.loads((out / "findings.json").read_text(encoding="utf-8"))
        if measured is None:
            raise ValueError()
        status = {"ok": 0, "error": 1, "timeout": 2}.get(measured[1], 3)
        words, ocr, read_seconds = (int(measured[index]) for index in (2, 3, 5))
        row = next((row for row in findings["rows"] if row["path"] == DOCUMENT), {})
        words_graded = int(findings["words_graded"] is True)
        lost = count(row.get("lost_real"))
        numbers = count(row.get("lost_numbers"))
        if not row and DOCUMENT in findings["ok"]:
            lost = numbers = 0
        graded = status == 0 and words_graded and lost is not None and numbers is not None
    except (OSError, ValueError, TypeError, KeyError, AttributeError):
        print(f"case=2 mode={mode} summary=0 grader_exit={result.returncode} seconds={elapsed}", flush=True)
        return False

    print(
        f"case=2 mode={mode} summary=1 read_status={status} grader_exit={result.returncode} "
        f"seconds={elapsed} read_seconds={read_seconds} reference_words={reference_words} "
        f"words={words} ocr_used={ocr} graded={int(graded)}",
        flush=True,
    )
    if graded:
        print(f"case=2 mode={mode} lost_words={lost} lost_numbers={numbers}", flush=True)
    return graded


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--selection-file", type=Path)
    parser.add_argument("--cli", type=Path)
    parser.add_argument("--corpus", type=Path)
    parser.add_argument("--reference", type=Path)
    parser.add_argument("--repository", type=Path)
    args = parser.parse_args()
    if args.selection_file is not None:
        args.selection_file.write_text(DOCUMENT + "\n", encoding="utf-8")
        return 0
    if not all((args.cli, args.corpus, args.reference, args.repository)):
        return 2

    if (args.reference / "commit.txt").read_text(encoding="utf-8").strip() != REFERENCE:
        print("case=2 reference_pin_ok=0")
        return 1
    reference = record(args.reference)
    if reference is None or reference[1] != "ok" or not (args.corpus / DOCUMENT).is_file():
        print("case=2 selected_documents=1 preflight=0")
        return 1
    print("case=2 selected_documents=1 reference_pin_ok=1 preflight=1", flush=True)
    with tempfile.TemporaryDirectory(prefix="xberg-5542-full-") as directory:
        private = Path(directory)
        selection = private / "only.txt"
        selection.write_text(DOCUMENT + "\n", encoding="utf-8")
        results = [grade(args, private, selection, mode, timeout, int(reference[2])) for mode, timeout in ROUTES]
    return int(not all(results))


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, TypeError, KeyError, AttributeError):
        print("case=2 wrapper_error=1")
        sys.exit(1)

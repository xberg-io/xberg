#!/usr/bin/env python3
"""Compare bounded native and automatic reads for issue #5542 case 2."""

import argparse
import shlex
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REFERENCE = "1c0f457ec35307984aee079fe07e6aa892f68e1f"
DOCUMENT = 'pdf/intel_64_and_ia_32_architectures_software_developer_s_manual_combined_volumes_1_4_june_2021_325462_sdm_vol_1_2abcd_3abcd.pdf'
PREFIXES = (512, 1024)
MODES = ("native", "auto")
READ_SECONDS = 300


def record(directory):
    for line in (directory / "manifest.tsv").read_text(encoding="utf-8").splitlines():
        cells = line.split("\t")
        if len(cells) in (6, 7) and cells[0] == DOCUMENT:
            return cells
    return None


def measure(args, private, selection, prefix, mode):
    wrapper = private / f"{mode}-{prefix}-cli"
    flags = f"--pdf-page-limit {prefix}" + (" --no-ocr" if mode == "native" else "")
    wrapper.write_text(f'#!/bin/sh\nexec {shlex.quote(str(args.cli.resolve()))} "$@" {flags}\n')
    wrapper.chmod(0o700)
    out = private / f"{mode}-{prefix}"
    command = [
        sys.executable, str(args.repository.resolve() / "scripts/ci/corpus-baseline.py"), "run",
        "--exe", str(wrapper), "--root", str(args.corpus.resolve()),
        "--out", str(out), "--only", str(selection), "--jobs", "1",
        "--timeout", str(READ_SECONDS), "--retry-budget", "0", "--noise-passes", "1",
        "--ledger", str(private / "no-acceptances.tsv"),
        "--time-limit", str(READ_SECONDS), "--scan-limit", "0",
    ]
    label = f"case=2 prefix={prefix} mode={mode}"
    print(f"{label} started=1 read_cap_seconds={READ_SECONDS}", flush=True)
    begun = time.monotonic()
    result = subprocess.run(
        command, cwd=args.repository, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False,
    )
    elapsed = round(time.monotonic() - begun)
    try:
        measured = record(out)
        if measured is None:
            raise ValueError()
        status = {"ok": 0, "error": 1, "timeout": 2}.get(measured[1], 3)
        words, ocr, read_seconds = (int(measured[index]) for index in (2, 3, 5))
        if min(words, ocr, read_seconds) < 0:
            raise ValueError()
    except (OSError, ValueError, TypeError, KeyError, AttributeError):
        print(f"{label} summary=0 runner_exit={result.returncode} seconds={elapsed}", flush=True)
        return False

    print(
        f"{label} summary=1 read_status={status} runner_exit={result.returncode} "
        f"seconds={elapsed} read_seconds={read_seconds} words={words} ocr_used={ocr}",
        flush=True,
    )
    return status == 0 and result.returncode == 0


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
    with tempfile.TemporaryDirectory(prefix="xberg-5542-prefix-") as directory:
        private = Path(directory)
        selection = private / "only.txt"
        selection.write_text(DOCUMENT + "\n", encoding="utf-8")
        results = [
            measure(args, private, selection, prefix, mode)
            for prefix in PREFIXES
            for mode in MODES
        ]
    print(f"case=2 attempts={len(results)} expected={len(PREFIXES) * len(MODES)}", flush=True)
    return int(not all(results))


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, TypeError, KeyError, AttributeError):
        print("case=2 wrapper_error=1")
        sys.exit(1)

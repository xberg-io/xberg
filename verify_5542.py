#!/usr/bin/env python3
"""Measure the five #5542 paths against the pinned graded reference without printing text."""

import argparse
from collections import Counter
import json
import os
from pathlib import Path
import shlex
import re
import subprocess
import sys
import tempfile

REFERENCE = "1c0f457ec35307984aee079fe07e6aa892f68e1f"
DOCUMENTS = ('pdf/a_brief_introduction_to_neural_networks_neuronalenetze_en_zeta2_2col_dkrieselcom.pdf', 'pdf/intel_64_and_ia_32_architectures_software_developer_s_manual_combined_volumes_1_4_june_2021_325462_sdm_vol_1_2abcd_3abcd.pdf', 'pdf/iso_21111_10_2021_road_vehicles_in_vehicle_ethernet_conformance_test_plans.pdf', 'pdf/regression_pages/arxiv-2403.02163v1-p5.pdf', 'pdf/regression_pages/arxiv-2403.02163v1-p7.pdf')


def manifest(path):
    return {
        cells[0]: cells
        for line in path.read_text().splitlines()
        if not line.startswith("#")
        and len(cells := line.split("\t")) in (6, 7)
        and cells[2].isdecimal()
    }


# Match corpus-baseline.py's is_number without publishing token identities.
PRINTED_NUMBER = re.compile(r"(?:[-+]|unsigned )?\d+(?:[.,']\d+)*")


def is_number(token):
    return token.isdigit() or PRINTED_NUMBER.fullmatch(token) is not None


def loss_counts(row):
    """Return exact loss identities only when the grader's capped row is complete."""
    words = row.get("real_words", [])
    if row.get("real_distinct", 0) != len(words):
        return None
    if any(not isinstance(w, str) or not isinstance(n, int) or n <= 0 for w, n in words):
        return None
    counts = Counter(dict(words))
    if len(counts) != len(words) or counts.total() != row.get("lost_real", 0):
        return None
    if sum(n for w, n in counts.items() if is_number(w)) != row.get("lost_numbers", 0):
        return None
    return counts


def report_overlap(auto, native):
    """Compare copies per document, then discard identities before reporting."""
    if auto is None or native is None:
        print("overlap available_pairs=0 unavailable_summary=1", flush=True)
        return
    totals = {kind: Counter() for kind in ("words", "numbers")}
    available = 0
    for index in auto.keys() & native.keys():
        a, b = auto[index], native[index]
        if a is None or b is None:
            continue
        available += 1
        for kind in totals:
            left = a if kind == "words" else Counter({w: n for w, n in a.items() if is_number(w)})
            right = b if kind == "words" else Counter({w: n for w, n in b.items() if is_number(w)})
            totals[kind].update({"intersection": (left & right).total(),
                                 "auto_only": (left - right).total(),
                                 "native_only": (right - left).total()})
    print(f"overlap available_pairs={available} unavailable_pairs={len(DOCUMENTS) - 1 - available}", flush=True)
    for kind, counts in totals.items():
        print(f"overlap {kind} intersection={counts['intersection']} auto_only={counts['auto_only']} "
              f"native_only={counts['native_only']}", flush=True)


def grade(args, directory, repository, reference, mode):
    selected = tuple((index, path) for index, path in enumerate(DOCUMENTS, 1) if index != 2)
    only = directory / f"{mode}-only.txt"
    only.write_text("\n".join(path for _, path in selected) + "\n")
    cli = args.cli.resolve()
    if mode == "native":
        cli = directory / "native-only"
        cli.write_text(f'#!/bin/sh\nexec {shlex.quote(str(args.cli.resolve()))} "$@" --no-ocr\n')
        cli.chmod(0o700)
    out = directory / mode
    command = [
        sys.executable, str(repository / "scripts/ci/corpus-baseline.py"), "run",
        "--exe", str(cli), "--root", str(args.corpus.resolve()),
        "--reference", str(args.reference.resolve()), "--require-reference",
        "--out", str(out), "--only", str(only), "--jobs", "2", "--timeout", "240",
        "--retry-timeout", "240", "--retry-budget", "240",
        "--ledger", str(directory / "no-acceptances.tsv"),
        "--time-limit", "600", "--scan-limit", "240",
    ]
    print(f"compare mode={mode} documents={len(selected)} reference={REFERENCE} ledger=disabled", flush=True)
    result = subprocess.run(command, cwd=repository, stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL, check=False)
    if not (out / "findings.json").is_file() or not (out / "manifest.tsv").is_file():
        print(f"compare mode={mode} missing_summary=1 exit={result.returncode}", flush=True)
        return None
    measured = manifest(out / "manifest.tsv")
    findings = json.loads((out / "findings.json").read_text())
    rows = {row["path"]: row for row in findings["rows"]}
    losses = {}
    for index, path in selected:
        counts = measured.get(path)
        row = rows.get(path, {})
        comparable = (findings["words_graded"] and counts and counts[1] == "ok"
                      and (path in findings["ok"] or row.get("kind") == "lost"))
        losses[index] = loss_counts(row) if comparable else None
    print(f"compare mode={mode} words_graded={int(findings['words_graded'])} "
          f"scoped={len(selected)} available={sum(v is not None for v in losses.values())}", flush=True)
    return losses


def main():
    if sys.argv[1:] == ["--list-paths"]:
        print("\n".join(path for index, path in enumerate(DOCUMENTS, 1) if index != 2))
        return 0
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--corpus", type=Path, required=True)
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--repository", type=Path, required=True)
    args = parser.parse_args()
    if (args.reference / "commit.txt").read_text().strip() != REFERENCE:
        sys.exit("reference commit differs from the pinned #4623 reference")
    reference = manifest(args.reference / "manifest.tsv")
    missing = [path for index, path in enumerate(DOCUMENTS, 1)
               if index != 2 and (path not in reference or not (args.corpus / path).is_file())]
    if missing:
        sys.exit(f"preflight failed: {len(missing)} scoped documents unavailable")

    repository = args.repository.resolve()
    with tempfile.TemporaryDirectory(prefix="xberg-5542-route-") as directory:
        private = Path(directory)
        measured = [grade(args, private, repository, reference, mode) for mode in ("auto", "native")]
        report_overlap(*measured)
    return int(any(result is None for result in measured))


if __name__ == "__main__":
    sys.exit(main())

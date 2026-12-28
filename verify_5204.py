#!/usr/bin/env python3
"""Measure the eight #5204 JPEGs without publishing document text."""

import argparse
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

REFERENCE = "1c0f457ec35307984aee079fe07e6aa892f68e1f"
DOCUMENTS = (
    "images/ndl_meiji_vertical_04.jpg",
    "images/cord_receipt_15.jpg",
    "images/cord_receipt_04.jpg",
    "images/cord_receipt_08.jpg",
    "images/evalmatch_danfe_brazil_nfe_photo.jpg",
    "images/ndl_meiji_vertical_03.jpg",
    "images/ndl_meiji_vertical_15.jpg",
    "images/textocr_scene_02.jpg",
)


def manifest(path):
    return {
        cells[0]: cells
        for line in path.read_text().splitlines()
        if not line.startswith("#")
        and len(cells := line.split("\t")) in (6, 7)
        and cells[2].isdecimal()
    }


def main():
    if sys.argv[1:] == ["--list-paths"]:
        print("\n".join(DOCUMENTS))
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
    missing = [path for path in DOCUMENTS if path not in reference or not (args.corpus / path).is_file()]
    if missing:
        sys.exit(f"preflight failed: {len(missing)} scoped documents unavailable")

    repository = args.repository.resolve()
    with tempfile.TemporaryDirectory(prefix="xberg-5204-") as directory:
        private = Path(directory)
        only = private / "only.txt"
        only.write_text("\n".join(DOCUMENTS) + "\n")
        out = private / "measured"
        command = [
            sys.executable, str(repository / "scripts/ci/corpus-baseline.py"), "run",
            "--exe", str(args.cli.resolve()), "--root", str(args.corpus.resolve()),
            "--reference", str(args.reference.resolve()), "--require-reference",
            "--out", str(out), "--only", str(only), "--jobs", "4", "--timeout", "900",
            "--ledger", str(private / "no-acceptances.tsv"),
            "--time-limit", "5400", "--scan-limit", "600",
        ]
        print(f"compare started: documents={len(DOCUMENTS)} reference={REFERENCE} ledger=disabled", flush=True)
        started = time.monotonic()
        result = subprocess.run(command, cwd=repository, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
        print(f"compare finished: exit={result.returncode} wall_seconds={time.monotonic() - started:.1f}", flush=True)
        if not (out / "findings.json").is_file() or not (out / "manifest.tsv").is_file():
            sys.exit("comparison did not produce both required outputs")
        measured = manifest(out / "manifest.tsv")
        findings = json.loads((out / "findings.json").read_text())
        rows = {row["path"]: row for row in findings["rows"]}
        graded = findings["words_graded"]
        print("path\tread_status\treference_words\tcurrent_words\tgraded_loss\tgraded_numbers\tnoisy\tread_seconds")
        for path in DOCUMENTS:
            counts = measured.get(path)
            status = counts[1] if counts else "not-read"
            row = rows.get(path, {})
            comparable = graded and status == "ok" and (path in findings["ok"] or row.get("kind") == "lost")
            print(
                path, status, reference[path][2], counts[2] if counts else "-",
                row.get("lost_real", 0) if comparable else "-",
                row.get("lost_numbers", 0) if comparable else "-", counts[4] if counts else "-",
                counts[5] if counts else "-", sep="\t",
            )
        print(f"words_graded={int(graded)} scoped={len(DOCUMENTS)} read={len(measured)} findings={len(rows)}")
        return result.returncode or int(not graded or len(measured) != len(DOCUMENTS))


if __name__ == "__main__":
    sys.exit(main())

#!/usr/bin/env python3
"""Measure the five #5542 paths against the pinned graded reference without printing text."""

import argparse
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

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
    with tempfile.TemporaryDirectory(prefix="xberg-5542-") as directory:
        private = Path(directory)
        only = private / "only.txt"
        only.write_text("\n".join(DOCUMENTS) + "\n")
        out = private / "measured"
        command = [
            sys.executable, str(repository / "scripts/ci/corpus-baseline.py"), "run",
            "--exe", str(args.cli.resolve()), "--root", str(args.corpus.resolve()),
            "--reference", str(args.reference.resolve()), "--require-reference",
            "--out", str(out), "--only", str(only), "--jobs", "2", "--timeout", "1800",
            "--retry-timeout", "1800", "--retry-budget", "1800",
            "--ledger", str(private / "no-acceptances.tsv"),
            "--time-limit", "5400", "--scan-limit", "3600",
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
        print("index\tstatus\treference_words\tcurrent_words\tgraded_loss\tgraded_numbers\tnoisy\tread_seconds")
        for index, path in enumerate(DOCUMENTS, 1):
            counts = measured.get(path)
            status = counts[1] if counts and counts[1] in ("ok", "error", "timeout") else "other"
            row = rows.get(path, {})
            comparable = graded and status == "ok" and (path in findings["ok"] or row.get("kind") == "lost")
            print(
                index, status, reference[path][2], counts[2] if counts else "-",
                row.get("lost_real", 0) if comparable else "-",
                row.get("lost_numbers", 0) if comparable else "-", counts[4] if counts else "-",
                counts[5] if counts else "-", sep="\t",
            )
        print(f"words_graded={int(graded)} scoped={len(DOCUMENTS)} read={len(measured)} findings={len(rows)}")
        return result.returncode or int(not graded or len(measured) != len(DOCUMENTS))


if __name__ == "__main__":
    sys.exit(main())

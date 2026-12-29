#!/usr/bin/env python3
"""Measure the five #5542 paths against the pinned graded reference without printing text."""

import argparse
import json
import os
from pathlib import Path
import shlex
import signal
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


def prefix_timings(args, directory, source):
    root = args.corpus.resolve()
    document = root / DOCUMENTS[1]
    config = source / "scripts/ci/corpus-baseline/config.json"
    environment = dict(os.environ, XBERG_CACHE_DIR=str(directory / "prefix-cache"))
    for mode in ("auto", "native"):
        for pages in (1, 4, 16, 64, 256):
            flags = ["--no-ocr"] if mode == "native" else []
            command = [str(args.cli.resolve()), "extract", str(document), "--config", str(config),
                       "--format", "json", "--no-cache", "--ocr-no-cache", "--pdf-page-limit", str(pages), *flags]
            started = time.monotonic()
            with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                  start_new_session=True, env=environment) as process:
                try:
                    output, _ = process.communicate(timeout=90)
                    status = "ok" if process.returncode == 0 else "error"
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    output, _ = process.communicate()
                    status = "timeout"
            if status == "ok":
                try:
                    result = json.loads(output).get("result", {})
                    used_ocr = int(bool(result.get("metadata", {}).get("ocr_used")))
                except (ValueError, AttributeError):
                    status, used_ocr = "error", "-"
            else:
                used_ocr = "-"
            print(f"prefix mode={mode} pages={pages} status={status} ocr={used_ocr} seconds={time.monotonic() - started:.1f}", flush=True)
            if status != "ok":
                break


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
        return False
    measured = manifest(out / "manifest.tsv")
    findings = json.loads((out / "findings.json").read_text())
    rows = {row["path"]: row for row in findings["rows"]}
    graded = findings["words_graded"]
    for index, path in selected:
        counts = measured.get(path)
        status = counts[1] if counts and counts[1] in ("ok", "error", "timeout") else "other"
        row = rows.get(path, {})
        comparable = graded and status == "ok" and (path in findings["ok"] or row.get("kind") == "lost")
        print(
            f"grade mode={mode} index={index} status={status}", reference[path][2], counts[2] if counts else "-",
            row.get("lost_real", 0) if comparable else "-", row.get("lost_numbers", 0) if comparable else "-",
            counts[4] if counts else "-", counts[5] if counts else "-", sep="\t", flush=True,
        )
    print(f"compare mode={mode} words_graded={int(graded)} scoped={len(selected)} read={len(measured)} findings={len(rows)}", flush=True)
    return bool(graded) and len(measured) == len(selected)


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
    with tempfile.TemporaryDirectory(prefix="xberg-5542-route-") as directory:
        private = Path(directory)
        measured = [grade(args, private, repository, reference, mode) for mode in ("auto", "native")]
        prefix_timings(args, private, repository)
    return int(not all(measured))


if __name__ == "__main__":
    sys.exit(main())

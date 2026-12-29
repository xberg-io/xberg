#!/usr/bin/env python3
"""Compare two full-resolution JPEG decoders against the pinned #5204 reference."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from verify_5204 import DOCUMENTS, REFERENCE, manifest


NOISE_PASSES = 2


def measure(args, mode, private, reference):
    events = private / f"{mode}.events"
    out = private / mode
    only = private / "only.txt"
    env = dict(os.environ, XBERG_AUDIT_5204_DECODER=mode, XBERG_AUDIT_5204_EVENTS=str(events))
    command = [
        sys.executable, str(args.repository / "scripts/ci/corpus-baseline.py"), "run",
        "--exe", str(args.cli), "--root", str(args.corpus), "--reference", str(args.reference),
        "--require-reference", "--out", str(out), "--only", str(only), "--jobs", "4",
        "--timeout", "900", "--ledger", str(private / "no-acceptances.tsv"),
        "--time-limit", "5400", "--scan-limit", "600", "--noise-passes", str(NOISE_PASSES),
    ]
    start = time.monotonic()
    result = subprocess.run(command, cwd=args.repository, env=env, stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL, check=False)
    # The grader returns 1 for completed runs with regression findings.
    if result.returncode not in (0, 1) or not (out / "findings.json").is_file() or not (out / "manifest.tsv").is_file():
        sys.exit(f"{mode}: grading failed (exit {result.returncode})")
    measured = manifest(out / "manifest.tsv")
    findings = json.loads((out / "findings.json").read_text())
    rows = {row["path"]: row for row in findings["rows"]}
    if not findings["words_graded"] or set(measured) != set(DOCUMENTS):
        sys.exit(f"{mode}: incomplete grading")
    if not events.is_file():
        sys.exit(f"{mode}: no full-size decoder events")
    event_rows = [line.split() for line in events.read_text().splitlines()]
    if any(len(row) != 2 or row[0] != mode for row in event_rows):
        sys.exit(f"{mode}: unexpected decoder event")
    processes = {row[1] for row in event_rows}
    expected_processes = len(DOCUMENTS) * NOISE_PASSES
    if len(processes) != expected_processes:
        sys.exit(f"{mode}: full-size decoder observed in {len(processes)} processes, expected {expected_processes}")

    scores = []
    for path in DOCUMENTS:
        counts = measured[path]
        row = rows.get(path, {})
        if counts[1] != "ok" or not (path in findings["ok"] or row.get("kind") == "lost"):
            sys.exit(f"{mode}: an extraction could not be graded")
        scores.append((int(counts[2]), int(row.get("lost_real", 0)), int(row.get("lost_numbers", 0))))
    print(f"{mode}: graded={len(scores)} full_decode_processes={len(processes)} "
          f"words={sum(s[0] for s in scores)} lost={sum(s[1] for s in scores)} "
          f"numbers_lost={sum(s[2] for s in scores)} seconds={time.monotonic() - start:.1f}", flush=True)
    return scores


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("cli", "corpus", "reference", "repository"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    args = parser.parse_args()
    for name in ("cli", "corpus", "reference", "repository"):
        setattr(args, name, getattr(args, name).resolve())
    if (args.reference / "commit.txt").read_text().strip() != REFERENCE:
        sys.exit("reference commit differs from the pinned #4623 reference")
    reference = manifest(args.reference / "manifest.tsv")
    if any(path not in reference or not (args.corpus / path).is_file() for path in DOCUMENTS):
        sys.exit("scoped documents or reference entries unavailable")
    with tempfile.TemporaryDirectory(prefix="xberg-5204-ablation-") as directory:
        private = Path(directory)
        (private / "only.txt").write_text("\n".join(DOCUMENTS) + "\n")
        image = measure(args, "image", private, reference)
        jpeg = measure(args, "jpeg-decoder", private, reference)
        print(f"reference_words={sum(int(reference[path][2]) for path in DOCUMENTS)} "
              f"fewer_loss_documents={sum(b[1] < a[1] for a, b in zip(image, jpeg))} "
              f"more_loss_documents={sum(b[1] > a[1] for a, b in zip(image, jpeg))} "
              f"equal_loss_documents={sum(b[1] == a[1] for a, b in zip(image, jpeg))}", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())

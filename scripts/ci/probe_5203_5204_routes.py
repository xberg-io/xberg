"""Count-only comparison of fixed OCR segmentation routes on pinned issue selections."""

import argparse
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import time

REFERENCE = "1c0f457ec35307984aee079fe07e6aa892f68e1f"
GROUPS = (("msg", "selector-msg/verify_5203.py", 3), ("jpeg", "selector-jpeg/verify_5204.py", 8))
ROUTES = (("default", None), ("auto", 3), ("block", 6))


def selections():
    groups = {}
    seen = set()
    for name, script, count in GROUPS:
        scope = runpy.run_path(script)
        paths = tuple(scope["DOCUMENTS"])
        if scope["REFERENCE"] != REFERENCE or len(paths) != count or len(set(paths)) != count:
            raise ValueError("invalid selection")
        if seen.intersection(paths):
            raise ValueError("overlapping selections")
        seen.update(paths)
        groups[name] = paths
    return groups


def manifest(path):
    return {
        cells[0]: cells
        for line in path.read_text().splitlines()
        if not line.startswith("#")
        and len(cells := line.split("\t")) in (6, 7)
        and cells[2].isdecimal()
    }


def measure(args, private, groups, route, psm):
    config = json.loads(Path("scripts/ci/corpus-baseline/config.json").read_text())
    if psm is not None:
        config["ocr"]["tesseract_config"]["psm"] = psm
    config_path = private / (route + ".json")
    config_path.write_text(json.dumps(config))
    only = private / "only"
    only.write_text("\n".join(path for paths in groups.values() for path in paths) + "\n")
    out = private / route
    command = [
        sys.executable, "scripts/ci/corpus-baseline.py", "run",
        "--exe", str(args.cli), "--root", str(args.corpus), "--reference", str(args.reference),
        "--require-reference", "--out", str(out), "--only", str(only), "--config", str(config_path),
        "--jobs", "4", "--timeout", "900", "--ledger", str(private / "no-acceptances.tsv"),
        "--time-limit", "5400", "--scan-limit", "600", "--noise-passes", "2",
    ]
    start = time.monotonic()
    result = subprocess.run(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
    if result.returncode not in (0, 1):
        raise ValueError("grader failed")
    measured = manifest(out / "manifest.tsv")
    findings = json.loads((out / "findings.json").read_text())
    rows = {row["path"]: row for row in findings["rows"]}
    expected = {path for paths in groups.values() for path in paths}
    if not findings["words_graded"] or set(measured) != expected:
        raise ValueError("incomplete grading")
    scores = {}
    for name, paths in groups.items():
        scores[name] = []
        for path in paths:
            row = rows.get(path, {})
            if measured[path][1] != "ok" or not (path in findings["ok"] or row.get("kind") == "lost"):
                raise ValueError("ungraded extraction")
            ocr_used = int(measured[path][3])
            if ocr_used not in (0, 1):
                raise ValueError("bad OCR flag")
            scores[name].append((int(measured[path][2]), int(row.get("lost_real", 0)),
                                 int(row.get("lost_numbers", 0)), ocr_used))
    print(f"route={route} seconds={time.monotonic() - start:.1f}", flush=True)
    return scores


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--select", type=Path)
    for name in ("cli", "corpus", "reference"):
        parser.add_argument("--" + name, type=Path)
    args = parser.parse_args()
    groups = selections()
    if args.select:
        args.select.write_text("\n".join(path for paths in groups.values() for path in paths) + "\n")
        return 0
    if not all((args.cli, args.corpus, args.reference)):
        raise ValueError("missing arguments")
    if (args.reference / "commit.txt").read_text().strip() != REFERENCE:
        raise ValueError("reference mismatch")
    reference = manifest(args.reference / "manifest.tsv")
    if any(path not in reference or not (args.corpus / path).is_file()
           for paths in groups.values() for path in paths):
        raise ValueError("missing inputs")
    with tempfile.TemporaryDirectory(prefix="ocr-route-counts-") as directory:
        baseline = None
        for route, psm in ROUTES:
            scores = measure(args, Path(directory), groups, route, psm)
            if baseline is None:
                baseline = scores
            for name, values in scores.items():
                previous = baseline[name]
                print(f"group={name} route={route} graded={len(values)} "
                      f"words={sum(v[0] for v in values)} lost={sum(v[1] for v in values)} "
                      f"numbers_lost={sum(v[2] for v in values)} ocr_docs={sum(v[3] for v in values)} "
                      f"word_improved={sum(v[1] < p[1] for v, p in zip(values, previous))} "
                      f"word_worse={sum(v[1] > p[1] for v, p in zip(values, previous))} "
                      f"number_improved={sum(v[2] < p[2] for v, p in zip(values, previous))} "
                      f"number_worse={sum(v[2] > p[2] for v, p in zip(values, previous))}", flush=True)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError):
        print("route_proof_status=invalid_or_incomplete", flush=True)
        sys.exit(1)

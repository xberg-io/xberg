"""Compare native-only and automatic OCR for the pinned #5205 selection without printing content."""

import argparse
import json
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import time

REFERENCE = "1c0f457ec35307984aee079fe07e6aa892f68e1f"


def selection(selector):
    scope = runpy.run_path(str(selector))
    if scope["REFERENCE"] != REFERENCE or len(scope["DOCUMENTS"]) != len(scope["ISSUES"]):
        raise ValueError("invalid selector")
    paths = tuple(path for path, issue in zip(scope["DOCUMENTS"], scope["ISSUES"]) if issue == "5205")
    if len(paths) != 5 or len(set(paths)) != 5:
        raise ValueError("invalid selection")
    return paths


def manifest(path):
    return {
        cells[0]: cells
        for line in path.read_text().splitlines()
        if not line.startswith("#")
        and len(cells := line.split("\t")) in (6, 7)
        and cells[2].isdecimal()
    }


def measure(args, private, paths, route):
    config = json.loads(Path("scripts/ci/corpus-baseline/config.json").read_text())
    if route == "native":
        config["ocr"]["enabled"] = False
    config_path = private / (route + ".json")
    config_path.write_text(json.dumps(config))
    only = private / "only"
    only.write_text("\n".join(paths) + "\n")
    out = private / route
    command = [
        sys.executable, "scripts/ci/corpus-baseline.py", "run",
        "--exe", str(args.cli), "--root", str(args.corpus), "--reference", str(args.reference),
        "--require-reference", "--out", str(out), "--only", str(only), "--config", str(config_path),
        "--jobs", "4", "--timeout", "900", "--ledger", str(private / "no-acceptances.tsv"),
        "--time-limit", "5400", "--scan-limit", "600", "--noise-passes", "2",
    ]
    started = time.monotonic()
    result = subprocess.run(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
    if result.returncode not in (0, 1):
        raise ValueError("grader failed")
    measured = manifest(out / "manifest.tsv")
    findings = json.loads((out / "findings.json").read_text())
    rows = {row["path"]: row for row in findings["rows"]}
    if not findings["words_graded"] or set(measured) != set(paths):
        raise ValueError("incomplete grading")
    values = []
    for path in paths:
        row = rows.get(path, {})
        if measured[path][1] != "ok" or not (path in findings["ok"] or row.get("kind") == "lost"):
            raise ValueError("ungraded extraction")
        ocr = int(measured[path][3])
        if ocr not in (0, 1) or (route == "native" and ocr):
            raise ValueError("unexpected OCR status")
        values.append((int(measured[path][2]), int(row.get("lost_real", 0)),
                       int(row.get("lost_numbers", 0)), ocr))
    print(f"route={route} seconds={time.monotonic() - started:.1f}", flush=True)
    return values


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--selector", required=True, type=Path)
    parser.add_argument("--select", type=Path)
    for name in ("cli", "corpus", "reference"):
        parser.add_argument("--" + name, type=Path)
    args = parser.parse_args()
    paths = selection(args.selector)
    if args.select:
        args.select.write_text("\n".join(paths) + "\n")
        return 0
    if not all((args.cli, args.corpus, args.reference)):
        raise ValueError("missing arguments")
    if (args.reference / "commit.txt").read_text().strip() != REFERENCE:
        raise ValueError("reference mismatch")
    reference = manifest(args.reference / "manifest.tsv")
    if any(path not in reference or not (args.corpus / path).is_file() for path in paths):
        raise ValueError("missing inputs")
    with tempfile.TemporaryDirectory(prefix="ocr-attribution-") as directory:
        native = measure(args, Path(directory), paths, "native")
        auto = measure(args, Path(directory), paths, "auto")
    for route, values in (("native", native), ("auto", auto)):
        print(f"route={route} graded={len(values)} words={sum(v[0] for v in values)} "
              f"lost={sum(v[1] for v in values)} numbers_lost={sum(v[2] for v in values)} "
              f"ocr_docs={sum(v[3] for v in values)}", flush=True)
    print(f"paired word_improved={sum(a[1] < n[1] for n, a in zip(native, auto))} "
          f"word_worse={sum(a[1] > n[1] for n, a in zip(native, auto))} "
          f"number_improved={sum(a[2] < n[2] for n, a in zip(native, auto))} "
          f"number_worse={sum(a[2] > n[2] for n, a in zip(native, auto))}", flush=True)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError):
        print("attribution_status=invalid_or_incomplete", flush=True)
        sys.exit(1)

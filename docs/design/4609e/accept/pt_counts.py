#!/usr/bin/env python3
"""pt_counts.py --corpus DIR --list FILE --out FILE [--jobs N]: paragraph groups of `pdftotext -layout` per document.

The same count corpus_delta5.py makes (runs of non-blank lines, a form feed is a blank line), computed on a host that
has pdftotext, so that the build host's delta can be graded against it (grade_pt.py)."""
import argparse
import concurrent.futures
import os
import subprocess
import sys


def count(pdf):
    try:
        p = subprocess.run(["pdftotext", "-layout", pdf, "-"], capture_output=True, text=True,
                           stdin=subprocess.DEVNULL, timeout=120)
    except subprocess.TimeoutExpired:
        return -1
    if p.returncode != 0:
        return -1
    groups, inside = 0, False
    for line in p.stdout.replace("\f", "\n\n").split("\n"):
        if line.strip():
            if not inside:
                groups += 1
            inside = True
        else:
            inside = False
    return groups


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--corpus", required=True)
    ap.add_argument("--list", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--jobs", type=int, default=4)
    a = ap.parse_args()
    rels = [x.strip() for x in open(a.list) if x.strip()]
    with concurrent.futures.ThreadPoolExecutor(max_workers=a.jobs) as pool:
        counts = list(pool.map(lambda rel: count(os.path.join(a.corpus, rel)), rels))
    with open(a.out, "w") as f:
        for rel, n in zip(rels, counts):
            f.write(f"{rel}\t{n}\n")
    print(f"PT-COUNTS documents {len(rels)} failed {sum(1 for n in counts if n < 0)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

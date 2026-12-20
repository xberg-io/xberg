#!/usr/bin/env python3
"""grade_pt.py PT_COUNTS DELTA_TSV...: put the pdftotext counts into column 9 of each corpus delta and print the
GRADE line of corpus_delta5.py for it (block count of changed, text-equal documents closer to or farther from
pdftotext). The delta is from a host with no pdftotext (column 9 is -1 there)."""
import sys

pt = {}
for line in open(sys.argv[1]):
    rel, n = line.rstrip("\n").split("\t")
    pt[rel] = int(n)
for path in sys.argv[2:]:
    rows = [l.rstrip("\n").split("\t") for l in open(path)][1:]
    ok = [r for r in rows if len(r) > 8]
    missing = sum(1 for r in ok if r[0] not in pt)
    for r in ok:
        r[8] = str(pt.get(r[0], -1))
    eq = [r for r in ok if r[3] == "True"]
    graded = [r for r in eq if int(r[8]) >= 0 and (int(r[6]) or int(r[7]))]
    closer = sum(1 for r in graded if abs(int(r[5]) - int(r[8])) < abs(int(r[4]) - int(r[8])))
    farther = sum(1 for r in graded if abs(int(r[5]) - int(r[8])) > abs(int(r[4]) - int(r[8])))
    base_err = sum(abs(int(r[4]) - int(r[8])) for r in graded)
    head_err = sum(abs(int(r[5]) - int(r[8])) for r in graded)
    print(f"GRADE {path.rsplit('/', 1)[-1]}: text-equal changed documents {len(graded)}; closer {closer}, "
          f"farther {farther}, equal {len(graded) - closer - farther}; distance base {base_err}, head {head_err}; "
          f"no count {missing}")

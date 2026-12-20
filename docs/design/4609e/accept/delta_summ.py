#!/usr/bin/env python3
"""Summarise a corpus delta tsv: text-equal documents only for the break counts, the text-changed ones apart."""
import sys

rows = [l.rstrip("\n").split("\t") for l in open(sys.argv[1])][1:]
ok = [r for r in rows if len(r) > 8]
eq = [r for r in ok if r[3] == "True"]
ne = [r for r in ok if r[3] != "True"]
print("documents", len(rows), "void", len(rows) - len(ok), "text equal", len(eq), "text changed", len(ne))
chg = [r for r in eq if int(r[6]) or int(r[7])]
print("text-equal documents with a break changed", len(chg), "added", sum(int(r[6]) for r in eq),
      "removed", sum(int(r[7]) for r in eq))
graded = [r for r in chg if int(r[8]) >= 0]
closer = sum(1 for r in graded if abs(int(r[5]) - int(r[8])) < abs(int(r[4]) - int(r[8])))
farther = sum(1 for r in graded if abs(int(r[5]) - int(r[8])) > abs(int(r[4]) - int(r[8])))
print("graded", len(graded), "closer", closer, "farther", farther, "equal", len(graded) - closer - farther,
      "dist base", sum(abs(int(r[4]) - int(r[8])) for r in graded), "head", sum(abs(int(r[5]) - int(r[8])) for r in graded))
print("text-changed documents (base words, head words, base blocks, head blocks):")
for r in ne:
    print(" ", r[0], r[1], r[2], r[4], r[5])

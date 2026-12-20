#!/usr/bin/env python3
"""summ3.py <result.tsv> [term|punct] [rows]: per family, markdown rows of an accept3 result.

Columns of a result row: id family format pairs oracle split false missed fingerprint verdict note oracle_p false_p
missed_p limit. `term` reads columns 4,6,7 (the guard keeps a no-mark line before a lowercase line joined); `punct`
reads oracle_p, false_p, missed_p. Prints per family: rows, pairs, oracle splits, build splits, false, missed, red rows,
limit cells (room says split and the sentence signal keeps the pair joined). With `rows`, each red row follows."""
import collections
import sys

path = sys.argv[1]
mode = sys.argv[2] if len(sys.argv) > 2 else "term"
show = len(sys.argv) > 3
fam = collections.OrderedDict()
reds = []
for line in open(path):
    f = line.rstrip("\n").split("\t")
    if f[0] == "id" or len(f) < 15 or f[2] != "markdown" or f[1] == "4499":
        continue
    pairs, split = int(f[3]), int(f[5])
    if mode == "punct":
        oracle, false, missed = int(f[11]), int(f[12]), int(f[13])
    else:
        oracle, false, missed = int(f[4]), int(f[6]), int(f[7])
    limit = int(f[14])
    kept = f[1] in ("keep", "list-2col", "prose-2col") and f[9] in ("RECORD", "same-as-base", "CHANGED")
    t = fam.setdefault(f[1], [0] * 8)
    t[0] += 1
    t[1] += pairs
    t[2] += oracle
    t[3] += split
    t[4] += false
    t[5] += missed
    t[7] += limit
    red = (false or missed) and not kept
    if f[9] == "CHANGED":
        red = True
    if f[9].startswith("RED"):
        red = True
    if f[0].endswith("-cross"):
        red = f[9].startswith("RED")
    if red:
        t[6] += 1
        reds.append((f[0], pairs, oracle, split, false, missed, f[9]))
print("family: rows pairs oracle split false missed red limit  (oracle=%s)" % mode)
tot = [0] * 8
for k, t in fam.items():
    print(f"{k}: rows={t[0]} pairs={t[1]} oracle={t[2]} split={t[3]} false={t[4]} missed={t[5]} red={t[6]} limit={t[7]}")
    tot = [a + b for a, b in zip(tot, t)]
print(f"ALL: rows={tot[0]} pairs={tot[1]} oracle={tot[2]} split={tot[3]} false={tot[4]} missed={tot[5]} red={tot[6]} limit={tot[7]}")
if show:
    for r in reds:
        print("RED", *r)

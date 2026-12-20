#!/usr/bin/env python3
"""cmp4499.py <base dir> <head dir>: which 4499 acceptance rows print different blocks at the head than at the base.

Each row of accept4499.py is saved by accept2.py --rows4499 as `<id>.<format>.blocks`, the printed paragraph blocks of
the row, one per paragraph, separated by `--`. A row is unchanged when its block list is equal. The rule of the lane:
no row changes from its value at the base build."""
import os
import sys

base, head = sys.argv[1], sys.argv[2]
names = sorted(x for x in os.listdir(base) if x.endswith(".blocks"))
changed = []
for name in names:
    other = os.path.join(head, name)
    if not os.path.exists(other):
        changed.append((name, "missing at the head"))
        continue
    if open(os.path.join(base, name)).read() != open(other).read():
        changed.append((name, "blocks differ"))
print(f"4499 ROWS: {len(names)} files, changed {len(changed)}")
for name, why in changed:
    print(f"CHANGED {name}: {why}")

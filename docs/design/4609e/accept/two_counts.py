#!/usr/bin/env python3
"""two_counts.py A.md B.md: word sequences of two Markdown outputs by the corpus-delta tokenizer (blocks) and by the
diag tokenizer (whole text); prints the counts, equality, and the first difference of each."""
import difflib
import re
import sys

MARKUP = re.compile(r"<[^>]+>|[*_#$|`]")


def by_blocks(t):
    bb = [b for b in (" ".join(MARKUP.sub(" ", x.replace("\\", "")).split()) for x in t.split("\n\n")) if b]
    return " ".join(bb).split()


def whole(t):
    return MARKUP.sub(" ", t.replace("\\", "")).split()


a, b = open(sys.argv[1]).read(), open(sys.argv[2]).read()
for name, f in (("blocks", by_blocks), ("whole", whole)):
    x, y = f(a), f(b)
    print(name, len(x), len(y), x == y)
    for op in difflib.SequenceMatcher(None, x, y, autojunk=False).get_opcodes():
        if op[0] != "equal":
            print("  ", op[0], " ".join(x[max(0, op[1] - 4):op[2] + 2])[:150], "||", " ".join(y[op[3]:op[4] + 2])[:150])
            break

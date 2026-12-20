#!/usr/bin/env python3
"""breaks_class2.py <breaks file> [top N]: classes of the ADDED breaks of one arm.

continue   the words before end with no mark at all and the words after start lowercase (the sentence goes on)
comma      the words before end with a comma and the words after start lowercase (the clause goes on)
closing    the words after start with a closing mark or hold only a mark (a mark leaves its word)
stop       the words before end a sentence (. ! ? : ; or a closer after one)
other      the words before end with no end mark and the words after start with a capital, a digit or a symbol
Reads the context lines `ADDED<TAB>before<TAB>||<TAB>after` of corpus_delta4.py; only documents whose words are equal
to the base have such lines. The total and each class are printed; with N, the documents with most `continue` +
`comma` breaks follow (public document names)."""
import collections
import sys

END = (".", "!", "?", ":", ";", "\u3002", "\uff1f", "\uff01")
CLOSE = (")", "]", "}", '"', "\u201d", "\u2019", "\u00bb")
cnt = collections.Counter()
per = collections.defaultdict(collections.Counter)
doc = None
for line in open(sys.argv[1]):
    line = line.rstrip("\n")
    if line.startswith("== "):
        doc = line[3:]
        continue
    f = line.split("\t")
    if f[0] != "ADDED" or len(f) < 4:
        continue
    before, after = f[1].strip(), f[3].strip()
    if not before or not after:
        continue
    core = before.rstrip("".join(CLOSE))
    if not any(ch.isalnum() for ch in after) or after[0] in ".,;:!?%)]}":
        k = "closing"
    elif core.endswith(END):
        k = "stop"
    elif after[0].islower() and core.endswith(","):
        k = "comma"
    elif after[0].islower() and (core[-1:].isalnum()):
        k = "continue"
    else:
        k = "other"
    cnt[k] += 1
    per[doc][k] += 1
total = sum(cnt.values())
print(dict(cnt), "total", total, "documents", len(per))
if len(sys.argv) > 2:
    top = sorted(per.items(), key=lambda kv: -(kv[1]["continue"] + kv[1]["comma"]))[: int(sys.argv[2])]
    for d, c in top:
        print(d, dict(c))

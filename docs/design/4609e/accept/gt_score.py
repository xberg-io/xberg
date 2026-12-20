#!/usr/bin/env python3
"""gt_score.py: paragraph breaks of the base and of each arm graded against the paragraph structure of a source.

The oracle is the ground-truth Markdown of the corpus (`ground_truth/pdf/<stem>.md`), which a person or the source
format wrote (a README, a LaTeX source), never the xberg build and never pdftotext. A boundary is a place between two
words where a new paragraph, heading, list item, table row or code fence begins. Both texts are reduced to the same
word stream (lowercase letters and digits). Each output word is matched to a ground-truth word by a sequence match.
Only a pair of adjacent output words that are adjacent ground-truth words is graded:
  TP  the output has a boundary there and the ground truth has one
  FP  the output has a boundary there and the ground truth has none      (a false split)
  FN  the output has no boundary there and the ground truth has one      (a missed split)
Added breaks (arm against base, documents whose word stream is equal) are classed right (ground truth has a boundary
there), wrong (it has none) or unmapped (the pair is not an adjacent ground-truth pair).

Usage: python3 -I gt_score.py --save DIR --gt DIR --arms a,b,c --out FILE [--max-words N]
Reads DIR/<tag>.base.md and DIR/<tag>.<arm>.md, where tag is the corpus path with "/" as "__". Prints per arm totals."""
import argparse
import difflib
import os
import re
import sys

WORD = re.compile(r"[^\W_]+", re.UNICODE)
STRUCT = re.compile(r"^\s{0,3}(#{1,6}\s|[*+-]\s|\d+[.)]\s|\||>|```|~~~)")


def stream(text):
    """(words, boundaries): boundaries are word indexes k with a paragraph start between word k-1 and word k."""
    words, bounds = [], set()
    pending = False
    fence = False
    for line in text.replace("\\", "").split("\n"):
        stripped = line.strip()
        if stripped.startswith("```") or stripped.startswith("~~~"):
            fence = not fence
            pending = True
            continue
        if fence:
            # code lines are separate lines of a block: a new line is not a paragraph start
            found = WORD.findall(line.lower())
            if found and pending:
                bounds.add(len(words))
                pending = False
            words.extend(found)
            continue
        if not stripped:
            pending = True
            continue
        if STRUCT.match(line):
            pending = True
        found = WORD.findall(re.sub(r"<[^>]+>", " ", line).lower())
        if found:
            if pending and words:
                bounds.add(len(words))
            pending = False
            words.extend(found)
        if stripped.startswith("#") or stripped.startswith("|"):
            pending = True
    return words, bounds


def matched(out_words, gt_words):
    """map[i] = index of the ground-truth word matched to output word i, or -1."""
    sm = difflib.SequenceMatcher(None, out_words, gt_words, autojunk=False)
    mp = [-1] * len(out_words)
    for a, b, n in sm.get_matching_blocks():
        for k in range(n):
            mp[a + k] = b + k
    return mp


def grade(out_words, out_bounds, mp, gt_bounds):
    tp = fp = fn = 0
    for i in range(1, len(out_words)):
        q0, q1 = mp[i - 1], mp[i]
        if q0 < 0 or q1 != q0 + 1:
            continue
        has_out = i in out_bounds
        has_gt = q1 in gt_bounds
        if has_out and has_gt:
            tp += 1
        elif has_out:
            fp += 1
        elif has_gt:
            fn += 1
    return tp, fp, fn


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--save", required=True)
    ap.add_argument("--gt", required=True)
    ap.add_argument("--arms", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--max-words", type=int, default=40000)
    a = ap.parse_args()
    arms = a.arms.split(",")
    tags = sorted(f[: -len(".base.md")] for f in os.listdir(a.save) if f.endswith(".base.md"))
    tot = {n: [0, 0, 0] for n in ["base"] + arms}
    added = {n: [0, 0, 0] for n in arms}
    removed = {n: [0, 0, 0] for n in arms}
    docs = {n: 0 for n in arms}
    rows = ["doc\tarm\tout_words\tgt_words\ttp\tfp\tfn\tadded_right\tadded_wrong\tadded_unmapped"]
    scored = 0
    for tag in tags:
        stem = os.path.splitext(os.path.basename(tag.replace("__", "/")))[0]
        gt_path = os.path.join(a.gt, stem + ".md")
        gw, gb = stream(open(gt_path).read())
        base_text = open(os.path.join(a.save, tag + ".base.md")).read()
        bw, bb = stream(base_text)
        if not gw or not bw or len(gw) > a.max_words or len(bw) > a.max_words:
            continue
        scored += 1
        bmap = matched(bw, gw)
        btp, bfp, bfn = grade(bw, bb, bmap, gb)
        for k, v in zip(range(3), (btp, bfp, bfn)):
            tot["base"][k] += v
        rows.append(f"{tag}\tbase\t{len(bw)}\t{len(gw)}\t{btp}\t{bfp}\t{bfn}\t\t\t")
        for arm in arms:
            p = os.path.join(a.save, f"{tag}.{arm}.md")
            if not os.path.exists(p):
                continue
            hw, hb = stream(open(p).read())
            hmap = bmap if hw == bw else matched(hw, gw)
            tp, fp, fn = grade(hw, hb, hmap, gb)
            docs[arm] += 1
            for k, v in zip(range(3), (tp, fp, fn)):
                tot[arm][k] += v
            ar = aw = au = 0
            if hw == bw:
                for pos in sorted(hb - bb):
                    q0, q1 = bmap[pos - 1], bmap[pos]
                    if q0 < 0 or q1 != q0 + 1:
                        au += 1
                    elif q1 in gb:
                        ar += 1
                    else:
                        aw += 1
                rr = rw = ru = 0
                for pos in sorted(bb - hb):
                    q0, q1 = bmap[pos - 1], bmap[pos]
                    if q0 < 0 or q1 != q0 + 1:
                        ru += 1
                    elif q1 in gb:
                        rr += 1
                    else:
                        rw += 1
                for k, v in zip(range(3), (rr, rw, ru)):
                    removed[arm][k] += v
            for k, v in zip(range(3), (ar, aw, au)):
                added[arm][k] += v
            rows.append(f"{tag}\t{arm}\t{len(hw)}\t{len(gw)}\t{tp}\t{fp}\t{fn}\t{ar}\t{aw}\t{au}")
    with open(a.out, "w") as f:
        f.write("\n".join(rows) + "\n")
    print(f"GT-DOCS scored {scored} of {len(tags)} (documents with a ground truth, at most {a.max_words} words)")
    t = tot["base"]
    prec = t[0] / max(1, t[0] + t[1])
    rec = t[0] / max(1, t[0] + t[2])
    print(f"GT-ARM base tp {t[0]} fp {t[1]} fn {t[2]} precision {prec:.3f} recall {rec:.3f}")
    for n in arms:
        t = tot[n]
        prec = t[0] / max(1, t[0] + t[1])
        rec = t[0] / max(1, t[0] + t[2])
        print(f"GT-ARM {n} docs {docs[n]} tp {t[0]} fp {t[1]} fn {t[2]} precision {prec:.3f} recall {rec:.3f} "
              f"added right {added[n][0]} wrong {added[n][1]} unmapped {added[n][2]} "
              f"removed right {removed[n][0]} wrong {removed[n][1]} unmapped {removed[n][2]}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

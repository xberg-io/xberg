#!/usr/bin/env python3
"""corpus_delta.py: paragraph breaks added and removed per document, base against head arms, words and order checked.

For each PDF of the list: extract Markdown with the base build, then with the head build once for each arm (the
arm is the value of XBERG_R4609 on the head run only; a scratch prototype reads it, the product does not), split
each output into blocks (blank-line separated) and compare:
  text     the word sequence of all blocks is equal (a difference is a text change: red whatever the breaks do)
  added    paragraph breaks the head has and the base lacks (a boundary at the same word position)
  removed  breaks the base has and the head lacks
A breaks file lists, for each changed document, the words on both sides of each added or removed break, so that a
person reads the page next to the base (a changed cell is triaged by reading, not by count).

Usage: python3 -I corpus_delta.py --base BIN --head BIN --list FILE --corpus DIR --out DIR --arm NAME=VALUE ...
                                  [--jobs N]
"""
import argparse
import concurrent.futures
import os
import re
import subprocess
import sys
import tempfile


def extract(binary, pdf, env_extra, cache_root):
    env = dict(os.environ)
    env.update(env_extra)
    env["XBERG_CACHE_DIR"] = tempfile.mkdtemp(dir=cache_root)
    try:
        p = subprocess.run([binary, "extract", pdf, "--ocr", "false", "--content-format", "markdown", "--no-cache",
                            "true", "--no-config-discovery"], capture_output=True, text=True,
                           stdin=subprocess.DEVNULL, timeout=300, env=env)
    except subprocess.TimeoutExpired:
        return None
    return p.stdout if p.returncode == 0 else None


def pdftotext_blocks(pdf):
    """Paragraph groups of `pdftotext -layout`: runs of lines between blank lines (the reference reading of the page)."""
    try:
        p = subprocess.run(["pdftotext", "-layout", pdf, "-"], capture_output=True, text=True,
                           stdin=subprocess.DEVNULL, timeout=120)
    except (subprocess.TimeoutExpired, FileNotFoundError):
        # design-4609d: m3 has no pdftotext; the counts come from pt_counts.py on a Linux host and grade_pt.py.
        return -1
    if p.returncode != 0:
        return -1
    groups = 0
    inside = False
    for line in p.stdout.replace("\f", "\n\n").split("\n"):
        if line.strip():
            if not inside:
                groups += 1
            inside = True
        else:
            inside = False
    return groups


MARKUP = re.compile(r"<[^>]+>|[*_#$|`]")


def blocks_of(text):
    """Blocks with the markdown marks removed: a split moves an emphasis or heading mark, never a word. A backslash
    escape ("1\\." at the start of a paragraph, where a list marker would form) is removed without a space: the
    escape is markup, and the word is the same word (design-4609c round 1 counted "1\\." as the two words "1" and ".")."""
    return [b for b in (" ".join(MARKUP.sub(" ", x.replace("\\", "")).split()) for x in text.split("\n\n")) if b]


def headings_of(text):
    return sum(1 for line in text.split("\n") if line.startswith("#"))


def boundaries(blocks):
    pos, out = 0, []
    for b in blocks[:-1]:
        pos += len(b.split())
        out.append(pos)
    return out


def one(job):
    rel, a = job
    pdf = os.path.join(a.corpus, rel)
    base = extract(a.base, pdf, {}, a.cache)
    results = {}
    keep = a.save and os.path.exists(os.path.join(a.gt, os.path.splitext(os.path.basename(rel))[0] + ".md"))
    tag = rel.replace("/", "__")
    if keep and base is not None:
        with open(os.path.join(a.save, tag + ".base.md"), "w") as f:
            f.write(base)
    for arm in a.arm:
        name, value = arm.split("=", 1)
        head = extract(a.head, pdf, {} if value == "OFF" else {"XBERG_R4609C": value}, a.cache)
        if keep and head is not None:
            with open(os.path.join(a.save, f"{tag}.{name}.md"), "w") as f:
                f.write(head)
        if base is None or head is None:
            results[name] = ("VOID", None)
            continue
        bb, hb = blocks_of(base), blocks_of(head)
        bw, hw = " ".join(bb).split(), " ".join(hb).split()
        text_equal = bw == hw
        bpos, hpos = set(boundaries(bb)), set(boundaries(hb))
        added, removed = sorted(hpos - bpos), sorted(bpos - hpos)
        ctx = []
        if text_equal:
            for kind, ps in (("ADDED", added), ("REMOVED", removed)):
                for p in ps:
                    ctx.append(f"{kind}\t{' '.join(hw[max(0, p - 6):p])}\t||\t{' '.join(hw[p:p + 6])}")
        pt = pdftotext_blocks(pdf)
        results[name] = ((len(bw), len(hw), text_equal, len(bb), len(hb), len(added), len(removed), pt,
                          headings_of(base), headings_of(head)), ctx)
    return rel, results


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", required=True)
    ap.add_argument("--head", required=True)
    ap.add_argument("--list", required=True)
    ap.add_argument("--corpus", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--arm", action="append", required=True)
    ap.add_argument("--jobs", type=int, default=6)
    ap.add_argument("--save", help="directory: keep the Markdown of base and each arm for documents that have a ground truth")
    ap.add_argument("--gt", help="directory of ground-truth Markdown files (<stem>.md)")
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    a.cache = tempfile.mkdtemp(dir=a.out)
    rels = [x.strip() for x in open(a.list) if x.strip()]
    names = [x.split("=", 1)[0] for x in a.arm]
    rows = {n: [] for n in names}
    ctxs = {n: [] for n in names}
    with concurrent.futures.ThreadPoolExecutor(max_workers=a.jobs) as pool:
        for rel, results in pool.map(one, [(r, a) for r in rels]):
            for n in names:
                res, ctx = results[n]
                if res == "VOID":
                    rows[n].append(f"{rel}\tVOID")
                    continue
                rows[n].append(f"{rel}\t" + "\t".join(str(x) for x in res))
                if ctx:
                    ctxs[n].append(f"== {rel}")
                    ctxs[n].extend(ctx)
    header = ("doc\tbase_words\thead_words\ttext_equal\tbase_blocks\thead_blocks\tadded\tremoved\tpdftotext_blocks"
              "\tbase_headings\thead_headings")
    for n in names:
        with open(os.path.join(a.out, f"delta-{n}.tsv"), "w") as f:
            f.write(header + "\n" + "\n".join(rows[n]) + "\n")
        with open(os.path.join(a.out, f"breaks-{n}.txt"), "w") as f:
            f.write("\n".join(ctxs[n]) + "\n")
        ok = [r.split("\t") for r in rows[n] if "\tVOID" not in r]
        print(f"ARM {n}: documents {len(rows[n])} void {len(rows[n]) - len(ok)}; "
              f"text changed {sum(1 for r in ok if r[3] != 'True')}; "
              f"documents with a break added {sum(1 for r in ok if int(r[6]) > 0)}, "
              f"removed {sum(1 for r in ok if int(r[7]) > 0)}; "
              f"breaks added {sum(int(r[6]) for r in ok)}, removed {sum(int(r[7]) for r in ok)}")
        graded = [r for r in ok if int(r[8]) >= 0 and (int(r[6]) or int(r[7]))]
        closer = sum(1 for r in graded if abs(int(r[5]) - int(r[8])) < abs(int(r[4]) - int(r[8])))
        farther = sum(1 for r in graded if abs(int(r[5]) - int(r[8])) > abs(int(r[4]) - int(r[8])))
        base_err = sum(abs(int(r[4]) - int(r[8])) for r in graded)
        head_err = sum(abs(int(r[5]) - int(r[8])) for r in graded)
        print(f"GRADE {n}: changed documents {len(graded)}; block count closer to pdftotext {closer}, farther {farther}, "
              f"equal {len(graded) - closer - farther}; total distance to pdftotext base {base_err}, head {head_err}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

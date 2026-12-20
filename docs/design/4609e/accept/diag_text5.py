#!/usr/bin/env python3
"""diag_text.py: why the word sequence of a document changes under the prototype.
For each document: base twice (is the base stable?), the prototype with no arm (is the prototype inert?), the
prototype with the arm. Reports the word counts, whether each pair is equal, the multiset difference of the arm
against the base, and the first differing words in context (documents under 80000 words).
Usage: python3 -I diag_text.py --base BIN --head BIN --arm VALUE --corpus DIR --list FILE --jobs N"""
import argparse
import collections
import concurrent.futures
import difflib
import os
import re
import subprocess
import tempfile

MARKUP = re.compile(r"<[^>]+>|[*_#$|`]")


def extract(binary, pdf, env_extra, cache_root):
    env = dict(os.environ)
    env.pop("XBERG_R4609C", None)
    env.update(env_extra)
    env["XBERG_CACHE_DIR"] = tempfile.mkdtemp(dir=cache_root)
    try:
        p = subprocess.run([binary, "extract", pdf, "--ocr", "false", "--content-format", "markdown", "--no-cache",
                            "true", "--no-config-discovery"], capture_output=True, text=True,
                           stdin=subprocess.DEVNULL, timeout=400, env=env)
    except subprocess.TimeoutExpired:
        return None
    return MARKUP.sub(" ", p.stdout.replace("\\", "")).split() if p.returncode == 0 else None


def one(job):
    rel, a = job
    pdf = os.path.join(a.corpus, rel)
    b1 = extract(a.base, pdf, {}, a.cache)
    b2 = extract(a.base, pdf, {}, a.cache)
    off = extract(a.head, pdf, {}, a.cache)
    h = extract(a.head, pdf, {"XBERG_R4609C": a.arm}, a.cache)
    lines = []
    if None in (b1, b2, off, h):
        return rel, [f"{rel}\tVOID"]
    lines.append(f"{rel}\tbase {len(b1)} base2 {len(b2)} off {len(off)} arm {len(h)}\tbase==base2 {b1 == b2}\t"
                 f"off==base {off == b1}\tarm==base {h == b1}")
    if h != b1:
        plus = collections.Counter(h) - collections.Counter(b1)
        minus = collections.Counter(b1) - collections.Counter(h)
        lines.append(f"  multiset: gained {sum(plus.values())} lost {sum(minus.values())} "
                     f"gained-top {plus.most_common(4)} lost-top {minus.most_common(4)}")
        if len(b1) < 80000:
            sm = difflib.SequenceMatcher(None, b1, h, autojunk=False)
            n = 0
            for tag, i1, i2, j1, j2 in sm.get_opcodes():
                if tag == "equal":
                    continue
                lines.append(f"  {tag} base[{' '.join(b1[max(0, i1 - 4):i1])} <<{' '.join(b1[i1:i2][:12])}>> "
                             f"{' '.join(b1[i2:i2 + 3])}] arm[<<{' '.join(h[j1:j2][:12])}>>]")
                n += 1
                if n >= 4:
                    break
    return rel, lines


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", required=True)
    ap.add_argument("--head", required=True)
    ap.add_argument("--arm", required=True)
    ap.add_argument("--corpus", required=True)
    ap.add_argument("--list", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--jobs", type=int, default=8)
    a = ap.parse_args()
    a.cache = tempfile.mkdtemp(dir=a.out)
    rels = [x.strip() for x in open(a.list) if x.strip()]
    with concurrent.futures.ThreadPoolExecutor(max_workers=a.jobs) as pool:
        for rel, lines in pool.map(one, [(r, a) for r in rels]):
            print("\n".join(lines), flush=True)


if __name__ == "__main__":
    main()

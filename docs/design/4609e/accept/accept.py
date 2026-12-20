#!/usr/bin/env python3
"""Acceptance script for issue 4609: a comma-separated list in one PDF column joins into one paragraph.

Generates its own one-page PDFs (Helvetica, one or two columns; no partner document), extracts each with the xberg
CLI and reads the printed paragraph blocks. The oracle is not the code under test: a pair of adjacent source lines
is "joined" when one printed block holds the first line, a space and the second line, and "split" otherwise. The
expected value of a pair comes from the issue ("comma-separated list lines split as the layout shows them; running
prose that wraps after a comma still joins") and from what the base does (a cell the issue does not name keeps its
base value). Public corpus pages are measured by corpus_delta.py, not here.

Row kinds (one cell per row and output format; `--formats plain,markdown`, plain must equal the base cell):
  list    lines of a comma-separated list, each line one entry or a few: every adjacent pair splits at the head
  prose   running text that wraps with a comma at some line ends: every adjacent pair joins (a false split is red)
  keep    contexts the issue does not name: pairs equal the value of the base build (pin file)
  batch   seeded random pages of the two kinds above; the cell is a count of wrong pairs, expected 0

Usage: python3 -I accept.py --bin <xberg> --out <dir> [--result <file>] [--pins <result file of the base run>]
                            [--batch N] [--seed S]
Env vars pass through to the binary (a scratch prototype may read them; the product does not).
"""
import argparse
import importlib.util
import os
import random
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
_spec = importlib.util.spec_from_file_location("accept4499", os.path.join(HERE, "accept4499.py"))
A = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(A)

Page, L, Heading, GAP_ITEM, wrap, norm, blocks_of, text_width = (
    A.Page, A.L, A.Heading, A.GAP_ITEM, A.wrap, A.norm, A.blocks_of, A.text_width)

ONE_COL = 475.0 - 2   # one column page: the text width the generator allows a line
NOUNS = ("harbor meadow lantern orchard compass thimble granite willow ferry quarry timber anchor bridge cellar dune "
         "fjord glacier hollow island juniper kettle lagoon mast nectar oasis pebble pasture beacon cobble saddle "
         "marble embers copper velvet falcon thistle bramble cinder pewter walnut linen tallow rudder sextant "
         "barrel mortar ladder trowel hammock furnace").split()
PARTS = ("washer rivet bolt nut screw pin clip anchor bracket hinge latch hasp strap clamp spring cotter dowel stud "
         "grommet collar ferrule shim spacer bushing gasket flange sleeve plug cap seal ring key bar axle cam "
         "chuck valve piston rotor stator nozzle gear").split()
# second language, ASCII only so that Helvetica's WinAnsi table needs no accents (Spanish without diacritics)
ES = ("casa perro gato mesa silla libro puerta ventana camino monte rio campo barco puente torre plaza calle "
      "huerto cocina jardin pared techo suelo vela remo ancla faro playa arena roca nube viento lluvia nieve "
      "sombra espejo llave cesta jarra plato vaso cuchara tenedor cuchillo manta almohada").split()
PHRASE_HEAD = "old new red blue tall small broad narrow quiet loud cold warm dry wet bright dim".split()
PHRASE_ES = "viejo nuevo rojo azul alto bajo ancho largo mudo frio seco claro oscuro lento".split()

PROSE_WORDS = ("the of and to in that is was for on with as by at from this be are or an which had but have not it "
               "they were all their there been one more when who will would about out up some other into time then "
               "them so than first these two may only can people over new after made also did many before must "
               "through back years where much way well down should because each just those long very our work "
               "keeper lamp harbour table record month spare store office quay pier beacon copper valve gasket "
               "bolt plate torque pattern value tag oil mark gauge vent plug flange").split()
PROSE_ES = ("el la de que y en un ser se no haber por con su para como estar tener le lo todo pero mas hacer o poder "
            "decir este ir otro ese si me ya ver porque dar cuando muy sin vez mucho saber que sobre tambien me "
            "hasta hay donde quien desde todo nos durante todos uno les ni contra otros ese eso ante ellos e esto "
            "puerto faro barco muelle llave mesa libro registro mes lampara oficina").split()

ROWS = []


def pairs_of(lines):
    return [(lines[i], lines[i + 1]) for i in range(len(lines) - 1)]


def row(rid, kind, columns, expect, note, title="Notes", tail=None):
    """columns: lists of source lines (strings or Heading); expect: 'split', 'join' or 'base' for every pair."""
    page = Page([[x if isinstance(x, (Heading, str)) else x for x in col] for col in columns], title=title)
    ROWS.append(dict(id=rid, kind=kind, page=page, columns=columns, expect=expect, note=note))


def comma_lines(words, rng, count, per_line, last_period=False):
    """count lines of `per_line` (min, max) words each; every line ends with a comma."""
    out, i = [], 0
    for n in range(count):
        k = rng.randint(*per_line)
        chunk = [words[(i + j) % len(words)] for j in range(k)]
        i += k
        out.append(", ".join(chunk) + ",")
    if last_period:
        out[-1] = out[-1][:-1] + "."
    return out


def phrase_lines(adjs, nouns, rng, count, per_line):
    out = []
    for n in range(count):
        k = rng.randint(*per_line)
        items = [f"{adjs[(n * 3 + j) % len(adjs)]} {nouns[(n * 5 + j * 7) % len(nouns)]}" for j in range(k)]
        out.append(", ".join(items) + ",")
    return out


def fits(lines, width):
    return all(text_width(x) <= width for x in lines)


def comma_prose(words, rng, sentences, comma_every=(2, 5)):
    """Random running text with a comma after every few words, so about a quarter of wrapped lines end in one."""
    out = []
    for s in range(sentences):
        n = rng.randint(8, 22)
        toks = [rng.choice(words) for _ in range(n)]
        toks[0] = toks[0].capitalize()
        k = rng.randint(*comma_every)
        for pos in range(k, n - 1, rng.randint(*comma_every)):
            toks[pos] += ","
        out.append(" ".join(toks) + ".")
    return " ".join(out)


def prose_lines(words, rng, width, sentences=3):
    return wrap(comma_prose(words, rng, sentences), width)


# --- list rows: the issue's row first (the #4499 acceptance row open-comma-list: two columns of word triples)
_rng = random.Random(4609)
_ls = lambda n, a, b: comma_lines(NOUNS, random.Random(n), 10, (a, b))
_cl = [t.replace(" ", ", ") + "," for t in A.triples(A.VOCAB, 0, 10)]
_cr = [t.replace(" ", ", ") + "," for t in A.triples(A.VOCAB, 30, 10)]
row("list-open-comma-list", "list", [_cl, _cr], "split",
    "the #4499 row open-comma-list: two columns of three words per line, each line ends with a comma", title="Word list")
row("list-words-3-onecol", "list", [_cl], "split", "one column, three words per line")
row("list-words-1-per-line", "list", [[w + "," for w in NOUNS[:12]]], "split", "one word per line")
row("list-words-1-to-5", "list", [comma_lines(NOUNS, random.Random(1), 14, (1, 5))], "split",
    "one to five words per line, ragged lengths")
row("list-phrases-2-3", "list", [phrase_lines(PHRASE_HEAD, NOUNS, random.Random(2), 12, (1, 2))], "split",
    "two-word phrases, one or two on a line")
row("list-parts", "list", [comma_lines(PARTS, random.Random(3), 12, (2, 4))], "split",
    "second document kind: a parts list")
row("list-es-words", "list", [comma_lines(ES, random.Random(4), 12, (2, 4))], "split", "second language: Spanish words")
row("list-es-phrases", "list", [phrase_lines(PHRASE_ES, ES, random.Random(5), 12, (1, 2))], "split",
    "second language: Spanish phrases (adjective after the noun order is not modelled)")
_last = comma_lines(NOUNS, random.Random(6), 10, (2, 4), last_period=True)
row("list-ends-with-period", "list", [_last[:-1] + [_last[-1]]], "split",
    "the last line ends with a full stop: the pairs above it are comma lines")
row("list-under-heading", "list", [[Heading("Species")] + comma_lines(NOUNS, random.Random(7), 12, (2, 4))], "split",
    "a heading above the list")
row("list-wide-measure", "list", [comma_lines(NOUNS, random.Random(8), 12, (6, 9))], "split",
    "six to nine words per line, ragged: the measure is the longest line of the list")
row("list-short-two-lines", "list", [comma_lines(NOUNS, random.Random(9), 2, (3, 3))], "keep-base",
    "two lines only: the cell is not named by the issue (a run of two shows no layout), keeps the base value")

# --- prose rows (running prose wraps after a comma: the pair joins)
for rid, words, width, seed, note in (
        ("prose-en-two-col-width", PROSE_WORDS, A.COL_WIDTH, 11, "English prose at the two-column measure"),
        ("prose-en-one-col-width", PROSE_WORDS, ONE_COL, 12, "English prose at the page measure"),
        ("prose-en-mid-width", PROSE_WORDS, 330.0, 13, "English prose at a 330 pt measure"),
        ("prose-es-two-col-width", PROSE_ES, A.COL_WIDTH, 14, "second language: Spanish prose"),
        ("prose-es-one-col-width", PROSE_ES, ONE_COL, 15, "second language: Spanish prose at the page measure")):
    ln = prose_lines(words, random.Random(seed), width, sentences=4)
    row(rid, "prose", [ln], "join", note)
_p = prose_lines(PROSE_WORDS, random.Random(16), A.COL_WIDTH, 4)
row("prose-two-columns", "prose", [_p[:len(_p) // 2], _p[len(_p) // 2:]], "base",
    "two columns of one text: the break between the columns is the corridor rule of #4549, not this one")

# --- numbered and lettered lists: markers already split them at the base (a context that must not change)
_items = [f"{n}. " + t for n, t in enumerate(comma_lines(NOUNS, random.Random(17), 8, (2, 3)), 1)]
row("keep-numbered-list", "keep", [_items], "base", "numbered items, each line ends with a comma")
_items = [f"{chr(97 + n)}) " + t for n, t in enumerate(comma_lines(NOUNS, random.Random(18), 8, (2, 3)))]
row("keep-lettered-list", "keep", [_items], "base", "lettered items, each line ends with a comma")
_items = []
for n in range(1, 4):
    _items += wrap(f"{n}. " + comma_prose(PROSE_WORDS, random.Random(20 + n), 1), A.COL_WIDTH)
row("keep-numbered-wrapped-items", "keep", [_items], "base", "numbered items that wrap (running prose in each item)")
row("keep-prose-then-list", "keep", [prose_lines(PROSE_WORDS, random.Random(30), A.COL_WIDTH, 2) + [GAP_ITEM] +
                                      comma_lines(NOUNS, random.Random(31), 6, (2, 3))], "base",
    "a prose paragraph, a blank line, a comma list under it")


# ---------------------------------------------------------------- output reading
def run(binary, pdf, fmt):
    p = subprocess.run([binary, "extract", pdf, "--ocr", "false", "--content-format", fmt, "--no-cache", "true",
                        "--no-config-discovery"], capture_output=True, text=True, stdin=subprocess.DEVNULL,
                       timeout=600)
    return p.returncode, p.stdout, p.stderr


def source_lines(col):
    return [str(x) for x in col if x != GAP_ITEM and not isinstance(x, Heading)]


def pair_cells(columns, blocks):
    """For each adjacent pair of source lines in a column (a heading or a gap ends the pair): joined or split."""
    cells = []
    for col in columns:
        run_ = []
        for x in col:
            if x == GAP_ITEM or isinstance(x, Heading):
                cells.extend(_cells(run_, blocks))
                run_ = []
            else:
                run_.append(str(x))
        cells.extend(_cells(run_, blocks))
    return cells


def _cells(lines, blocks):
    out = []
    for a, b in pairs_of(lines):
        key = norm(a) + " " + norm(b)
        out.append(any(key in blk for blk in blocks))
    return out


def write_page(r, out):
    pdf = os.path.join(out, r["id"] + ".pdf")
    with open(pdf, "wb") as f:
        f.write(A.build_pdf(r["page"]))
    return pdf


def verdict_for(r, cells, pin):
    n = len(cells)
    j = sum(cells)
    summary = f"{j}/{n}"
    if r["expect"] == "split":
        wrong = j
    elif r["expect"] == "join":
        wrong = n - j
    else:
        wrong = 0 if pin is None else (0 if pin == summary else 1)
    return summary, wrong


# ---------------------------------------------------------------- seeded batches
def batch_list_page(rng):
    kind = rng.choice(["words", "phrases"])
    lang = rng.choice(["en", "es"])
    cnt = rng.randint(5, 16)
    if kind == "words":
        words = {"en": rng.choice([NOUNS, PARTS]), "es": ES}[lang]
        lines = comma_lines(words, rng, cnt, (rng.randint(1, 3), rng.randint(3, 7)))
    else:
        adjs, nouns = (PHRASE_HEAD, NOUNS) if lang == "en" else (PHRASE_ES, ES)
        lines = phrase_lines(adjs, nouns, rng, cnt, (1, rng.randint(1, 3)))
    if rng.random() < 0.3:
        lines[-1] = lines[-1][:-1] + "."
    width = A.COL_WIDTH if rng.random() < 0.5 else ONE_COL
    if not fits(lines, width):
        lines = [x for x in lines if text_width(x) <= width]
    return lines


def batch_prose_page(rng):
    lang = rng.choice(["en", "es"])
    words = PROSE_WORDS if lang == "en" else PROSE_ES
    width = rng.choice([A.COL_WIDTH, 300.0, 380.0, ONE_COL])
    return prose_lines(words, rng, width, sentences=rng.randint(3, 6))


def run_batch(binary, out, fmt, count, seed):
    """Returns {kind: (pages, pairs, wrong_pairs, comma_pairs, comma_wrong)}."""
    stats = {"list": [0, 0, 0, 0, 0], "prose": [0, 0, 0, 0, 0]}
    rng = random.Random(seed)
    for n in range(count):
        for kind, gen in (("list", batch_list_page), ("prose", batch_prose_page)):
            lines = gen(rng)
            r = dict(id=f"batch-{kind}-{n:03d}", page=Page([L(*lines)], title="Notes"), columns=[L(*lines)])
            pdf = write_page(r, out)
            rc, text, err = run(binary, pdf, fmt)
            blocks = blocks_of(text)
            if rc != 0 or not blocks:
                print(f"VOID {r['id']} rc={rc} {err.strip()[:80]!r}")
                continue
            cells = _cells(lines, blocks)
            ends_comma = [a.rstrip().endswith(",") for a, _ in pairs_of(lines)]
            st = stats[kind]
            st[0] += 1
            st[1] += len(cells)
            wrong = [(not c) if kind == "prose" else c for c in cells]
            st[2] += sum(wrong)
            st[3] += sum(ends_comma)
            st[4] += sum(w and e for w, e in zip(wrong, ends_comma))
    return stats


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin")
    ap.add_argument("--out", required=True)
    ap.add_argument("--result")
    ap.add_argument("--pins")
    ap.add_argument("--batch", type=int, default=60)
    ap.add_argument("--seed", type=int, default=4609)
    ap.add_argument("--formats", default="markdown,plain")
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    pins = {}
    if a.pins:
        for line in open(a.pins):
            f = line.rstrip("\n").split("\t")
            if len(f) > 5 and f[0] != "id":
                pins[(f[0], f[2])] = f[4]
    out_lines = ["id\tkind\tformat\tpairs\tjoined\texpected\tverdict\tnote"]
    for r in ROWS:
        pdf = write_page(r, a.out)
        if not a.bin:
            continue
        for fmt in a.formats.split(","):
            rc, text, err = run(a.bin, pdf, fmt)
            blocks = blocks_of(text)
            if rc != 0 or not blocks:
                out_lines.append(f"{r['id']}\t{r['kind']}\t{fmt}\t0\tNA\t{r['expect']}\tVOID rc={rc}\t{r['note']}")
                continue
            cells = pair_cells(r["columns"], blocks)
            with open(os.path.join(a.out, f"{r['id']}.{fmt}.txt"), "w") as f:
                f.write(text)
            summary, wrong = verdict_for(r, cells, pins.get((r["id"], fmt)))
            if fmt == "plain" or r["expect"] in ("keep-base", "base"):
                # the issue names Markdown; plain and the cells it does not name keep the base value
                pin = pins.get((r["id"], fmt))
                verdict = "RECORD" if pin is None else ("green" if pin == summary else "RED-PIN")
                exp = "base"
            else:
                verdict = "green" if wrong == 0 else f"RED({wrong})"
                exp = r["expect"]
            out_lines.append(f"{r['id']}\t{r['kind']}\t{fmt}\t{len(cells)}\t{summary}\t{exp}\t{verdict}\t{r['note']}")
    if a.bin and a.batch:
        for fmt in a.formats.split(","):
            stats = run_batch(a.bin, os.path.join(a.out, "batch-" + fmt), fmt, a.batch, a.seed)
            for kind, (pages, pairs, wrong, comma_pairs, comma_wrong) in stats.items():
                note = (f"{pages} seeded pages, {pairs} line pairs, {wrong} wrong; {comma_pairs} pairs end with a "
                        f"comma, {comma_wrong} of them wrong")
                if fmt == "plain":
                    verdict = "RECORD"
                else:
                    verdict = "green" if wrong == 0 else f"RED({wrong})"
                os.makedirs(os.path.join(a.out, "batch-" + fmt), exist_ok=True)
                out_lines.append(f"batch-{kind}\tbatch\t{fmt}\t{pairs}\t{pairs - wrong if kind == 'prose' else wrong}"
                                 f"\t{'all join' if kind == 'prose' else 'all split'}\t{verdict}\t{note}")
    text = "\n".join(out_lines) + "\n"
    sys.stdout.write(text)
    if a.result:
        with open(a.result, "w") as f:
            f.write(text)
    if A.TOO_WIDE:
        sys.stderr.write("LINES TOO WIDE FOR THEIR COLUMN:\n" + "\n".join(sorted(set(A.TOO_WIDE))) + "\n")
        return 3
    return 0


if __name__ == "__main__":
    sys.exit(main())

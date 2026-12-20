#!/usr/bin/env python3
"""Acceptance script for issue 4609, second design: a line of one column ends hard when the next line's first word,
with one space, would have fitted in the room left on the line.

Generates its own one-page PDFs (Helvetica; no partner document), extracts each with the xberg CLI and reads the
printed paragraph blocks. THE ORACLE IS NOT THE CODE UNDER TEST. For each pair of adjacent source lines of one
paragraph group it is the exact test of the owner's sentence on the generator's own glyph advances (Adobe AFM
Helvetica): the room left on the line, against the widest line of the column on the page, is at least the width of the
next line's first word plus one 0.278 em space. A line that ends in a hyphen continues its word and is never a hard end.
  oracle SPLIT  the layout proves a hard end: the two lines must be in different printed blocks
  oracle JOIN   the layout shows a wrap (or cannot show a hard end): the two lines must be in one block
A cell the oracle calls SPLIT and the build joins is MISSED; a cell the oracle calls JOIN and the build splits is FALSE.
Every row prints, for the build under test, pairs / oracle splits / splits / false / missed. The base joins every pair,
so at the base `missed` equals the oracle's splits and `false` is 0. A row is green when both are 0.

Row families: list (one column of short lines; words or phrases; ends with a comma, with nothing, a full stop, a
semicolon; English, Spanish, a parts list), list-intro (the same under a full-measure prose paragraph), prose (several
paragraphs one under another with no gap or indent; ragged, justified with Tw, hyphenated; English, Spanish), keep
(markers, wrapped numbered items, two columns), batch (seeded random pages of each family). The 4499 rows run beside
them with --rows4499: their printed blocks are saved so that cmp4499.py can compare a head with the base block by block.

Usage: python3 -I accept2.py --bin <xberg> --out <dir> [--result <file>] [--pins <base result>] [--batch N]
                             [--seed S] [--rows4499]
The arm of a scratch prototype comes from the environment (XBERG_R4609B); the product has no switch.
"""
import argparse
import importlib.util
import os
import random
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
_spec = importlib.util.spec_from_file_location("accept_1", os.path.join(HERE, "accept.py"))
M = importlib.util.module_from_spec(_spec)
_argv = sys.argv
sys.argv = [sys.argv[0]]
_spec.loader.exec_module(M)
sys.argv = _argv
A = M.A
Just, Line, Heading, GAP_ITEM, Page = A.Just, A.Line, A.Heading, A.GAP_ITEM, A.Page
tw, norm, blocks_of = A.text_width, A.norm, A.blocks_of
BODY = A.BODY
SPACE = 0.278 * BODY
ONE = M.ONE_COL
TWO = A.COL_WIDTH
ROWS = []


# ------------------------------------------------------------------ the oracle
def printed_width(line):
    return line.target if isinstance(line, Just) and line.count(" ") else tw(line)


END_MARKS = ".?!:;"
CLOSERS = ")]}\"'\u201d\u2019\u00bb\u203a"


def ends_mark(s):
    """The product's sentence end marks, after any closing marks (guard g1=term)."""
    core = s.rstrip().rstrip(CLOSERS)
    return core[-1:] in tuple(END_MARKS)


def ends_any_mark(s):
    """Any mark at the end of the line, a comma included (guard g1=punct)."""
    core = s.rstrip().rstrip(CLOSERS)
    return bool(core) and not core[-1].isalnum()


def starts_lower(s):
    return s.lstrip()[:1].islower()


def starts_closing(s):
    """Guard g2: the line starts with a closing mark or holds nothing but marks."""
    t = s.strip()
    return (not any(ch.isalnum() for ch in t)) or t[:1] in tuple(".,;:!?%\u2026") or t[:1] in tuple(CLOSERS)


def oracle_pairs(groups):
    """[(a, b, term, punct, limit)] for each adjacent pair inside a group.

    The edge is the widest line of the column. term / punct: the guarded rule's expected split with the continuation
    guard read as sentence end marks only (term) or as any mark (punct). limit: the room test says split and the term
    guard keeps the pair joined (a measured limit of the rule, not a defect)."""
    edge = max(printed_width(x) for g in groups for x in g)
    out = []
    for g in groups:
        for a, b in zip(g, g[1:]):
            first = str(b).split()[0] if str(b).split() else ""
            hyphen = str(a).rstrip().endswith("-")
            room = (not hyphen) and (not starts_closing(str(b))) and edge - printed_width(a) >= (tw(first) if first else 0) + SPACE - 1e-6
            term = room and not ((not ends_mark(str(a))) and starts_lower(str(b)))
            punct = room and not ((not ends_any_mark(str(a))) and starts_lower(str(b)))
            out.append((str(a), str(b), term, punct, room and not term))
    return out


def joined(a, b, blocks):
    keys = [norm(a) + " " + norm(b)]
    if a.rstrip().endswith("-"):
        keys += [norm(a)[:-1] + norm(b), norm(a) + norm(b)]
    return any(k in blk for blk in blocks for k in keys)


def row(rid, family, columns_groups, note, title="Notes"):
    """columns_groups: one entry per page column, each a list of groups (lists of lines); a gap sits between groups."""
    cols = []
    for groups in columns_groups:
        items = []
        for gi, g in enumerate(groups):
            if gi:
                items.append(GAP_ITEM)
            items.extend(g)
        cols.append(items)
    ROWS.append(dict(id=rid, family=family, groups=columns_groups, page=Page(cols, title=title), note=note))


# ------------------------------------------------------------------ generators
def list_lines(words, rng, count, per_line, end):
    out, i = [], 0
    for _ in range(count):
        k = rng.randint(*per_line)
        chunk = [words[(i + j) % len(words)] for j in range(k)]
        i += k
        sep = ", " if end == "comma" else " "
        text = sep.join(chunk)
        if end == "capital":
            text = text.capitalize()
        out.append(text + {"comma": ",", "period": ".", "semicolon": ";"}.get(end, ""))
    return out


def phrase_list(adjs, nouns, rng, count, per_line, end):
    out = []
    for n in range(count):
        k = rng.randint(*per_line)
        items = [f"{adjs[(n * 3 + j) % len(adjs)]} {nouns[(n * 5 + j * 7) % len(nouns)]}" for j in range(k)]
        sep = ", " if end == "comma" else "  "
        out.append(sep.join(items) + {"comma": ",", "period": ".", "semicolon": ";"}.get(end, ""))
    return out


def hyphen_wrap(text, width):
    lines, cur = [], ""
    for word in text.split():
        trial = (cur + " " + word).strip()
        if tw(trial) <= width:
            cur = trial
            continue
        placed = False
        if len(word) >= 7 and cur:
            for cut in range(len(word) - 3, 2, -1):
                head = cur + " " + word[:cut] + "-"
                if tw(head) <= width:
                    lines.append(head)
                    cur, placed = word[cut:], True
                    break
        if not placed:
            lines.append(cur)
            cur = word
    if cur:
        lines.append(cur)
    return lines


def paragraphs(words, rng, width, count, style):
    """count paragraphs, one line group in all: ragged, justified (all but each paragraph's last line) or hyphenated."""
    out = []
    for _ in range(count):
        text = M.comma_prose(words, rng, rng.randint(1, 2), comma_every=(4, 9))
        lines = hyphen_wrap(text, width) if style == "hyphen" else A.wrap(text, width)
        if style == "justified":
            fixed = []
            for i, ln in enumerate(lines):
                if i < len(lines) - 1 and ln.count(" "):
                    j = Just(ln)
                    j.target = width
                    fixed.append(j)
                else:
                    fixed.append(Line(ln))
            lines = fixed
        out.extend(lines)
    return out


EN_ADJ, ES_ADJ = M.PHRASE_HEAD, M.PHRASE_ES
NOUNS, PARTS, ES = M.NOUNS, M.PARTS, M.ES


def build_rows():
    r = random.Random
    ends = ("comma", "none", "period", "semicolon", "capital")
    for end in ends:
        row(f"list-words-{end}", "list", [[list_lines(NOUNS, r(1), 12, (2, 4), end)]], f"English words, line ends: {end}")
    for end in ("comma", "none"):
        row(f"list-es-{end}", "list", [[list_lines(ES, r(4), 12, (2, 4), end)]], f"Spanish words, line ends: {end}")
        row(f"list-parts-{end}", "list", [[list_lines(PARTS, r(3), 12, (2, 4), end)]], f"parts list, line ends: {end}")
        row(f"list-phrases-{end}", "list", [[phrase_list(EN_ADJ, NOUNS, r(2), 12, (1, 2), end)]], f"phrases: {end}")
        row(f"list-es-phrases-{end}", "list", [[phrase_list(ES_ADJ, ES, r(5), 12, (1, 2), end)]], f"Spanish phrases: {end}")
    row("list-one-per-line", "list", [[[w + "," for w in NOUNS[:12]]]], "one word a line, commas")
    row("list-one-to-five", "list", [[list_lines(NOUNS, r(1), 14, (1, 5), "comma")]], "one to five words, commas")
    row("list-wide-measure", "list", [[list_lines(NOUNS, r(8), 12, (6, 9), "comma")]], "six to nine words a line")
    row("list-under-heading", "list", [[[Heading("Species")] + list_lines(NOUNS, r(7), 12, (2, 4), "comma")]],
        "a heading above the list")
    row("list-short-two-lines", "list", [[list_lines(NOUNS, r(9), 2, (3, 3), "comma")]], "two lines only")
    rr = r(21)
    for end in ("comma", "none"):
        row(f"list-intro-en-{end}", "list-intro",
            [[A.wrap(M.comma_prose(M.PROSE_WORDS, rr, 2, comma_every=(5, 9)), ONE), list_lines(NOUNS, r(22), 10, (2, 4), end)]],
            f"a full-measure paragraph, a gap, a list ({end})")
        row(f"list-intro-es-{end}", "list-intro",
            [[A.wrap(M.comma_prose(M.PROSE_ES, rr, 2, comma_every=(5, 9)), ONE), list_lines(ES, r(23), 10, (2, 4), end)]],
            f"Spanish: a full-measure paragraph, a gap, a list ({end})")
    for end, lang, wl, ww in (("comma", "en", M.PROSE_WORDS, NOUNS), ("none", "es", M.PROSE_ES, ES)):
        row(f"list-edge-{lang}-{end}", "list-edge",
            [[A.wrap(M.comma_prose(wl, rr, 2, comma_every=(5, 9)), ONE),
              [Heading("Species")] + list_lines(ww, r(24), 10, (2, 4), end)]],
            f"a full-measure paragraph, then a heading, then a list ({lang}, {end}): block edge differs from column edge")
    for lang, words in (("en", M.PROSE_WORDS), ("es", M.PROSE_ES)):
        for style in ("ragged", "justified", "hyphen"):
            for wname, width in (("two-col", TWO), ("one-col", ONE), ("mid", 330.0)):
                row(f"prose-{lang}-{style}-{wname}", "prose",
                    [[paragraphs(words, r(31 + len(style) + int(width)), width, 3, style)]],
                    f"{lang} prose, {style}, three paragraphs with no gap, measure {int(width)} pt")
    # contexts that keep the base value
    items = [f"{n}. " + t for n, t in enumerate(list_lines(NOUNS, r(17), 8, (2, 3), "comma"), 1)]
    row("keep-numbered-list", "keep", [[items]], "numbered items")
    items = [f"{chr(97 + n)}) " + t for n, t in enumerate(list_lines(NOUNS, r(18), 8, (2, 3), "comma"))]
    row("keep-lettered-list", "keep", [[items]], "lettered items")
    wrapped = []
    for n in range(1, 4):
        wrapped += A.wrap(f"{n}. " + M.comma_prose(M.PROSE_WORDS, r(20 + n), 1), TWO)
    row("keep-numbered-wrapped", "keep", [[wrapped]], "numbered items that wrap")
    left = [t.replace(" ", ", ") + "," for t in A.triples(A.VOCAB, 0, 10)]
    right = [t.replace(" ", ", ") + "," for t in A.triples(A.VOCAB, 30, 10)]
    row("list-two-columns", "list-2col", [[left], [right]], "the 4499 row open-comma-list: two columns of triples",
        title="Word list")


build_rows()


def build_rows_c():
    """Rows that carry the guards of design-4609c: each is red when its guard is removed."""
    r = random.Random
    # g2: a line that starts with a closing mark, or holds only a mark, never starts a paragraph
    row("g2-closing-paren-line", "guard-g2",
        [[["the survey covered every district during the year (2013",
           ") and the results were reported to the board on time in the",
           "following quarter by the committee and the staff of the office and all the other bodies of the region"]]],
        "a line that starts with a closing mark after a short line")
    row("g2-mark-only-line", "guard-g2",
        [[["total reported for the year was 2013",
           ".",
           "the next section starts here and goes on for a long line of text that fills the whole measure of the page"]]],
        "a line that holds only a full stop")
    # g1: optimal-fit prose ends lines with room although the sentence goes on
    for lang, words in (("en", M.PROSE_WORDS), ("es", M.PROSE_ES)):
        for wname, width in (("two-col", TWO), ("one-col", ONE)):
            row(f"g1-optimal-{lang}-{wname}", "guard-g1", [[optimal_fit(words, r(51 + int(width)), width, 3)]],
                f"{lang} prose set with line ends between 80 and 100 percent of the measure, measure {int(width)} pt")
    # the edge arms: lists whose lines start with a capital or end with a full stop (the guard keeps lowercase lists joined)
    rr = r(71)
    for end, lang, wl, ww in (("capital", "en", M.PROSE_WORDS, NOUNS), ("period", "es", M.PROSE_ES, ES),
                              ("capital", "es", M.PROSE_ES, ES)):
        row(f"edge-heading-{end}-{lang}", "edge",
            [[A.wrap(M.comma_prose(wl, rr, 2, comma_every=(5, 9)), ONE),
              [Heading("Species")] + list_lines(ww, r(72), 10, (2, 4), end)]],
            f"full-measure paragraph, heading, list ({end}, {lang}): the edge must come from beyond the heading")
        row(f"edge-intro-{end}-{lang}", "edge",
            [[A.wrap(M.comma_prose(wl, rr, 2, comma_every=(5, 9)), ONE), list_lines(ww, r(73), 10, (2, 4), end)]],
            f"full-measure paragraph, gap, list ({end}, {lang})")
    cap = [w.capitalize() if i % 5 == 0 else w for i, w in enumerate(M.PROSE_WORDS)]
    row("narrow-prose-en", "narrow",
        [[A.wrap(M.comma_prose(cap, r(74), 2, comma_every=(5, 9)), ONE),
          A.wrap(M.comma_prose(cap, r(75), 2, comma_every=(5, 9)), 300.0),
          A.wrap(M.comma_prose(cap, r(76), 2, comma_every=(5, 9)), TWO)]],
        "three paragraphs at three measures, one left edge: each pair is judged against its own measure")
    # g3: one sentence runs over two columns; the side change is a hard end whatever the text says
    text = M.comma_prose(M.PROSE_WORDS, r(61), 8, comma_every=(4, 9))
    lines = A.wrap(text, TWO)
    cut = len(lines) // 2
    while cut < len(lines) - 1 and (ends_mark(str(lines[cut - 1])) or not starts_lower(str(lines[cut]))):
        cut += 1
    row("g3-prose-two-columns", "prose-2col", [[lines[:cut]], [lines[cut:]]],
        "one text over two columns, the sentence continues across the corridor", title="Report")


def optimal_fit(words, rng, width, count):
    """Ragged prose set the way an optimal-fit composer sets it: each line is broken at a random target between 80 and
    100 percent of the measure, so many lines end with room for the next word although the sentence goes on."""
    out = []
    for _ in range(count):
        text = M.comma_prose(words, rng, rng.randint(1, 2), comma_every=(4, 9))
        cur = ""
        target = width * rng.uniform(0.8, 1.0)
        for word in text.split():
            trial = (cur + " " + word).strip()
            if tw(trial) <= target or not cur:
                cur = trial
            else:
                out.append(Line(cur))
                cur = word
                target = width * rng.uniform(0.8, 1.0)
        if cur:
            out.append(Line(cur))
    return out


build_rows_c()


def build_rows_d():
    """Rows of design-4609c round 2: a column change is a y reversal, a hard end under the sentence signal only."""
    r = random.Random
    lead = lambda lines: [str(x) for x in lines]
    # two columns of lists: the cross pair splits when the left column ends with a mark or the right starts capital
    for end, lang, ww in (("capital", "en", NOUNS), ("period", "es", ES), ("comma", "en", NOUNS), ("none", "es", ES)):
        left = list_lines(ww, r(81), 10, (2, 3), end)
        right = list_lines(ww, r(82), 10, (2, 3), end)
        row(f"xcol-list-{end}-{lang}", "xcol", [[left], [right]], f"two columns of list lines ({end}, {lang})",
            title="Word list")
    # prose over two columns: flow (join), stop at the foot (split), capital start without a mark (split by the signal)
    cap = [w.capitalize() if i % 5 == 0 else w for i, w in enumerate(M.PROSE_WORDS)]
    text = M.comma_prose(M.PROSE_WORDS, r(61), 8, comma_every=(4, 9))
    lines = A.wrap(text, TWO)
    cut = len(lines) // 2
    while cut < len(lines) - 1 and not ends_mark(str(lines[cut - 1])):
        cut += 1
    row("xcol-prose-stop-en", "xcol", [[lines[:cut]], [lines[cut:]]], "one text over two columns, the left ends on a stop",
        title="Report")
    text = M.comma_prose(cap, r(62), 8, comma_every=(4, 9))
    lines = A.wrap(text, TWO)
    cut = len(lines) // 2
    while cut < len(lines) - 1 and (ends_mark(str(lines[cut - 1])) or starts_lower(str(lines[cut]))):
        cut += 1
    row("xcol-prose-capital-en", "xcol", [[lines[:cut]], [lines[cut:]]],
        "one text over two columns, no end mark at the foot and a capital at the head (the signal cannot see the flow)",
        title="Report")
    row("xcol-prose-flow-en", "xcol", [[lines_flow(r(63))[0]], [lines_flow(r(63))[1]]],
        "one text over two columns, the sentence flows on in lowercase", title="Report")


def lines_flow(rng):
    text = M.comma_prose(M.PROSE_WORDS, rng, 8, comma_every=(4, 9))
    lines = A.wrap(text, TWO)
    cut = len(lines) // 2
    while cut < len(lines) - 1 and (ends_mark(str(lines[cut - 1])) or not starts_lower(str(lines[cut]))):
        cut += 1
    return lines[:cut], lines[cut:]


build_rows_d()


# ------------------------------------------------------------------ running
def run(binary, pdf, fmt):
    p = subprocess.run([binary, "extract", pdf, "--ocr", "false", "--content-format", fmt, "--no-cache", "true",
                        "--no-config-discovery"], capture_output=True, text=True, stdin=subprocess.DEVNULL,
                       timeout=600)
    return p.returncode, p.stdout, p.stderr


def write_pdf(page, path):
    with open(path, "wb") as f:
        f.write(A.build_pdf(page))


def cells_of(columns_groups, blocks, per_group=False):
    """One oracle per page column (each column has its own edge); cells are (oracle split, build split).
    per_group: each group is its own measure (paragraphs set at different widths), so each has its own edge."""
    cells = []
    text = "\n".join(blocks)
    for groups in columns_groups:
        flat = [[x for x in g if not isinstance(x, Heading)] for g in groups]
        cursor = 0
        pairs = [p for g in flat for p in oracle_pairs([g])] if per_group else oracle_pairs(flat)
        for a, b, term, punct, limit in pairs:
            together, cursor = joined_in_order(a, b, text, cursor)
            cells.append((term, not together, punct, limit))
    return cells


def joined_in_order(a, b, text, cursor):
    """(joined, new cursor): the pair is searched from the end of the previous pair, in reading order, so that a
    repeated run of words elsewhere on the page (a generator that cycles its vocabulary) cannot answer for it."""
    na, nb = norm(a), norm(b)
    at = text.find(na, cursor)
    if at >= 0:
        end = at + len(na)
        if text.startswith(" " + nb, end):
            return True, end
        if text.startswith("\n" + nb, end):
            return False, end
    if na.endswith("-"):
        at = text.find(na[:-1], cursor)
        if at >= 0 and text.startswith(nb, at + len(na) - 1):
            return True, at + len(na) - 1
    return joined(a, b, text.split("\n")), cursor


def score(cells):
    """(pairs, oracle, split, false, missed) read against the term guard, then the same against the punct guard
    (oracleP, falseP, missedP) and the number of limit cells (room says split, the sentence signal keeps it joined)."""
    pairs = len(cells)
    oracle = sum(1 for o, _, _, _ in cells if o)
    split = sum(1 for _, s, _, _ in cells if s)
    false = sum(1 for o, s, _, _ in cells if s and not o)
    missed = sum(1 for o, s, _, _ in cells if o and not s)
    oracle_p = sum(1 for _, _, p, _ in cells if p)
    false_p = sum(1 for _, s, p, _ in cells if s and not p)
    missed_p = sum(1 for _, s, p, _ in cells if p and not s)
    limit = sum(1 for _, _, _, lim in cells if lim)
    return pairs, oracle, split, false, missed, oracle_p, false_p, missed_p, limit


def optimal_fit(words, rng, width, count):
    """Ragged prose set the way an optimal-fit composer sets it: each line is broken at a random target between 80 and
    100 percent of the measure, so many lines end with room for the next word although the sentence goes on."""
    out = []
    for _ in range(count):
        text = M.comma_prose(words, rng, rng.randint(1, 2), comma_every=(4, 9))
        cur = ""
        target = width * rng.uniform(0.8, 1.0)
        for word in text.split():
            trial = (cur + " " + word).strip()
            if tw(trial) <= target or not cur:
                cur = trial
            else:
                out.append(Line(cur))
                cur = word
                target = width * rng.uniform(0.8, 1.0)
        if cur:
            out.append(Line(cur))
    return out


def batch_page(rng, family):
    if family == "list-comma":
        kind = rng.choice(["words", "phrases"])
        lang = rng.choice(["en", "es"])
        cnt = rng.randint(5, 16)
        end = "comma"
    elif family == "list-mixed":
        kind = rng.choice(["words", "phrases"])
        lang = rng.choice(["en", "es"])
        cnt = rng.randint(5, 16)
        end = rng.choice(["none", "period", "semicolon", "capital", "comma"])
    if family.startswith("list"):
        if kind == "words":
            words = {"en": rng.choice([NOUNS, PARTS]), "es": ES}[lang]
            lines = list_lines(words, rng, cnt, (rng.randint(1, 3), rng.randint(3, 7)), end)
        else:
            adjs, nouns = (EN_ADJ, NOUNS) if lang == "en" else (ES_ADJ, ES)
            lines = phrase_list(adjs, nouns, rng, cnt, (1, rng.randint(1, 3)), end)
        width = TWO if rng.random() < 0.5 else ONE
        lines = [x for x in lines if tw(x) <= width]
        return [[lines]] if len(lines) >= 2 else None
    lang = rng.choice(["en", "es"])
    words = M.PROSE_WORDS if lang == "en" else M.PROSE_ES
    width = rng.choice([TWO, 300.0, 380.0, ONE])
    if family == "prose-optimal":
        lines = optimal_fit(words, rng, width, rng.randint(2, 4))
    else:
        lines = paragraphs(words, rng, width, rng.randint(2, 4), "justified" if family == "prose-justified" else "ragged")
    return [[lines]]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin")
    ap.add_argument("--out", required=True)
    ap.add_argument("--result")
    ap.add_argument("--pins")
    ap.add_argument("--batch", type=int, default=60)
    ap.add_argument("--seed", type=int, default=4609)
    ap.add_argument("--formats", default="markdown,plain")
    ap.add_argument("--rows4499", action="store_true")
    ap.add_argument("--oracle", default="term", choices=["term", "punct"])
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    pins = {}
    if a.pins:
        for line in open(a.pins):
            f = line.rstrip("\n").split("\t")
            if len(f) > 8 and f[0] != "id":
                pins[(f[0], f[2])] = f[8]
    out = ["id\tfamily\tformat\tpairs\toracle_split\tsplit\tfalse\tmissed\tfingerprint\tverdict\tnote\toracle_p\tfalse_p\tmissed_p\tlimit"]
    for r in ROWS:
        pdf = os.path.join(a.out, r["id"] + ".pdf")
        write_pdf(r["page"], pdf)
        if not a.bin:
            continue
        for fmt in a.formats.split(","):
            rc, text, err = run(a.bin, pdf, fmt)
            blocks = blocks_of(text)
            if rc != 0 or not blocks:
                out.append(f"{r['id']}\t{r['family']}\t{fmt}\t0\t0\t0\t0\t0\tVOID\tVOID rc={rc}\t{r['note']}\t0\t0\t0\t0")
                continue
            with open(os.path.join(a.out, f"{r['id']}.{fmt}.txt"), "w") as f:
                f.write(text)
            cells = cells_of(r["groups"], blocks, per_group=r["family"] == "narrow")
            pairs, oracle, split, false, missed, oracle_p, false_p, missed_p, limit = score(cells)
            finger = "".join("S" if c[1] else "J" for c in cells)
            bad = (false_p, missed_p) if a.oracle == "punct" else (false, missed)
            if fmt == "plain" or r["family"] in ("keep", "list-2col", "prose-2col"):
                pin = pins.get((r["id"], fmt))
                verdict = "RECORD" if pin is None else ("same-as-base" if pin == finger else "CHANGED")
            else:
                verdict = "green" if bad == (0, 0) else f"RED(false={bad[0]},missed={bad[1]})"
            out.append(f"{r['id']}\t{r['family']}\t{fmt}\t{pairs}\t{oracle}\t{split}\t{false}\t{missed}\t{finger}\t{verdict}\t{r['note']}\t{oracle_p}\t{false_p}\t{missed_p}\t{limit}")
            if r["family"] in ("list-2col", "prose-2col", "xcol"):
                left, right = r["groups"][0][0], r["groups"][1][0]
                cross = not joined(str(left[-1]), str(right[0]), blocks)
                # Decision 7 revised: the column change is a hard end only under the sentence signal, an end mark on
                # the last line of the left column or a start that is not lowercase on the first line of the right.
                want = ends_mark(str(left[-1])) or not starts_lower(str(right[0]))
                false_x, missed_x = int(cross and not want), int(want and not cross)
                verdict = ("green" if not (false_x or missed_x) else f"RED(false={false_x},missed={missed_x})") \
                    if fmt == "markdown" else "RECORD"
                out.append(f"{r['id']}-cross\t{r['family']}\t{fmt}\t1\t{int(want)}\t{int(cross)}\t{false_x}\t{missed_x}\t"
                           f"{'S' if cross else 'J'}\t{verdict}\tthe pair across the two columns (want "
                           f"{'split' if want else 'join'}: end mark or non-lowercase start splits)\t0\t0\t0\t0")
    if a.bin and a.batch:
        for fmt in a.formats.split(","):
            d = os.path.join(a.out, "batch-" + fmt)
            os.makedirs(d, exist_ok=True)
            for family in ("list-comma", "list-mixed", "prose-ragged", "prose-justified", "prose-optimal"):
                rng = random.Random(a.seed + len(family))
                tot = [0] * 9
                void = 0
                for n in range(a.batch):
                    groups = batch_page(rng, family)
                    if groups is None:
                        continue
                    page = Page([list(groups[0][0])], title="Notes")
                    pdf = os.path.join(d, f"{family}-{n:03d}.pdf")
                    write_pdf(page, pdf)
                    rc, text, err = run(a.bin, pdf, fmt)
                    blocks = blocks_of(text)
                    if rc != 0 or not blocks:
                        void += 1
                        continue
                    sc = score(cells_of(groups, blocks))
                    tot = [t + s for t, s in zip(tot, sc)]
                if fmt == "plain":
                    verdict = "RECORD"
                else:
                    bad = (tot[6], tot[7]) if a.oracle == "punct" else (tot[3], tot[4])
                    verdict = "green" if bad == (0, 0) else f"RED(false={bad[0]},missed={bad[1]})"
                out.append(f"batch-{family}\tbatch\t{fmt}\t{tot[0]}\t{tot[1]}\t{tot[2]}\t{tot[3]}\t{tot[4]}\tvoid={void}\t{verdict}\t"
                           f"{a.batch} seeded pages\t{tot[5]}\t{tot[6]}\t{tot[7]}\t{tot[8]}")
    if a.bin and a.rows4499:
        d = os.path.join(a.out, "4499")
        os.makedirs(d, exist_ok=True)
        for r in A.ROWS:
            if r["page"] is None:
                continue
            pdf = os.path.join(d, r["id"] + ".pdf")
            write_pdf(r["page"], pdf)
            for fmt in a.formats.split(","):
                rc, text, err = run(a.bin, pdf, fmt)
                blocks = blocks_of(text)
                with open(os.path.join(d, f"{r['id']}.{fmt}.blocks"), "w") as f:
                    f.write("\n--\n".join(blocks) + "\n")
                out.append(f"4499-{r['id']}\t4499\t{fmt}\t{len(blocks)}\t0\t0\t0\t0\trc={rc}\tRECORD\t{r['note']}\t0\t0\t0\t0")
    text = "\n".join(out) + "\n"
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

#!/usr/bin/env python3
"""Acceptance script for issue 4499: when does a column break join two paragraphs?

Generates its own one-page PDFs (Helvetica, two or three columns, no partner documents), extracts each
with the xberg CLI in two content formats, and checks the paragraph blocks against an oracle that is
not the code under test: a join predicate on the printed text, and for the pinned pages the exact block
list that the existing integration tests assert (markdown only: plain output does not mark headings).

Usage: python3 -I accept.py --out <dir> [--bin <xberg>] [--result <file>]
Without --bin it writes the PDFs and prints what the rule predicts for each row.
"""
import argparse
import os
import re
import subprocess
import sys

PAGE_W, PAGE_H = 595.0, 842.0
LEFT = 60.0
BODY, PITCH = 10.5, 13.5
HEAD, HEAD_PITCH = 14.0, 16.5
GAP = 10.0
BELOW_GAP = 31.5

# Helvetica advances in 1/1000 em (Adobe AFM), ASCII 32..126, used to keep every line inside its column.
HELV = (
    "278 278 355 556 556 889 667 191 333 333 389 584 278 333 278 278 556 556 556 556 556 556 556 556 556 556 "
    "278 278 584 584 584 556 1015 667 667 722 722 667 611 778 722 278 500 667 556 833 722 778 667 778 722 667 "
    "611 722 667 944 667 667 611 278 278 278 469 556 333 556 556 500 556 556 278 556 556 222 222 500 222 833 "
    "556 556 556 556 333 500 278 556 500 722 500 500 500 334 260 334 584"
).split()
COL_WIDTH = (PAGE_W - 2 * LEFT - 40.0) / 2 - 2  # two columns, 40 pt gutter, 2 pt margin of safety
TOO_WIDE = []


def text_width(text, size=BODY):
    return sum(int(HELV[ord(c) - 32]) for c in text) * size / 1000.0


def pdf_escape(text):
    return text.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)")


class Heading(str):
    pass


class Line(str):
    pass


GAP_ITEM = "<gap>"


class Page:
    def __init__(self, columns, title="Town Newsletter", below=None):
        self.columns = columns
        self.title = title
        self.below = below  # (text, "col0" | "col1" | "all")


def build_pdf(page):
    count = len(page.columns)
    gutter = 40.0 if count == 2 else 24.0
    width = (PAGE_W - 2 * LEFT - gutter * (count - 1)) / count

    def col_x(i):
        return LEFT + i * (width + gutter)

    ops = []

    def put(font, size, x, top, text):
        if font == "F1" and text_width(text, size) > width - 2:
            TOO_WIDE.append(text)
        ops.append(f"BT /{font} {size} Tf 1 0 0 1 {x:.2f} {PAGE_H - top - size:.2f} Tm ({pdf_escape(text)}) Tj ET\n")

    start = 90.0
    if page.title:
        put("F2", 20.0, LEFT, 90.0, page.title)
        start += 40.0
    bottoms = []
    for i, items in enumerate(page.columns):
        top = start
        for item in items:
            if item == GAP_ITEM:
                top += GAP
            elif isinstance(item, Heading):
                put("F2", HEAD, col_x(i), top, str(item))
                top += HEAD_PITCH
            else:
                put("F1", BODY, col_x(i), top, str(item))
                top += PITCH
        bottoms.append(top)
    if page.below:
        text, where = page.below
        top = max(bottoms) + BELOW_GAP - PITCH
        x = LEFT if where == "all" else col_x(0 if where == "col0" else 1)
        if where == "all":
            ops.append(f"BT /F1 {BODY} Tf 1 0 0 1 {x:.2f} {PAGE_H - top - BODY:.2f} Tm ({pdf_escape(text)}) Tj ET\n")
        else:
            put("F1", BODY, x, top, text)
    stream = "".join(ops)
    objs = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE_W:g} {PAGE_H:g}] /Contents 4 0 R "
        "/Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>",
        f"<< /Length {len(stream)} >>\nstream\n{stream}endstream",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>",
    ]
    out = bytearray(b"%PDF-1.4\n")
    offsets = []
    for n, obj in enumerate(objs, 1):
        offsets.append(len(out))
        out += f"{n} 0 obj\n{obj}\nendobj\n".encode()
    xref = len(out)
    out += f"xref\n0 {len(objs) + 1}\n0000000000 65535 f \r\n".encode()
    for off in offsets:
        out += f"{off:010d} 00000 n \r\n".encode()
    out += f"trailer\n<< /Size {len(objs) + 1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode()
    return bytes(out)


# ---------------------------------------------------------------- the rule, as an oracle in Python
SENTENCE_END = ".?!:;\u3002\uff1f\uff01"
MARK_INNER = re.compile(r"[,;.!?\u060c\u061b\u061f]\s+\S|[\u3001\u3002\uff0c\uff1b\uff01\uff1f]")


def line_holds_running_text(text):
    """A comma, semicolon or stop with more text after it on the line, or a line that ends a sentence."""
    t = text.strip()
    return bool(MARK_INNER.search(t)) or (t[-1:] in ".?!\u3002\uff1f\uff01" and len(t) > 1)


def joins_by_rule(paragraph_lines, last_left, first_right):
    """The rule under design: the last left line stays open, the first right line opens in lowercase, and the
    paragraph that stops at the column foot holds a mark of running text."""
    if last_left.strip()[-1:] in SENTENCE_END or not first_right.strip()[:1].islower():
        return False
    return any(line_holds_running_text(x) for x in paragraph_lines)


def joins_at_base(left_lines, last_left, first_right):
    """The base rule (#4493): the same two tests plus one capitalised line start anywhere left of the gutter."""
    if last_left.strip()[-1:] in SENTENCE_END or not first_right.strip()[:1].islower():
        return False
    return any(x.strip()[:1].isupper() for x in left_lines)


# ---------------------------------------------------------------- output reading
def norm(s):
    return " ".join(s.split())


def blocks_of(content):
    out = []
    for block in content.split("\n\n"):
        b = norm(block.lstrip().lstrip("#"))
        if b:
            out.append(b)
    return out


def same_block(blocks, last_left, first_right):
    """The oracle: a printed paragraph that holds the left column's last line and the right column's first line."""
    a, b = norm(last_left), norm(first_right)
    return any(a in blk and b in blk for blk in blocks)


# ---------------------------------------------------------------- rows
def L(*lines):
    return [Line(x) for x in lines]


def P(*parts):
    items = []
    for part in parts:
        if items and isinstance(items[-1], Line):
            items.append(GAP_ITEM)
        items.extend(part)
    return items


def wrap(text, width=COL_WIDTH):
    lines, cur = [], ""
    for word in text.split():
        trial = (cur + " " + word).strip()
        if text_width(trial) <= width:
            cur = trial
        else:
            lines.append(cur)
            cur = word
    if cur:
        lines.append(cur)
    return lines


def no_capital_line_start(lines):
    for x in lines:
        assert not x[:1].isupper(), f"a line opens in a capital: {x!r}"
    return lines


ROWS = []


def with_tail(page):
    """The right column goes on with a heading and a paragraph under the subject, as the pinned newsletter does:
    the page then reads as two columns and not as rows across both."""
    page.columns[1] = list(page.columns[1]) + [GAP_ITEM, Heading(VOLUNTEERS)] + L(*VOLUNTEER_LINES)
    return page


def row(rid, kind, page, last_left=None, first_right=None, expect_join=None, expect_blocks=None, note=""):
    if kind in ("issue", "issue-control", "open"):
        page = with_tail(page)
    ROWS.append(dict(id=rid, kind=kind, page=page, last_left=last_left, first_right=first_right,
                     expect_join=expect_join, expect_blocks=expect_blocks, note=note))


# --- pinned: the newsletter pages of the #4153 tests (ported from crates/xberg/tests/pdf_column_set_tail_4153.rs)
TITLE = "Town Newsletter"
COUNCIL, COUNCIL_LINES = "Council office", ["The council office is open on", "weekdays. You can apply for cards",
                                            "and register your address there."]
MUSEUM = "Harbour museum"
MUSEUM_LINES = ["The harbour museum opens its doors to", "visitors on weekdays from nine until",
                "five. During the summer season the", "guided tours start every hour and last",
                "about forty minutes. Groups of ten or", "more guests should book a tour first."]
VOLUNTEERS = "Volunteers wanted"
VOLUNTEER_LINES = ["We are looking for helpers who sort", "the archive photographs on Thursday",
                   "evenings. Coffee and cake are served."]
SWIMMING_LINES = ["Swimming lessons for children start", "in September. Please register", "at the pool office."]
BOATS_LINES = ["Boat guides can be borrowed at", "the front desk. The loan is free", "of charge and lasts for one day."]
NOTICE_LINES = ["For the full opening times of", "the museum and the harbour walk", "please see the notice board in",
                "the hall near"]
IMPRINT = "Published by Example Town"
WIDE_IMPRINT = "Published by Example Town for all households of the district, Market Square 1."
ORCHARD = ["The orchard society", "meets in the old school", "hall on the first Monday", "of each month. Members",
           "bring cuttings and", "seedlings to swap, and a", "guest speaker talks about",
           "pruning and grafting. New", "members are always", "welcome and may join at", "the door. Bus line twelve",
           "takes a new route while", "the bridge is closed. A", "printed timetable is", "available at the town hall."]
PHONE = "Tel: 555 0100, open on weekdays"
SECTION_LINES = ["The gas supply is switched off", "before any work on the meter starts."]
J = " ".join


def issue_page(below=None):
    return Page([
        P([Heading(COUNCIL)], L(*COUNCIL_LINES), [Heading(MUSEUM)], L(*MUSEUM_LINES[:3])),
        P(L(*MUSEUM_LINES[3:]), [Heading(VOLUNTEERS)], L(*VOLUNTEER_LINES)),
    ], below=below)


def issue_blocks(below=None):
    return [TITLE, COUNCIL, J(COUNCIL_LINES), MUSEUM, J(MUSEUM_LINES), VOLUNTEERS, J(VOLUNTEER_LINES)] + \
        ([below] if below else [])


for rid, below in (("join", None), ("below-left", (IMPRINT, "col0")), ("below-right", (IMPRINT, "col1")),
                   ("below-wide", (WIDE_IMPRINT, "all"))):
    row("pin-4153-newsletter-" + rid, "pinned", issue_page(below),
        expect_blocks=issue_blocks(below[0] if below else None),
        last_left=MUSEUM_LINES[2], first_right=MUSEUM_LINES[3], expect_join=True,
        note="paragraph runs from the foot of the left column to the top of the right (#4153)")
row("pin-4153-three-columns", "pinned", Page([
    P([Heading(MUSEUM)], L(*ORCHARD[:5])), L(*ORCHARD[5:11]), L(*ORCHARD[11:]),
], below=(IMPRINT, "col0")), expect_blocks=[TITLE, MUSEUM, J(ORCHARD), IMPRINT],
    last_left=ORCHARD[4], first_right=ORCHARD[5], expect_join=True, note="one paragraph through three columns")


def opening_section(end_lines, below=None):
    return Page([
        P([Heading(COUNCIL)], L(*COUNCIL_LINES), [Heading(MUSEUM)], L(*end_lines)),
        P([Heading(VOLUNTEERS)], L(*VOLUNTEER_LINES), L(*SWIMMING_LINES)),
    ], below=below)


def section_blocks(museum, below=None):
    return [TITLE, COUNCIL, J(COUNCIL_LINES), MUSEUM, J(museum), VOLUNTEERS, J(VOLUNTEER_LINES),
            J(SWIMMING_LINES)] + ([below] if below else [])


row("pin-4153-full-sentence-at-foot", "pinned", opening_section(BOATS_LINES, (IMPRINT, "col0")),
    expect_blocks=section_blocks(BOATS_LINES, IMPRINT), note="a sentence end at the foot keeps its break")
row("pin-4153-unterminated-then-heading", "pinned", opening_section(NOTICE_LINES, (IMPRINT, "col0")),
    expect_blocks=section_blocks(NOTICE_LINES, IMPRINT), note="an open column end beside a heading stays apart")
row("pin-4153-longer-column", "pinned", Page([
    P([Heading(COUNCIL)], L(*COUNCIL_LINES), [Heading(MUSEUM)], L(*BOATS_LINES), L(PHONE)),
    P([Heading(VOLUNTEERS)], L(*VOLUNTEER_LINES), L(*SWIMMING_LINES)),
]), expect_blocks=[TITLE, COUNCIL, J(COUNCIL_LINES), MUSEUM, J(BOATS_LINES), PHONE, VOLUNTEERS,
                   J(VOLUNTEER_LINES), J(SWIMMING_LINES)], note="a longer left column keeps its last paragraph")
row("pin-4153-single-column", "pinned", Page([
    P([Heading(MUSEUM)], L(*MUSEUM_LINES), [Heading(VOLUNTEERS)], L(*VOLUNTEER_LINES)),
], title=None, below=(IMPRINT, "col0")), expect_blocks=[MUSEUM, J(MUSEUM_LINES), VOLUNTEERS, J(VOLUNTEER_LINES),
                                                        IMPRINT], note="no corridor: unchanged")
row("pin-1806-sentence-end-beside-section", "pinned", Page([
    P([Heading(COUNCIL)], L(*COUNCIL_LINES), [Heading(MUSEUM)], L(*BOATS_LINES)),
    P([Heading("1.3 Gas installation")], L(*SECTION_LINES), [Heading(VOLUNTEERS)], L(*VOLUNTEER_LINES)),
]), expect_blocks=[TITLE, COUNCIL, J(COUNCIL_LINES), MUSEUM, J(BOATS_LINES), "1.3 Gas installation",
                   J(SECTION_LINES), VOLUNTEERS, J(VOLUNTEER_LINES)], note="a sentence end beside a numbered section")

# --- new rows for #4499: the subject of each row is the paragraph that stops at the foot of the left column.
VOCAB = ("harbor meadow lantern orchard compass thimble granite willow ferry quarry timber anchor bridge cellar dune "
         "fjord glacier hollow island juniper kettle lagoon mast nectar oasis pebble pasture beacon cobble saddle "
         "marble embers").split()
PARTS = ("washer rivet bolt nut screw pin clip anchor bracket hinge latch hasp strap clamp spring cotter dowel stud "
         "grommet collar ferrule shim spacer bushing gasket flange sleeve plug cap seal ring key bar").split()


def triples(words, start, n):
    return [" ".join(words[(start + 3 * i + k) % len(words)] for k in range(3)) for i in range(n)]


def panels(words, label, n=10, label_style="line"):
    left = triples(words, 0, n)
    right = triples(words, 3 * n, n)
    if label is None:
        head = []
    elif label_style == "heading":
        head = [Heading(label)]
    else:
        head = L(label)
    return head, left, right


def wordlist_row(rid, words, label, label_style, note, kind="issue", expect=False):
    head, left, right = panels(words, label, label_style=label_style)
    row(rid, kind, Page([head + L(*left), L(*right)]), last_left=left[-1], first_right=right[0], expect_join=expect,
        note=note)


wordlist_row("new-wordlist-label-line", VOCAB, "Nouns", "line", "one capitalised line (a label) above lowercase words")
wordlist_row("new-wordlist-label-heading", VOCAB, "Nouns", "heading", "the label set larger and bold")
wordlist_row("new-wordlist-title", VOCAB, "Word List", "heading", "a title, as the issue names")
wordlist_row("new-wordlist-label-colon", VOCAB, "Nouns:", "line", "a label that ends in a colon")
wordlist_row("new-parts-list-heading", PARTS, "Fasteners", "heading", "second document kind: a parts list, same shape")
wordlist_row("new-wordlist-no-capital", VOCAB, None, None, "no capital at all: the case #4493 fixed", kind="issue-control")
_h, _l, _r = panels(VOCAB, None)
_l[3] = "Paris " + _l[3].rsplit(" ", 1)[0]
row("new-wordlist-proper-noun", "issue", Page([L(*_l), L(*_r)]), last_left=_l[-1], first_right=_r[0], expect_join=False,
    note="a proper noun opens one line of the list")

PROSE_A = ("of the harbour lights is shown in the table, which lists each lamp with its colour and the hours it burns. "
           "Each lamp is checked on the first day of the month. A lamp that fails is replaced within the week, and "
           "the keeper writes the date in the log. Spare lamps are kept in the store beside the office, where the "
           "keeper also holds the keys and the spare glass for the lanterns on the quay and on the long pier and")
PROSE_A2 = "the old mole, where the same keeper checks the beacon twice each year. The log is kept for ten years."
PROSE_B = ("of the pump housing; the seal ring is fitted before the cover plate, and the bolts are tightened in a "
           "cross pattern. A torque wrench is used for the last turn, and the value is written on the tag. The "
           "housing is then filled with oil to the mark on the gauge, and the vent plug is fitted by hand until the "
           "gasket seats and the bolts of the lower flange are then tightened to")
PROSE_B2 = "the torque in the table below. The cover plate is then checked."


def prose_row(rid, left_text, right_text, note, kind="issue", expect=True, left_short=False):
    left = no_capital_line_start(wrap(left_text)) if kind != "issue-control" else wrap(left_text)
    right = wrap(right_text)
    row(rid, kind, Page([L(*left), L(*right)]), last_left=left[-1], first_right=right[0], expect_join=expect,
        note=note)


prose_row("new-prose-no-capital-line", PROSE_A, PROSE_A2,
          "a prose column in which no line opens in a capital; sentences start mid-line")
prose_row("new-prose-no-capital-line-technical", PROSE_B, PROSE_B2, "second document kind: a service manual tail")
_short = "and the date is written in the log, where the keeper also lists the spare lamps and the keys of the store and"
prose_row("new-prose-short-continuation", _short, PROSE_A2 + " " + PROSE_A2,
          "a short continuation column (three lines) that opens in lowercase, one comma inside")
prose_row("new-prose-capital-start", "The second " + PROSE_A, PROSE_A2, "the same page with a capital line start: "
          "joins at the base", kind="issue-control")

# cells the issue leaves open: the owner decides
_nomark = ("the old route and the new route are closed for work on the bridge and traffic is diverted along the river "
           "road for the whole of the season and the buses use the lower road in both directions and the stops are "
           "moved to the side streets until the work is done and the road is open again for all traffic and the old")
row("open-prose-no-mark", "open", Page([L(*no_capital_line_start(wrap(_nomark))), L(*wrap(PROSE_A2))]),
    last_left=wrap(_nomark)[-1], first_right=wrap(PROSE_A2)[0], expect_join=False,
    note="prose with no comma or stop anywhere: a word list by structure; base splits, the rule splits")
_cl = [t.replace(" ", ", ") + "," for t in triples(VOCAB, 0, 10)]
_cr = [t.replace(" ", ", ") + "," for t in triples(VOCAB, 30, 10)]
row("open-comma-list", "open", Page([L(*_cl), L(*_cr)]), last_left=_cl[-1], first_right=_cr[0], expect_join=True,
    note="a comma-separated list of words: ruled as running text (2026-12-19); base splits at the corridor, the rule joins")


# ---------------------------------------------------------------- run
def paragraph_of(page, last_left):
    col = page.columns[0]
    idx = max(i for i, x in enumerate(col) if str(x) == last_left)
    lines = []
    for x in reversed(col[: idx + 1]):
        if x == GAP_ITEM or isinstance(x, Heading):
            break
        lines.append(str(x))
    return list(reversed(lines))


def left_lines(page):
    return [str(x) for x in page.columns[0] if x != GAP_ITEM]


def run(binary, pdf, fmt):
    p = subprocess.run([binary, "extract", pdf, "--ocr", "false", "--content-format", fmt, "--no-cache", "true",
                        "--no-config-discovery"], capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=120)
    return p.returncode, p.stdout, p.stderr


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin")
    ap.add_argument("--out", required=True)
    ap.add_argument("--result")
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    lines = ["id\tkind\tformat\tblocks\tjoined\texpected\tbase_rule\tnew_rule\tverdict\tnote"]
    for r in ROWS:
        page = r["page"]
        pdf = os.path.join(a.out, r["id"] + ".pdf")
        with open(pdf, "wb") as f:
            f.write(build_pdf(page))
        pred_new = pred_base = "-"
        if r["last_left"] is not None and len(page.columns) == 2 and r["last_left"] in left_lines(page):
            pred_new = "join" if joins_by_rule(paragraph_of(page, r["last_left"]), r["last_left"],
                                               r["first_right"]) else "split"
            pred_base = "join" if joins_at_base(left_lines(page), r["last_left"], r["first_right"]) else "split"
        if not a.bin:
            lines.append(f"{r['id']}\t{r['kind']}\t-\t-\t-\t{r['expect_join']}\t{pred_base}\t{pred_new}\t-\t{r['note']}")
            continue
        for fmt in ("plain", "markdown"):
            rc, out, err = run(a.bin, pdf, fmt)
            blocks = blocks_of(out)
            if rc != 0 or not blocks:
                lines.append(f"{r['id']}\t{r['kind']}\t{fmt}\t0\tNA\t{r['expect_join']}\t{pred_base}\t{pred_new}\t"
                             f"VOID rc={rc} {err.strip()[:80]!r}\t{r['note']}")
                continue
            joined = same_block(blocks, r["last_left"], r["first_right"]) if r["last_left"] else None
            ok = True
            if r["expect_join"] is not None:
                ok = ok and joined == r["expect_join"]
            if r["expect_blocks"] is not None and fmt == "markdown":
                ok = ok and [norm(b) for b in blocks] == [norm(b) for b in r["expect_blocks"]]
            verdict = "green" if ok else ("RED-PINNED" if r["kind"] in ("pinned", "issue-control") else "RED")
            lines.append(f"{r['id']}\t{r['kind']}\t{fmt}\t{len(blocks)}\t{joined}\t{r['expect_join']}\t{pred_base}\t"
                         f"{pred_new}\t{verdict}\t{r['note']}")
            with open(os.path.join(a.out, f"{r['id']}.{fmt}.txt"), "w") as f:
                f.write(out)
    if TOO_WIDE:
        sys.stderr.write("LINES TOO WIDE FOR THEIR COLUMN:\n" + "\n".join(sorted(set(TOO_WIDE))) + "\n")
        return 3
    text = "\n".join(lines) + "\n"
    sys.stdout.write(text)
    if a.result:
        with open(a.result, "w") as f:
            f.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())

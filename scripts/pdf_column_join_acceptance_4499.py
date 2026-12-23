#!/usr/bin/env python3
"""Acceptance script for issue 4499: when does a column break join two paragraphs?

Generates its own one-page PDFs (Helvetica, two or three columns, no partner document), copies single pages of
public corpus PDFs, extracts each with the xberg CLI and checks the paragraph blocks against an oracle that is
not the code under test: for every row, whether one printed block holds both the last text of the left column
and the first text of the right column. The expected value of a row comes from the issue, from what the base
does, or from `pdftotext -layout` of the real page (the evidence is in the row's note).

Row kinds:
  issue      the issue names the cell: two word-list panels stay apart; running prose still joins.
  keep       the issue does not name the cell: it keeps the value of the base build.
  pinned     a page of the #4153 and #1806 tests: exact block list, equal to the base.
  real-keep  a real public page whose sentence runs on across the column break: joined at base, joined at head.
  real-gain  a real public page whose two sides are different items (index, table, side note): joined at base,
             and a change to two blocks is the expected gain. Not required for the issue. The read-back rows
             of this kind must be apart: the slide list is apart at base, and arxiv p4 is not, because the
             paragraph join of #4697 joins its two lines after the line grouping kept them apart.
Plain output is another assembly path (issue says Markdown); its cells must equal the recorded base cells.

Usage: python3 -I scripts/pdf_column_join_acceptance_4499.py --bin <xberg> --out <dir>
           [--corpus <test_documents>] [--result <file>] [--plain-base <result file of the base run>]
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
        (
            f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE_W:g} {PAGE_H:g}] /Contents 4 0 R "
            "/Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>"
        ),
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


# ---------------------------------------------------------------- output reading (the oracle reads blocks only)
def norm(s):
    return " ".join(s.split())


def blocks_of(content):
    out = []
    for block in content.split("\n\n"):
        b = norm(block.lstrip().lstrip("#"))
        if b:
            out.append(b)
    return out


def same_block(blocks, last_left, first_right, right_text=""):
    """A printed paragraph that holds the left column's last text and the right column's first text.

    When the right column's own text holds the left text too (the longest-last rows: the triples wrap round the
    word list, so the left panel's last line recurs inside the right panel), a block of the right panel alone
    would pass that test. There the block must hold the left line followed at once by the right line, the join
    itself.
    """
    a, b = norm(last_left), norm(first_right)
    if a in norm(right_text):
        return any(f"{a} {b}" in blk for blk in blocks)
    return any(a in blk and b in blk for blk in blocks)


def right_column_text(page):
    if page is None or len(page.columns) < 2:
        return ""
    return " ".join(str(x) for x in page.columns[1] if x != GAP_ITEM)


# ---------------------------------------------------------------- rows
def ln(*lines):
    return [Line(x) for x in lines]


def pg(*parts):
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
    the page then reads as two columns and not as rows across both.
    """
    page.columns[1] = list(page.columns[1]) + [GAP_ITEM, Heading(VOLUNTEERS)] + ln(*VOLUNTEER_LINES)
    return page


def row(rid, kind, page, last_left=None, first_right=None, expect_join=None, expect_blocks=None, note="", tail=True):
    if tail and kind in ("issue", "keep"):
        page = with_tail(page)
    ROWS.append(
        dict(
            id=rid,
            kind=kind,
            page=page,
            last_left=last_left,
            first_right=first_right,
            expect_join=expect_join,
            expect_blocks=expect_blocks,
            note=note,
            src=None,
        )
    )


# --- pinned: the newsletter pages of the #4153 tests (ported from crates/xberg/tests/pdf_column_set_tail_4153.rs)
TITLE = "Town Newsletter"
COUNCIL, COUNCIL_LINES = (
    "Council office",
    ["The council office is open on", "weekdays. You can apply for cards", "and register your address there."],
)
MUSEUM = "Harbour museum"
MUSEUM_LINES = [
    "The harbour museum opens its doors to",
    "visitors on weekdays from nine until",
    "five. During the summer season the",
    "guided tours start every hour and last",
    "about forty minutes. Groups of ten or",
    "more guests should book a tour first.",
]
VOLUNTEERS = "Volunteers wanted"
VOLUNTEER_LINES = [
    "We are looking for helpers who sort",
    "the archive photographs on Thursday",
    "evenings. Coffee and cake are served.",
]
SWIMMING_LINES = ["Swimming lessons for children start", "in September. Please register", "at the pool office."]
BOATS_LINES = ["Boat guides can be borrowed at", "the front desk. The loan is free", "of charge and lasts for one day."]
NOTICE_LINES = [
    "For the full opening times of",
    "the museum and the harbour walk",
    "please see the notice board in",
    "the hall near",
]
IMPRINT = "Published by Example Town"
WIDE_IMPRINT = "Published by Example Town for all households of the district, Market Square 1."
ORCHARD = [
    "The orchard society",
    "meets in the old school",
    "hall on the first Monday",
    "of each month. Members",
    "bring cuttings and",
    "seedlings to swap, and a",
    "guest speaker talks about",
    "pruning and grafting. New",
    "members are always",
    "welcome and may join at",
    "the door. Bus line twelve",
    "takes a new route while",
    "the bridge is closed. A",
    "printed timetable is",
    "available at the town hall.",
]
PHONE = "Tel: 555 0100, open on weekdays"
SECTION_LINES = ["The gas supply is switched off", "before any work on the meter starts."]
J = " ".join


def issue_page(below=None):
    return Page(
        [
            pg([Heading(COUNCIL)], ln(*COUNCIL_LINES), [Heading(MUSEUM)], ln(*MUSEUM_LINES[:3])),
            pg(ln(*MUSEUM_LINES[3:]), [Heading(VOLUNTEERS)], ln(*VOLUNTEER_LINES)),
        ],
        below=below,
    )


def issue_blocks(below=None):
    return [TITLE, COUNCIL, J(COUNCIL_LINES), MUSEUM, J(MUSEUM_LINES), VOLUNTEERS, J(VOLUNTEER_LINES)] + (
        [below] if below else []
    )


for rid, below in (
    ("join", None),
    ("below-left", (IMPRINT, "col0")),
    ("below-right", (IMPRINT, "col1")),
    ("below-wide", (WIDE_IMPRINT, "all")),
):
    row(
        "pin-4153-newsletter-" + rid,
        "pinned",
        issue_page(below),
        expect_blocks=issue_blocks(below[0] if below else None),
        last_left=MUSEUM_LINES[2],
        first_right=MUSEUM_LINES[3],
        expect_join=True,
        note="paragraph runs from the foot of the left column to the top of the right (#4153)",
    )
row(
    "pin-4153-three-columns",
    "pinned",
    Page(
        [
            pg([Heading(MUSEUM)], ln(*ORCHARD[:5])),
            ln(*ORCHARD[5:11]),
            ln(*ORCHARD[11:]),
        ],
        below=(IMPRINT, "col0"),
    ),
    expect_blocks=[TITLE, MUSEUM, J(ORCHARD), IMPRINT],
    last_left=ORCHARD[4],
    first_right=ORCHARD[5],
    expect_join=True,
    note="one paragraph through three columns",
)


def opening_section(end_lines, below=None):
    return Page(
        [
            pg([Heading(COUNCIL)], ln(*COUNCIL_LINES), [Heading(MUSEUM)], ln(*end_lines)),
            pg([Heading(VOLUNTEERS)], ln(*VOLUNTEER_LINES), ln(*SWIMMING_LINES)),
        ],
        below=below,
    )


def section_blocks(museum, below=None):
    return [TITLE, COUNCIL, J(COUNCIL_LINES), MUSEUM, J(museum), VOLUNTEERS, J(VOLUNTEER_LINES), J(SWIMMING_LINES)] + (
        [below] if below else []
    )


row(
    "pin-4153-full-sentence-at-foot",
    "pinned",
    opening_section(BOATS_LINES, (IMPRINT, "col0")),
    expect_blocks=section_blocks(BOATS_LINES, IMPRINT),
    note="a sentence end at the foot keeps its break",
)
row(
    "pin-4153-unterminated-then-heading",
    "pinned",
    opening_section(NOTICE_LINES, (IMPRINT, "col0")),
    expect_blocks=section_blocks(NOTICE_LINES, IMPRINT),
    note="an open column end beside a heading stays apart",
)
row(
    "pin-4153-longer-column",
    "pinned",
    Page(
        [
            pg([Heading(COUNCIL)], ln(*COUNCIL_LINES), [Heading(MUSEUM)], ln(*BOATS_LINES), ln(PHONE)),
            pg([Heading(VOLUNTEERS)], ln(*VOLUNTEER_LINES), ln(*SWIMMING_LINES)),
        ]
    ),
    expect_blocks=[
        TITLE,
        COUNCIL,
        J(COUNCIL_LINES),
        MUSEUM,
        J(BOATS_LINES),
        PHONE,
        VOLUNTEERS,
        J(VOLUNTEER_LINES),
        J(SWIMMING_LINES),
    ],
    note="a longer left column keeps its last paragraph",
)
row(
    "pin-4153-single-column",
    "pinned",
    Page(
        [
            pg([Heading(MUSEUM)], ln(*MUSEUM_LINES), [Heading(VOLUNTEERS)], ln(*VOLUNTEER_LINES)),
        ],
        title=None,
        below=(IMPRINT, "col0"),
    ),
    expect_blocks=[MUSEUM, J(MUSEUM_LINES), VOLUNTEERS, J(VOLUNTEER_LINES), IMPRINT],
    note="no corridor: unchanged",
)
row(
    "pin-1806-sentence-end-beside-section",
    "pinned",
    Page(
        [
            pg([Heading(COUNCIL)], ln(*COUNCIL_LINES), [Heading(MUSEUM)], ln(*BOATS_LINES)),
            pg([Heading("1.3 Gas installation")], ln(*SECTION_LINES), [Heading(VOLUNTEERS)], ln(*VOLUNTEER_LINES)),
        ]
    ),
    expect_blocks=[
        TITLE,
        COUNCIL,
        J(COUNCIL_LINES),
        MUSEUM,
        J(BOATS_LINES),
        "1.3 Gas installation",
        J(SECTION_LINES),
        VOLUNTEERS,
        J(VOLUNTEER_LINES),
    ],
    note="a sentence end beside a numbered section",
)

# --- word-list side: two kinds, a vocabulary list and a parts list. The subject is the left panel's last line.
VOCAB = (
    "harbor meadow lantern orchard compass thimble granite willow ferry quarry timber anchor bridge cellar dune "
    "fjord glacier hollow island juniper kettle lagoon mast nectar oasis pebble pasture beacon cobble saddle "
    "marble embers"
).split()
PARTS = (
    "washer rivet bolt nut screw pin clip anchor bracket hinge latch hasp strap clamp spring cotter dowel stud "
    "grommet collar ferrule shim spacer bushing gasket flange sleeve plug cap seal ring key bar"
).split()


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
        head = ln(label)
    return head, left, right


def wordlist_row(rid, words, label, label_style, note, kind="issue", expect=False):
    head, left, right = panels(words, label, label_style=label_style)
    row(
        rid,
        kind,
        Page([head + ln(*left), ln(*right)]),
        last_left=left[-1],
        first_right=right[0],
        expect_join=expect,
        note=note,
    )


wordlist_row("new-wordlist-label-line", VOCAB, "Nouns", "line", "one capitalised line (a label) above lowercase words")
wordlist_row("new-wordlist-label-heading", VOCAB, "Nouns", "heading", "the label set larger and bold")
wordlist_row("new-wordlist-title", VOCAB, "Word List", "heading", "a title, as the issue names")
wordlist_row("new-wordlist-label-colon", VOCAB, "Nouns:", "line", "a label that ends in a colon")
wordlist_row("new-parts-list-heading", PARTS, "Fasteners", "heading", "second document kind: a parts list, same shape")
wordlist_row("new-wordlist-no-capital", VOCAB, None, None, "no capital at all: the case #4493 fixed", kind="issue")
wordlist_row("new-parts-list-no-capital", PARTS, None, None, "second kind, no capital at all", kind="issue")
_h, _l, _r = panels(VOCAB, None)
_l[3] = "Paris " + _l[3].rsplit(" ", 1)[0]
row(
    "new-wordlist-proper-noun",
    "issue",
    Page([ln(*_l), ln(*_r)]),
    last_left=_l[-1],
    first_right=_r[0],
    expect_join=False,
    note="a proper noun opens one line of the list",
)


def longest_last(words, label):
    """A panel whose last entry is the longest one of the panel: the line is as wide as the panel's own edge."""
    head, left, right = panels(words, label)
    left.sort(key=text_width)
    return head, left, right


for _rid, _words, _label, _note in (
    ("new-wordlist-longest-last", VOCAB, "Nouns", "vocabulary panel whose last entry is its longest line"),
    ("new-parts-list-longest-last", PARTS, "Fasteners", "parts panel whose last entry is its longest line"),
):
    _hd, _ll, _rr = longest_last(_words, _label)
    row(
        _rid,
        "issue",
        Page([_hd + ln(*_ll), ln(*_rr)]),
        last_left=_ll[-1],
        first_right=_rr[0],
        expect_join=False,
        note=_note,
    )

# --- prose side: a column of running text. Each text flows across the break, as a typeset page does.
PROSE_A = (
    "of the harbour lights is shown in the table, which lists each lamp with its colour and the hours it burns. "
    "Each lamp is checked on the first day of the month. A lamp that fails is replaced within the week, and "
    "the keeper writes the date in the log. Spare lamps are kept in the store beside the office, where the "
    "keeper also holds the keys and the spare glass for the lanterns on the quay and on the long pier and"
)
PROSE_A2 = "the old mole, where the same keeper checks the beacon twice each year. The log is kept for ten years."
PROSE_B = (
    "of the pump housing; the seal ring is fitted before the cover plate, and the bolts are tightened in a "
    "cross pattern. A torque wrench is used for the last turn, and the value is written on the tag. The "
    "housing is then filled with oil to the mark on the gauge, and the vent plug is fitted by hand until the "
    "gasket seats and the bolts of the lower flange are then tightened to"
)
PROSE_B2 = "the torque in the table below. The cover plate is then checked."


def prose_row(rid, left_text, right_text, note, kind="issue", expect=True):
    left = no_capital_line_start(wrap(left_text))
    right = wrap(right_text)
    row(
        rid,
        kind,
        Page([ln(*left), ln(*right)]),
        last_left=left[-1],
        first_right=right[0],
        expect_join=expect,
        note=note,
    )


prose_row(
    "new-prose-no-capital-line",
    PROSE_A,
    PROSE_A2,
    "a prose column in which no line opens in a capital; sentences start mid-line",
)
prose_row("new-prose-no-capital-line-technical", PROSE_B, PROSE_B2, "second document kind: a service manual tail")
_short = "and the date is written in the log, where the keeper also lists the spare lamps and the keys of the store and"
prose_row(
    "new-prose-short-continuation",
    _short,
    PROSE_A2 + " " + PROSE_A2,
    "a short continuation column (three lines) that opens in lowercase, one comma inside",
)
_cap = wrap("The second " + PROSE_A)
row(
    "new-prose-capital-start",
    "issue",
    Page([ln(*_cap), ln(*wrap(PROSE_A2))]),
    last_left=_cap[-1],
    first_right=wrap(PROSE_A2)[0],
    expect_join=True,
    note="the same page with a capital line start: joins at the base",
)

# The missing class of the first pass: a short tail paragraph at the foot of the left column with no comma and
# no stop, in a column whose other paragraphs hold running text (the shape of the two real pages below).
ABOVE_A = (
    "The keeper checks every lamp of the harbour on the first day of the month, and a lamp that fails is "
    "replaced within the week. The date of each change is written in the log."
)
FLOW_A = (
    "The keeper of the harbour lights replaces any lamp that has failed within the same week and writes the "
    "date of each change in the log that is kept in the office beside the store on the old quay. Spare "
    "lamps are kept in the store."
)
ABOVE_B = (
    "Fit the seal ring before the cover plate, and tighten the bolts in a cross pattern. Use a torque wrench "
    "for the last turn."
)
FLOW_B = (
    "The operator fills the pump housing with oil to the mark on the gauge and fits the vent plug by hand "
    "until the gasket seats on the lower flange of the housing before the cover plate is checked again. "
    "Record the oil grade on the tag."
)


def flow_row(rid, above, flow, tail_lines, note, kind="issue", head_label=None):
    """Left column: a complete paragraph, a gap, then the first `tail_lines` lines of `flow`; right column: the
    rest of `flow`. The tail paragraph holds no comma and no stop; the line before the break does not end a
    sentence and the next column opens in lowercase.
    """
    lines = wrap(flow)
    left_tail, right = lines[:tail_lines], lines[tail_lines:]
    for x in left_tail:
        assert not re.search(r"[,;.!?]", x), f"a mark in the tail: {x!r}"
    assert right[0][:1].islower(), right[0]
    h1, h2 = head_label
    left = [Heading(h1)] + ln(*wrap(above)) + [Heading(h2)] + ln(*left_tail)
    row(rid, kind, Page([left, ln(*right)]), last_left=left_tail[-1], first_right=right[0], expect_join=True, note=note)


flow_row(
    "new-prose-tail-no-mark",
    ABOVE_A,
    FLOW_A,
    3,
    "tail paragraph of three full lines with no mark, under a section of running text",
    head_label=("Lamps", "Spare lamps"),
)
flow_row(
    "new-prose-tail-no-mark-technical",
    ABOVE_B,
    FLOW_B,
    3,
    "second document kind: a service manual, tail of three lines with no mark",
    head_label=("Assembly", "Filling"),
)
flow_row(
    "new-prose-tail-one-line",
    ABOVE_A,
    FLOW_A,
    1,
    "tail paragraph of one full line with no mark",
    head_label=("Lamps", "Spare lamps"),
)

# --- cells the issue does not name: each keeps its base value (joined)
_nomark = (
    "the old route and the new route are closed for work on the bridge and traffic is diverted along the river "
    "road for the whole of the season and the buses use the lower road in both directions and the stops are "
    "moved to the side streets until the work is done and the road is open again for all traffic and the old"
)
row(
    "keep-prose-no-mark",
    "keep",
    Page([ln(*no_capital_line_start(wrap(_nomark))), ln(*wrap(PROSE_A2))]),
    last_left=wrap(_nomark)[-1],
    first_right=wrap(PROSE_A2)[0],
    expect_join=True,
    note="prose with no comma and no stop in the whole column: not named by the issue, joined at the base",
)
_cl = [t.replace(" ", ", ") + "," for t in triples(VOCAB, 0, 10)]
_cr = [t.replace(" ", ", ") + "," for t in triples(VOCAB, 30, 10)]
row(
    "open-comma-list",
    "open",
    Page([ln(*_cl), ln(*_cr)]),
    last_left=_cl[-1],
    first_right=_cr[0],
    expect_join=False,
    note="a comma-separated list of words: the issue does not name it; the ruled rule splits it "
    "(owner decides); base joins",
)

# --- real public pages (single page copies of corpus PDFs). `pdftotext -layout` evidence is in each note.
REAL = [
    # id, kind, file, page, last-left phrase, first-right phrase, expect_join, note
    (
        "real-irs-p65",
        "real-keep",
        "pdf/regression_pages/irs-p15t--2025-p65.pdf",
        None,
        "in all terms of continuous",
        "employment (defined below in this section)",
        True,
        (
            "pdftotext -layout: the last bullet of the left column reads on at the top of the right column: "
            "'... a total of no more than 245 days in all terms of continuous' / "
            "'employment (defined below in this section)'"
        ),
    ),
    (
        "real-redp5110-p3",
        "real-keep",
        "vendored/docling/pdf/redp5110_sampled.pdf",
        3,
        "perhaps reexamine and",
        "business requirements and gain more confidence",
        True,
        (
            "pdftotext -layout: one sentence in the right column, 'can help you achieve--perhaps reexamine and' / "
            "'exceed--your business requirements'; icon glyphs of the left column sit between the two lines"
        ),
    ),
    (
        "real-ciml-p192-index",
        "real-gain",
        "pdf/a_course_in_machine_learning_ciml_v0_9_all.pdf",
        192,
        "margin, 46, 98",
        "primal variables, 138",
        False,
        "pdftotext -layout: a three-column index; 'margin, 46, 98' and 'primal variables, 138' are two entries",
    ),
    (
        "real-ciml-p12-sidenote",
        "real-gain",
        "pdf/a_course_in_machine_learning_ciml_v0_9_all.pdf",
        12,
        "for each of the available",
        "would you classify correctly for",
        False,
        "pdftotext -layout: the right-hand text is a margin question, not the next words of the left sentence",
    ),
    (
        "real-ciml-p149-sidenote",
        "real-gain",
        "pdf/a_course_in_machine_learning_ciml_v0_9_all.pdf",
        149,
        "becomes harder and",
        "support vector machine",
        False,
        "pdftotext -layout: 'is credited with the creation of the support vector machine' is a margin note",
    ),
    (
        "real-nn-p237-index",
        "real-gain",
        "pdf/a_brief_introduction_to_neural_networks_neuronalenetze_en_zeta2_2col_dkrieselcom.pdf",
        237,
        "see adaptive linear neuron",
        "binary threshold function",
        False,
        (
            "pdftotext -layout: a two-column index; 'ADALINE . . see adaptive linear neuron' and 'binary threshold "
            "function . . 37' are two entries"
        ),
    ),
    (
        "real-dl-p21-cells",
        "real-gain",
        "pdf/fundamentals_of_deep_learning_2014.pdf",
        21,
        "subsub1 code and",
        "subsub2 code and",
        False,
        "pdftotext -layout: two side-by-side cells of a diagram, 'subsub1 code and' | 'subsub2 code and'",
    ),
    # Read-back rows: a lowercase line of the left column read after a line of the right column. The break
    # that keeps the two apart must fire where the right column runs on under its line (the weld), and nowhere
    # else (a one-column page, a caption beside one column).
    (
        "real-arxiv-p4-weld",
        "real-gain",
        "pdf/regression_pages/arxiv-2403.01333v1-p4.pdf",
        None,
        "specifiedcontrol",
        "specifiedcontrol",
        False,
        (
            "pdftotext -layout: 'the user specified-' ends a line of the right column and 'control magnitude' "
            "opens a line of the left; joined here means the welded word 'specifiedcontrol' is printed. "
            "The paragraph join of #4697 prints it, so this row is red until that join is fixed"
        ),
    ),
    (
        "real-readme-p1-one-column",
        "real-keep",
        "pdf/338298584.pdf",
        1,
        "code is actively being developed",
        "and thus unstable and poorly documented",
        True,
        (
            "pdftotext -layout: one sentence of a one-column page, '... The code is actively being developed' / "
            "'and thus unstable and poorly documented.'"
        ),
    ),
    (
        "real-ciml-p95-caption",
        "real-keep",
        "pdf/a_course_in_machine_learning_ciml_v0_9_all.pdf",
        95,
        "(for convex functions)",
        "is the set of all such lines",
        True,
        (
            "pdftotext -layout: one sentence of the main column, 'The subderivative,' / 'denoted d f, is the set "
            "of all such lines'; a margin caption sits beside its first line"
        ),
    ),
    (
        "real-slides-p3-list",
        "real-gain",
        "pdf/perfect_hash_functions_slides.pdf",
        3,
        "sort them in that order:",
        "polyhymnia",
        False,
        (
            "pdftotext -layout: a list of names in the left column beside the slide text; 'polyhymnia' is a list "
            "entry, not the next word of 'then sort them in that order:'"
        ),
    ),
]
for rid, kind, rel, page, a, b, expect, note in REAL:
    ROWS.append(
        dict(
            id=rid,
            kind=kind,
            page=None,
            last_left=a,
            first_right=b,
            expect_join=expect,
            expect_blocks=None,
            note=note,
            src=(rel, page),
        )
    )


# ---------------------------------------------------------------- run
def run(binary, pdf, fmt):
    p = subprocess.run(
        [
            binary,
            "extract",
            pdf,
            "--ocr",
            "false",
            "--content-format",
            fmt,
            "--no-cache",
            "true",
            "--no-config-discovery",
        ],
        capture_output=True,
        text=True,
        stdin=subprocess.DEVNULL,
        timeout=600,
        check=False,
    )
    return p.returncode, p.stdout, p.stderr


def read_plain_base(path):
    cells = {}
    if path:
        for line in open(path):
            f = line.rstrip("\n").split("\t")
            if len(f) > 5 and f[2] == "plain":
                cells[f[0]] = f[4]
    return cells


def make_input(r, out, corpus):
    pdf = os.path.join(out, r["id"] + ".pdf")
    if r["src"] is None:
        with open(pdf, "wb") as f:
            f.write(build_pdf(r["page"]))
        return pdf
    rel, page = r["src"]
    source = os.path.join(corpus, rel)
    if page is None:
        return source
    subprocess.run(["pdfseparate", "-f", str(page), "-l", str(page), source, pdf], check=True)
    return pdf


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin")
    ap.add_argument("--out", required=True)
    ap.add_argument("--corpus")
    ap.add_argument("--result")
    ap.add_argument("--plain-base")
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    plain_base = read_plain_base(a.plain_base)
    lines = ["id\tkind\tformat\tblocks\tjoined\texpected\tverdict\tnote"]
    for r in ROWS:
        if r["src"] is not None and not a.corpus:
            continue
        pdf = make_input(r, a.out, a.corpus)
        if not a.bin:
            lines.append(f"{r['id']}\t{r['kind']}\t-\t-\t-\t{r['expect_join']}\t-\t{r['note']}")
            continue
        for fmt in ("markdown",) if r["src"] else ("plain", "markdown"):
            rc, out, err = run(a.bin, pdf, fmt)
            blocks = blocks_of(out)
            if rc != 0 or not blocks:
                lines.append(
                    f"{r['id']}\t{r['kind']}\t{fmt}\t0\tNA\t{r['expect_join']}\tVOID rc={rc} "
                    f"{err.strip()[:80]!r}\t{r['note']}"
                )
                continue
            joined = (
                same_block(blocks, r["last_left"], r["first_right"], right_column_text(r["page"]))
                if r["last_left"]
                else None
            )
            if fmt == "plain":
                # plain output is another assembly path: its cells keep the base value
                want = plain_base.get(r["id"])
                verdict = "RECORD" if want is None else ("green" if str(joined) == want else "RED-PLAIN")
                lines.append(f"{r['id']}\t{r['kind']}\t{fmt}\t{len(blocks)}\t{joined}\tbase\t{verdict}\t{r['note']}")
                continue
            ok = r["expect_join"] is None or joined == r["expect_join"]
            if r["expect_blocks"] is not None:
                ok = ok and [norm(b) for b in blocks] == [norm(b) for b in r["expect_blocks"]]
            verdict = "green" if ok else ("RED-PINNED" if r["kind"] in ("pinned", "real-keep") else "RED")
            lines.append(
                f"{r['id']}\t{r['kind']}\t{fmt}\t{len(blocks)}\t{joined}\t{r['expect_join']}\t{verdict}\t{r['note']}"
            )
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

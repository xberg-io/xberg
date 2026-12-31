"""Make the files of this directory. The words are invented.

Usage: generate.py <generate.py of ../drawn_letters_4790> <DejaVuSans.ttf>
Run it in an empty directory. It needs fontTools and Poppler's `pdftoppm`, as that generator does.
"""

import pathlib
import shutil
import subprocess
import sys
import zlib

GENERATOR, FONT = sys.argv[1], sys.argv[2]
PDFTOPPM = shutil.which("pdftoppm")
assert PDFTOPPM is not None, "pdftoppm (Poppler) is required"
sys.argv = [GENERATOR, FONT]
sys.path.insert(0, str(pathlib.Path(GENERATOR).parent))
import generate as g  # noqa: E402

LETTERS = (
    "春の港町で朝の市場が開き多くの人が魚と野菜を買いに来た夏の庭には白い花が咲き子供たちは川の近くで静かに本を読んだ"
)
WORDS = [
    "harbor",
    "meadow",
    "lantern",
    "copper",
    "walnut",
    "river",
    "engine",
    "garden",
    "pillar",
    "basket",
    "orchard",
    "timber",
    "candle",
    "marble",
    "saddle",
    "wagon",
    "anchor",
    "barrel",
    "ladder",
    "pepper",
]
STOCK = [("Item", "Units", "Cost"), ("Pump", "482", "1,274"), ("Valve", "316", "9,635"), ("Gasket", "57", "2,018")]
OLD_STOCK = [("A", "B", "C"), ("1", "731", "408"), ("2", "864", "297"), ("3", "95", "615")]
LEFT, TOP, WIDTH, HEIGHT = 72, 440, 90, 24
REPEATED = "Minutes of the harbour board 4,821"
LONG = "Minutes of the harbour board and its working groups for moorings, dredging, storage and ferry services 4,821"
DRAWN_BESIDE_TYPED = (3, 7, 8, 12, 17, 20)
FONTS = [
    b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    b"<< /Type /Font /Subtype /Type0 /BaseFont /HeiseiMin-W3 /Encoding /UniJIS-UCS2-H /DescendantFonts [5 0 R] >>",
    (
        b"<< /Type /Font /Subtype /CIDFontType0 /BaseFont /HeiseiMin-W3 /DW 1000 /FontDescriptor 6 0 R "
        b"/CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) /Supplement 2 >> >>"
    ),
    (
        b"<< /Type /FontDescriptor /FontName /HeiseiMin-W3 /Flags 6 /FontBBox [-123 -257 1001 910] /ItalicAngle 0 "
        b"/Ascent 709 /Descent -241 /CapHeight 709 /StemV 69 >>"
    ),
]


def write(path, contents):
    """A file with one page for each of `contents`: operators, or operators and the picture `/S` that they draw."""
    bodies, kids = [b"<< /Type /Catalog /Pages 2 0 R >>", b"", *FONTS], []
    for page_content in contents:
        content, scan = page_content if isinstance(page_content, tuple) else (page_content, None)
        if scan:
            bodies.append(scan)
        named = b" /XObject << /S %d 0 R >>" % len(bodies) if scan else b""
        data = zlib.compress(content.encode(), 9)
        bodies.append(b"<< /Filter /FlateDecode /Length %d >>\nstream\n%s\nendstream" % (len(data), data))
        bodies.append(
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents %d 0 R "
            b"/Resources << /Font << /F1 3 0 R /H 4 0 R >>%s >> >>" % (len(bodies), named)
        )
        kids.append(b"%d 0 R" % len(bodies))
    bodies[1] = b"<< /Type /Pages /Count %d /Kids [%s] >>" % (len(kids), b" ".join(kids))
    out, offsets = bytearray(b"%PDF-1.4\n"), []
    for number, body in enumerate(bodies, 1):
        offsets.append(len(out))
        out += b"%d 0 obj\n%s\nendobj\n" % (number, body)
    xref = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(bodies) + 1)
    out += b"".join(b"%010d 00000 n \n" % offset for offset in offsets)
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(bodies) + 1, xref)
    pathlib.Path(path).write_bytes(out)


def table(stock=STOCK):
    """A ruled typed table with the cells of `stock`."""
    ops = "0.8 w 0 G\n"
    for row in range(5):
        ops += f"{LEFT} {TOP - HEIGHT * row} m {LEFT + 3 * WIDTH} {TOP - HEIGHT * row} l S\n"
    for column in range(4):
        ops += f"{LEFT + WIDTH * column} {TOP} m {LEFT + WIDTH * column} {TOP - HEIGHT * 4} l S\n"
    return ops + g.typed(
        [
            (LEFT + 6 + WIDTH * column, TOP - 16 - HEIGHT * row, 10, cell)
            for row, cells in enumerate(stock)
            for column, cell in enumerate(cells)
        ]
    )


def page(number, count):
    """`count` English words, nine lines of one Japanese paragraph and the page number."""
    words = [WORDS[(number * 3 + k) % 20] for k in range(count)]
    rows = [" ".join(words[at : at + 8]) for at in range(0, count, 8)]
    ops = g.typed([(72, 730 - 14 * row, 11, line) for row, line in enumerate(rows)])
    for row in range(9):
        line = "".join(LETTERS[(number * 7 + row * 38 + k) % len(LETTERS)] for k in range(38))
        ops += f"BT /H 12 Tf 72 {640 - 15 * row} Td <{line.encode('utf-16-be').hex()}> Tj ET\n"
    return ops + g.typed([(300, 30, 10, str(number))])


def drawn(number, size, more=(), step=70):
    """Two typed lines and the page number over seven lines of drawn letters and the lines `more`."""
    lines = ["The pump house needs a valve", "Two bids came in on Friday", "Crews repaired 48 hydrants"]
    lines += ["Volunteers planted 315 trees", "The clerk moves in October", "The library lent 9,630 books"]
    lines += ["The ferry sails from pier 12", *more]
    ops = "".join(g.lettering(line, 72, 620 - step * row, size, "f") for row, line in enumerate(lines))
    return ops + g.typed(
        [(72, 730, 14, "Quarterly bulletin"), (72, 708, 10, "Issued by the clerk"), (300, 30, 10, str(number))]
    )


def covered(number):
    """Typed lines under a white box, and the drawn letters on the box."""
    lines = [(72, 640 - 20 * row, 11, f"Withdrawn notice {number}, line {row} of the old page") for row in range(4)]
    return g.typed(lines) + "1 1 1 rg 0 0 612 792 re f 0 0 0 rg\n" + drawn(number, 30)


def covered_table(number):
    """A typed table under a white box, and `drawn` with five more lines, some of them on the box.

    The drawn letters outweigh the typed ones, so the check for unread text would add the page if it held no table.
    """
    more = ["The board meets on Monday", "Work starts in the spring", "The market opens at seven"]
    more += ["Two pumps arrive in March", "The road is closed at noon"]
    return table(OLD_STOCK) + "1 1 1 rg 60 330 300 120 re f 0 0 0 rg\n" + drawn(number, 34, more, 50)


def drawn_with_hidden_line(number, hidden, size=12):
    """Five lines of large drawn letters over the small drawn line `hidden`, which the invisible text layer holds too."""
    lines = [" ".join(WORDS[(number * 6 + 3 * row + k) % 20] for k in range(3)) for row in range(5)]
    ops = "".join(g.lettering(line, 72, 700 - 70 * row, 34, "f") for row, line in enumerate(lines))
    return ops + g.lettering(hidden, 72, 40, size, "f") + "3 Tr\n" + g.typed([(72, 40, size, hidden)])


def picture_of_prose(number, ops, gray=False):
    """The picture of a page that holds the drawing `ops` and 24 lines of prose, with 1 bit or 8 bits a pixel."""
    for row in range(24):
        words = " ".join(WORDS[(number * 7 + row * 5 + k * 3 + (row * k) % 4) % 20] for k in range(11))
        ops += g.lettering(words, 72, 674 - 17 * row - 88 * (row // 8), 11, "f")
    g.pdf("source.pdf", ops)
    kind = ["-gray", "-r", "150"] if gray else ["-mono", "-r", "200"]
    subprocess.run([PDFTOPPM, *kind, "-singlefile", "source.pdf", "page"], check=True)
    _, size, samples = pathlib.Path("page.pgm" if gray else "page.pbm").read_bytes().split(b"\n", 2)
    samples = samples.removeprefix(b"255\n") if gray else samples
    data = zlib.compress(samples, 9)
    depth = b"8" if gray else b"1 /Decode [1 0]"
    return (
        b"<< /Type /XObject /Subtype /Image /ColorSpace /DeviceGray /BitsPerComponent %s /Width %s "
        b"/Height %s /Filter /FlateDecode /Length %d >>\nstream\n%s\nendstream"
        % (depth, *size.split(), len(data), data)
    )


def scanned_with_hidden_line(number, hidden):
    """A picture of 24 lines of prose over the small line `hidden`, which the invisible text layer holds too."""
    scan = picture_of_prose(number, g.lettering(hidden, 62, 34, 8, "f"))
    return "q 612 0 0 792 0 0 cm /S Do Q\n3 Tr\n" + g.typed([(62, 34, 8, hidden)]), scan


def typed_under_picture(number):
    """A typed header and foot under a picture of prose that covers the page and has a new header in the same place."""
    old = [(72, 746, 11, "Withdrawn header of the old page"), (72, 40, 11, "Withdrawn foot of the old page")]
    scan = picture_of_prose(number, g.lettering("Harbour board bulletin", 72, 744, 14, "f"), gray=True)
    return g.typed(old) + "q 612 0 0 792 0 0 cm /S Do Q\n", scan


def typed_with_line(number):
    """Twelve typed lines over the line that repeats."""
    rows = [" ".join(WORDS[(number * 7 + 9 * row + k * (row % 3 + 1)) % 20] for k in range(8)) for row in range(12)]
    return g.typed([*((72, 700 - 16 * row, 11, line) for row, line in enumerate(rows)), (72, 40, 12, REPEATED)])


def document(path, count, table_on=None, sizes=(34,)):
    pages = [page(number, count) + (table() if number == table_on else "") for number in range(1, 9)]
    write(path, [*pages, *(drawn(number, size) for number, size in enumerate(sizes, 9))])


if __name__ == "__main__":
    document("under.pdf", 22)
    document("over.pdf", 23)
    document("table.pdf", 12, table_on=3)
    document("small_letters.pdf", 12, table_on=3, sizes=(30,))
    document("both_checks.pdf", 12, table_on=3, sizes=(30, 34))
    write("covered_beside_added.pdf", [page(1, 12), covered(2), drawn(3, 34)])
    write("picture_over_text_beside_added.pdf", [page(1, 12), typed_under_picture(2), drawn(3, 34)])
    typed = [page(number, 12) + (table() if number == 3 else "") for number in range(1, 9)]
    write("covered_table_beside_added.pdf", [*typed, covered_table(9), drawn(10, 34)])
    label = g.typed([(360, 730, 10, "Quartz marker north")])
    write("placed_label.pdf", [drawn(1, 34) + f"/PlacedPDF /MC0 BDC\n{label}EMC\n"])
    shown = "/PlacedPDF /MC0 BDC\n" + g.typed([(72, 250, 16, "Quartz marker north")]) + "EMC\n"
    write("placed_label_over_hidden_line.pdf", [shown + drawn_with_hidden_line(0, REPEATED)])
    around = [page(1, 12) + table(), drawn(2, 34), page(3, 12), page(4, 12) + table()]
    write("tables_around.pdf", around)
    write("repeated_hidden_line_3.pdf", [drawn_with_hidden_line(number, REPEATED) for number in range(3)])
    write("repeated_hidden_line_6.pdf", [drawn_with_hidden_line(number, REPEATED) for number in range(6)])
    write("repeated_long_hidden_line.pdf", [drawn_with_hidden_line(number, LONG, 9) for number in range(3)])
    write("repeated_long_line_under_prose.pdf", [scanned_with_hidden_line(number, LONG) for number in range(3)])
    numbered = [f"Harbour board file 4471-B, sheet {number}" for number in range(1, 7)]
    write("numbered_hidden_line.pdf", [drawn_with_hidden_line(number, line) for number, line in enumerate(numbered)])
    mixed = [
        drawn_with_hidden_line(number, REPEATED) if number in DRAWN_BESIDE_TYPED else typed_with_line(number)
        for number in range(1, 23)
    ]
    write("hidden_line_beside_typed_pages.pdf", mixed)
    few = [typed_with_line(1), drawn_with_hidden_line(3, REPEATED), typed_with_line(2), typed_with_line(3)]
    write("running_line_of_typed_pages.pdf", few)

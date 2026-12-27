"""Make the files of this directory. The words are invented.

Usage: generate.py <generate.py of ../drawn_letters_4790> <DejaVuSans.ttf>
Run it in an empty directory. It needs fontTools and Poppler's `pdftoppm`, as that generator does.
"""

import pathlib
import sys
import zlib

GENERATOR, FONT = sys.argv[1], sys.argv[2]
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
LEFT, TOP, WIDTH, HEIGHT = 72, 440, 90, 24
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
    """A file with one page for each of `contents`."""
    bodies, kids = [b"<< /Type /Catalog /Pages 2 0 R >>", b"", *FONTS], []
    for content in contents:
        data = zlib.compress(content.encode(), 9)
        bodies.append(b"<< /Filter /FlateDecode /Length %d >>\nstream\n%s\nendstream" % (len(data), data))
        bodies.append(
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents %d 0 R "
            b"/Resources << /Font << /F1 3 0 R /H 4 0 R >> >> >>" % len(bodies)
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


def table():
    """A ruled typed table."""
    ops = "0.8 w 0 G\n"
    for row in range(5):
        ops += f"{LEFT} {TOP - HEIGHT * row} m {LEFT + 3 * WIDTH} {TOP - HEIGHT * row} l S\n"
    for column in range(4):
        ops += f"{LEFT + WIDTH * column} {TOP} m {LEFT + WIDTH * column} {TOP - HEIGHT * 4} l S\n"
    return ops + g.typed(
        [
            (LEFT + 6 + WIDTH * column, TOP - 16 - HEIGHT * row, 10, cell)
            for row, cells in enumerate(STOCK)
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


def drawn(number, size):
    """Two typed lines and the page number over seven lines of drawn letters."""
    lines = ["The pump house needs a valve", "Two bids came in on Friday", "Crews repaired 48 hydrants"]
    lines += ["Volunteers planted 315 trees", "The clerk moves in October", "The library lent 9,630 books"]
    lines += ["The ferry sails from pier 12"]
    ops = "".join(g.lettering(line, 72, 620 - 70 * row, size, "f") for row, line in enumerate(lines))
    return ops + g.typed(
        [(72, 730, 14, "Quarterly bulletin"), (72, 708, 10, "Issued by the clerk"), (300, 30, 10, str(number))]
    )


def document(path, count, table_on=None, sizes=(34,)):
    pages = [page(number, count) + (table() if number == table_on else "") for number in range(1, 9)]
    write(path, [*pages, *(drawn(number, size) for number, size in enumerate(sizes, 9))])


if __name__ == "__main__":
    document("under.pdf", 22)
    document("over.pdf", 23)
    document("table.pdf", 12, table_on=3)
    document("small_letters.pdf", 12, table_on=3, sizes=(30,))
    document("both_checks.pdf", 12, table_on=3, sizes=(30, 34))

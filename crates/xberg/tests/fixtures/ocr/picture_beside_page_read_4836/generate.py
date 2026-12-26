"""Make the two pages of this directory. The words are invented.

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

SMALL = ["Invoice 58,214 was paid on 9 June.", "Meter 7731 shows 46,905 units.", "Lot 3 holds 1,864 crates."]
TYPED = ["Received by the clerk on 14 March", "Filed under water works, shelf 12", "Copy sent to the harbour office"]
# The small picture is painted at a quarter of its size: the read of the page cannot read it there.
SCALE = 0.25


def write(path, content, pictures):
    """A one-page file. The pictures of the page are /S0, /S1 ... in `content`."""
    names = b" ".join(b"/S%d %d 0 R" % (i, 6 + i) for i in range(len(pictures)))
    data = zlib.compress(content.encode(), 9)
    bodies = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [4 0 R] /Count 1 >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R"
        b" /Resources << /Font << /F1 3 0 R >> /XObject << %s >> >> >>" % names,
        b"<< /Filter /FlateDecode /Length %d >>\nstream\n%s\nendstream" % (len(data), data),
        *pictures,
    ]
    out, offsets = bytearray(b"%PDF-1.4\n"), []
    for number, body in enumerate(bodies, 1):
        offsets.append(len(out))
        out += b"%d 0 obj\n%s\nendobj\n" % (number, body)
    xref = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(bodies) + 1)
    out += b"".join(b"%010d 00000 n \n" % offset for offset in offsets)
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(bodies) + 1, xref)
    pathlib.Path(path).write_bytes(out)


scan = g.picture(g.drawn(g.BODY, 640), (0, 0, 612, 792))
small = g.picture(g.drawn(SMALL, 640), (60, 130, 440, 90))
typed = g.typed([(300, 760 - 14 * row, 10, line) for row, line in enumerate(TYPED)])
place = f"q {440 * SCALE:.1f} 0 0 {90 * SCALE:.1f} 72 200 cm /S1 Do Q\n"
write("scan_and_small_picture.pdf", "q 612 0 0 792 0 0 cm /S0 Do Q\n" + place + typed, [scan, small])
write("small_picture_alone.pdf", place.replace("/S1", "/S0") + typed, [small])
# At its full size the read of the page reads the small picture too.
place = "q 440 0 0 90 72 200 cm /S1 Do Q\n"
write("scan_and_readable_picture.pdf", "q 612 0 0 792 0 0 cm /S0 Do Q\n" + place + typed, [scan, small])
# One line is a paragraph of the read of the page, not a table.
line = g.picture(g.drawn(["Permit 63,907 expires at the end of August."], 640), (60, 130, 440, 40))
place = "q 440 0 0 40 72 200 cm /S1 Do Q\n"
write("scan_and_readable_line.pdf", "q 612 0 0 792 0 0 cm /S0 Do Q\n" + place + typed, [scan, line])
# The small line holds a number that the picture of the page holds too, at another place.
same = g.picture(g.drawn(["Permit 27,450 expires at the end of August."], 640), (60, 130, 440, 40))
place = f"q {440 * SCALE:.1f} 0 0 {40 * SCALE:.1f} 72 200 cm /S1 Do Q\n"
write("scan_and_small_line_same_number.pdf", "q 612 0 0 792 0 0 cm /S0 Do Q\n" + place + typed, [scan, same])
# The read of the page sets the three lines as a table and the one line as a paragraph.
place = "q 440 0 0 90 72 200 cm /S1 Do Q\nq 440 0 0 40 72 330 cm /S2 Do Q\n"
write("scan_and_readable_table_and_line.pdf", "q 612 0 0 792 0 0 cm /S0 Do Q\n" + place + typed, [scan, small, line])

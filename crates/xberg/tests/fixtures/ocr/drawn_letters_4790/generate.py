"""Write ten pages with little typed text: page_number.pdf, two_lines.pdf, labels.pdf, stamp.pdf, figure.pdf,
small_picture.pdf and the four pages issue_*.pdf.

Run in an empty directory. It needs fontTools and `pdftoppm` from Poppler. Pass the path of DejaVuSans.ttf.
"""

import pathlib
import shutil
import subprocess
import sys
import zlib

from fontTools.pens.basePen import BasePen
from fontTools.ttLib import TTFont

FONT = TTFont(sys.argv[1])
GLYPHS, NAMES, UNITS = FONT.getGlyphSet(), FONT.getBestCmap(), FONT["head"].unitsPerEm
BODY = [
    "The council approved the minutes of the previous meeting.",
    "Crews repaired 48 hydrants and flushed 1,275 metres of pipe.",
    "The treatment plant replaced two pumps in the spring.",
    "Residents asked for a crossing near the primary school.",
    "The library lent 9,630 books during the first quarter.",
    "A new boiler for the town hall costs 27,450 this year.",
    "The harbour office moves to the ground floor in October.",
    "Volunteers planted 315 trees along the northern road.",
    "The board postponed the hearing about the old market.",
    "Questions about a bill go to the counter at the entrance.",
]
ISSUE = [
    "The members met at seven and approved the minutes",
    "of the previous meeting without any correction",
    "The pump house needs a new valve before winter",
    "Two bids came in and both were above the estimate",
    "The clerk will publish the schedule next Friday",
    "Residents asked for a crossing near the school",
    "The board moved the hearing to the second Monday",
    "Work on the north basin starts when the ground dries",
]
LABELS = [
    "Pump 48",
    "North basin",
    "Valve 1,275",
    "Storm drain",
    "Manhole 315",
    "Gravel road",
    "Tank 9,630",
    "Old fence",
]


class Outline(BasePen):
    """The path operators of a glyph at (x, y)."""

    def __init__(self, x, y, scale):
        super().__init__(GLYPHS)
        self.x, self.y, self.scale, self.ops = x, y, scale, []

    def at(self, *points):
        """Return the scaled points as operands."""
        return " ".join(f"{self.x + px * self.scale:.2f} {self.y + py * self.scale:.2f}" for px, py in points)

    def _moveTo(self, point):  # noqa: N802
        self.ops.append(self.at(point) + " m")

    def _lineTo(self, point):  # noqa: N802
        self.ops.append(self.at(point) + " l")

    def _curveToOne(self, a, b, c):  # noqa: N802
        self.ops.append(self.at(a, b, c) + " c")

    def _closePath(self):  # noqa: N802
        self.ops.append("h")


def lettering(line, x, y, size, paint):
    """`line` as paths, painted by the operator `paint` once for each letter, without any text operator."""
    ops = []
    for char in line:
        glyph = GLYPHS[NAMES[ord(char)]]
        pen = Outline(x, y, size / UNITS)
        glyph.draw(pen)
        ops += [*pen.ops, paint] if pen.ops else []
        x += glyph.width * size / UNITS
    return "\n".join(ops) + "\n"


def drawn(lines, top):
    return "".join(lettering(line, 72, top - 24 * row, 11, "f") for row, line in enumerate(lines))


def typed(lines):
    return "".join(f"BT /F1 {size} Tf {x} {y} Td ({line}) Tj ET\n" for x, y, size, line in lines)


def pdf(path, content, xobject=None, turned=False):
    if turned:
        content = "q -1 0 0 -1 612 792 cm\n" + content + "Q\n"
    content = zlib.compress(content.encode(), 9)
    bodies = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Rotate %d /Contents 4 0 R /Resources << /Font << /F1 5 0 R >>%s >> >>"
        % (180 if turned else 0, b" /XObject << /S 6 0 R >>" if xobject else b""),
        b"<< /Filter /FlateDecode /Length %d >>\nstream\n%s\nendstream" % (len(content), content),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ] + ([xobject] if xobject else [])
    out, offsets = bytearray(b"%PDF-1.4\n"), []
    for number, body in enumerate(bodies, 1):
        offsets.append(len(out))
        out += b"%d 0 obj\n%s\nendobj\n" % (number, body)
    xref = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(bodies) + 1)
    out += b"".join(b"%010d 00000 n \n" % offset for offset in offsets)
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(bodies) + 1, xref)
    pathlib.Path(path).write_bytes(out)


def picture(content, box):
    """The part `box` (left, top, width, height in points from the top left) of a page of `content` as a JPEG picture."""
    pdftoppm = shutil.which("pdftoppm")
    if pdftoppm is None:
        raise SystemExit("pdftoppm is not on PATH")
    pdf("source.pdf", content)
    left, top, width, height = (round(side * 150 / 72) for side in box)
    area = ["-x", str(left), "-y", str(top), "-W", str(width), "-H", str(height)]
    subprocess.run([pdftoppm, "-jpeg", "-r", "150", *area, "-singlefile", "source.pdf", "page"], check=True)
    data = pathlib.Path("page.jpg").read_bytes()
    return (
        b"<< /Type /XObject /Subtype /Image /ColorSpace /DeviceRGB /BitsPerComponent 8 /Width %d /Height %d "
        b"/Filter /DCTDecode /Length %d >>\nstream\n%s\nendstream" % (width, height, len(data), data)
    )


# A bar chart without any lettering: axes, grid lines, bars and a curve.
chart = "0.5 w 0.7 G\n" + "".join(f"120 {y} m 500 {y} l S\n" for y in range(300, 600, 50))
chart += "0 G 1 w 120 300 m 120 580 l S 120 300 m 500 300 l S\n0.3 0.5 0.8 rg\n"
chart += "".join(f"{140 + 60 * i} 300 36 {height} re f\n" for i, height in enumerate((90, 160, 120, 210, 180, 240)))
chart += "0.8 0.2 0.2 RG 2 w 158 420 m 230 520 330 380 458 570 c S\n0 g\n"

# Beside the letters the page of two typed lines draws a form that holds a thin rule.
rule = b"72 56 468 0.5 re f"
form = b"<< /Type /XObject /Subtype /Form /BBox [0 0 612 792] /Length %d >>\nstream\n%s\nendstream" % (len(rule), rule)
body = drawn(BODY, 640)
pdf("page_number.pdf", body + typed([(220, 40, 9, "Quarterly bulletin of the town, page 7")]), turned=True)
pdf(
    "two_lines.pdf",
    body + "/S Do\n" + typed([(72, 730, 14, "Quarterly bulletin"), (72, 708, 10, "Issued by the clerk")]),
    form,
)
# A plan: short stroked labels beside pipes, no row of them as long as a line of prose.
plan = "0.4 w\n" + "".join(
    lettering(label, 90 + 170 * (i % 2), 640 - 62 * i, 12, "S") for i, label in enumerate(LABELS)
)
plan += "1 w\n" + "".join(f"80 {620 - 62 * i} m 480 {620 - 62 * i} l S\n" for i in range(8)) + "500 120 m 500 660 l S\n"
pdf("labels.pdf", plan + typed([(72, 730, 14, "Plan of the northern works"), (270, 40, 9, "Sheet 7 of 12")]))
scan = picture(body, (0, 0, 612, 792))
pdf("stamp.pdf", "q 612 0 0 792 0 0 cm /S Do Q\n" + typed([(300, 740, 12, "Received by the clerk on 14 March")]), scan)
pdf(
    "figure.pdf",
    chart + typed([(72, 730, 14, "Visitors by month"), (72, 270, 10, "The curve is the mean of five years.")]),
)
part = picture(drawn(BODY[:3], 640), (60, 130, 440, 90))
pdf("small_picture.pdf", "q 440 0 0 90 60 572 cm /S Do Q\n" + typed([(72, 730, 14, "Quarterly bulletin")]), part)

# The four pages of issue #4790: the same lines between a typed header and a typed footer.
lines = drawn(ISSUE, 690)
ends = typed([(60, 752, 10, "Regular session packet item seven"), (60, 28, 9, "Posted online before noon")])
pdf("issue_scan.pdf", "q 612 0 0 792 0 0 cm /S Do Q\n" + ends, picture(lines, (0, 0, 612, 792)))
data = zlib.compress(lines.encode(), 9)
pdf(
    "issue_form.pdf",
    "/S Do\n" + ends,
    b"<< /Type /XObject /Subtype /Form /BBox [0 0 612 792] /Filter /FlateDecode /Length %d >>\nstream\n%s\nendstream"
    % (len(data), data),
)
pdf("issue_turned.pdf", lines + ends, turned=True)
pdf("issue_paths.pdf", lines + ends)

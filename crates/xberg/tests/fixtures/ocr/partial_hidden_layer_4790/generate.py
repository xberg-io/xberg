"""Write partial.pdf: the picture of a page with headings and a table, under a partial invisible text layer.

Run in an empty directory. It needs `pdftoppm` from Poppler.
"""

import pathlib
import re
import shutil
import subprocess
import zlib


def pdf(path, content, extra=()):
    bodies = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font "
        b"<< /F1 5 0 R >>" + (b" /XObject << /S 6 0 R >>" if extra else b"") + b" >> >>",
        b"<< /Length %d >>\nstream\n%s\nendstream" % (len(content), content),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        *extra,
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


lines = [(72, 720, 24, "Annual Water Report"), (72, 680, 16, "Summary of the year")]
for i, text in enumerate(
    [
        "The city tested the drinking water at twelve stations during the year.",
        "Every station met the legal limit for lead, copper and nitrate.",
        "The treatment plant replaced two pumps and cleaned the main reservoir.",
        "Residents reported fewer complaints about taste than in the year before.",
    ]
):
    lines.append((72, 654 - 18 * i, 11, text))
lines.append((72, 556, 16, "Results by station"))
rows = [("Station", "Lead", "Copper", "Nitrate")] + [
    (name, str(2 + i), str(110 + 17 * i), str(31 + 4 * i))
    for i, name in enumerate(["North", "South", "East", "West", "Harbor", "Airport", "Market", "Depot"])
]
for r, row in enumerate(rows):
    for c, cell in enumerate(row):
        lines.append((76 + 110 * c, 526 - 20 * r, 11, cell))
rules = b"".join(b"72 %d m 512 %d l S\n" % (540 - 20 * r, 540 - 20 * r) for r in range(len(rows) + 1))
rules += b"".join(b"%d 540 m %d %d l S\n" % (72 + 110 * c, 72 + 110 * c, 540 - 20 * len(rows)) for c in range(5))

text = b"".join(b"BT /F1 %d Tf %d %d Td (%s) Tj ET\n" % (s, x, y, t.encode()) for x, y, s, t in lines)
pdf("source.pdf", rules + text)
pdftoppm = shutil.which("pdftoppm")
if pdftoppm is None:
    raise SystemExit("pdftoppm is not on PATH")
subprocess.run([pdftoppm, "-gray", "-r", "150", "-singlefile", "source.pdf", "page"], check=True)
data = pathlib.Path("page.pgm").read_bytes()
match = re.match(rb"P5\s+(\d+)\s+(\d+)\s+255\s", data)
pixels = zlib.compress(data[match.end() :], 9)
image = (
    b"<< /Type /XObject /Subtype /Image /ColorSpace /DeviceGray /BitsPerComponent 8 /Width %d /Height %d "
    b"/Filter /FlateDecode /Length %d >>\nstream\n%s\nendstream" % (int(match[1]), int(match[2]), len(pixels), pixels)
)
# The hidden layer: the first six lines of the page, correct, at their places.
hidden = b"".join(b"BT 3 Tr /F1 %d Tf %d %d Td (%s) Tj ET\n" % (s, x, y, t.encode()) for x, y, s, t in lines[:6])
pdf("partial.pdf", b"q 612 0 0 792 0 0 cm /S Do Q\n" + hidden, (image,))

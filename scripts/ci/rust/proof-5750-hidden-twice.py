"""Usage: python hidden_twice.py DejaVuSans.ttf   (needs Pillow)"""

import sys
import zlib

from PIL import Image, ImageDraw, ImageFont

COLUMNS, HEIGHT, K = [72, 252, 342, 432, 522], 22, 300 / 72
image = Image.new("L", (2550, 3300), 255)
draw = ImageDraw.Draw(image)
font = ImageFont.truetype(sys.argv[1], round(11 * K))
for top, first in ((640, 0), (350, 40)):
    for row in range(12):
        y = (792 - top + row * HEIGHT) * K
        draw.line((66 * K, y, 588 * K, y), 0, 3)
    for x in [*COLUMNS, 594]:
        draw.line(((x - 6) * K, (792 - top) * K, (x - 6) * K, (792 - top + 11 * HEIGHT) * K), 0, 3)
    for row in range(11):
        cells = [f"Depot {first + row}"] + [str((first * 31 + row * 37 + i * 113) % 900 + 100) for i in range(4)]
        if row == 0:
            cells = ["Place", "North", "South", "East", "West"]
        if (first, row) == (0, 6):
            cells[0] = "north gate gate north"
        for x, cell in zip(COLUMNS, cells, strict=True):
            draw.text((x * K, (792 - top + row * HEIGHT + 15) * K), cell, 0, font, anchor="ls")
picture = zlib.compress(image.tobytes())
# The invisible text layer holds the line "north gate" at the top and at the foot of the page.
ops = "q 612 0 0 792 0 0 cm /S Do Q\n"
ops += "".join(f"BT /F1 10 Tf 3 Tr 1 0 0 1 72 {y} Tm (north gate) Tj ET\n" for y in (770, 16))
objects = [
    b"<< /Type /Catalog /Pages 2 0 R >>",
    b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
    b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /S 6 0 R >> >> >>",
    b"<< /Length %d >>\nstream\n%s\nendstream" % (len(ops), ops.encode()),
    b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    b"<< /Type /XObject /Subtype /Image /Width 2550 /Height 3300 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode /Length %d >>\nstream\n%s\nendstream"
    % (len(picture), picture),
]
out, offsets = b"%PDF-1.4\n", []
for number, body in enumerate(objects, 1):
    offsets.append(len(out))
    out += b"%d 0 obj\n%s\nendobj\n" % (number, body)
xref = len(out)
out += b"xref\n0 7\n0000000000 65535 f \n" + b"".join(b"%010d 00000 n \n" % offset for offset in offsets)
out += b"trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % xref
open("hidden_twice.pdf", "wb").write(out)

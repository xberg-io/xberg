"""Generate the three synthetic page fixtures from xberg-io/xberg#6143."""

import json
import sys
import zlib
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

K = 300 / 72
NAMES = ["Lindqvist", "Okafor", "Tanaka", "Beaumont", "Castillo", "Novak", "Haugen", "Moreau", "Petrov", "Vasquez"]
BRIDGES = ["Granite", "Willow", "Falcon", "Juniper", "Copper", "Heron", "Marble", "Cedar", "Osprey", "Garnet"]
rows = [["Family", "Bridge", "Start", "Finish", "Hours"]]
rows += [
    [n, b, f"{6 + i}:0{i}", f"{14 + i}:1{i}", f"{21 + i}.{i}"]
    for i, (n, b) in enumerate(zip(NAMES, BRIDGES, strict=True))
]
TITLE = "Quarterly overview"
NOTE = "Posted at the lock house door"
words = [(58, 768, 12, TITLE), (58, 28, 10, NOTE)]
words += [(58 + 100 * x, 700 - 14 * y, 10, cell) for y, row in enumerate(rows) for x, cell in enumerate(row)]

image = Image.new("L", (2550, 3300), 255)
draw = ImageDraw.Draw(image)
for x, y, size, text in words:
    draw.text((x * K, (792 - y) * K), text, 0, ImageFont.truetype(sys.argv[1], round(size * K)), anchor="ls")
picture = zlib.compress(image.tobytes())
directory = Path(sys.argv[2])

# The same picture, upright, and on its side with a /Rotate that puts it upright again. No page holds typed text.
for name, box, ops in (
    ("upright.pdf", "/MediaBox [0 0 612 792]", "q 612 0 0 792 0 0 cm /S Do Q"),
    ("turned.pdf", "/MediaBox [0 0 792 612] /Rotate 90", "q 0 612 -792 0 792 0 cm /S Do Q"),
    ("turned270.pdf", "/MediaBox [0 0 792 612] /Rotate 270", "q 0 -612 792 0 0 612 cm /S Do Q"),
):
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R %s /Contents 4 0 R /Resources << /XObject << /S 5 0 R >> /Font << /F 6 0 R >> >> >>"
        % box.encode(),
        b"<< /Length %d >>\nstream\n%s\nendstream" % (len(ops), ops.encode()),
        b"<< /Type /XObject /Subtype /Image /Width 2550 /Height 3300 /ColorSpace /DeviceGray /BitsPerComponent 8"
        b" /Filter /FlateDecode /Length %d >>\nstream\n%s\nendstream" % (len(picture), picture),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ]
    out, offsets = b"%PDF-1.4\n", []
    for number, body in enumerate(objects, 1):
        offsets.append(len(out))
        out += b"%d 0 obj\n%s\nendobj\n" % (number, body)
    xref = len(out)
    out += b"xref\n0 7\n0000000000 65535 f \n" + b"".join(b"%010d 00000 n \n" % offset for offset in offsets)
    out += b"trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % xref
    (directory / name).write_bytes(out)

(directory / "expected.json").write_text(json.dumps({"title": TITLE, "note": NOTE, "rows": rows}))

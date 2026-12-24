"""Write a one-page scan with film grain as a PDF.

Usage: grain_scan.py OUT.pdf GRAIN

GRAIN is the standard deviation of the grain in grey levels (0 to 255).
Needs pdftoppm (poppler).
"""

import pathlib
import random
import shutil
import subprocess
import sys
import tempfile
import zlib

LINES = [
    "Annual report of the city library",
    "The main hall was open on 302 days.",
    "Visitors borrowed 48210 books and 1935 maps.",
    "The new reading room has 64 seats.",
    "Repairs of the roof cost 7300 dollars.",
    "The council will meet again in October.",
]


def write(path, objects):
    out, at = b"%PDF-1.4\n", []
    for n, body in enumerate(objects, 1):
        at.append(len(out))
        out += b"%d 0 obj\n" % n + body + b"\nendobj\n"
    start = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(at) + 1) + b"".join(b"%010d 00000 n \n" % a for a in at)
    path.write_bytes(out + b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(at) + 1, start))


def page(resources, content, extra):
    return [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << " + resources + b" >> >>",
        b"<< /Length %d >>\nstream\n" % len(content) + content + b"\nendstream",
        extra,
    ]


pdftoppm = shutil.which("pdftoppm")
assert pdftoppm is not None, "pdftoppm (poppler) is required"
grain = float(sys.argv[2])
with tempfile.TemporaryDirectory() as folder:
    text = pathlib.Path(folder) / "text.pdf"
    show = "BT /F 14 Tf 72 700 Td 30 TL " + " ".join(f"({line}) Tj T*" for line in LINES) + " ET"
    write(text, page(b"/Font << /F 5 0 R >>", show.encode(), b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"))
    raw = subprocess.run(
        [pdftoppm, "-r", "150", "-gray", "-singlefile", str(text)], check=True, capture_output=True
    ).stdout
_, size, _, pixels = raw.split(b"\n", 3)
width, height = map(int, size.split())
rng = random.Random(1)
noise = [round(rng.gauss(0, grain)) for _ in range(65536)]
pixels = bytes(min(255, max(0, round(248 - (255 - v) * 0.535) + noise[rng.getrandbits(16)])) for v in pixels)
data = zlib.compress(pixels)
image = (
    b"<< /Type /XObject /Subtype /Image /Width %d /Height %d /ColorSpace /DeviceGray /BitsPerComponent 8 "
    b"/Filter /FlateDecode /Length %d >>\nstream\n" % (width, height, len(data)) + data + b"\nendstream"
)
write(pathlib.Path(sys.argv[1]), page(b"/XObject << /I 5 0 R >>", b"q 612 0 0 792 0 0 cm /I Do Q", image))

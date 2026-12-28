# usage: python3 -I gen_reads.py OUT.pdf seed bold size dpi ink paper
import random
import shutil
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path

import reportlab
from reportlab.pdfbase import pdfmetrics
from reportlab.pdfbase.ttfonts import TTFont
from reportlab.pdfgen import canvas

NAMES = [
    "Bridge repair",
    "Street lighting",
    "School transport",
    "Tree planting",
    "Water testing",
    "Road marking",
    "Library books",
    "Snow removal",
    "Park benches",
    "Sewer lining",
    "Traffic signs",
    "Playground sand",
    "Roof inspection",
    "Fire hydrants",
    "Dog licences",
    "Market stalls",
]


def rows(seed):
    pick = random.Random(seed)
    names = sorted(NAMES, key=lambda _: pick.random())
    return [
        (
            name,
            f"{pick.randrange(10**9, 10**10)}",
            f"{pick.randrange(10**5, 10**6)}",
            f"{pick.randrange(10**3, 10**4)}",
        )
        for name in names
    ]


def text_page(path, seed, bold, size):
    fonts = Path(reportlab.__file__).parent / "fonts"
    pdfmetrics.registerFont(TTFont("Ledger", str(fonts / ("VeraBd.ttf" if bold else "Vera.ttf"))))
    c = canvas.Canvas(str(path), pagesize=(612, 792), invariant=1)
    c.setFont("Ledger", size)
    for i, cells in enumerate(rows(seed)):
        for x, cell in zip((60, 230, 350, 470), cells, strict=True):
            c.drawString(x, 700 - i * 2 * size, cell)
    c.save()


def scan(text_pdf, path, dpi, ink, paper):
    page = Path(tempfile.mkdtemp()) / "page"
    pdftoppm = shutil.which("pdftoppm")
    assert pdftoppm is not None, "pdftoppm (poppler) is required"
    subprocess.run([pdftoppm, "-r", str(dpi), "-gray", "-singlefile", str(text_pdf), str(page)], check=True)
    with Path(f"{page}.pgm").open("rb") as f:
        _, size, _, pixels = f.read().split(b"\n", 3)
    pixels = zlib.compress(pixels.translate(bytes(ink + (paper - ink) * v // 255 for v in range(256))), 9)
    draw = b"612 0 0 792 0 0 cm /Im0 Do"
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /XObject << /Im0 5 0 R >> >> >>",
        b"<< /Length %d >>\nstream\n" % len(draw) + draw + b"\nendstream",
        b"<< /Type /XObject /Subtype /Image /Width %s /Height %s /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode /Length %d >>\nstream\n"
        % (*size.split(), len(pixels))
        + pixels
        + b"\nendstream",
    ]
    out, offsets = b"%PDF-1.4\n", []
    for number, body in enumerate(objects, 1):
        offsets.append(len(out))
        out += b"%d 0 obj\n" % number + body + b"\nendobj\n"
    start = len(out)
    out += b"xref\n0 6\n0000000000 65535 f \n" + b"".join(b"%010d 00000 n \n" % o for o in offsets)
    with Path(path).open("wb") as f:
        f.write(out + b"trailer << /Size 6 /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % start)


text_pdf = Path(tempfile.mkdtemp()) / "text.pdf"
seed, bold, size, dpi, ink, paper = (int(a) for a in sys.argv[2:8])
text_page(text_pdf, seed, bold, size)
scan(text_pdf, sys.argv[1], dpi, ink, paper)

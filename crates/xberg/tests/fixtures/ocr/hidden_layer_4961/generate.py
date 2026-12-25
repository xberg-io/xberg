import pathlib
import shutil
import subprocess
import zlib

LINES = [
    "The lighthouse keeper recorded every vessel",
    "that crossed the northern channel today",
    "Volunteers carried the maps into the town hall",
    "and labeled each drawer beside the register",
]


def pdf(path, content, extra=()):
    picture = b" /XObject << /S 6 0 R >>" if extra else b""
    bodies = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font "
        b"<< /F1 5 0 R >>" + picture + b" >> >>",
        b"<< /Length %d >>\nstream\n%s\nendstream" % (len(content), content),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>",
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


def number(word):
    return "".join(str(ord(letter) % 10) for letter in word)


def text(lines, lower=0):
    return "".join(f"1 0 0 1 72 {690 - 40 * i - lower} Tm ({line}) Tj\n" for i, line in enumerate(lines))


pdf("printed.pdf", f"BT /F1 14 Tf\n{text(LINES)}ET\n".encode())
pdftoppm = shutil.which("pdftoppm")
assert pdftoppm is not None, "pdftoppm (Poppler) is required"
subprocess.run([pdftoppm, "-r", "300", "-gray", "-singlefile", "printed.pdf", "scan"], check=True)
_, size, _, pixels = pathlib.Path("scan.pgm").read_bytes().split(b"\n", 3)
width, height = map(int, size.split())
data = zlib.compress(pixels, 9)
image = (
    b"<< /Type /XObject /Subtype /Image /Width %d /Height %d /ColorSpace /DeviceGray /BitsPerComponent 8 "
    b"/Filter /FlateDecode /Length %d >>\nstream\n%s\nendstream" % (width, height, len(data), data)
)
layer = [" ".join(map(number, line.split())) for line in LINES]
for name, lower in (("on", 0), ("beside", 9)):
    content = f"q 612 0 0 792 0 0 cm /S Do Q\nBT /F1 14 Tf 3 Tr\n{text(layer, lower)}ET\n"
    pdf(f"{name}.pdf", content.encode(), [image])

"""Make the image-only pages of `second_read_scale_words_once.rs`.

Each page is invented text rendered to a 1-bit, 300 dpi raster with `pdftoppm`. The `-colour` twin
adds one 40 x 20 pixel red picture in a corner. That picture makes the page raster coloured, and the
second OCR read of a coloured page is made on a smaller raster than the first.

usage: python3 make.py OUTPUT_DIRECTORY
"""

import pathlib
import shutil
import subprocess
import sys
import tempfile
import zlib

WORDS = (
    "harbor meadow council library garden bicycle painter orchard window bridge lantern festival "
    "schedule winter market teacher museum river station village"
).split()


def sentence(line, count):
    return " ".join(WORDS[(line * 7 + i * 3) % len(WORDS)] for i in range(count))


def stream(head, data):
    return b"<< %s /Length %d >>\nstream\n" % (head, len(data)) + data + b"\nendstream"


def write_pdf(path, content, resources, extra):
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources %s /Contents 4 0 R >>" % resources,
        stream(b"", content),
        *extra,
    ]
    body, offsets = bytearray(b"%PDF-1.5\n"), []
    for number, data in enumerate(objects, 1):
        offsets.append(len(body))
        body += b"%d 0 obj\n" % number + data + b"\nendobj\n"
    start = len(body)
    body += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objects) + 1)
    body += b"".join(b"%010d 00000 n \n" % offset for offset in offsets)
    body += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objects) + 1, start)
    path.write_bytes(body)


def page(out, scratch, points):
    operations, top, line = [], 720.0, 0
    while top > 72:
        count = max(2, int(500 / (points * 0.5 * 7.5)))
        operations.append(f"BT /F {points} Tf 56 {top:.1f} Td ({sentence(line, count)}) Tj ET")
        top, line = top - points * 1.9, line + 1
    source = scratch / "source.pdf"
    write_pdf(
        source,
        "\n".join(operations).encode(),
        b"<< /Font << /F 5 0 R >> >>",
        [b"<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman >>"],
    )
    subprocess.run(
        [shutil.which("pdftoppm"), "-mono", "-r", "300", "-singlefile", source, scratch / "page"], check=True
    )
    magic, size, bits = (scratch / "page.pbm").read_bytes().split(b"\n", 2)
    assert magic == b"P4"
    width, height = map(int, size.split())
    scan = stream(
        b"/Type /XObject /Subtype /Image /Width %d /Height %d /ColorSpace /DeviceGray "
        b"/BitsPerComponent 1 /Decode [1 0] /Filter /FlateDecode" % (width, height),
        zlib.compress(bits, 9),
    )
    patch = stream(
        b"/Type /XObject /Subtype /Image /Width 40 /Height 20 /ColorSpace /DeviceRGB "
        b"/BitsPerComponent 8 /Filter /FlateDecode",
        zlib.compress(bytes((200, 30, 30)) * 800, 9),
    )
    write_pdf(out / f"text-{points}pt.pdf", b"q 612 0 0 792 0 0 cm /I Do Q", b"<< /XObject << /I 5 0 R >> >>", [scan])
    write_pdf(
        out / f"text-{points}pt-colour.pdf",
        b"q 612 0 0 792 0 0 cm /I Do Q q 80 0 0 40 500 20 cm /P Do Q",
        b"<< /XObject << /I 5 0 R /P 6 0 R >> >>",
        [scan, patch],
    )


def main():
    out = pathlib.Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as scratch:
        for points in (9, 11, 14, 18):
            page(out, pathlib.Path(scratch), points)


if __name__ == "__main__":
    main()

"""Make the scanned bar chart of `pdf_partial_hidden_ocr_layer.rs`.

The chart is invented: twelve rows of a label and a bar of asterisks. It is rendered to a 150 dpi gray
raster with `pdftoppm`. The page holds that raster and the same text as a hidden layer.

usage: python3 make.py OUTPUT_DIRECTORY
"""

import pathlib
import shutil
import subprocess
import sys
import tempfile
import zlib

WIDTHS = [12, 25, 18, 31, 22, 40, 15, 28, 35, 20, 33, 26]


def stream(head, data):
    data = zlib.compress(data, 9)
    return b"<< %s /Filter /FlateDecode /Length %d >>\nstream\n" % (head, len(data)) + data + b"\nendstream"


def write_pdf(path, content, resources, extra):
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources %s /Contents 4 0 R >>" % resources,
        stream(b"", content),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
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


def text(render_mode):
    rows = "".join(f"1 0 0 1 72 {720 - 22 * row} Tm (Q{row} {'*' * width}) Tj\n" for row, width in enumerate(WIDTHS))
    return f"BT /F1 12 Tf {render_mode} Tr\n{rows}ET\n"


def main(out):
    pdftoppm = shutil.which("pdftoppm")
    if pdftoppm is None:
        raise SystemExit("pdftoppm is not on PATH")
    with tempfile.TemporaryDirectory() as directory:
        scratch = pathlib.Path(directory)
        printed = scratch / "printed.pdf"
        write_pdf(printed, text(0).encode(), b"<< /Font << /F1 5 0 R >> >>", [])
        subprocess.run([pdftoppm, "-gray", "-r", "150", "-singlefile", printed, scratch / "page"], check=True)
        _, size, _, pixels = (scratch / "page.pgm").read_bytes().split(b"\n", 3)
        width, height = map(int, size.split())
    image = stream(
        b"/Type /XObject /Subtype /Image /Width %d /Height %d /ColorSpace /DeviceGray /BitsPerComponent 8"
        % (width, height),
        pixels,
    )
    scan = "q 612 0 0 792 0 0 cm /Scan Do Q\n" + text(3)
    write_pdf(out / "bar-chart.pdf", scan.encode(), b"<< /Font << /F1 5 0 R >> /XObject << /Scan 6 0 R >> >>", [image])


if __name__ == "__main__":
    main(pathlib.Path(sys.argv[1]))

# Reproducer from xberg-io/xberg#6070, with its unruled and body-label variants.

import pathlib
import subprocess
import sys
import tempfile
import zlib

FONT = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"


def pdf(content: bytes, resources: bytes, extra: list[bytes]) -> bytes:
    stream = b"<< /Length %d >>\nstream\n%s\nendstream" % (len(content), content)
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << %s >> >>" % resources,
        stream,
        *extra,
    ]
    out, offsets = bytearray(b"%PDF-1.4\n"), []
    for number, body in enumerate(objects, 1):
        offsets.append(len(out))
        out += b"%d 0 obj\n%s\nendobj\n" % (number, body)
    start = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objects) + 1)
    out += b"".join(b"%010d 00000 n \n" % offset for offset in offsets)
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objects) + 1, start)
    return bytes(out)


def table_picture(work: pathlib.Path, scale: int, ruled: bool) -> bytes:
    drawn = [b"%d %d m %d %d l S" % (72, 640 - 36 * row, 472, 640 - 36 * row) for row in range(9)]
    drawn += [b"%d %d m %d %d l S" % (72 + 100 * column, 640, 72 + 100 * column, 352) for column in range(5)]
    if not ruled:
        drawn.clear()
    for row in range(8):
        for column in range(4):
            value = (101 + (row * 4 + column) * 27) * scale
            drawn.append(b"BT /F1 14 Tf %d %d Td (%d) Tj ET" % (105 + 100 * column, 617 - 36 * row, value))
    source = work / "drawn.pdf"
    source.write_bytes(pdf(b"\n".join(drawn), b"/Font << /F1 5 0 R >>", [FONT]))
    subprocess.run(["pdftoppm", "-gray", "-r", "150", "-singlefile", source, work / "raster"], check=True)
    _, size, _, raster = (work / "raster.pgm").read_bytes().split(b"\n", 3)
    width, height = (int(value) for value in size.split())
    image = zlib.compress(raster, 9)
    return (
        b"<< /Type /XObject /Subtype /Image /ColorSpace /DeviceGray /BitsPerComponent 8 /Width %d /Height %d"
        b" /Filter /FlateDecode /Length %d >>\nstream\n%s\nendstream" % (width, height, len(image), image)
    )


target = pathlib.Path(sys.argv[1])
target.mkdir(parents=True, exist_ok=True)
for name, scale, ruled, label_y in (
    ("table", 1, True, None),
    ("table_typed", 1, True, 750),
    ("unruled_typed", 1, False, 750),
    ("body_typed", 1, True, 255),
    ("six_digit_typed", 1001, True, 750),
):
    with tempfile.TemporaryDirectory() as work:
        image = table_picture(pathlib.Path(work), scale, ruled)
    content = b"q 612 0 0 792 0 0 cm /Scan Do Q"
    if label_y is not None:
        content += b"\nBT /F1 12 Tf 72 %d Td (Zephyr bulletin) Tj ET" % label_y
    resources = b"/XObject << /Scan 5 0 R >> /Font << /F1 6 0 R >>"
    (target / f"{name}.pdf").write_bytes(pdf(content, resources, [image, FONT]))

"""Generate and inspect a synthetic PDF of two ruled tables with distinct numeric cells."""

from collections import Counter
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import zlib

FONT = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"
TABLES = (tuple(range(203, 227)), tuple(range(603, 627)))
LABEL = "Zephyr bulletin"


def pdf(commands, resources, extra):
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << %s >> >>" % resources,
        b"<< /Length %d >>\nstream\n%s\nendstream" % (len(commands), commands),
        *extra,
    ]
    content = bytearray(b"%PDF-1.4\n")
    offsets = []
    for index, obj in enumerate(objects, 1):
        offsets.append(len(content))
        content.extend(b"%d 0 obj\n%s\nendobj\n" % (index, obj))
    xref = len(content)
    content.extend(b"xref\n0 %d\n0000000000 65535 f \n" % (len(objects) + 1))
    for offset in offsets:
        content.extend(b"%010d 00000 n \n" % offset)
    content.extend(b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objects) + 1, xref))
    return content


def generate(directory):
    directory.mkdir()
    content = [b"0.7 w"]
    for top, values in zip((667, 378), TABLES, strict=True):
        bottom = top - 6 * 36
        for row in range(7):
            y = top - 36 * row
            content.append(b"72 %d m 472 %d l S" % (y, y))
        for column in range(5):
            x = 72 + 100 * column
            content.append(b"%d %d m %d %d l S" % (x, top, x, bottom))
        for index, value in enumerate(values):
            row, column = divmod(index, 4)
            content.append(b"BT /F1 14 Tf %d %d Td (%d) Tj ET" % (105 + 100 * column, top - 23 - 36 * row, value))
    vector_pdf = directory / "vector.pdf"
    vector_pdf.write_bytes(pdf(b"\n".join(content), b"/Font << /F1 5 0 R >>", [FONT]))
    subprocess.run(["pdftoppm", "-gray", "-r", "150", "-singlefile", vector_pdf, directory / "raster"], check=True)
    magic, dims, maxval, raster = (directory / "raster.pgm").read_bytes().split(b"\n", 3)
    width, height = (int(value) for value in dims.split())
    assert magic == b"P5" and maxval == b"255" and len(raster) == width * height
    assert min(raster) == 0 and max(raster) == 255
    compressed = zlib.compress(raster, 9)
    image = (
        b"<< /Type /XObject /Subtype /Image /ColorSpace /DeviceGray /BitsPerComponent 8 "
        b"/Width %d /Height %d /Filter /FlateDecode /Length %d >>\nstream\n%s\nendstream"
        % (width, height, len(compressed), compressed)
    )
    for name in ("untyped", "typed"):
        commands = b"q 612 0 0 792 0 0 cm /Scan Do Q"
        if name == "typed":
            commands += b"\nBT /F1 12 Tf 72 750 Td (Zephyr bulletin) Tj ET"
        path = directory / f"{name}.pdf"
        path.write_bytes(pdf(commands, b"/XObject << /Scan 5 0 R >> /Font << /F1 6 0 R >>", [image, FONT]))
        print(f"fixture={name} bytes={path.stat().st_size} sha256={hashlib.sha256(path.read_bytes()).hexdigest()}")


def inspect(binary, directory):
    records = {}
    for name in ("untyped", "typed"):
        native = subprocess.run(
            ["pdftotext", "-nopgbrk", str(directory / f"{name}.pdf"), "-"],
            capture_output=True, timeout=30, check=True,
        ).stdout.split()
        expected_native = LABEL.encode().split() if name == "typed" else []
        print(f"text_layer fixture={name} tokens={len(native)} exact={int(native == expected_native)}", flush=True)
        assert native == expected_native, f"{name} text layer differed from the fixture contract"
    expected = Counter(value for table in TABLES for value in table)
    for name in ("untyped", "typed"):
        for mode in ("auto", "force"):
            proc = subprocess.run(
                [str(binary), "extract", str(directory / f"{name}.pdf"), "--format", "json",
                 "--no-cache", "--no-config-discovery", "--ocr-mode", mode],
                capture_output=True, timeout=180, check=True,
            )
            root = json.loads(proc.stdout)
            doc = root.get("result", root)
            assert doc["mime_type"] == "application/pdf"
            text = doc["content"]
            counts = Counter(map(int, re.findall(r"\b[0-9]+\b", text)))
            labels = text.count(LABEL)
            per_grid = [sum((counts & Counter(table)).values()) for table in TABLES]
            method = doc["extraction_method"]
            records[(name, mode)] = (counts, per_grid, labels, method)
            print(json.dumps({
                "fixture": name, "mode": mode, "method": method, "label_count": labels,
                "matched_cells_by_table": per_grid, "unexpected_numeric_tokens": (counts - expected).total(),
                "all_exact_cells": counts == expected,
            }), flush=True)
    for name in ("untyped", "typed"):
        auto, force = records[(name, "auto")], records[(name, "force")]
        assert force[0] == expected and force[1] == [24, 24] and force[2] == (name == "typed"), "Force must recover exactly the expected cells and label"
        assert force[3] in ("ocr", "mixed")
        assert auto[0] == force[0] and auto[2] == force[2], f"Auto lost or duplicated cells in the {name} case"
        assert auto[3] in ("ocr", "mixed")
    print("qualified_reads=4 both_tables=2 cells_per_table=24 automatic_force_numeric_parity=2")


if __name__ == "__main__":
    target = Path(sys.argv[2])
    if sys.argv[1] == "generate":
        generate(target)
    else:
        inspect(Path(sys.argv[1]).resolve(), target)

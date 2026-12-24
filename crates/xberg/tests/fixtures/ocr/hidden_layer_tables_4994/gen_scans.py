"""Make the three scans of this folder.

usage: gen_scans.py <regression_pages dir> <output dir>

It needs `pdftoppm`, `pdftotext` and `pdfunite` (poppler). Each scan is the gray picture of a born-digital
page at 150 dpi, with its first three text lines as a render-mode-3 layer. Another poppler version can
write other bytes for the same page.
"""

import html
import re
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path

WIDTH, HEIGHT = 612, 792
COLUMNS = [72, 162, 252, 342, 432, 522]
DPI = 150
WORD = re.compile(r'<word xMin="([\d.-]+)" yMin="([\d.-]+)" xMax="([\d.-]+)" yMax="([\d.-]+)">(.*?)</word>', re.S)
PAGE = re.compile(r'<page width="([\d.]+)" height="([\d.]+)"')


def text(x, y, size, value):
    return f"BT /F1 {size} Tf 1 0 0 1 {x} {y} Tm ({value}) Tj ET\n"


def table(top, rows, offset):
    height = 22
    out = [f"66 {top - n * height} m 582 {top - n * height} l S\n" for n in range(rows + 2)]
    out += [f"{x - 6} {top} m {x - 6} {top - (rows + 1) * height} l S\n" for x in [*COLUMNS, 588]]
    out += [text(x, top - 15, 11, v) for x, v in zip(COLUMNS, ["Year", "North", "South", "East", "West", "Total"])]
    for row in range(1, rows + 1):
        values = [str(row)] + [str((offset + row * 37 + i * 113) % 900 + 100) for i in range(5)]
        out += [text(x, top - row * height - 15, 11, v) for x, v in zip(COLUMNS, values)]
    return "".join(out)


def born_digital():
    """Two ruled tables and a caption that stands over the columns of the first one."""
    top, gap = 700, 6
    return (
        text(72, top + gap + 6, 11, "Table B-2.")
        + text(252, top + gap + 14, 11, "Straight Count Method")
        + text(252, top + gap, 11, "Half-Year Depot Basis")
        + table(top, 12, 0)
        + table(380, 14, 451)
    )


def stream(fields, data):
    return f"<< {fields} /Length {len(data)} >>\nstream\n".encode() + data + b"\nendstream"


def write_objects(path, objects):
    out = bytearray(b"%PDF-1.4\n")
    offsets = []
    for number, body in enumerate(objects, 1):
        offsets.append(len(out))
        out += f"{number} 0 obj\n".encode() + body + b"\nendobj\n"
    xref = len(out)
    out += f"xref\n0 {len(objects) + 1}\n0000000000 65535 f \n".encode()
    out += "".join(f"{offset:010d} 00000 n \n" for offset in offsets).encode()
    out += f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode()
    path.write_bytes(out)


def page_objects(width, height, resources, contents):
    return [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] "
        f"/Resources << {resources} >> /Contents 5 0 R >>".encode(),
        contents[0],
        contents[1],
    ]


def layer(words, height):
    out = [b"BT 3 Tr\n"]
    for x0, y0, x1, y1, word in words:
        size = max(4.0, (y1 - y0) * 0.85)
        # Helvetica averages half an em a character; scale the word to its real width. ~keep
        scale = max(20.0, min(300.0, 100.0 * (x1 - x0) / (0.5 * size * max(1, len(word)))))
        data = word.encode("cp1252", "replace")
        data = data.replace(b"\\", b"\\\\").replace(b"(", b"\\(").replace(b")", b"\\)")
        place = f"/F1 {size:.2f} Tf {scale:.1f} Tz 1 0 0 1 {x0:.2f} {height - y1 + size * 0.2:.2f} Tm ("
        out.append(place.encode() + data + b") Tj\n")
    out.append(b"ET\n")
    return b"".join(out)


def scan(source, target, with_layer):
    with tempfile.TemporaryDirectory() as tmp:
        box = Path(tmp) / "bbox.html"
        subprocess.run(["pdftotext", "-bbox", "-f", "1", "-l", "1", source, box], check=True, timeout=60)
        bbox = box.read_text(errors="replace")
        width, height = map(float, PAGE.search(bbox).groups())
        words = [(*map(float, match[:4]), html.unescape(match[4])) for match in WORD.findall(bbox)]
        picture = ["pdftoppm", "-gray", "-r", str(DPI), "-f", "1", "-l", "1", "-singlefile", source, Path(tmp) / "p"]
        subprocess.run(picture, check=True, timeout=120)
        data = (Path(tmp) / "p.pgm").read_bytes()
    header = re.match(rb"P5\s+(\d+)\s+(\d+)\s+255\s", data)
    rows = []
    for word in words:
        if not rows or abs(word[1] - rows[-1][0][1]) > 2:
            rows.append([])
        rows[-1].append(word)
    first_lines = [word for row in rows[:3] for word in row] if with_layer else []
    content = f"q {width} 0 0 {height} 0 0 cm /Scan Do Q\n".encode()
    content += layer(first_lines, height) if first_lines else b""
    image = stream(
        f"/Type /XObject /Subtype /Image /ColorSpace /DeviceGray /BitsPerComponent 8 /Width {int(header[1])} "
        f"/Height {int(header[2])} /Filter /FlateDecode",
        zlib.compress(data[header.end() :], 6),
    )
    font = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
    resources = "/Font << /F1 4 0 R >> /XObject << /Scan 6 0 R >>"
    objects = page_objects(width, height, resources, [font, stream("", content)])
    write_objects(target, [*objects, image])


def main():
    regression_pages, out = Path(sys.argv[1]), Path(sys.argv[2])
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        source, blank = Path(tmp) / "born.pdf", Path(tmp) / "blank.pdf"
        content = born_digital().encode()
        font = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"
        objects = page_objects(WIDTH, HEIGHT, "/Font << /F1 4 0 R >>", [font, stream("", content)])
        write_objects(source, objects)
        scan(source, out / "caption-over-table.pdf", with_layer=True)
        scan(source, blank, with_layer=False)
        joined = ["pdfunite", blank, out / "caption-over-table.pdf", out / "second-page-layer.pdf"]
        subprocess.run(joined, check=True, timeout=60)
    scan(regression_pages / "irs-p946--2024-p23.pdf", out / "paragraphs-above-table.pdf", with_layer=True)


main()

#!/usr/bin/env python3
"""Write a three-page PDF in which every page is a scan with native text in its margins only.

    python3 scan_only.py OUT.pdf [MARKED.pdf [REPEATED.pdf [REPEATED_SCANS.pdf]]]

Each page shows one grey picture of prose over the whole page. The text layer of each page holds a running
header framed by asterisks in the top margin, a line of words and the page number in the bottom margin.
The picture is the prose rendered by pdftoppm at 150 dpi, so the script needs pdftoppm.

MARKED.pdf has a first page of native prose and two scans after it, so only the scans go to OCR. The text
layer of each scan holds the framed header, the row `Total 500*` whose footnote mark is 1 point high, so
OCR does not read it, and the page number.

REPEATED.pdf is MARKED.pdf with the row `Page 7.` in place of `Total 500*`, once in the top margin and once
in the bottom margin, each with a period 1 point high.

REPEATED_SCANS.pdf has three scans and no native page, so the whole document goes to OCR in one read. The text
layer of each page is that of REPEATED.pdf, and its picture holds a body row `Page 7` below the prose.
"""

import os
import re
import shutil
import subprocess
import sys
import tempfile
import zlib

HEADER = f"{'*' * 25} Running header of a sample page {'*' * 25}"
FOOTER = "kestrelquorum amberlynx harborfinch copperwren tidewater"
PROSE = [
    "The committee reviewed the quarterly figures and agreed to publish the summary tables",
    "in the appendix. Each table lists the account, the period and the amount reported.",
    "Members asked for a short note on each change since the last report was released,",
    "and the treasurer said the notes would be ready before the next regular meeting.",
]


def escape(text):
    return text.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)")


def prose_ops(body_row=None):
    lines, y = [], 700
    for _ in range(6):
        for line in PROSE:
            lines.append(f"BT /F1 11 Tf 72 {y} Td ({escape(line)}) Tj ET")
            y -= 16
        y -= 8
    if body_row:
        lines.append(f"BT /F1 11 Tf 72 200 Td ({escape(body_row)}) Tj ET")
    return "\n".join(lines)


def band_ops(page):
    return "\n".join(
        [
            f"BT /F1 8 Tf 72 780 Td ({escape(HEADER)}) Tj ET",
            f"BT /F1 9 Tf 72 66 Td ({escape(FOOTER)}) Tj ET",
            f"BT /F1 10 Tf 300 28 Td ({page}) Tj ET",
        ]
    )


def marked_ops(page):
    return "\n".join(
        [
            f"BT /F1 8 Tf 72 780 Td ({escape(HEADER)}) Tj ET",
            "BT /F1 9 Tf 72 765 Td (Total 500) Tj /F1 1 Tf (*) Tj ET",
            f"BT /F1 10 Tf 300 28 Td ({page}) Tj ET",
        ]
    )


def repeated_ops(page):
    return "\n".join(
        [
            f"BT /F1 8 Tf 72 780 Td ({escape(HEADER)}) Tj ET",
            "BT /F1 9 Tf 72 765 Td (Page 7) Tj /F1 1 Tf (.) Tj ET",
            "BT /F1 9 Tf 72 50 Td (Page 7) Tj /F1 1 Tf (.) Tj ET",
            f"BT /F1 10 Tf 300 28 Td ({page}) Tj ET",
        ]
    )


def write_pdf(path, contents, image=None, native_pages=()):
    """One page per content stream; with `image` (w, h, grey bytes), pages not in `native_pages` paint it first."""
    objs = {
        1: b"<< /Type /Catalog /Pages 2 0 R >>",
        3: b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
    }
    xobject = ""
    if image:
        w, h, raw = image
        data = zlib.compress(raw, 9)
        objs[4] = (
            b"<< /Type /XObject /Subtype /Image /Width %d /Height %d /ColorSpace /DeviceGray "
            b"/BitsPerComponent 8 /Filter /FlateDecode /Length %d >>\nstream\n"
            % (w, h, len(data))
            + data
            + b"\nendstream"
        )
        xobject = " /XObject << /Im0 4 0 R >>"
    kids, nxt = [], 5
    for index, ops in enumerate(contents):
        page, stream = nxt, nxt + 1
        nxt += 2
        kids.append(page)
        content = "q 612 0 0 792 0 0 cm /Im0 Do Q\n" + ops if image and index not in native_pages else ops
        data = zlib.compress(content.encode("latin-1"), 9)
        objs[stream] = b"<< /Filter /FlateDecode /Length %d >>\nstream\n" % len(data) + data + b"\nendstream"
        objs[page] = (
            f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {stream} 0 R /Resources << "
            f"/Font << /F1 3 0 R >>{xobject} >> >>"
        ).encode()
    objs[2] = b"<< /Type /Pages /Count %d /Kids [%s] >>" % (len(kids), b" ".join(b"%d 0 R" % k for k in kids))
    out = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
    offsets = {}
    for key in sorted(objs):
        offsets[key] = len(out)
        out += b"%d 0 obj\n" % key + objs[key] + b"\nendobj\n"
    xref, size = len(out), max(objs) + 1
    out += b"xref\n0 %d\n0000000000 65535 f \n" % size
    for key in range(1, size):
        out += (b"%010d 00000 n \n" % offsets[key]) if key in offsets else b"0000000000 65535 f \n"
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (size, xref)
    with open(path, "wb") as f:
        f.write(out)


def render_prose(tmp, body_row=None):
    pdf = os.path.join(tmp, "prose.pdf")
    write_pdf(pdf, [prose_ops(body_row)])
    pdftoppm = shutil.which("pdftoppm")
    if pdftoppm is None:
        sys.exit("scan_only.py needs pdftoppm from Poppler")
    subprocess.run([pdftoppm, "-r", "150", "-gray", "-f", "1", "-l", "1", pdf, os.path.join(tmp, "prose")], check=True)
    pgm = next(name for name in sorted(os.listdir(tmp)) if name.endswith(".pgm"))
    with open(os.path.join(tmp, pgm), "rb") as f:
        data = f.read()
    header = re.match(rb"P5\s+(\d+)\s+(\d+)\s+(\d+)\s", data)
    return int(header.group(1)), int(header.group(2)), data[header.end() :]


def main():
    with tempfile.TemporaryDirectory() as tmp:
        image = render_prose(tmp)
    write_pdf(sys.argv[1], [band_ops(page) for page in (1, 2, 3)], image)
    if len(sys.argv) > 2:
        write_pdf(sys.argv[2], [prose_ops(), marked_ops(2), marked_ops(3)], image, native_pages={0})
    if len(sys.argv) > 3:
        write_pdf(sys.argv[3], [prose_ops(), repeated_ops(2), repeated_ops(3)], image, native_pages={0})
    if len(sys.argv) > 4:
        with tempfile.TemporaryDirectory() as tmp:
            with_body = render_prose(tmp, "Page 7")
        write_pdf(sys.argv[4], [repeated_ops(page) for page in (1, 2, 3)], with_body)


if __name__ == "__main__":
    main()

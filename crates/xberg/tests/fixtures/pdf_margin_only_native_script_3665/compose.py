"""Compose the margin-only native-script fixtures (stdlib only).

Usage: python3 -I compose.py <headless.pdf> <khmer-short-fully-mapped.pdf> <out dir>

Pages:
  english     an ordinary text page in Helvetica
  khmer       the short Khmer line of the Khmer source page, moved into the body of the page
  khmer-band  the outlined table of the headless page under the same Khmer line in the top margin
  latin-band  the outlined table of the headless page under a Latin header line in the top margin
"""

import re
import sys
from pathlib import Path

headless = Path(sys.argv[1]).read_bytes()
khmer = Path(sys.argv[2]).read_bytes()
out = Path(sys.argv[3])


def objects(src):
    return {int(n): body for n, body in re.findall(rb"(\d+) 0 obj\n?(.*?)\n?endobj", src, re.DOTALL)}


def stream_of(body):
    return body.split(b"stream", 1)[1].lstrip(b"\r\n").rsplit(b"endstream", 1)[0].rstrip(b"\r\n")


def stream(data, extra=b""):
    return b"<< /Length %d " % len(data) + extra + b">>\nstream\n" + data + b"\nendstream"


hl = objects(headless)
kh = objects(khmer)
table_dict = re.search(rb"<<(.*?)>>\s*stream", hl[7], re.DOTALL).group(1)
table_filter = re.search(rb"/Filter\s*\[[^\]]*\]", table_dict).group(0)
table = stream_of(hl[7])
khmer_line = stream_of(kh[8])

ENGLISH = [
    "The harbor district library opened a reading room for the winter season.",
    "Volunteers sorted the donated atlases and logged each one in the catalogue.",
    "A small grant paid for new lamps, two benches and a cart for returned books.",
    "The board thanked the families who lent their old maps for the exhibition.",
]
HEADER = "Quarterly Review of the Harbor District Library, Annual Budget Report 2025, Page 4"


def text_page(lines, top, size):
    ops = [f"BT /Hv {size} Tf {size + 4} TL 72 {top} Td"]
    ops += [f"({line}) Tj T*" for line in lines]
    ops.append("ET")
    return "\n".join(ops).encode()


# Fixed object numbers of the shared resources.
HELVETICA, KHMER_FONT = 3, 4
shared = {
    HELVETICA: b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
}
# The Khmer font objects 4..7, 9, 10 of the source keep their bodies, renumbered from 4 on.
renumber = {4: 4, 5: 5, 6: 6, 7: 7, 9: 8, 10: 9}


def renumbered(body):
    return re.sub(rb"(\d+) 0 R", lambda m: b"%d 0 R" % renumber[int(m.group(1))], body)


for old, new in renumber.items():
    shared[new] = renumbered(kh[old])
FIRST_FREE = 10
RESOURCES = b"<< /Font << /Hv %d 0 R /F1 %d 0 R >> >>" % (HELVETICA, KHMER_FONT)


def page_streams(kind):
    if kind == "english":
        return [stream(text_page(ENGLISH, 600, 11))]
    if kind == "khmer":
        return [stream(b"q 1 0 0 1 0 -340 cm\n" + khmer_line + b"\nQ")]
    if kind == "khmer-band":
        return [stream(table, table_filter + b" "), stream(khmer_line)]
    if kind == "latin-band":
        return [stream(table, table_filter + b" "), stream(text_page([HEADER], 750, 10))]
    raise SystemExit(f"unknown page kind {kind}")


def document(kinds):
    objs = dict(shared)
    next_num = FIRST_FREE
    kids = []
    for kind in kinds:
        page_num = next_num
        next_num += 1
        contents = []
        for body in page_streams(kind):
            objs[next_num] = body
            contents.append(b"%d 0 R" % next_num)
            next_num += 1
        objs[page_num] = (
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources "
            + RESOURCES
            + b" /Contents ["
            + b" ".join(contents)
            + b"] >>"
        )
        kids.append(b"%d 0 R" % page_num)
    objs[1] = b"<< /Type /Catalog /Pages 2 0 R >>"
    objs[2] = b"<< /Type /Pages /Kids [" + b" ".join(kids) + b"] /Count %d >>" % len(kids)
    pdf = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
    offsets = {}
    for num in sorted(objs):
        offsets[num] = len(pdf)
        pdf += b"%d 0 obj\n" % num + objs[num] + b"\nendobj\n"
    size = max(objs) + 1
    xref = len(pdf)
    pdf += b"xref\n0 %d\n0000000000 65535 f \n" % size
    for num in range(1, size):
        pdf += b"%010d 00000 n \n" % offsets[num] if num in offsets else b"0000000000 65535 f \n"
    pdf += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (size, xref)
    return bytes(pdf)


DOCUMENTS = {
    "selected-pages.pdf": ["english", "khmer", "khmer-band", "latin-band"],
    "whole-document.pdf": ["khmer", "khmer-band"],
    "whole-document-latin.pdf": ["latin-band", "latin-band"],
}
for name, kinds in DOCUMENTS.items():
    (out / name).write_bytes(document(kinds))
    print(name, kinds)

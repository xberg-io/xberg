"""Write the synthetic #3921 pages: ASCII prose in the left column and a /PlacedPDF region in the right column.

The region text is shown in codes that hold no ASCII word, so a scan of the raw string operands finds no token:

- one-byte-codes: a simple font whose Encoding Differences put the letters at codes 128 to 153.
- two-byte-codes: a Type 0 Identity-H font whose ToUnicode map gives the letters for two-byte codes.
- encoded-copy: the two-byte font for both columns, and the region copies the left column in the right column.
- copy-in-place: as encoded-copy, but the region lies on the lines that it copies (a duplicate overlay).

The region holds 24 lines of six invented words, the left column 40 lines. No font program is embedded: the
ToUnicode map and the Differences array carry the text.
"""

from __future__ import annotations

import gzip
from pathlib import Path

REGION_LINES = 24
LEFT_LINES = 40
WORDS = (
    "amber",
    "borough",
    "cobalt",
    "delta",
    "ember",
    "falcon",
    "garnet",
    "harbor",
    "indigo",
    "juniper",
    "kestrel",
    "lagoon",
)
REGION_WORDS = ("quartz", "ripple", "summit", "thistle", "umber", "velvet", "willow", "yarrow")
LETTERS = "abcdefghijklmnopqrstuvwxyz"
# Low bytes 0x00 to 0x1A: no byte pair of a code is an ASCII letter or digit. ~keep
CID = {ch: 0x0100 + index for index, ch in enumerate(LETTERS + " ")}
ONE_BYTE = {ch: 128 + index for index, ch in enumerate(LETTERS)}

HELVETICA = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"


def left_line(i: int) -> str:
    return " ".join(WORDS[(i * 5 + k) % len(WORDS)] for k in range(6))


def region_line(i: int) -> str:
    return " ".join(REGION_WORDS[(i * 3 + k) % len(REGION_WORDS)] for k in range(6))


def two_byte(text: str) -> str:
    return "<" + "".join(f"{CID[ch]:04X}" for ch in text) + "> Tj T*"


def one_byte(text: str) -> str:
    return "<" + "20".join("".join(f"{ONE_BYTE[ch]:02X}" for ch in word) for word in text.split(" ")) + "> Tj T*"


def stream_obj(data: bytes) -> bytes:
    return f"<< /Length {len(data)} >>\nstream\n".encode() + data + b"\nendstream"


def type0_font() -> list[bytes]:
    """The Identity-H font at object 5 and its ToUnicode map, CID font and descriptor at 7 to 9."""
    pairs = "".join(f"<{CID[ch]:04X}> <{ord(ch):04X}>\n" for ch in LETTERS + " ")
    cmap = (
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CIDSystemInfo << /Registry (Adobe) "
        "/Ordering (UCS) /Supplement 0 >> def /CMapName /Adobe-Identity-UCS def /CMapType 2 def "
        "1 begincodespacerange <0000> <FFFF> endcodespacerange "
        f"{len(CID)} beginbfchar\n{pairs}endbfchar endcmap CMapName currentdict /CMap defineresource pop end end\n"
    ).encode()
    return [
        (
            b"<< /Type /Font /Subtype /Type0 /BaseFont /Placed /Encoding /Identity-H /DescendantFonts [8 0 R] "
            b"/ToUnicode 7 0 R >>"
        ),
        stream_obj(cmap),
        (
            b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Placed /CIDSystemInfo << /Registry (Adobe) "
            b"/Ordering (Identity) /Supplement 0 >> /FontDescriptor 9 0 R /CIDToGIDMap /Identity /DW 600 >>"
        ),
        (
            b"<< /Type /FontDescriptor /FontName /Placed /Flags 4 /FontBBox [-1021 -463 1793 1232] /ItalicAngle 0 "
            b"/Ascent 928 /Descent -236 /CapHeight 729 /StemV 80 >>"
        ),
    ]


def page(shape: str) -> bytes:
    copy = shape in ("encoded-copy", "copy-in-place")
    if copy:
        left = ["BT /F1 10 Tf 40 760 Td 12 TL", *(two_byte(left_line(i)) for i in range(LEFT_LINES)), "ET"]
    else:
        left = ["BT /F2 10 Tf 40 760 Td 12 TL", *(f"({left_line(i)}) Tj T*" for i in range(LEFT_LINES)), "ET"]
    if shape == "one-byte-codes":
        lines = [one_byte(region_line(i)) for i in range(REGION_LINES)]
        differences = " ".join(f"{ONE_BYTE[ch]} /{ch}" for ch in LETTERS)
        fonts = [
            (
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding << /Type /Encoding "
                f"/BaseEncoding /WinAnsiEncoding /Differences [{differences}] >> >>"
            ).encode()
        ]
    else:
        source = left_line if copy else region_line
        lines = [two_byte(source(i)) for i in range(REGION_LINES)]
        fonts = type0_font()
    x = 40 if shape == "copy-in-place" else 330
    region = ["/PlacedPDF BMC", f"BT /F1 10 Tf {x} 760 Td 12 TL", *lines, "ET", "EMC"]
    content = "\n".join(left + region).encode("latin-1")
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        (
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R "
            b"/Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>"
        ),
        stream_obj(content),
        fonts[0],
        HELVETICA,
        *fonts[1:],
    ]
    raw = bytearray(b"%PDF-1.5\n")
    offsets = []
    for index, obj in enumerate(objects, 1):
        offsets.append(len(raw))
        raw.extend(f"{index} 0 obj\n".encode() + obj + b"\nendobj\n")
    start = len(raw)
    raw.extend(f"xref\n0 {len(objects) + 1}\n0000000000 65535 f \n".encode())
    for offset in offsets:
        raw.extend(f"{offset:010d} 00000 n \n".encode())
    raw.extend(f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n".encode())
    return bytes(raw)


def main() -> None:
    folder = Path(__file__).resolve().parent
    for shape in ("one-byte-codes", "two-byte-codes", "encoded-copy", "copy-in-place"):
        compressed = bytearray(gzip.compress(page(shape), compresslevel=6, mtime=0))
        # Python writes OS 255; `gzip -n` writes OS 3. ~keep
        compressed[9] = 3
        (folder / f"{shape}.pdf.gz").write_bytes(compressed)


if __name__ == "__main__":
    main()

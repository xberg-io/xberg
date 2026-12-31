"""Write form_of_12_mib.pdf into the directory given as the argument. Needs only the Python standard library."""

import sys
from pathlib import Path

FORM_BYTES = 12 * 1024 * 1024
RUN = 128


def stream(entries: str, content: bytes) -> bytes:
    return f"<< {entries} /Length {len(content)} >>\nstream\n".encode() + content + b"\nendstream"


def boxes() -> str:
    """Six rows of ten stroked boxes at the size of letters: marks that no text of the page explains."""
    rows = [f"{20 + column * 12} {100 + row * 18} 8 8 re S\n" for row in range(6) for column in range(10)]
    return "0.5 w\n" + "".join(rows)


def main(directory: Path) -> None:
    content = "BT /F1 10 Tf 72 600 Td (Body line) Tj ET\n" + boxes()
    # A run-length code of two bytes stands for 128 spaces, and 128 ends the data.
    spaces = bytes([257 - RUN, ord(" ")]) * (FORM_BYTES // RUN) + bytes([128])
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        (
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R "
            b"/Resources << /Font << /F1 5 0 R >> >> "
            b"/Annots [<< /Type /Annot /Subtype /Stamp /F 4 /Rect [500 10 509 19] /AP << /N 6 0 R >> >>] >>"
        ),
        stream("", content.encode()),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        stream("/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Resources << >> /Filter /RunLengthDecode", spaces),
    ]
    pdf, offsets = b"%PDF-1.4\n", []
    for number, body in enumerate(objects, 1):
        offsets.append(len(pdf))
        pdf += b"%d 0 obj\n%s\nendobj\n" % (number, body)
    xref = len(pdf)
    pdf += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objects) + 1)
    pdf += b"".join(b"%010d 00000 n \n" % offset for offset in offsets)
    pdf += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objects) + 1, xref)
    (directory / "form_of_12_mib.pdf").write_bytes(pdf)


if __name__ == "__main__":
    main(Path(sys.argv[1]))

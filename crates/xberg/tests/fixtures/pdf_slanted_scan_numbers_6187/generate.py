"""Write slanted-numbers.pdf: a made-up number table, as the invisible text layer of a tilted scan.

The values are arithmetic sequences and the page holds no scanned material. Only the standard library is used:

    python3 generate.py slanted-numbers.pdf

Like the layer of an old OCR engine, each string stands at whole points, the rows are 6 pt apart and rise 1 pt for
each 20 pt to the right. Each third row has cells of two strings (`3.` and `009`).
"""

import sys

ROWS = 40
COLUMNS = ((60, 3000, 1), (110, 2250, 7), (160, 3302, 11), (210, 4060, 9), (260, 6184, 13), (310, 5020, 17))
TOP, PITCH, SLANT, SIZE = 700, 6, 20, 4


def cells():
    """Each cell as its left edge, its baseline and its value in thousandths."""
    for row in range(ROWS):
        for x, first, step in COLUMNS:
            yield row, x, TOP - row * PITCH + (x - COLUMNS[0][0]) // SLANT, first + row * step


def strings():
    """The strings of the layer in the order of the cells, as x, y and text."""
    for row, x, y, value in cells():
        whole, fraction = f"{value // 1000}.", f"{value % 1000:03}"
        if row % 3 == 0:
            yield from ((x, y, whole), (x + 6, y, fraction))
        else:
            yield x, y, whole + fraction
        # A rule starts the row, and a rule and a power of ten end it. Xberg rebuilds the lines of a page from its
        # positions when short marks come out of order: here, the left rule of one row follows the end of another.
        if x == COLUMNS[0][0]:
            yield x - 10, y, "|"
        elif x == COLUMNS[-1][0]:
            yield from ((x + 30, y + 1, "|"), (x + 50, y + 1, "-1"))


def main(path):
    """Write the page to `path`."""
    shows = "\n".join(f"1 0 0 1 {x} {y} Tm ({text}) Tj" for x, y, text in strings())
    content = f"BT /F1 {SIZE} Tf 3 Tr\n{shows}\nET"
    objects = (
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        (
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R"
            " /Resources << /Font << /F1 5 0 R >> >> >>"
        ),
        f"<< /Length {len(content)} >>\nstream\n{content}\nendstream",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding >>",
    )
    pdf, offsets = "%PDF-1.4\n", []
    for number, body in enumerate(objects, 1):
        offsets.append(len(pdf))
        pdf += f"{number} 0 obj\n{body}\nendobj\n"
    table = "".join(f"{offset:010} 00000 n \n" for offset in offsets)
    size = len(objects) + 1
    trailer = f"trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{len(pdf)}\n%%EOF\n"
    with open(path, "wb") as file:
        file.write(f"{pdf}xref\n0 {size}\n0000000000 65535 f \n{table}{trailer}".encode("ascii"))


if __name__ == "__main__":
    main(sys.argv[1])

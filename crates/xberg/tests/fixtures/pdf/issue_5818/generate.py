"""Write the page of issue #5818: one column of sentences cut into pieces by inline formulas."""

import re
import sys
from pathlib import Path

from reportlab.pdfbase.pdfmetrics import stringWidth
from reportlab.pdfgen import canvas

LEFT, RIGHT, SIZE, LEADING, MIN_SPACE = 72.0, 540.0, 12.0, 14.5, 4.2
MARKS = {"^": (8.0, 4.3), "_": (8.0, -1.8)}

# Each `^{}` or `_{}` is a raised or a lowered mark.
PARAGRAPHS = (
    "Then the factors E_{r} that give the entries C_{s} are kept apart.",
    (
        "The blocks B_{L} and D_{t} can also be formed cheaply from C_{K}, A_{M}, and matrices of the "
        "form C_{K}, so the blocks E_{M} can be formed cheaply. Whenever E_{M} and B_{s} can be formed "
        "cheaply, the matrices C_{t} and A_{t} can be formed cheaply in terms of B_{L} and E_{s} and the "
        "matrices of the form C_{r}. Whenever B_{r} and B_{t} do not change, the rows E_{s} and A_{K} can "
        "be formed cheaply in terms of B_{t} and A_{K} and the columns of the form C_{r}."
    ),
    (
        "Whenever B_{L} and C_{K} do not change, the factors A_{N} and B_{M} can be formed cheaply in "
        "terms of E_{M} and A_{t} and the factors of the form A_{M}. Then the rows B_{N} that give the "
        "matrices B_{s} do not change."
    ),
    (
        "Whenever B_{M} and B_{N} are small, the columns E_{K} and E_{r} can be formed cheaply in terms "
        "of E_{M} and B_{r} and the matrices of the form D_{r}."
    ),
    (
        "Whenever B_{r} and B_{s} are small, the entries E_{N} and C_{M} can be formed cheaply in terms "
        "of A_{r} and E_{L} and the factors of the form C_{N}."
    ),
    "Then the blocks C_{s} that give the rows A_{N} are small.",
)


def pieces(word):
    """Split a word of a formula into `(text, font, size, rise)` pieces; a plain word is one piece."""
    found = []
    for mark, body, base in re.findall(r"([\^_])\{(.*?)\}|([^\^_]+)", word):
        if mark:
            size, rise = MARKS[mark]
            found.append((body, "Times-Italic", size, rise))
        else:
            parts = re.findall(r"[A-Za-z]+|[^A-Za-z]+", base) if "_" in word or "(" in word else [base]
            found.extend((part, "Times-Roman", SIZE, 0.0) for part in parts)
    return found


def width(piece):
    text, font, size, _ = piece
    return stringWidth(text, font, size)


def draw(page, piece, x, y):
    text, font, size, rise = piece
    page.setFont(font, size)
    page.drawString(x, y + rise, text)


def paragraph(page, text, y):
    """Set `text` in justified lines from `y` down, and return the baseline after the last one."""
    words = [pieces(word) for word in text.split()]
    while words:
        line, ink = [], 0.0
        while words:
            added = sum(width(piece) for piece in words[0])
            if ink + added + MIN_SPACE * len(line) > RIGHT - LEFT:
                break
            line.append(words.pop(0))
            ink += added
        space = (RIGHT - LEFT - ink) / (len(line) - 1) if words else MIN_SPACE
        x = LEFT
        for word in line:
            for piece in word:
                draw(page, piece, x, y)
                x += width(piece)
            x += space
        y -= LEADING
    return y


def plain(page, text, x, y):
    draw(page, (text, "Times-Roman", SIZE, 0.0), x, y)


def formula(page, y):
    """A display formula. Every sign of it is a text object of its own."""
    x = 250.0
    for word in "E_{r}^{u} = E_{s} + E_{t}^{u} + E_{k}".split():
        for piece in pieces(word):
            draw(page, piece, x, y)
            x += width(piece)
        x += MIN_SPACE


def main(folder):
    page = canvas.Canvas(str(Path(folder) / "formula_lines.pdf"), pagesize=(612, 792), invariant=1)
    plain(page, "42", LEFT, 736)
    head = "CHAPTER 7. THE EXCHANGE METHOD"
    plain(page, head, RIGHT - stringWidth(head, "Times-Roman", SIZE), 736)
    y = 704
    for text in PARAGRAPHS:
        y = paragraph(page, text, y)
        formula(page, y - 8)
        y -= 32
    page.showPage()
    page.save()


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else ".")

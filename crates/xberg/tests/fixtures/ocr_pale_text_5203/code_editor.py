"""Draw the screenshot `code-editor.png`: black code and pale comments on white (#5203).

Usage: python3 code_editor.py code-editor.png

The text is made up here and the font is Liberation Mono (SIL Open Font License), so the picture can be
redistributed. Needs Pillow and the Liberation fonts.
"""

import sys

from PIL import Image, ImageDraw, ImageFont

FONT = "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf"
BLACK, PALE = (0, 0, 0), (200, 200, 200)
LINES = [
    "import harbour, lantern, ledger",
    "",
    "# The ledger lists every copper shipment of the season",
    "# Lanterns are counted twice before the harbour closes",
    "# A missing crate is written beside the captain's name",
    "",
    "def weigh(crates, captain):",
    "    # Empty barrels weigh less than full barrels",
    "    total = sum(crates)",
    "    return captain, total",
    "",
    "# November payments arrive on the second Thursday",
    "# Nobody opens the warehouse without both keys",
    "for crate in ledger.open('november'):",
    "    lantern.show(crate)",
]


def main() -> None:
    """Write the picture to the path of the first argument."""
    font = ImageFont.truetype(FONT, 13)
    picture = Image.new("RGB", (640, 330), "white")
    draw = ImageDraw.Draw(picture)
    for number, line in enumerate(LINES, start=1):
        top = 20 * number - 10
        draw.text((12, top), str(number).rjust(2), font=font, fill=BLACK)
        draw.text((48, top), line, font=font, fill=PALE if line.lstrip().startswith("#") else BLACK)
    picture.save(sys.argv[1], dpi=(96, 96), optimize=True)


if __name__ == "__main__":
    main()

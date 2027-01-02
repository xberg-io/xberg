"""Make the files of this directory. The words are invented.

Usage: generate.py <DejaVuSans.ttf>
Run it in an empty directory. It needs Pillow.
"""

import pathlib
import sys
import zlib

from PIL import Image, ImageDraw, ImageFont

FAMILIES = ["Lindqvist", "Okafor", "Tanaka", "Beaumont", "Castillo", "Novak", "Haugen", "Moreau", "Petrov", "Vasquez"]
BRIDGES = ["Granite", "Willow", "Falcon", "Juniper", "Copper", "Heron", "Marble", "Cedar", "Osprey", "Garnet"]
HEAD = ["Family", "Bridge", "Start", "Finish", "Hours"]
ROWS = [
    [f, b, f"{6 + i}:0{i}", f"{14 + i}:1{i}", f"{21 + i}.{i}"]
    for i, (f, b) in enumerate(zip(FAMILIES, BRIDGES, strict=True))
]
VESSELS = [
    "Marigold",
    "Sandpiper",
    "Thornbury",
    "Wexford",
    "Kittiwake",
    "Pelican",
    "Curlew",
    "Dunlin",
    "Avocet",
    "Halcyon",
]
CARGOES = ["timber", "barley", "gravel", "linen", "salt", "slate", "wool", "coal", "hops", "oats"]
LOADS = [["Vessel", "Cargo", "Arrive", "Depart", "Tonnes"]]
LOADS += [
    [v, c, f"{5 + i}:3{i}", f"{13 + i}:4{i}", f"{41 + i}.{i}"]
    for i, (v, c) in enumerate(zip(VESSELS, CARGOES, strict=True))
]
TITLE = (58, 768, 12, "Quarterly overview")
NOTE = (58, 28, 10, "Posted at the lock house door")
SIDE = ["The keeper opens", "the lower gate at", "dawn and closes it", "after the last boat", "has left the basin"]
PIXELS = 300 / 72


def table(rows, top, step=14, left=58, width=100):
    """The words of a table: its first row stands at `top` points."""
    return [(left + width * x, top - step * y, 10, cell) for y, row in enumerate(rows) for x, cell in enumerate(row)]


def write(name, drawn, typed, rotate=0, corner=(0, 0), mark=True):
    """A picture of the `drawn` words at 300 dpi, and the `typed` lines (x, y, text), all in points on the page as it
    is shown. A page with `rotate` has its content turned and, with `mark`, a `/Rotate` that puts it upright. The page box
    of an upright page can start at `corner`.
    """
    image = Image.new("L", (2550, 3300), 255)
    draw = ImageDraw.Draw(image)
    for x, y, size, text in drawn:
        font = ImageFont.truetype(sys.argv[1], round(size * PIXELS))
        draw.text((x * PIXELS, (792 - y) * PIXELS), text, 0, font, anchor="ls")
    picture = zlib.compress(image.tobytes(), 9)
    ops = {
        0: "q 612 0 0 792 0 0 cm /S Do Q",
        90: "q 0 612 -792 0 792 0 cm /S Do Q",
        180: "q -612 0 0 -792 612 792 cm /S Do Q",
        270: "q 0 -612 792 0 0 612 cm /S Do Q",
    }[rotate]
    for x, y, text in typed:
        place = {
            0: f"1 0 0 1 {x} {y}",
            90: f"0 1 -1 0 {792 - y} {x}",
            180: f"-1 0 0 -1 {612 - x} {792 - y}",
            270: f"0 -1 1 0 {y} {612 - x}",
        }[rotate]
        ops += f"\nBT /F1 10 Tf {place} Tm ({text}) Tj ET"
    width, height = (792, 612) if rotate in (90, 270) else (612, 792)
    box = b"/MediaBox [0 0 %d %d]" % (width, height)
    if rotate and mark:
        box += b" /Rotate %d" % rotate
    if corner != (0, 0):
        x, y = corner
        ops = f"q 1 0 0 1 {x} {y} cm\n{ops}\nQ"
        box = b"/MediaBox [%d %d %d %d]" % (x, y, x + 612, y + 792)
    bodies = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R %s /Contents 4 0 R"
        b" /Resources << /Font << /F1 5 0 R >> /XObject << /S 6 0 R >> >> >>" % box,
        b"<< /Length %d >>\nstream\n%s\nendstream" % (len(ops), ops.encode()),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        b"<< /Type /XObject /Subtype /Image /Width 2550 /Height 3300 /ColorSpace /DeviceGray /BitsPerComponent 8"
        b" /Filter /FlateDecode /Length %d >>\nstream\n%s\nendstream" % (len(picture), picture),
    ]
    out, offsets = bytearray(b"%PDF-1.4\n"), []
    for number, body in enumerate(bodies, 1):
        offsets.append(len(out))
        out += b"%d 0 obj\n%s\nendobj\n" % (number, body)
    xref = len(out)
    out += b"xref\n0 7\n0000000000 65535 f \n" + b"".join(b"%010d 00000 n \n" % offset for offset in offsets)
    out += b"trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % xref
    pathlib.Path(name).write_bytes(out)


FAMILY = table([HEAD, *ROWS], 700)
UPPER, LOWER = "Zephyr bulletin", "Harbour ledger"

write("title_above.pdf", [TITLE, *FAMILY], [(58, 735, UPPER)])
write("line_below.pdf", [NOTE, *FAMILY], [(58, 290, UPPER)])
write("text_on_both_sides.pdf", [TITLE, *FAMILY, NOTE], [(58, 735, UPPER), (58, 290, LOWER)])
write("table_alone.pdf", FAMILY, [(58, 735, UPPER), (58, 290, LOWER)])
narrow = table([row[:3] for row in [HEAD, *ROWS]], 700, width=90)
side = [(400, 700 - 14 * row, 10, line) for row, line in enumerate(SIDE)]
write("text_column_beside.pdf", [TITLE, *narrow, *side], [(58, 735, UPPER), (58, 290, LOWER)])
write("turned.pdf", [TITLE, *FAMILY, NOTE], [(58, 735, UPPER), (58, 290, LOWER)], rotate=90)
for turn in (180, 270):
    write(f"turned{turn}.pdf", [TITLE, *FAMILY, NOTE], [(58, 735, UPPER), (58, 290, LOWER)], rotate=turn)
write("moved_box.pdf", [TITLE, *FAMILY, NOTE], [(58, 735, UPPER), (58, 290, LOWER)], corner=(100, 50))
# The typed line stands in the free band between the two halves of the table.
halves = [*table([HEAD, *ROWS[:5]], 700), *table(ROWS[5:], 600)]
write("line_inside.pdf", [TITLE, *halves, NOTE], [(58, 615, UPPER)])
loads = table(LOADS, 330, step=22)
write("two_tables.pdf", [TITLE, *FAMILY, *loads, NOTE], [(58, 370, UPPER), (58, 80, LOWER)])
cells = [[v, c, b] for v, c, b in zip(VESSELS[:5] + VESSELS[-1:], CARGOES[:6], BRIDGES[:6], strict=True)]
write("loose_cells.pdf", [TITLE, *FAMILY, *table(cells, 380), NOTE], [(58, 405, UPPER), (58, 80, LOWER)])
# Tables with one first row. The text of the other rows tells them apart.
twin = [HEAD] + [
    [v, c, f"{3 + i}:2{i}", f"{12 + i}:3{i}", f"{61 + i}.{i}"]
    for i, (v, c) in enumerate(zip(VESSELS, CARGOES, strict=True))
]
stacked = [TITLE, *FAMILY, *table(twin, 330, step=22), NOTE]
write("stacked_between.pdf", stacked, [(58, 370, UPPER)])
write("same_head_stacked.pdf", stacked, [(58, 735, UPPER), (58, 370, LOWER), (58, 70, "Orchard memo")])
left = table([row[:3] for row in [HEAD, *ROWS]], 700, width=75)
right = table([row[:3] for row in twin], 700, width=75, left=340)
write("side_same_head.pdf", [TITLE, *left, *right, NOTE], [(340, 735, UPPER), (58, 290, LOWER)])
# Three tables with one first row. OCR reads the middle one cell by cell.
third = [
    HEAD,
    ["Ashby", "Quartz", "1:10", "2:20", "3.3"],
    ["Bexley", "Onyx", "4:40", "5:50", "6.6"],
    ["Corwen", "Jade", "7:15", "8:25", "9.9"],
]
three = [TITLE, *table([HEAD, *ROWS[:3]], 715, step=18), *table(twin[:4], 575, step=18)]
write("three_stacked.pdf", [*three, *table(third, 435, step=18), NOTE], [(58, 620, UPPER), (58, 480, LOWER)])
few = [HEAD[:3], *[list(row) for row in zip(VESSELS[:5], CARGOES[:5], BRIDGES[:5], strict=True)]]
upper_table = table([row[:3] for row in [HEAD, *ROWS[:6]]], 700)
write("same_head3_second_cells.pdf", [TITLE, *upper_table, *table(few, 380), NOTE], [(58, 405, UPPER), (58, 80, LOWER)])
# A painted line with the words of the header row stands above a table.
caption = (58, 748, 10, " ".join(HEAD))
under = table([HEAD, *ROWS[:3]], 690, step=18)
write("one_head_words_read.pdf", [TITLE, caption, *under, NOTE], [(58, 722, UPPER), (58, 560, LOWER)])
# A scan that was fed in upside down, with no /Rotate: two tables with as many rows each. OCR reads both as rows.
depots = [["Depot", "Sluice", "Opened", "Closed", "Berths"]] + [
    [d, s, f"1{i}:05", f"2{i}:15", f"{31 + i}.4"]
    for i, (d, s) in enumerate([("Alder", "Bronze"), ("Birch", "Silver"), ("Maple", "Nickel"), ("Rowan", "Cobalt")])
]
reaches = [["Reach", "Weir", "Depth", "Width", "Boats"]] + [
    [r, w, f"{4 + i}.25", f"{7 + i}.75", f"{52 + i}.8"]
    for i, (r, w) in enumerate([("Otter", "Basalt"), ("Badger", "Chalk"), ("Weasel", "Shale"), ("Stoat", "Flint")])
]
inverted = [TITLE, *table(depots, 700, step=18), *table(reaches, 540, step=18), NOTE]
write("upside_down_two_tables.pdf", inverted, [(58, 575, UPPER)], rotate=180, mark=False)

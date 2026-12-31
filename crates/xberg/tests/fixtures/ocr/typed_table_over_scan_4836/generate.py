"""Make the files of this directory. The words are invented.

Usage: generate.py <generate.py of ../drawn_letters_4790> <DejaVuSans.ttf>
Run it in an empty directory. It needs fontTools and Poppler's `pdftoppm`, as that generator does.
"""

import pathlib
import sys

GENERATOR, FONT = sys.argv[1], sys.argv[2]
sys.argv = [GENERATOR, FONT]
sys.path.insert(0, str(pathlib.Path(GENERATOR).parent))
import generate as g  # noqa: E402

LEFT, TOP, WIDTH, HEIGHT = 72, 330, 90, 24
STOCK = [("Item", "Units", "Cost"), ("Pump", "482", "1,274"), ("Valve", "316", "9,635"), ("Gasket", "57", "2,018")]
COURSES = [
    ("Course", "Places", "Ages"),
    ("Swim", "5-48", "10-14"),
    ("Row", "9-12", "15-18"),
    ("Sail", "13-16", "19-22"),
]


def rules(rows=4):
    """The lines around the cells of a table of `rows` rows and three columns."""
    ops = "0.8 w 0 G\n"
    for row in range(rows + 1):
        ops += f"{LEFT} {TOP - HEIGHT * row} m {LEFT + 3 * WIDTH} {TOP - HEIGHT * row} l S\n"
    for column in range(4):
        ops += f"{LEFT + WIDTH * column} {TOP} m {LEFT + WIDTH * column} {TOP - HEIGHT * rows} l S\n"
    return ops


def cells(rows, write):
    """Each cell of `rows` at its place, written by `write(x, y, text)`."""
    return "".join(
        write(LEFT + 6 + WIDTH * column, TOP - 16 - HEIGHT * number, cell)
        for number, row in enumerate(rows)
        for column, cell in enumerate(row)
    )


def typed(x, y, text):
    return g.typed([(x, y, 10, text)])


def scanned(x, y, text):
    return g.lettering(text, x, y, 10, "f")


def page(path, in_scan, over_scan):
    """A scan of ten sentences and of `in_scan`, under the content `over_scan`."""
    scan = g.picture(g.drawn(g.BODY, 640) + in_scan, (0, 0, 612, 792))
    g.pdf(path, "q 612 0 0 792 0 0 cm /S Do Q\n" + over_scan, scan)


page("typed_table.pdf", "", rules() + cells(STOCK, typed) + typed(72, 340, "Checked by the storekeeper"))
page("typed_table_without_rules.pdf", "", cells(STOCK, typed) + typed(72, 340, "Checked by the storekeeper"))
page("typed_table_also_in_scan.pdf", cells(COURSES, scanned), rules() + cells(COURSES, typed))
other = [*COURSES[:2], ("Row", "9-12", "15-13"), COURSES[3]]
page("typed_table_other_cell_in_scan.pdf", cells(other, scanned), rules() + cells(COURSES, typed))
note = "Counted by hand in March"
page("typed_line_also_in_scan.pdf", rules() + cells(STOCK, scanned) + scanned(72, 340, note), typed(72, 340, note))
contents = [("1.", "Tide tables", "12"), ("2.", "Dock repairs", "18"), ("3.", "Audit of fees", "23")]
contents += [("4.", "Pilot boat", "31")]
listing = [
    (x, 130 - 14 * row, 9, cell)
    for row, line in enumerate(contents)
    for x, cell in zip((72, 100, 500), line, strict=True)
]
page("typed_contents_list.pdf", "", g.typed(listing))
# Two equal rows in the scan and in the typed text, and the same row typed once more in the slot between them.
equal = [STOCK[0], STOCK[2], (), STOCK[2], STOCK[3]]
between = typed(LEFT + 6, TOP - 16 - HEIGHT * 2, " ".join(STOCK[2]))
page("typed_equal_rows_also_in_scan.pdf", rules(5) + cells(equal, scanned), rules(5) + cells(equal, typed) + between)

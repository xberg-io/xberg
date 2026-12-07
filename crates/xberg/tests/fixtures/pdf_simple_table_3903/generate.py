"""Write the synthetic #3903 pages: a three-column table with one header row and three body rows.

The reported files hold a short German table under a heading and an intro paragraph, with a
closing paragraph right below it. Three of its cells start with a lowercase word ("ca. 6
Wochen", "bei vollständigen Unterlagen").

- `tagged.pdf.gz`: the LibreOffice layout (no rules), tagged with `Table`/`THead`/`TBody`/
  `TR`/`TH`/`TD` and a nested block element in every cell. Only the structure tree shows it is a
  table.
- `ruled.pdf.gz`: the WeasyPrint layout, untagged, with each cell's four sides drawn as
  separate 0.75 pt segments that overlap at the corners.
- `tagged-suspects.pdf.gz`: `tagged.pdf.gz` with `/MarkInfo << /Suspects true >>`.
- `tagged-layout.pdf.gz`: a tagged two-by-two `Table` that only lays out four paragraphs.
- `tagged-and-untagged.pdf.gz`: the tagged table, and below it an untagged, unruled numeric
  table in Courier, a shape the heuristic table pass detects.
"""

from __future__ import annotations

import gzip
from dataclasses import dataclass
from pathlib import Path

PAGE_WIDTH = 595.276
PAGE_HEIGHT = 841.89

HEADING = "Bearbeitungszeiten"
INTRO = "Die Bearbeitung dauert je nach Haushaltsgröße unterschiedlich lange."
CLOSING = "Rückwirkende Zahlungen sind nicht möglich."
HEADER = ("Haushaltsgröße", "Bearbeitungszeit", "Hinweis")
BODY = (
    ("1 Person", "ca. 6 Wochen", "bei vollständigen Unterlagen"),
    ("2\u20133 Personen", "ca. 7 Wochen", "\u2013"),
    ("4 Personen und mehr", "ca. 8 Wochen", "Nachweise für jedes Mitglied"),
)
LAYOUT = (
    (
        ("The office opens at nine.", "Applications are read in order."),
        ("Bring every certificate.", "Copies are not accepted."),
    ),
    (
        ("A decision is sent by post.", "It names the officer in charge."),
        ("Appeals go to the regional board.", "They must be written."),
    ),
)
NUMERIC = (
    ("Region", "2021", "2022", "2023"),
    ("North", "1,204", "1,318", "1,422"),
    ("East", "984", "1,051", "1,107"),
    ("South", "1,530", "1,612", "1,744"),
    ("West", "872", "915", "968"),
    ("Central", "2,310", "2,452", "2,601"),
    ("Coast", "655", "702", "748"),
)


@dataclass
class Text:
    """One text run: font resource, size, baseline origin and text."""

    font: str
    size: float
    x: float
    y: float
    value: str


@dataclass
class Leaf:
    """A structure element holding the runs of one marked-content sequence."""

    role: str
    runs: tuple[Text, ...]


@dataclass
class Grid:
    """A `Table` element: `header_rows` rows under `THead`, the rest under `TBody`."""

    rows: tuple[tuple[Leaf, ...], ...]
    header_rows: int


def literal(value: str) -> str:
    escaped = value.encode("cp1252").decode("latin-1")
    escaped = escaped.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)")
    return f"({escaped})"


def show(run: Text) -> str:
    return f"BT /{run.font} {run.size} Tf 1 0 0 1 {run.x:.3f} {run.y:.3f} Tm {literal(run.value)} Tj ET"


def issue_blocks() -> list[Leaf | Grid]:
    """LibreOffice's geometry: columns at 58.2, 195.1 and 315.5 pt, 16.8 pt row pitch."""
    columns = (58.2, 195.1, 315.5)
    rows = []
    for row, cells in enumerate((HEADER, *BODY)):
        baseline = 731.589 - row * 16.8
        font = "F2" if row == 0 else "F1"
        rows.append(
            tuple(Leaf("P", (Text(font, 12, x, baseline, cell),)) for x, cell in zip(columns, cells, strict=True))
        )
    return [
        Leaf("H1", (Text("F2", 24, 56.8, 778.989, HEADING),)),
        Leaf("P", (Text("F1", 12, 56.8, 756.189, INTRO),)),
        Grid(tuple(rows), header_rows=1),
        Leaf("P", (Text("F1", 12, 56.8, 665.789, CLOSING),)),
    ]


def layout_blocks() -> list[Leaf | Grid]:
    rows = []
    for row, cells in enumerate(LAYOUT):
        top = 740.0 - row * 60.0
        rows.append(
            tuple(
                Leaf("P", tuple(Text("F1", 11, x, top - line * 14.0, sentence) for line, sentence in enumerate(cell)))
                for x, cell in zip((56.8, 310.0), cells, strict=True)
            )
        )
    return [Leaf("H1", (Text("F2", 24, 56.8, 778.989, "Opening hours"),)), Grid(tuple(rows), header_rows=0)]


def numeric_commands() -> str:
    """Unmarked runs: 8 pt Courier, 12 pt row pitch, columns 70 pt apart."""
    columns = (60.0, 130.0, 200.0, 270.0)
    return "\n".join(
        show(Text("F3", 8, x, 560.0 - row * 12.0, cell))
        for row, cells in enumerate(NUMERIC)
        for x, cell in zip(columns, cells, strict=True)
    )


def ruled_page() -> str:
    """WeasyPrint's geometry, converted from its 0.75-scaled, y-down CSS pixel space."""
    rules_x = (62.625, 205.852, 333.75, 528.281)
    rules_y = (698.941, 678.093, 657.374, 636.655, 615.936)
    half = 0.375
    commands = ["0 G 0.75 w"]
    for row in range(len(rules_y) - 1):
        top, bottom = rules_y[row], rules_y[row + 1]
        for column in range(len(rules_x) - 1):
            left, right = rules_x[column], rules_x[column + 1]
            if row == 0:
                commands.append(f"{left - half:.3f} {top:.3f} m {right + half:.3f} {top:.3f} l S")
            commands.append(f"{left:.3f} {top + half:.3f} m {left:.3f} {bottom - half:.3f} l S")
            commands.append(f"{left - half:.3f} {bottom:.3f} m {right + half:.3f} {bottom:.3f} l S")
            if column == len(rules_x) - 2:
                commands.append(f"{right:.3f} {top + half:.3f} m {right:.3f} {bottom - half:.3f} l S")
    commands.append("0 g")
    commands.append(show(Text("F2", 24, 62.25, 747.025, HEADING)))
    commands.append(show(Text("F1", 12, 62.25, 714.146, INTRO)))
    columns = (69.0, 212.227, 340.125)
    for row, cells in enumerate((HEADER, *BODY)):
        baseline = 684.298 - row * 20.719
        for x, cell in zip(columns, cells, strict=True):
            commands.append(show(Text("F2" if row == 0 else "F1", 12, x, baseline, cell)))
    commands.append(show(Text("F1", 12, 62.25, 592.423, CLOSING)))
    return "\n".join(commands)


class Objects:
    """PDF objects numbered from `first`; a number can be reserved before its body is known."""

    def __init__(self, first: int) -> None:
        self.first = first
        self.bodies: list[bytes] = []

    def reserve(self) -> int:
        """Take the next object number; its body is set later."""
        self.bodies.append(b"")
        return self.first + len(self.bodies) - 1

    def set(self, number: int, body: str) -> None:
        """Fill a reserved object."""
        self.bodies[number - self.first] = body.encode("ascii")

    def add(self, body: str) -> int:
        """Append an object whose body is known."""
        number = self.reserve()
        self.set(number, body)
        return number


def tagged_document(blocks: list[Leaf | Grid], page: int, first: int) -> tuple[str, list[bytes]]:
    """The content stream for `blocks` and the structure tree objects numbered from `first`."""
    objects = Objects(first)
    root = objects.reserve()
    document = objects.reserve()
    parent_tree = objects.reserve()
    commands = ["0 g"]
    owners: list[int] = []

    def elem(role: str, parent: int, kids: str) -> str:
        return f"<< /Type /StructElem /S /{role} /P {parent} 0 R /Pg {page} 0 R /K {kids} >>"

    def leaf(block: Leaf, parent: int) -> int:
        mcid = len(owners)
        commands.append(f"/P <</MCID {mcid}>> BDC " + " ".join(show(run) for run in block.runs) + " EMC")
        number = objects.add(elem(block.role, parent, str(mcid)))
        owners.append(number)
        return number

    def refs(numbers: list[int]) -> str:
        return "[" + " ".join(f"{number} 0 R" for number in numbers) + "]"

    def grid(block: Grid, parent: int) -> int:
        table = objects.reserve()
        groups = []
        sections = (("THead", block.rows[: block.header_rows]), ("TBody", block.rows[block.header_rows :]))
        for group_role, rows in sections:
            if not rows:
                continue
            group = objects.reserve()
            row_numbers = []
            for row in rows:
                row_number = objects.reserve()
                cells = []
                for cell in row:
                    cell_number = objects.reserve()
                    child = leaf(cell, cell_number)
                    objects.set(cell_number, elem("TH" if group_role == "THead" else "TD", row_number, refs([child])))
                    cells.append(cell_number)
                objects.set(row_number, elem("TR", group, refs(cells)))
                row_numbers.append(row_number)
            objects.set(group, elem(group_role, table, refs(row_numbers)))
            groups.append(group)
        objects.set(table, elem("Table", parent, refs(groups)))
        return table

    kids = [grid(block, document) if isinstance(block, Grid) else leaf(block, document) for block in blocks]
    objects.set(
        root, f"<< /Type /StructTreeRoot /K {document} 0 R /ParentTree {parent_tree} 0 R /ParentTreeNextKey 1 >>"
    )
    objects.set(document, f"<< /Type /StructElem /S /Document /P {root} 0 R /K {refs(kids)} >>")
    objects.set(parent_tree, f"<< /Nums [0 {refs(owners)}] >>")
    return "\n".join(commands), objects.bodies


def pdf(commands: str, structure: list[bytes] | None = None, *, suspects: bool = False) -> bytes:
    stream = commands.encode("latin-1")
    tagged = structure is not None
    page_extra = b" /StructParents 0" if tagged else b""
    catalog = b"<< /Type /Catalog /Pages 2 0 R"
    if tagged:
        mark_info = b"/Marked true /Suspects true" if suspects else b"/Marked true"
        catalog += b" /MarkInfo << " + mark_info + b" >> /StructTreeRoot 8 0 R"
    catalog += b" >>"
    objects = [
        catalog,
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        (
            f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE_WIDTH} {PAGE_HEIGHT}] /Resources "
            "<< /Font << /F1 4 0 R /F2 5 0 R /F3 7 0 R >> >> /Contents 6 0 R"
        ).encode("ascii")
        + page_extra
        + b" >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>",
        f"<< /Length {len(stream)} >>\nstream\n".encode() + stream + b"\nendstream",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>",
    ]
    if structure is not None:
        objects.extend(structure)
    raw = bytearray(b"%PDF-1.7\n")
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


def tagged_pdf(blocks: list[Leaf | Grid], *, untagged: str = "", suspects: bool = False) -> bytes:
    commands, structure = tagged_document(blocks, page=3, first=8)
    if untagged:
        commands += "\n" + untagged
    return pdf(commands, structure, suspects=suspects)


def write(folder: Path, name: str, data: bytes) -> None:
    compressed = bytearray(gzip.compress(data, compresslevel=6, mtime=0))
    # Python writes OS 255; `gzip -n` writes OS 3. ~keep
    compressed[9] = 3
    (folder / name).write_bytes(compressed)


def main() -> None:
    folder = Path(__file__).resolve().parent
    write(folder, "tagged.pdf.gz", tagged_pdf(issue_blocks()))
    write(folder, "ruled.pdf.gz", pdf(ruled_page()))
    write(folder, "tagged-suspects.pdf.gz", tagged_pdf(issue_blocks(), suspects=True))
    write(folder, "tagged-layout.pdf.gz", tagged_pdf(layout_blocks()))
    write(folder, "tagged-and-untagged.pdf.gz", tagged_pdf(issue_blocks(), untagged=numeric_commands()))


if __name__ == "__main__":
    main()

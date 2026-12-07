"""Write the synthetic #3903 pages: a three-column table with one header row and three body rows.

The reported files hold a short German table under a heading and an intro paragraph, with a
closing paragraph right below it. Three of its cells start with a lowercase word ("ca. 6
Wochen", "bei vollständigen Unterlagen"). Two variants reproduce what the extractor got wrong:

- `tagged.pdf.gz`: the LibreOffice layout (no rules), tagged with `Table`/`THead`/`TBody`/
  `TR`/`TH`/`TD` and a nested block element in every cell. Only the structure tree shows it is a
  table.
- `ruled.pdf.gz`: the WeasyPrint layout, untagged, with each cell's four sides drawn as
  separate 0.75 pt segments that overlap at the corners.
"""

from __future__ import annotations

import gzip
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


def literal(value: str) -> str:
    escaped = value.encode("cp1252").decode("latin-1")
    escaped = escaped.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)")
    return f"({escaped})"


def run(font: str, size: float, x: float, y: float, value: str, *, mcid: int | None = None) -> str:
    text = f"BT /{font} {size} Tf 1 0 0 1 {x:.3f} {y:.3f} Tm {literal(value)} Tj ET"
    if mcid is None:
        return text
    return f"/P <</MCID {mcid}>> BDC {text} EMC"


def tagged_page() -> str:
    """LibreOffice's geometry: columns at 58.2, 195.1 and 315.5 pt, 16.8 pt row pitch."""
    columns = (58.2, 195.1, 315.5)
    commands = [
        "0 g",
        run("F2", 24, 56.8, 778.989, HEADING, mcid=0),
        run("F1", 12, 56.8, 756.189, INTRO, mcid=1),
    ]
    mcid = 2
    for row, cells in enumerate((HEADER, *BODY)):
        baseline = 731.589 - row * 16.8
        for x, cell in zip(columns, cells, strict=True):
            commands.append(run("F2" if row == 0 else "F1", 12, x, baseline, cell, mcid=mcid))
            mcid += 1
    commands.append(run("F1", 12, 56.8, 665.789, CLOSING, mcid=mcid))
    return "\n".join(commands)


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
    commands.append(run("F2", 24, 62.25, 747.025, HEADING))
    commands.append(run("F1", 12, 62.25, 714.146, INTRO))
    columns = (69.0, 212.227, 340.125)
    for row, cells in enumerate((HEADER, *BODY)):
        baseline = 684.298 - row * 20.719
        for x, cell in zip(columns, cells, strict=True):
            commands.append(run("F2" if row == 0 else "F1", 12, x, baseline, cell))
    commands.append(run("F1", 12, 62.25, 592.423, CLOSING))
    return "\n".join(commands)


def struct_tree(page: int, first: int) -> list[bytes]:
    """Objects `first`.. of a `Document` tree whose leaves name MCIDs on page object `page`."""
    objects: list[bytes] = []

    def add(body: str) -> int:
        objects.append(body.encode("ascii"))
        return first + len(objects) - 1

    def elem(role: str, parent: int, kids: str) -> int:
        return add(f"<< /Type /StructElem /S /{role} /P {parent} 0 R /Pg {page} 0 R /K {kids} >>")

    root = first
    document = first + 1
    add(f"<< /Type /StructTreeRoot /K {document} 0 R /ParentTree {first + 2} 0 R /ParentTreeNextKey 1 >>")
    # Children are added after their parents, so their numbers are reserved up front. ~keep
    objects.append(b"")
    objects.append(b"")
    leaves: list[int] = []
    heading = elem("H1", document, "0")
    intro = elem("P", document, "1")
    table = first + len(objects)
    objects.append(b"")
    groups = []
    mcid = 2
    for group, rows in (("THead", (HEADER,)), ("TBody", BODY)):
        group_number = first + len(objects)
        objects.append(b"")
        row_numbers = []
        for cells in rows:
            row_number = first + len(objects)
            objects.append(b"")
            cell_numbers = []
            for _ in cells:
                cell_number = first + len(objects)
                objects.append(b"")
                block = elem("P", cell_number, str(mcid))
                leaves.append(block)
                objects[cell_number - first] = (
                    f"<< /Type /StructElem /S /{'TH' if group == 'THead' else 'TD'} /P {row_number} 0 R "
                    f"/Pg {page} 0 R /K [{block} 0 R] >>"
                ).encode("ascii")
                cell_numbers.append(cell_number)
                mcid += 1
            kids = " ".join(f"{number} 0 R" for number in cell_numbers)
            objects[row_number - first] = (
                f"<< /Type /StructElem /S /TR /P {group_number} 0 R /Pg {page} 0 R /K [{kids}] >>"
            ).encode("ascii")
            row_numbers.append(row_number)
        kids = " ".join(f"{number} 0 R" for number in row_numbers)
        objects[group_number - first] = (
            f"<< /Type /StructElem /S /{group} /P {table} 0 R /Pg {page} 0 R /K [{kids}] >>"
        ).encode("ascii")
        groups.append(group_number)
    kids = " ".join(f"{number} 0 R" for number in groups)
    objects[table - first] = (f"<< /Type /StructElem /S /Table /P {document} 0 R /Pg {page} 0 R /K [{kids}] >>").encode(
        "ascii"
    )
    closing = elem("P", document, str(mcid))
    objects[document - first] = (
        f"<< /Type /StructElem /S /Document /P {root} 0 R /K [{heading} 0 R {intro} 0 R {table} 0 R {closing} 0 R] >>"
    ).encode("ascii")
    owners = [heading, intro, *leaves, closing]
    marks = " ".join(f"{number} 0 R" for number in owners)
    objects[first + 2 - first] = f"<< /Nums [0 [{marks}]] >>".encode("ascii")
    return objects


def pdf(commands: str, tagged: bool) -> bytes:
    stream = commands.encode("latin-1")
    page_extra = b" /StructParents 0" if tagged else b""
    catalog = b"<< /Type /Catalog /Pages 2 0 R"
    if tagged:
        catalog += b" /MarkInfo << /Marked true >> /StructTreeRoot 7 0 R"
    catalog += b" >>"
    objects = [
        catalog,
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        (
            f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE_WIDTH} {PAGE_HEIGHT}] /Resources "
            "<< /Font << /F1 4 0 R /F2 5 0 R >> >> /Contents 6 0 R"
        ).encode("ascii")
        + page_extra
        + b" >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>",
        f"<< /Length {len(stream)} >>\nstream\n".encode() + stream + b"\nendstream",
    ]
    if tagged:
        objects.extend(struct_tree(3, 7))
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


def write(folder: Path, name: str, data: bytes) -> None:
    compressed = bytearray(gzip.compress(data, compresslevel=6, mtime=0))
    # Python writes OS 255; `gzip -n` writes OS 3. ~keep
    compressed[9] = 3
    (folder / name).write_bytes(compressed)


def main() -> None:
    folder = Path(__file__).resolve().parent
    write(folder, "tagged.pdf.gz", pdf(tagged_page(), tagged=True))
    write(folder, "ruled.pdf.gz", pdf(ruled_page(), tagged=False))


if __name__ == "__main__":
    main()

"""Check #6030 Markdown reading order for the public synthetic ruled grids."""

import argparse
import re
import subprocess
import tempfile
from itertools import pairwise
from pathlib import Path

ROWS = (
    ("Age", "Men", "Women"),
    ("20-29", "101", "102"),
    ("30-39", "103", "104"),
    ("40-49", "105", "106"),
    ("50-59", "107", "108"),
    ("60-", "109", "110"),
)
INTRO = "100 answers for each age group and each gender. The number of answers in each country is as follows."


def generate(path: Path, gap: float, pieces: bool, third: bool) -> None:
    """Generate the PDF from the public #6030 reproducer."""
    ops = []

    def text(x: float, y: float, s: str, size: int = 8) -> None:
        s = s.replace("(", r"\(").replace(")", r"\)")
        ops.append(f"BT /F1 {size:d} Tf {x:.1f} {y:.1f} Td ({s}) Tj ET")

    def grid(xs: list[float], ys: list[float]) -> None:
        x_segments = list(pairwise(xs)) if pieces else [(xs[0], xs[-1])]
        y_segments = list(pairwise(ys)) if pieces else [(ys[0], ys[-1])]
        for y in ys:
            for start, end in x_segments:
                ops.append(f"{start:.1f} {y:.1f} m {end:.1f} {y:.1f} l S")
        for x in xs:
            for start, end in y_segments:
                ops.append(f"{x:.1f} {start:.1f} m {x:.1f} {end:.1f} l S")

    ops.append("0.5 w")
    text(60, 760, "Outline of the survey", 12)
    # The large table: two columns, six rows. The fourth row holds the small table.
    grid([60, 160, 540], [740, 726, 712, 698, 570, 528, 500])
    for y, a, b in [
        (730, "Item", "Outline"),
        (716, "Method", "Online questionnaire"),
        (702, "Period", "February 2023"),
        (688, "Valid answers", "100 answers for each age group and each gender."),
        (560, "Main questions", "1. Basic attributes (gender, age, occupation, region)"),
        (518, "Remarks", "The panel of the survey company answered the questions."),
    ]:
        text(64, y, a)
        text(164, y, b)
    text(164, 676, "The number of answers in each country is as follows.")
    text(164, 548, "2. Use of online services (devices, level of use)")
    text(164, 536, "3. Use of data by online services (awareness, concern)")
    text(164, 506, "The answers can differ from those of the whole population.")
    # The small table inside the fourth row.
    left, bottom = 160 + gap, 570 + gap
    grid([left + 50 * i for i in range(4)], [bottom + 14 * i for i in range(7)])
    for i, row in enumerate(ROWS):
        for x, cell in zip((left + 4, left + 54, left + 104), row, strict=True):
            text(x, bottom + 74 - 14 * i, cell)

    if third:
        grid([60, 160, 260], [400, 414, 428])
        for x, y, cell in [(64, 418, "Country"), (164, 418, "Total"), (64, 404, "Japan"), (164, 404, "1030")]:
            text(x, y, cell)

    stream = "\n".join(ops).encode()
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>",
        b"<< /Length %d >>\nstream\n" % len(stream) + stream + b"\nendstream",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
    ]
    pdf, offsets = b"%PDF-1.7\n", []
    for i, body in enumerate(objects, 1):
        offsets.append(len(pdf))
        pdf += b"%d 0 obj\n" % i + body + b"\nendobj\n"
    xref = len(pdf)
    pdf += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objects) + 1) + b"".join(
        b"%010d 00000 n \n" % o for o in offsets
    )
    pdf += b"trailer << /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objects) + 1, xref)
    path.write_bytes(pdf)


def check(markdown: str, third: bool) -> None:
    fields = [tuple(cell.strip() for cell in line.strip("|").split("|")) for line in markdown.splitlines()]
    outer = {}
    headings = ("Item", "Method", "Period", "Valid answers", "Main questions", "Remarks")
    for title in headings:
        indices = [index for index, row in enumerate(fields) if row[0] == title]
        if len(indices) != 1 or len(fields[indices[0]]) != 2:
            raise ValueError(f"expected a unique, two-cell {title!r} row")
        outer[title] = indices[0]
    if list(outer.values()) != sorted(outer.values()):
        raise ValueError("outer table rows changed order")
    valid, main = outer["Valid answers"], outer["Main questions"]
    valid_text = " ".join(fields[valid][1].split())
    inline_rows = " ".join(cell for row in ROWS for cell in row)
    inline = valid_text == f"{INTRO} {inline_rows}"
    distinct = valid_text == INTRO and any(
        tuple(fields[index : index + len(ROWS) + 1]) == (ROWS[0], ("---", "---", "---"), *ROWS[1:])
        for index in range(valid + 1, main - len(ROWS))
    )
    if not (inline or distinct):
        raise ValueError("valid-answer text and complete nested rows must appear before Main questions")
    for row in ROWS[1:]:
        for count in row[1:]:
            if len(re.findall(rf"(?<!\d){count}(?!\d)", markdown)) != 1:
                raise ValueError("nested counts must occur exactly once")
    if third:
        expected = [("Country", "Total"), ("---", "---"), ("Japan", "1030")]
        start = next(
            (index for index in range(outer["Remarks"] + 1, len(fields)) if fields[index : index + 3] == expected),
            None,
        )
        if start is None or sum("1030" in row for row in fields) != 1:
            raise ValueError("the independent table must follow Remarks and preserve one Country/Total row pair")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("xberg", type=Path)
    cases = {
        "near": (1.6, False, False),
        "far": (6.0, False, False),
        "pieces-near": (1.6, True, False),
        "pieces-far": (6.0, True, False),
        "third-near": (1.6, False, True),
        "third-far": (6.0, False, True),
    }
    parser.add_argument("--case", choices=cases, action="append")
    options = parser.parse_args()
    failed = False
    with tempfile.TemporaryDirectory(prefix="xberg-6030-") as directory:
        for case in options.case or cases:
            gap, pieces, third = cases[case]
            path = Path(directory) / f"{case}.pdf"
            generate(path, gap, pieces, third)
            result = subprocess.run(
                [
                    options.xberg.resolve(),
                    "extract",
                    path,
                    "--no-cache",
                    "--no-config-discovery",
                    "--content-format",
                    "markdown",
                    "--format",
                    "text",
                ],
                check=True,
                capture_output=True,
                encoding="utf-8",
                timeout=60,
            )
            try:
                check(result.stdout, third)
            except ValueError as error:
                print(f"{case}: FAIL ({error})")
                failed = True
            else:
                print(f"{case}: PASS")
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())

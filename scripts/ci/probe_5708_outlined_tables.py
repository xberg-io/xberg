"""Measure two synthetic outlined-text tables at different separations."""

import argparse
import hashlib
import json
import math
import re
import subprocess
import tempfile
from pathlib import Path

from fontTools.pens.reportLabPen import ReportLabPen
from fontTools.ttLib import TTFont
from reportlab.pdfgen.canvas import Canvas

FONT_SHA256 = "abdc775b21b1bc470d50c97e790d276f2054b7504e56e5bd3e64f48d68582322"
TABLES = (
    (("Grain", "Sacks", "Price"), ("Oats", "3917", "12.50"), ("Rye", "482", "7.25"), ("Barley", "66", "104.00")),
    (("Cart", "Loads", "Toll"), ("Dray", "1208", "4.50"), ("Wain", "73", "19.25"), ("Sledge", "5", "0.75")),
)
PROSE = (
    "Quarter report of the granary",
    "Tally of the east store in May",
    "Counted twice by the steward",
    "Tolls taken at the weir bridge",
    "Signed on the last day of June",
)


class OutlinePen(ReportLabPen):
    def _closePath(self) -> None:  # noqa: N802 -- FontTools pen hook
        self.path.close()


def render(font_path: Path, output: Path, gap: int) -> None:
    font = TTFont(font_path)
    glyphs = font.getGlyphSet()
    cmap = font.getBestCmap()
    canvas = Canvas(str(output), pagesize=(612, 792), invariant=1)

    def label(text: str, left: int, top: int, size: int = 12) -> None:
        canvas.saveState()
        canvas.translate(left, 792 - top)
        scale = size / font["head"].unitsPerEm
        canvas.scale(scale, scale)
        for char in text:
            glyph = glyphs[cmap[ord(char)]]
            outline = canvas.beginPath()
            glyph.draw(OutlinePen(glyphs, outline))
            canvas.drawPath(outline, stroke=0, fill=1, fillMode=1)
            canvas.translate(glyph.width, 0)
        canvas.restoreState()

    def table(rows: tuple[tuple[str, ...], ...], top: int) -> int:
        left, column_width, row_height = 72, 118, 24
        bottom = top + row_height * len(rows)
        for col in range(4):
            x = left + col * column_width
            canvas.line(x, 792 - top, x, 792 - bottom)
        for row in range(len(rows) + 1):
            y = 792 - (top + row * row_height)
            canvas.line(left, y, left + 3 * column_width, y)
        for row, columns in enumerate(rows):
            for col, value in enumerate(columns):
                label(value, left + col * column_width + 7, top + row * row_height + 16)
        return bottom

    label(PROSE[0], 72, 82, 16)
    label(PROSE[1], 72, 116)
    label(PROSE[2], 72, 138)
    bottom = table(TABLES[0], 158)
    label(PROSE[3], 72, bottom + 15)
    label(PROSE[4], 72, bottom + 30)
    table(TABLES[1], bottom + gap)
    canvas.showPage()
    canvas.save()
    font.close()


def tokens(text: str) -> str:
    return " ".join(re.findall(r"\w+", text.casefold()))


def digest(data: object) -> str:
    return hashlib.sha256(json.dumps(data, ensure_ascii=False, separators=(",", ":")).encode()).hexdigest()


def exact_text(text: str) -> str:
    return " ".join(text.split())


def box(table: dict) -> list[float] | None:
    result = table.get("bounding_box")
    if result is None:
        return None
    values = [result[key] for key in ("x0", "y0", "x1", "y1")]
    if not all(math.isfinite(value) for value in values):
        raise ValueError("nonfinite table bounds")
    return values


def geometry(tables: list[dict], gap: int) -> dict:
    expected = [[72, 538, 426, 634], [72, 442 - gap, 426, 538 - gap]]
    observed = [box(table) for table in tables]
    both = len(observed) == 2 and all(value is not None for value in observed)
    deltas = []
    separation = None
    if both:
        first, second = observed
        assert first is not None and second is not None
        deltas = [
            [actual - target for actual, target in zip(values, wanted, strict=True)]
            for values, wanted in zip((first, second), expected, strict=True)
        ]
        separation = first[1] - second[3]
    return {
        "expected_bounds_pdf_points": expected,
        "table_bounds_pdf_points": observed,
        "delta_from_source_bounds": deltas,
        "observed_vertical_gap": separation,
        "finite_nondegenerate_page_bounds": sum(
            bounds is not None and 0 <= bounds[0] < bounds[2] <= 612 and 0 <= bounds[1] < bounds[3] <= 792
            for bounds in observed
        ),
    }


def table_metrics(holder: dict, gap: int, markdown: bool) -> dict:
    tables = holder.get("tables", [])
    grids = [table["cells"] for table in tables]
    shapes = [[len(grid), [len(row) for row in grid]] for grid in grids]
    normalized_grids = [[[exact_text(cell) for cell in row] for row in grid] for grid in grids]
    cell_words = [tokens(" ".join(cell for row in table for cell in row)) for table in grids]
    pairs = [
        (actual_cell, expected_cell)
        for actual_grid, expected_grid in zip(grids, TABLES, strict=False)
        for actual_row, expected_row in zip(actual_grid, expected_grid, strict=False)
        for actual_cell, expected_cell in zip(actual_row, expected_row, strict=False)
    ]
    text = holder.get("content", "")
    lines = text.splitlines()
    outside = tokens(" ".join(line for line in lines if not markdown or not line.lstrip().startswith("|")))
    prose = [tokens(line) for line in PROSE]
    inside = [sum(table.count(phrase) for table in cell_words) for phrase in prose]
    outside_counts = [outside.count(phrase) for phrase in prose]
    return {
        "tables": len(tables),
        "shapes": shapes,
        "table_pages": [table["page_number"] for table in tables],
        "exact_cells": sum(exact_text(actual) == expect for actual, expect in pairs),
        "historical_token_cells": sum(tokens(actual) == tokens(expect) for actual, expect in pairs),
        "prose_inside_counts": inside,
        "outside_text_counts": outside_counts,
        "content_sha256": hashlib.sha256(text.encode()).hexdigest(),
        "cells_sha256": digest(normalized_grids),
        "nonblank_cells": sum(bool(cell) for table in normalized_grids for row in table for cell in row),
        **geometry(tables, gap),
    }


def probe(cli: Path, pdf: Path, name: str, gap: int, mode: str) -> dict:
    markdown = mode.startswith("markdown")
    want_pages = mode.endswith("_pages")
    flags = ["--extract-pages"] if want_pages else []
    if mode == "native":
        flags.append("--no-ocr")
    args = [
        str(cli),
        "extract",
        str(pdf),
        "--format",
        "json",
        "--content-format",
        "markdown" if markdown else "plain",
        "--no-cache",
        "--no-config-discovery",
        *flags,
    ]
    status = {"case": name, "mode": mode, "valid": False}
    try:
        run = subprocess.run(args, capture_output=True, timeout=180, check=False)
        status["exit_code"] = run.returncode
        if run.returncode:
            return status
        data = json.loads(run.stdout)["result"]
        if isinstance(data, list):
            [data] = data
        if data.get("mime_type") != "application/pdf" or data["counts"]["pages"] != 1:
            return status
        method = data.get("extraction_method")
        status["method"] = method if method in {"native", "mixed", "ocr"} else "unspecified"
        status["stock_ocr"] = method in {"mixed", "ocr"}
        status["document"] = table_metrics(data, gap, markdown)
        pages = data.get("pages", [])
        status["page_receipts"] = len(pages)
        if want_pages and len(pages) == 1 and pages[0]["page_number"] == 1:
            page = pages[0]
            status["page"] = table_metrics(page, gap, markdown)
            status["document_page_table_parity"] = data.get("tables", []) == page.get("tables", [])
        status["path_only"] = (
            mode == "native"
            and method in {None, "native"}
            and not data.get("content", "").strip()
            and status["document"]["nonblank_cells"] == 0
        )
        status["valid"] = mode == "native" or status["stock_ocr"]
    except subprocess.TimeoutExpired:
        status["failure"] = "timeout"
    except (OSError, ValueError, TypeError, KeyError):
        status["failure"] = "invalid_receipt"
    return status


def accepted_markdown(row: dict) -> bool:
    data = row.get("document")
    return bool(
        row["valid"]
        and data
        and data["tables"] == 2
        and data["shapes"] == [[4, [3] * 4]] * 2
        and data["table_pages"] == [1, 1]
        and data["exact_cells"] == 24
        and data["outside_text_counts"] == [1] * 5
        and data["prose_inside_counts"] == [0] * 5
    )


def parity(left: dict, right: dict, keys: tuple[str, ...]) -> bool:
    return all(key in left and key in right and left[key] == right[key] for key in keys)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--font", type=Path, required=True)
    parser.add_argument("--cli", type=Path, required=True)
    args = parser.parse_args()
    if hashlib.sha256(args.font.read_bytes()).hexdigest() != FONT_SHA256:
        raise ValueError("unexpected fixture font")

    strict_cases = path_only_cases = completed_reads = page_receipts = equal_projections = 0
    with tempfile.TemporaryDirectory(prefix="outline5708-stock-") as directory:
        for name, gap in (("wide", 82), ("close", 42)):
            pdf = Path(directory) / f"{name}.pdf"
            render(args.font, pdf, gap)
            print(
                json.dumps(
                    {
                        "case": name,
                        "fixture_sha256": hashlib.sha256(pdf.read_bytes()).hexdigest(),
                        "gap_points": gap,
                    }
                ),
                flush=True,
            )
            receipts = {}
            for mode in ("native", "markdown", "markdown_pages", "plain_pages"):
                row = probe(args.cli.resolve(), pdf, name, gap, mode)
                receipts[mode] = row
                completed_reads += row["valid"]
                print(json.dumps(row), flush=True)
            native, markdown, markdown_pages, plain_pages = receipts.values()
            path_only_cases += native.get("path_only", False)
            strict_cases += accepted_markdown(markdown)
            page_receipts += sum("page" in row for row in (markdown_pages, plain_pages))

            table_keys = ("cells_sha256", "shapes", "table_bounds_pdf_points", "table_pages")
            original = markdown.get("document", {})
            paged = markdown_pages.get("document", {})
            plain = plain_pages.get("document", {})
            markdown_projection = parity(original, paged, (*table_keys, "content_sha256"))
            format_parity = parity(paged, plain, table_keys)
            equal_projections += markdown_projection and format_parity
            print(
                json.dumps(
                    {
                        "case": name,
                        "stock_markdown_accepts": accepted_markdown(markdown),
                        "markdown_optional_page_projection_parity": markdown_projection,
                        "markdown_plain_table_parity": format_parity,
                        "both_document_page_table_representations_agree": bool(
                            markdown_pages.get("document_page_table_parity")
                            and plain_pages.get("document_page_table_parity")
                        ),
                    }
                ),
                flush=True,
            )

    print(
        json.dumps(
            {
                "replay": "current_stock",
                "completed_reads": completed_reads,
                "expected_reads": 8,
                "path_only_cases": path_only_cases,
                "actual_page_receipts": page_receipts,
                "expected_page_receipts": 4,
                "equal_table_projection_cases": equal_projections,
                "strict_markdown_cases": strict_cases,
                "expected_strict_cases": 2,
            }
        ),
        flush=True,
    )
    if (completed_reads, path_only_cases, page_receipts) != (8, 2, 4):
        print("probe5708 status=incomplete_replay", flush=True)
        return 1
    if strict_cases != 2:
        print("probe5708 status=stock_markdown_oracle_mismatch", flush=True)
        return 1
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (OSError, RuntimeError, ValueError, TypeError, KeyError):
        print("probe5708 status=invalid_or_incomplete", flush=True)
        raise SystemExit(1) from None

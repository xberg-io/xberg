"""Measure the public #5614 fixture without publishing the extracted text."""

import argparse
import hashlib
import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

TITLE = "north gate"
CELL = "north gate gate north"


def expected_tables() -> list[list[list[str]]]:
    tables = []
    for first in (0, 40):
        rows = [["Place", "North", "South", "East", "West"]]
        for row in range(1, 11):
            label = CELL if (first, row) == (0, 6) else f"Depot {first + row}"
            rows.append([label, *[str((first * 31 + row * 37 + i * 113) % 900 + 100) for i in range(4)]])
        tables.append(rows)
    return tables


def read(cli: Path, fixture: Path, fmt: str, route: str) -> dict[str, Any] | None:
    config = {
        "pages": {"extract_pages": True},
        "include_document_structure": True,
    }
    if route == "layout":
        config["layout"] = {}
    if route == "disabled":
        config["ocr_mode"] = {"mode": "disabled"}
    result = subprocess.run(
        [
            cli,
            "extract",
            fixture,
            "--no-config-discovery",
            "--no-cache",
            "--format",
            "json",
            "--content-format",
            fmt,
            "--config-json",
            json.dumps(config),
        ],
        capture_output=True,
        timeout=120,
        check=False,
    )
    stages = ("input", "whole-paragraph-removal", "stock-line-removal", "layout-line-removal",
              "unchanged-return", "final-kept-paragraphs")
    keys = ("upper lower gone_upper gone_lower printed_upper printed_lower kept_upper kept_lower"
            " target target_upper target_lower target_gone target_printed target_kept").split()
    ids = r"(?:[0-9]{1,6}:[0-9]{1,6}(?:,[0-9]{1,6}:[0-9]{1,6}){0,127})?"
    shape = re.compile(r"XBERG5750_TRACE stage=(" + "|".join(stages) + r") lines=[0-9]{1,6} "
                       + " ".join(f"{key}={ids}" for key in keys))
    rows = []
    for line in result.stderr.decode(errors="replace").splitlines():
        if line.startswith("XBERG5750_TRACE "):
            if len(line) > 4096 or not shape.fullmatch(line):
                raise ValueError("invalid scalar hidden-line trace")
            rows.append(line)
    if len(rows) > 30:
        raise ValueError("too many hidden-line trace stages")
    print(f"format={fmt} route={route} trace_rows={len(rows)}", flush=True)
    for line in rows:
        print(f"format={fmt} route={route} {line}", flush=True)
    if result.returncode:
        print(f"format={fmt} route={route} cli_exit={result.returncode}")
        return None
    envelope = json.loads(result.stdout)["result"]
    return envelope[0] if isinstance(envelope, list) and len(envelope) == 1 else envelope


def normalized(text: str) -> str:
    return " ".join(text.casefold().split())


def table_grid(tables: list[dict[str, Any]]) -> list[list[list[str]]]:
    return [[[normalized(cell) for cell in row] for row in table["cells"]] for table in tables]


def measurements(doc: dict[str, Any]) -> dict[str, bool | int]:
    pages = doc.get("pages", [])
    page = pages[0] if len(pages) == 1 and pages[0]["page_number"] == 1 else {}
    tables = doc.get("tables", [])
    grid = table_grid(tables)
    expected = [[[normalized(cell) for cell in row] for row in table] for table in expected_tables()]
    table_occurrences = sum(row.count(CELL) for table in grid for row in table)
    nodes = (doc.get("document") or {}).get("nodes", [])
    hidden_positions = [
        index
        for index, node in enumerate(nodes)
        if normalized(node.get("content", {}).get("text", "")) == TITLE and node.get("page") == 1
    ]
    table_positions = [
        index
        for index, node in enumerate(nodes)
        if node.get("content", {}).get("node_type") == "table" and node.get("page") == 1
    ]
    hidden_nodes = [nodes[index] for index in hidden_positions]
    structured_order = (
        len(hidden_positions) == len(table_positions) == 2
        and hidden_positions[0] < table_positions[0] < table_positions[1] < hidden_positions[1]
    )
    bboxes = [node.get("bbox") or {} for node in hidden_nodes]
    upper = sum(box.get("y0", -1) > 700 for box in bboxes)
    lower = sum(0 <= box.get("y1", 999) < 60 for box in bboxes)
    distinct = len({node.get("id") for node in hidden_nodes if node.get("id")})

    def publication(text: str) -> tuple[int, bool]:
        lines = [normalized(re.sub(r"^\s*#{1,6}\s+", "", line)) for line in text.splitlines()]
        hidden = [index for index, line in enumerate(lines) if line == TITLE]
        top_table = next((index for index, line in enumerate(lines) if re.search(r"\bdepot 1\b", line)), None)
        bottom_table = next((index for index, line in enumerate(lines) if re.search(r"\bdepot 50\b", line)), None)
        ordered = (
            len(hidden) == 2
            and top_table is not None
            and bottom_table is not None
            and hidden[0] < top_table < bottom_table < hidden[1]
        )
        return len(hidden), ordered

    standalone, ordered = publication(doc.get("content", ""))
    page_standalone, page_ordered = publication(page.get("content", ""))
    return {
        "pages": len(pages),
        "ocr_route": doc.get("extraction_method") in {"ocr", "mixed"},
        "layout_regions": len(page.get("layout_regions", [])),
        "layout_table_regions": sum(r.get("class_name") == "table" for r in page.get("layout_regions", [])),
        "tables": len(tables),
        "page_tables": len(page.get("tables", [])),
        "exact_cells": grid == expected,
        "exact_page_cells": table_grid(page.get("tables", [])) == expected,
        "target_cell_occurrences": table_occurrences,
        "structured_hidden_nodes": len(hidden_nodes),
        "distinct_hidden_ids": distinct,
        "structured_order": structured_order,
        "upper_owned_positions": upper,
        "lower_owned_positions": lower,
        "standalone": standalone,
        "page_standalone": page_standalone,
        "ordered": ordered,
        "page_ordered": page_ordered,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("font", type=Path)
    parser.add_argument("--route", choices=("stock", "layout"), default="stock")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="xberg-5750-") as directory:
        root = Path(directory)
        generator = Path(__file__).with_name("proof-5750-hidden-twice.py")
        generated = subprocess.run(
            [sys.executable, generator, args.font.resolve()], cwd=root, capture_output=True, check=False
        )
        if generated.returncode:
            raise SystemExit(f"generator_exit={generated.returncode}")
        fixture = root / "hidden_twice.pdf"
        for label, path in (("fixture", fixture), ("font", args.font)):
            with path.open("rb") as stream:
                print(f"{label}_sha256={hashlib.file_digest(stream, 'sha256').hexdigest()}")
        with fixture.open("rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != "7758a055d6e3d16797188895b199570e8e441a281cfbeb3406530842619a69d0":
                raise ValueError("generated fixture bytes differ from the prior exact proof")
        accepted = True
        for fmt in ("plain", "markdown"):
            for route in ("disabled", args.route):
                doc = read(args.cli.resolve(), fixture, fmt, route)
                if doc is None:
                    accepted = False
                    continue
                row = measurements(doc)
                print(json.dumps({"format": fmt, "route": route, **row}), flush=True)
                if route == "disabled":
                    accepted &= row["pages"] == 1 and not row["ocr_route"] and row["standalone"] == 2
                    continue
                accepted &= (
                    row["pages"] == 1
                    and row["ocr_route"]
                    and row["tables"] == row["page_tables"] == 2
                    and row["exact_cells"]
                    and row["exact_page_cells"]
                    and row["target_cell_occurrences"] == 1
                    and row["structured_hidden_nodes"] == row["distinct_hidden_ids"] == 2
                    and row["structured_order"]
                    and row["standalone"] == row["page_standalone"] == 2
                    and row["ordered"]
                    and row["page_ordered"]
                )
        if not accepted:
            raise SystemExit("Required public hidden-line or table-placement checks did not pass")


if __name__ == "__main__":
    try:
        main()
    except (OSError, KeyError, ValueError, TypeError, subprocess.SubprocessError) as error:
        raise SystemExit(f"proof_error_type={type(error).__name__}") from None

"""Compare the public OCR table inputs from issue #4825 without printing fixture text."""

import argparse
import hashlib
import json
import os
import re
import subprocess
import tempfile
from collections import Counter
from pathlib import Path

PUBLIC_CORPUS = "https://storage.googleapis.com/xberg-test-documents/objects/"
FIXTURES = {
    "budget-fy1997-historical-tables-p26.pdf": (
        "4a325da9843c28f6ff6075d62ce61d7865dc5daf0bc3da734109d6328334eade",
        5121,
    ),
    "irs-i1040tt--2024-p19.pdf": ("d07c087c1787b82c5b33ec74a9124750b20f819c5ee76be9a9fb4f18825abdb3", 163022),
    "irs-i1040tt--2024-p23.pdf": ("3fb9dfb60c7845dfe049dfc886dc5d1627114c5e05070e3aac7ce008584d341d", 165118),
    "nasa-naca-report-1135-p34.pdf": ("1572d56d45d21ae3e63cbe9ee3fe9541e6fd5bd22b46707a3963880c2f9a4c4c", 139000),
}
BUDGET = "budget-fy1997-historical-tables-p26.pdf"
AMOUNT = re.compile(r"(?<![\d.,])3,967\.7(?![\d.,])")
LAYOUT_TRACE = re.compile(rb"layout runner: page detections[^\n]*\bdetections=(\d+)")


Grid = list[list[str]]
PageRead = tuple[str, list[Grid], int]


def require(condition: bool, message: str) -> None:
    if not condition:
        raise SystemExit(message)


def digest(value: Grid) -> str:
    return hashlib.sha256(json.dumps(value, separators=(",", ":"), ensure_ascii=False).encode()).hexdigest()


def fetch(path: Path, sha: str, size: int) -> None:
    result = subprocess.run(
        [
            "curl",
            "--fail",
            "--silent",
            "--location",
            "--retry",
            "2",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-time",
            "60",
            "--max-filesize",
            str(size),
            "--output",
            path,
            PUBLIC_CORPUS + sha,
        ],
        capture_output=True,
        check=False,
    )
    require(result.returncode == 0, f"Could not fetch pinned fixture {path.name}: exit={result.returncode}")
    data = path.read_bytes()
    require(len(data) == size and hashlib.sha256(data).hexdigest() == sha, f"Wrong bytes for {path.name}")


def read(cli: Path, path: Path, route: str, tessdata: Path) -> PageRead:
    forced = route == "ocr"
    config: dict[str, object] = {"use_cache": False, "output_format": "markdown", "layout": {"model": "rt_detr"}}
    if forced:
        config.update(force_ocr=True, ocr={"backend": "tesseract", "language": ["eng"], "tessdata_path": str(tessdata)})
    extra = [] if forced else ["--no-ocr"]
    result = subprocess.run(
        [
            cli,
            "extract",
            path,
            "--no-config-discovery",
            "--no-cache",
            "--extract-pages",
            "--config-json",
            json.dumps(config),
            "--format",
            "json",
            *extra,
        ],
        env={**os.environ, "NO_COLOR": "1", "RUST_LOG": "xberg::extractors::pdf::layout_runner=debug"},
        timeout=150,
        capture_output=True,
        check=False,
    )
    require(result.returncode == 0, f"{cli.name} {route}: {path.name} exit={result.returncode}")
    try:
        doc = json.loads(result.stdout)["result"]
    except (ValueError, KeyError):
        raise SystemExit(f"{cli.name} {route}: {path.name} produced invalid JSON") from None
    require(doc["extraction_method"] == route, f"{cli.name}: wrong extraction method for {path.name}")
    pages = doc.get("pages", [])
    require([page["page_number"] for page in pages] == [1], f"{cli.name}: missing one-page projection for {path.name}")
    tables = doc["tables"]
    require(all(table["page_number"] == 1 for table in tables), f"{cli.name}: table escaped its page on {path.name}")
    grids = [table["cells"] for table in tables]
    require(
        Counter(map(digest, grids)) == Counter(digest(table["cells"]) for table in pages[0].get("tables", [])),
        f"{cli.name}: public page/document grids disagree on {path.name}",
    )
    detections = sum(map(int, LAYOUT_TRACE.findall(result.stderr)))
    require(not forced or detections > 0, f"{cli.name}: no layout detections alongside forced OCR on {path.name}")
    return doc["content"], grids, detections


def normalized_rows(grids: list[Grid]) -> list[tuple[str, ...]]:
    return [tuple(" ".join(cell.casefold().split()) for cell in row) for grid in grids for row in grid if any(row)]


def compare(path: Path, route: str, baseline: PageRead, candidate: PageRead) -> tuple[bool, bool, bool]:
    old_text, old_grids, old_detections = baseline
    new_text, new_grids, new_detections = candidate
    old_rows, new_rows = (Counter(normalized_rows(grids)) for grids in (old_grids, new_grids))
    old_cells, new_cells = ({cell for row in rows for cell in row if cell} for rows in (old_rows, new_rows))
    old_tokens, new_tokens = (
        {token for cell in cells for token in re.findall(r"\w+(?:[.,]\d+)*", cell)} for cells in (old_cells, new_cells)
    )
    old_shape, new_shape = (
        [(len(grid), max(map(len, grid), default=0)) for grid in grids] for grids in (old_grids, new_grids)
    )
    old_hits, new_hits = (len(AMOUNT.findall(text)) for text in (old_text, new_text))
    old_places, new_places = (
        [
            (t, r, c)
            for t, grid in enumerate(grids)
            for r, row in enumerate(grid)
            for c, cell in enumerate(row)
            for _ in AMOUNT.finditer(cell)
        ]
        for grids in (old_grids, new_grids)
    )
    print(
        f"fixture={path.name} route={route} shape={old_shape}->{new_shape} "
        f"layout_detections={old_detections}->{new_detections} "
        f"rows_shared={sum((old_rows & new_rows).values())} "
        f"rows_lost={sum((old_rows - new_rows).values())} rows_added={sum((new_rows - old_rows).values())} "
        f"repeated_rows={sum(n - 1 for n in old_rows.values())}->{sum(n - 1 for n in new_rows.values())} "
        f"unique_cells_removed={len(old_cells - new_cells)} unique_cells_added={len(new_cells - old_cells)} "
        f"unique_tokens_removed={len(old_tokens - new_tokens)} unique_tokens_added={len(new_tokens - old_tokens)} "
        f"grid_equal={old_grids == new_grids} markdown_equal={old_text == new_text}",
        flush=True,
    )
    if path.name == BUDGET:
        print(
            f"fixture={path.name} route={route} amount_hits={old_hits}->{new_hits} "
            f"table_row_col={old_places}->{new_places}",
            flush=True,
        )
    return (
        route != "native" or (old_text == new_text and old_grids == new_grids),
        route != "ocr" or bool(old_rows and new_rows),
        path.name != BUDGET or route != "ocr" or (new_hits == 1 and len(new_places) == 1),
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    tessdata_path = Path(os.environ["TESSDATA_PREFIX"])
    controls = []
    with tempfile.TemporaryDirectory(prefix="xberg-ocr-cell-proof-") as temp_dir:
        for name, (sha, size) in FIXTURES.items():
            fixture = Path(temp_dir, name)
            fetch(fixture, sha, size)
            for route in ("native", "ocr"):
                before = read(args.baseline, fixture, route, tessdata_path)
                after = read(args.candidate, fixture, route, tessdata_path)
                controls.append(compare(fixture, route, before, after))
    require(len(controls) == 8, f"Expected eight paired exposures, got {len(controls)}")
    unchanged, grids, amount = (all(column) for column in zip(*controls, strict=True))
    require(unchanged, "The OCR-only patch altered native output")
    require(grids, "At least one forced-OCR fixture no longer supplies an ordinary table")
    require(amount, "Expected exactly one rendered and assigned p26 amount in the candidate")

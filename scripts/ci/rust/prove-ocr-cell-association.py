"""Compare the public OCR table inputs from issue #4825 without printing fixture text."""

import argparse
import hashlib
import json
import os
import re
import subprocess
import tempfile
from collections import Counter
from dataclasses import dataclass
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
Row = tuple[str, ...]


@dataclass(frozen=True)
class Projection:
    text: str
    grids: list[Grid]


@dataclass(frozen=True)
class PageRead:
    document: Projection
    page: Projection
    detections: int


class ProofReadError(Exception):
    """A missing or invalid proof input reported without fixture content."""


def require(condition: bool, message: str) -> None:
    if not condition:
        raise ProofReadError(message)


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
    try:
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
    except subprocess.TimeoutExpired:
        raise ProofReadError(f"{cli.name} {route}: {path.name} timed out") from None
    require(result.returncode == 0, f"{cli.name} {route}: {path.name} exit={result.returncode}")
    try:
        doc = json.loads(result.stdout)["result"]
    except (ValueError, KeyError):
        raise ProofReadError(f"{cli.name} {route}: {path.name} produced invalid JSON") from None
    require(doc["extraction_method"] == route, f"{cli.name}: wrong extraction method for {path.name}")
    pages = doc.get("pages", [])
    require([page["page_number"] for page in pages] == [1], f"{cli.name}: missing one-page projection for {path.name}")
    tables = doc["tables"]
    page_tables = pages[0].get("tables", [])
    require(
        all(table["page_number"] == 1 for table in (*tables, *page_tables)),
        f"{cli.name}: table escaped its page on {path.name}",
    )
    require(
        all(
            isinstance(table["cells"], list)
            and all(isinstance(row, list) and all(isinstance(cell, str) for cell in row) for row in table["cells"])
            for table in (*tables, *page_tables)
        )
        and isinstance(doc["content"], str)
        and isinstance(pages[0]["content"], str),
        f"{cli.name}: invalid grid or Markdown shape on {path.name}",
    )
    detections = sum(map(int, LAYOUT_TRACE.findall(result.stderr)))
    require(not forced or detections > 0, f"{cli.name}: no layout detections alongside forced OCR on {path.name}")
    return PageRead(
        Projection(doc["content"], [table["cells"] for table in tables]),
        Projection(pages[0]["content"], [table["cells"] for table in page_tables]),
        detections,
    )


def normalized_rows(grid: Grid) -> list[Row]:
    return [tuple(" ".join(cell.casefold().split()) for cell in row) for row in grid if any(row)]


def row_inventory(grids: list[Grid]) -> tuple[Counter[Row], Counter[Row]]:
    all_rows: Counter[Row] = Counter()
    physical_rows: Counter[Row] = Counter()
    for grid in grids:
        rows = Counter(normalized_rows(grid))
        all_rows.update(rows)
        physical_rows |= rows
    return all_rows, physical_rows


def projection_residual(read: PageRead) -> tuple[Counter[str], Counter[str]]:
    document = Counter(map(digest, read.document.grids))
    page = Counter(map(digest, read.page.grids))
    return document - page, page - document


def compare_projection(label: str, old: Projection, new: Projection) -> tuple[bool, bool, bool]:
    old_rows, old_physical = row_inventory(old.grids)
    new_rows, new_physical = row_inventory(new.grids)
    old_cells, new_cells = ({cell for row in rows for cell in row if cell} for rows in (old_rows, new_rows))
    old_tokens, new_tokens = (
        {token for cell in cells for token in re.findall(r"\w+(?:[.,]\d+)*", cell)} for cells in (old_cells, new_cells)
    )
    old_shape, new_shape = (
        [(len(grid), max(map(len, grid), default=0)) for grid in grids] for grids in (old.grids, new.grids)
    )
    repeated = Counter({row: count for row, count in old_physical.items() if count > 1})
    missing_repeats = sum((repeated - new_physical).values())
    missing_words = len(old_tokens - new_tokens)
    unchanged = old.text == new.text and old.grids == new.grids
    print(
        f"projection={label} tables={len(old.grids)}->{len(new.grids)} shape={old_shape}->{new_shape} "
        f"rows_shared={sum((old_rows & new_rows).values())} "
        f"rows_removed={sum((old_rows - new_rows).values())} rows_added={sum((new_rows - old_rows).values())} "
        f"unique_cells_removed={len(old_cells - new_cells)} unique_cells_added={len(new_cells - old_cells)} "
        f"unique_words_removed={missing_words} unique_words_added={len(new_tokens - old_tokens)} "
        f"repeated_rows_removed_within_table={missing_repeats} "
        f"grid_equal={old.grids == new.grids} markdown_equal={old.text == new.text}",
        flush=True,
    )
    return unchanged, missing_words == 0, missing_repeats == 0


def amount_receipt(value: Projection) -> tuple[int, list[tuple[int, int, int]], list[str]]:
    locations = [
        (table, row, column)
        for table, grid in enumerate(value.grids)
        for row, cells in enumerate(grid)
        for column, cell in enumerate(cells)
        for _ in AMOUNT.finditer(cell)
    ]
    rows = [digest([value.grids[table][row]]) for table, row, _ in locations]
    return len(AMOUNT.findall(value.text)), locations, rows


def compare(path: Path, route: str, baseline: PageRead, candidate: PageRead) -> list[str]:
    label = f"{path.name} {route}"
    errors = []
    before = projection_residual(baseline)
    after = projection_residual(candidate)
    no_new_residual = all(not (new - old) for old, new in zip(before, after, strict=True))
    if not any(after):
        parity = "repaired" if any(before) else "matched"
    elif not no_new_residual:
        parity = "changed"
    else:
        parity = "inherited" if before == after else "reduced"
    print(
        f"fixture={path.name} route={route} layout_detections={baseline.detections}->{candidate.detections} "
        f"grid_residual_doc_page={[sum(side.values()) for side in before]}"
        f"->{[sum(side.values()) for side in after]} parity={parity}",
        flush=True,
    )
    if not no_new_residual:
        errors.append(f"{label}: new unmatched grid occurrence between page and document")
    for projection, old, new in (
        ("document", baseline.document, candidate.document),
        ("page", baseline.page, candidate.page),
    ):
        unchanged, words_preserved, repeated_rows_preserved = compare_projection(projection, old, new)
        if route == "native" and not unchanged:
            errors.append(f"{label}: changed native {projection} output")
        if route == "ocr" and not (words_preserved and repeated_rows_preserved):
            errors.append(f"{label}: lost unique cell words or repeated physical rows in {projection}")
        if path.name == BUDGET:
            old_hits, old_places, old_row_sha = amount_receipt(old)
            new_hits, new_places, new_row_sha = amount_receipt(new)
            print(
                f"fixture={path.name} route={route} projection={projection} amount_hits={old_hits}->{new_hits} "
                f"table_row_col={old_places}->{new_places} row_sha256={old_row_sha}->{new_row_sha}",
                flush=True,
            )
            if route == "ocr" and projection == "document" and (new_hits != 1 or len(new_places) != 1):
                errors.append(f"{label}: the document must render and assign the p26 amount exactly once")
            if (
                route == "ocr"
                and projection == "page"
                and (new_hits not in (old_hits, 1) or len(new_places) not in (len(old_places), 1))
            ):
                errors.append(f"{label}: the page amount count regressed")
    if route == "ocr" and not all(
        any(normalized_rows(grid) for grid in read.document.grids) for read in (baseline, candidate)
    ):
        errors.append(f"{label}: missing ordinary document OCR table")
    return errors


def collect_pair(
    fixture: Path, route: str, tessdata: Path, clis: tuple[Path, Path], errors: list[str]
) -> list[PageRead]:
    projections = []
    for cli in clis:
        try:
            projections.append(read(cli, fixture, route, tessdata))
        except (ProofReadError, KeyError, TypeError) as error:
            message = str(error) if isinstance(error, ProofReadError) else "invalid JSON projection"
            errors.append(f"{fixture.name} {route} {cli.name}: {message}")
    return projections


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    tessdata_path = Path(os.environ["TESSDATA_PREFIX"])
    errors: list[str] = []
    pairs = 0
    reads = 0
    with tempfile.TemporaryDirectory(prefix="xberg-ocr-cell-proof-") as temp_dir:
        for name, (sha, size) in FIXTURES.items():
            fixture = Path(temp_dir, name)
            try:
                fetch(fixture, sha, size)
            except ProofReadError as error:
                errors.append(str(error))
                continue
            for route in ("native", "ocr"):
                projections = collect_pair(fixture, route, tessdata_path, (args.baseline, args.candidate), errors)
                reads += len(projections)
                if len(projections) == 2:
                    pairs += 1
                    errors.extend(compare(fixture, route, *projections))
    print(f"paired_exposures={pairs}/8 individual_reads={reads}/16 acceptance_failures={len(errors)}", flush=True)
    for error in errors:
        print(f"failure={error}", flush=True)
    if pairs != 8 or reads != 16 or errors:
        raise SystemExit(1)

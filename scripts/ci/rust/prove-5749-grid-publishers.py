"""Trace actual table publishers on two pinned public OCR inputs."""

import hashlib
import json
import os
import re
import struct
import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path

PUBLIC_CORPUS = "https://storage.googleapis.com/xberg-test-documents/objects/"
FIXTURES = (
    (
        "budget-fy1997-historical-tables-p26.pdf",
        "4a325da9843c28f6ff6075d62ce61d7865dc5daf0bc3da734109d6328334eade",
        5121,
    ),
    ("irs-i1040tt--2024-p19.pdf", "d07c087c1787b82c5b33ec74a9124750b20f819c5ee76be9a9fb4f18825abdb3", 163022),
)
LAYOUT_TARGET = "xberg::extractors::pdf::layout_runner"
AMOUNT = re.compile(r"(?<![\d.,])3,967\.7(?![\d.,])")


def require(condition: bool, message: str) -> None:
    if not condition:
        raise ValueError(message)


def fetch(path: Path, sha: str, size: int) -> None:
    download = subprocess.run(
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
    require(download.returncode == 0, f"{path.name}: fixture download exit={download.returncode}")
    data = path.read_bytes()
    require(len(data) == size and hashlib.sha256(data).hexdigest() == sha, f"{path.name}: fixture pin mismatch")


def collect(lane: str, cli: str, path: Path) -> bool:
    config = {
        "use_cache": False,
        "output_format": "markdown",
        "layout": {"model": "rt_detr"},
        "force_ocr": True,
        "ocr": {"backend": "tesseract", "language": ["eng"], "tessdata_path": os.environ["TESSDATA_PREFIX"]},
    }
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
        ],
        env={**os.environ, "NO_COLOR": "1", "XBERG_PROOF_5749_PUBLISHERS": "1", "RUST_LOG": f"{LAYOUT_TARGET}=debug"},
        capture_output=True,
        check=False,
        timeout=150,
    )
    require(result.returncode == 0, f"{path.name}: CLI exit={result.returncode}")
    document = json.loads(result.stdout)["result"]
    pages = document.get("pages", []) if isinstance(document, dict) else None
    tables = document.get("tables", []) if isinstance(document, dict) else None
    page_tables = (
        pages[0].get("tables", [])
        if isinstance(pages, list) and pages and isinstance(pages[0], dict)
        else None
    )
    page_count = len(pages) if isinstance(pages, list) else -1
    document_table_count = len(tables) if isinstance(tables, list) else -1
    page_table_count = len(page_tables) if isinstance(page_tables, list) else -1
    route = document.get("extraction_method") if isinstance(document, dict) else None
    print(
        f"fixture_counts lane={lane} case={'p26' if path.name == FIXTURES[0][0] else 'p19'} "
        f"route={'ocr' if route == 'ocr' else 'other'} page_count={page_count} "
        f"document_tables={document_table_count} page_tables={page_table_count}"
    )
    require(route == "ocr", f"{path.name}: forced OCR route missing")
    require(isinstance(pages, list), f"{path.name}: pages are not a list")
    require([page["page_number"] for page in pages] == [1], f"{path.name}: single page projection missing")
    require(isinstance(tables, list) and isinstance(page_tables, list), f"{path.name}: tables are not lists")
    trace = re.sub(r"\x1b\[[0-9;]*m", "", result.stderr.decode(errors="replace"))
    detections = re.findall(r"layout runner: page detections[^\n]*\bdetections=(\d+)", trace)
    print(
        f"fixture={path.name} route=ocr layout_detections={detections} document_tables={len(tables)} page_tables={len(page_tables)}"
    )
    report_publication(trace, path.name, tables, page_tables)
    require(any(int(count) > 0 for count in detections), "missing_layout_detections")
    expected = (1, 1) if lane == "stock" else (2, 1)
    require((len(tables), len(page_tables)) == expected, "unexpected_public_multiplicity")
    if path.name == FIXTURES[0][0]:
        cells = sum(len(AMOUNT.findall(cell)) for table in tables for row in table["cells"] for cell in row)
        markdown = len(AMOUNT.findall(document["content"]))
        page_cells = sum(len(AMOUNT.findall(cell)) for table in page_tables for row in table["cells"] for cell in row)
        page_markdown = len(AMOUNT.findall(pages[0]["content"]))
        print(
            f"p26_amount_document_cells={cells} p26_amount_document_markdown={markdown} "
            f"p26_amount_page_cells={page_cells} p26_amount_page_markdown={page_markdown}"
        )

        return (cells, markdown, page_cells, page_markdown) == (1, 1, 1, 1)

    return Counter(map(grid_key, tables)) == Counter(map(grid_key, page_tables))


RECEIPT = re.compile(
    r"^proof5749 stage=(typed_document|final_document|final_page|layout_sidecar|layout_no_sidecar)"
    r" slot=(\d+) page=(\d+) rows=(\d+) cols=(\d+) framed=(true|false)"
    r" origin=(layout|backend|unattributed) sha=([0-9a-f]{64})$",
    re.MULTILINE,
)


def grid_key(table: dict) -> str:
    bbox = table.get("bounding_box")
    frame = [int.from_bytes(struct.pack(">d", bbox[side])) for side in ("x0", "y0", "x1", "y1")] if bbox else None
    content = json.dumps([table["page_number"], frame, table["cells"]], ensure_ascii=False, separators=(",", ":"))
    return hashlib.sha256(content.encode()).hexdigest()


def report_publication(trace: str, fixture: str, tables: list[dict], page_tables: list[dict]) -> None:
    receipts = RECEIPT.findall(trace)
    seen = Counter((stage, int(slot), key) for stage, slot, _, _, _, _, _, key in receipts)
    typed: dict[str, list[str]] = {}
    layout_projections: dict[str, list[str]] = {}
    for stage, _, _, _, _, _, origin, key in receipts:
        if stage == "typed_document":
            typed.setdefault(key, []).append(origin)
        elif stage in {"layout_sidecar", "layout_no_sidecar"}:
            layout_projections.setdefault(key, []).append(stage)

    require(bool(typed), f"{fixture}: missing pre-strip typed table observations")
    document_keys = Counter(grid_key(table) for table in tables)
    for count, (stage, public_tables) in enumerate((("final_document", tables), ("final_page", page_tables))):
        scope = "document" if count == 0 else "page"
        for slot, table in enumerate(public_tables):
            key = grid_key(table)
            require(seen[stage, slot, key] > 0, f"{fixture}: public {scope} slot missing its exact derived digest")
            origins = typed.get(key, [])
            if len(origins) > 1 or document_keys[key] > 1:
                origin = "ambiguous"
            else:
                origin = origins[0] if origins else "unattributed"
            sidecars = layout_projections.get(key, [])
            sidecar = sidecars[0] if len(sidecars) == 1 else ("ambiguous" if sidecars else "untracked")
            print(
                f"fixture={fixture} scope={scope} slot={slot} page={table['page_number']} "
                f"rows={len(table['cells'])} cols={max(map(len, table['cells']), default=0)} "
                f"framed={int(table.get('bounding_box') is not None)} sha={key} origin={origin} "
                f"layout_projection={sidecar} matching_document_slots={document_keys[key]}"
            )
    for projection in ("layout_sidecar", "layout_no_sidecar"):
        print(f"fixture={fixture} stage={projection} retained_attempts={sum(row[0] == projection for row in receipts)}")


def main() -> None:
    if sys.argv[1:] == ["--missing-publication-control"]:
        try:
            report_publication("", "negative-control", [], [])
        except ValueError as error:
            require(str(error) == "negative-control: missing pre-strip typed table observations", "wrong refusal")
            print("missing publication receipt rejected")
            return
        raise ValueError("the missing-publication control passed")
    require(len(sys.argv) == 3 and sys.argv[1] in {"stock", "candidate"}, "expected LANE CLI")
    lane, cli = sys.argv[1:]
    with tempfile.TemporaryDirectory(prefix="ocr-publisher-proof-") as directory:
        executed = 0
        failed = 0
        targets = []
        for name, sha, size in FIXTURES:
            fixture = Path(directory) / name
            try:
                fetch(fixture, sha, size)
                executed += 1
                targets.append(collect(lane, cli, fixture))
            except (KeyError, OSError, TypeError, ValueError, subprocess.SubprocessError) as error:
                case = "p26" if name == FIXTURES[0][0] else "p19"
                reason = "unclassified"
                if isinstance(error, ValueError):
                    if str(error).endswith("missing pre-strip typed table observations"):
                        reason = "missing_typed_publication"
                    elif "missing its exact derived digest" in str(error):
                        reason = "missing_final_digest"
                    elif str(error) in {"missing_layout_detections", "unexpected_public_multiplicity"}:
                        reason = str(error)
                print(f"fixture_check_failed lane={lane} case={case} reason={reason}")
                failed += 1
    require(executed == 2, "expected two executed fixture exposures")
    require(failed == 0, f"fixture_checks_failed={failed}")
    print(f"executed_exposures lane={lane} count={executed}/2")
    amount, parity = targets
    print(f"strict_target lane={lane} p26_amount_once={int(amount)} p19_public_copy_parity={int(parity)}")


if __name__ == "__main__":
    try:
        main()
    except (OSError, KeyError, TypeError, subprocess.SubprocessError) as error:
        raise SystemExit(f"proof_error_type={type(error).__name__}") from None

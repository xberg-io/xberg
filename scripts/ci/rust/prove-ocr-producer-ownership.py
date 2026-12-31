"""Report pre-join source occurrence ownership for two pinned public OCR inputs."""

import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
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
TRACE_TARGET = "xberg::pdf::ocr::producer_cell_proof"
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


def collect(cli: str, path: Path) -> None:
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
        env={**os.environ, "NO_COLOR": "1", "RUST_LOG": f"{TRACE_TARGET}=debug,{LAYOUT_TARGET}=debug"},
        capture_output=True,
        check=False,
        timeout=150,
    )
    require(result.returncode == 0, f"{path.name}: CLI exit={result.returncode}")
    document = json.loads(result.stdout)["result"]
    require(document["extraction_method"] == "ocr", f"{path.name}: forced OCR route missing")
    pages = document.get("pages", [])
    require([page["page_number"] for page in pages] == [1], f"{path.name}: single page projection missing")
    tables, page_tables = document["tables"], pages[0]["tables"]
    require(bool(tables and page_tables), f"{path.name}: missing table projections")
    trace = re.sub(r"\x1b\[[0-9;]*m", "", result.stderr.decode(errors="replace"))
    detections = re.findall(r"layout runner: page detections[^\n]*\bdetections=(\d+)", trace)
    require(any(int(count) > 0 for count in detections), f"{path.name}: RT-DETR did not produce detections")
    print(
        f"fixture={path.name} route=ocr layout_detections={detections} document_tables={len(tables)} page_tables={len(page_tables)}"
    )
    if path.name == FIXTURES[0][0]:
        cells = sum(len(AMOUNT.findall(cell)) for table in tables for row in table["cells"] for cell in row)
        markdown = len(AMOUNT.findall(document["content"]))
        page_cells = sum(len(AMOUNT.findall(cell)) for table in page_tables for row in table["cells"] for cell in row)
        page_markdown = len(AMOUNT.findall(pages[0]["content"]))
        print(
            f"p26_amount_document_cells={cells} p26_amount_document_markdown={markdown} "
            f"p26_amount_page_cells={page_cells} p26_amount_page_markdown={page_markdown}"
        )

    report_producers(trace, path.name)


COUNTS = (
    "occurrences",
    "unique_owners",
    "unassigned",
    "multiple_owners",
    "unknown_assignments",
    "invalid_rectangles",
    "rows",
    "occupied_cells",
    "cross_cell_repeat_occurrences",
    "overlapping_word_rows",
    "overlapping_word_columns",
    "overlapping_row_guides",
)
PROJECTIONS = {
    "engine cleaned grid": ("rows", "raw_columns", "columns", "caption_dropped"),
    "engine chosen reconstruction": ("widened",),
    "engine final grid": (
        "reconstructed_rows",
        "reconstructed_columns",
        "rows",
        "columns",
        "took_second_read_word",
        "of_whole_scan",
        "cleaning_changed_a_word",
    ),
    "layout grid projection": ("rows", "columns", "spans", "retained_grid"),
}


def report_producers(trace: str, fixture: str) -> None:
    lines = [line for line in trace.splitlines() if TRACE_TARGET in line]
    require(len(lines) <= 64, f"{fixture}: producer trace exceeded receipt limit")
    require(
        not any("producer proof limit" in line for line in lines), f"{fixture}: source evidence exceeds proof limits"
    )
    counts: dict[str, int] = {}
    passes: set[tuple[str, str]] = set()
    mapped: list[str] = []
    for line in lines:
        if "producer cell assignments" in line:
            producer = re.search(r'\bproducer="?(engine|layout)"?\b', line)
            pass_name = re.search(r'\bpass="?(as_read|widened|fitted)"?\b', line)
            require(producer is not None and pass_name is not None, f"{fixture}: invalid producer stage")
            fields = {name: int(value) for name, value in re.findall(r"\b([a-z_]+)=(\d+)\b", line) if name in COUNTS}
            require(fields.keys() == set(COUNTS), f"{fixture}: incomplete assignment fields")
            require(
                fields["occurrences"] == fields["unique_owners"] + fields["unassigned"] + fields["multiple_owners"],
                f"{fixture}: source count does not balance",
            )
            require(fields["rows"] > 0 and fields["unique_owners"] > 0, f"{fixture}: no producer assignments")
            kind = producer[1]
            counts[kind] = counts.get(kind, 0) + 1
            passes.add((kind, pass_name[1]))
            print(f"producer={kind} pass={pass_name[1]} " + " ".join(f"{key}={fields[key]}" for key in COUNTS))
            continue
        for stage, names in PROJECTIONS.items():
            if stage not in line:
                continue
            fields = {
                name: value for name, value in re.findall(r"\b([a-z_]+)=(\d+|true|false)\b", line) if name in names
            }
            require(fields.keys() == set(names), f"{fixture}: incomplete {stage} receipt")
            mapped.append(stage)
            print(f"stage={stage.replace(' ', '_')} " + " ".join(f"{key}={fields[key]}" for key in names))
            break
    require(counts.keys() == {"engine", "layout"}, f"{fixture}: missing engine or layout producer assignments")
    require(
        {("engine", "as_read"), ("layout", "fitted")} <= passes,
        f"{fixture}: missing original engine or fitted layout assignment",
    )
    require(set(mapped) == PROJECTIONS.keys(), f"{fixture}: missing grid projection stage")
    print(
        f"engine_attempts={counts['engine']} layout_attempts={counts['layout']} engine_final_occurrence_join=untracked cross_producer_join=untracked"
    )


def main() -> None:
    if sys.argv[1:] == ["--missing-producer-control"]:
        try:
            report_producers("", "negative-control")
        except ValueError as error:
            require(str(error) == "negative-control: missing engine or layout producer assignments", "wrong refusal")
            print("missing producer assignments rejected")
            return
        raise ValueError("the missing-producer control passed")
    require(len(sys.argv) == 2, "usage: prove-ocr-producer-ownership.py CLI")
    with tempfile.TemporaryDirectory(prefix="ocr-producer-proof-") as directory:
        executed = 0
        for name, sha, size in FIXTURES:
            fixture = Path(directory) / name
            fetch(fixture, sha, size)
            collect(sys.argv[1], fixture)
            executed += 1
    require(executed == 2, "expected two executed fixture exposures")
    print(f"executed_exposures={executed}/2")


if __name__ == "__main__":
    main()

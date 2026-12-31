"""Report source-grid custody decisions for two pinned public OCR inputs."""

import hashlib
import json
import os
import re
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
TRACE_TARGET = "xberg::pdf::ocr::table_association"
LAYOUT_TARGET = "xberg::extractors::pdf::layout_runner"
REFUSALS = (
    "none",
    "unresolved_source_cell",
    "unresolved_holder_cell",
    "split_source_cell_across_rows",
    "non_monotonic_source_row",
    "overlapping_global_column_ranges",
)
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

    report_association(trace, path.name)


def report_association(trace: str, fixture: str) -> None:
    lines = [line for line in trace.splitlines() if TRACE_TARGET in line]
    decisions = Counter()
    overlaps = set()
    ownership = set()
    placement_refusals = set()
    physical = set()
    publication = set()
    shared = set()
    allowed = "|".join(REFUSALS)
    for line in lines:
        if "cell ownership summary" in line:
            evidence = re.search(r"rows=(\d+) words=(\d+) repeat_across_cells=(\d+) unequal_occurrences=(\d+)\b", line)
            if evidence:
                ownership.add(tuple(map(int, evidence.groups())))
        elif "repeated vocabulary refusal" in line:
            placement = re.search(
                r'rows=(\d+) reason="?(invalid_bounds|overlapping_rows|overlapping_columns|unequal_occurrences)"? word_count=(\d+)\b',
                line,
            )
            if placement:
                placement_refusals.add(placement.groups())
        elif "physical split evidence" in line:
            evidence = re.search(
                r"source_index=(\d+) holder_index=(\d+) split=(\d+) disjoint=(\d+) boxed=(\d+) spanning=(\d+) "
                r"layout_grid=(true|false)\b",
                line,
            )
            if evidence:
                physical.add(evidence.groups())
        elif "table publication stage" in line:
            evidence = re.search(
                r'stage="?(page_assignment|document_selection|prebuilt_attachment)"? doc_grids=(\d+) page_grids=(\d+) '
                r"doc_layout=(\d+) doc_engine=(\d+) page_layout=(\d+) page_engine=(\d+)\b",
                line,
            )
            if evidence:
                publication.add(evidence.groups())
        elif "shared owner evidence" in line:
            evidence = re.search(
                rf'source_index=(\d+) holder_index=(\d+) common_owned=(\d+) common_refusal="?({allowed})"? '
                rf"amount_sources=(\d+) amount_source_owned=(\d+) amount_holder_owned=(\d+)\b",
                line,
            )
            if evidence:
                shared.add(evidence.groups())
        elif "table decision" in line:
            decision = re.search(r"\bindex=(\d+) leaves=(true|false)\b", line)
            if decision:
                decisions[decision[2]] += 1
        elif "finer grid candidate" in line:
            pair = re.search(
                rf"source_index=(\d+) holder_index=(\d+) source_layout=(true|false) holder_layout=(true|false) "
                rf"source_rows=(\d+) holder_rows=(\d+) source_words=(\d+) source_owned=(\d+) "
                rf"holder_words=(\d+) holder_owned=(\d+) refusal=\"?({allowed})\"? held=(true|false)\b",
                line,
            )
            if pair and pair[3] != pair[4]:
                overlaps.add(pair.groups())
    for rows, words, repeats, unequal in sorted(ownership):
        print(
            f"ownership rows={rows} words={words} cross_cell_repeat_occurrences={repeats} unequal_occurrences={unequal}"
        )
    for a, b, source_layout, holder_layout, sr, hr, sw, so, hw, ho, refusal, held in sorted(overlaps):
        print(
            f"overlap source={a} holder={b} source_layout={source_layout} holder_layout={holder_layout} "
            f"source_rows={sr} holder_rows={hr} source_words={sw} source_owned={so} "
            f"holder_words={hw} holder_owned={ho} reason={refusal} held={held}"
        )
    pairs = {(row[0], row[1]) for row in overlaps}
    for rows, reason, word_count in sorted(placement_refusals):
        print(f"repeat_placement rows={rows} reason={reason} word_count={word_count}")
    checked = {(row[0], row[1]) for row in shared if int(row[2]) > 0}
    for a, b, common, reason, amount, amount_source, amount_holder in sorted(shared):
        if (a, b) in pairs:
            print(
                f"shared source={a} holder={b} positioned_words={common} reason={reason} "
                f"amount_source_occurrences={amount} amount_source_owned={amount_source} amount_holder_owned={amount_holder}"
            )
    for source, holder, split, disjoint, boxed, spanning, grid in sorted(physical):
        print(
            f"physical_split source={source} holder={holder} split_cells={split} disjoint_holders={disjoint} "
            f"boxed_source_cells={boxed} spanning_source_cells={spanning} layout_grid={grid}"
        )
    for stage, doc_grids, page_grids, doc_layout, doc_engine, page_layout, page_engine in sorted(publication):
        print(
            f"publication stage={stage} doc_grids={doc_grids} page_grids={page_grids} "
            f"doc_layout={doc_layout} doc_engine={doc_engine} page_layout={page_layout} page_engine={page_engine}"
        )
    print(
        f"decision kept={decisions['false']} dropped={decisions['true']} cross_builder_overlaps={len(pairs)} "
        f"repeat_reason_rows={len(placement_refusals)} checked_shared_pairs={len(pairs & checked)}"
    )
    require(
        bool(ownership and decisions and pairs and pairs <= checked), f"{fixture}: incomplete count-only diagnostic"
    )
    require(any(int(row[2]) > 0 for row in physical), f"{fixture}: split-cell geometry was not exercised")
    require(
        {entry[0] for entry in publication} == {"page_assignment", "document_selection", "prebuilt_attachment"},
        f"{fixture}: incomplete table publication stages",
    )


if __name__ == "__main__":
    completed = 0
    with tempfile.TemporaryDirectory(prefix="xberg-ocr-association-") as temporary:
        for name, sha256, size in FIXTURES:
            path = Path(temporary, name)
            try:
                fetch(path, sha256, size)
                collect(sys.argv[1], path)
                completed += 1
            except (ValueError, KeyError, OSError, TypeError, subprocess.TimeoutExpired) as error:
                failure = str(error) if type(error) is ValueError else type(error).__name__
                print(f"failure fixture={name} reason={failure}")
    print(f"executed_exposures={completed}/{len(FIXTURES)}")
    raise SystemExit(completed != len(FIXTURES))

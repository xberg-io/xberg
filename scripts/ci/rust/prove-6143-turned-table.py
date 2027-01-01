"""Check the exact synthetic table payload and report only route and ordering receipts."""

import json
import os
import re
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

TARGET = "xberg::pdf::ocr::turned_table_proof"
FIELDS = {
    "render": ("page", "clamped"),
    "read": ("psm",),
    "whole direct route": (),
    "whole pipeline route": (),
    "primary begin": ("page", "local_correction"),
    "primary end": ("page", "success", "tables", "elements"),
    "orientation begin": ("page",),
    "orientation end": ("page", "success"),
    "selected read": ("page", "success", "tables", "elements", "typed_processed_frame", "same_text_as_primary"),
    "whole read frame": (
        "page",
        "local_correction",
        "backend_known",
        "backend_turn",
        "publication_turn",
        "processed_before_width",
        "processed_before_height",
        "processed_after_width",
        "processed_after_height",
        "render_width",
        "render_height",
        "tables_in_render",
        "tables",
    ),
    "whole publication gate": ("doc", "skipped", "sideways", "table_page_box", "paragraph_raster", "public_page"),
    "sort before": ("title", "note", "table", "titles", "notes", "tables", "relationships"),
    "sort after": ("title", "note", "table", "titles", "notes", "tables", "relationships"),
    # Relation: 0 missing/invalid, 1 outside the table column, 2 above, 3 below, 4 intersecting.
    "sort geometry": ("page", "title_relation", "note_relation", "text_in_points"),
    "direct batch": ("pages",),
}
FIXTURES = (("upright.pdf", 0), ("turned.pdf", 90), ("turned270.pdf", 270))
FORMAT = ("plain", "markdown")


@dataclass(frozen=True)
class Case:
    completed: bool
    output_pass: bool
    order: str
    trace_complete: bool
    one_render_one_attempt: bool


def trace_custody(trace: str, prefix: str) -> tuple[bool, int, int]:
    events = {stage: [] for stage in FIELDS}
    owner = ""
    unknown_reads = 0
    malformed = 0
    for line in trace.splitlines():
        if TARGET + ": " not in line:
            continue
        _, _, event = line.partition(TARGET + ": ")
        for stage, fields in FIELDS.items():
            label = event.split(maxsplit=len(stage.split()))
            if " ".join(label[: len(stage.split())]) != stage:
                continue
            values = {
                name: value for name, value in re.findall(r"\b([a-z_]+)=(\d+|true|false)\b", event) if name in fields
            }
            if values.keys() != set(fields):
                print(f"{prefix} malformed_scalar_stage={stage.replace(' ', '_')}")
                malformed += 1
                break
            events[stage].append(values)
            if stage.endswith(" begin"):
                malformed += bool(owner)
                owner = stage.removesuffix(" begin")
            elif stage.endswith(" end"):
                malformed += owner != stage.removesuffix(" end")
                owner = ""
            if len(events[stage]) <= 8:
                fields_text = " ".join(f"{key}={values[key]}" for key in fields)
                suffix = ""
                if stage == "read":
                    unknown_reads += not owner
                    suffix = f" ordinal={len(events[stage])} purpose={owner or 'unattributed'}"
                print(f"{prefix} stage={stage.replace(' ', '_')}" + (f" {fields_text}" if fields else "") + suffix)
            break

    required_once = (
        "render",
        "whole direct route",
        "primary begin",
        "primary end",
        "selected read",
        "whole read frame",
        "whole publication gate",
        "sort before",
        "sort after",
    )
    trace_complete = (
        not (unknown_reads or malformed or owner)
        and len(events["read"]) in range(1, 9)
        and all(len(events[stage]) == 1 for stage in required_once)
        and not events["whole pipeline route"]
        and not events["direct batch"]
        and len(events["orientation begin"]) == len(events["orientation end"]) <= 1
        and all(row.get("page", "1") == "1" for rows in events.values() for row in rows)
    )
    print(
        f"{prefix} trace_complete={str(trace_complete).lower()} unknown_attempts={unknown_reads} "
        f"malformed_trace={malformed} trace_counts="
        + ",".join(f"{stage.replace(' ', '_')}:{len(rows)}" for stage, rows in events.items())
    )
    return trace_complete, len(events["render"]), len(events["read"])


def check_case(cli: Path, path: Path, angle: int, mode: str, expected: dict) -> Case:
    prefix = f"angle={angle} format={mode}"
    incomplete = Case(False, False, "extraction_failed", False, False)
    try:
        result = subprocess.run(
            [
                cli,
                "extract",
                path,
                "--no-config-discovery",
                "--no-cache",
                "--content-format",
                mode,
                "--format",
                "json",
            ],
            env={**os.environ, "NO_COLOR": "1", "RUST_LOG": f"error,{TARGET}=debug"},
            capture_output=True,
            check=False,
            timeout=120,
        )
    except subprocess.TimeoutExpired:
        print(f"{prefix} cli_timeout=true")
        return incomplete
    if result.returncode:
        print(f"{prefix} cli_exit={result.returncode}")
        return incomplete

    trace, renders, reads = trace_custody(result.stderr.decode(errors="replace"), prefix)
    one_attempt = renders == reads == 1

    try:
        document = json.loads(result.stdout)["result"]
        used_ocr = document["extraction_method"] in {"ocr", "mixed"}
        tables = document["tables"]
        content = [" ".join(line.strip("| ").replace("|", " ").split()) for line in document["content"].splitlines()]
        expected_rows = expected["rows"]
        grid_matches = len(tables) == 1 and tables[0]["cells"] == expected_rows
    except (KeyError, TypeError, ValueError):
        print(f"{prefix} output_envelope_valid=false")
        return incomplete
    targets = [expected["title"], *(" ".join(row) for row in expected_rows), expected["note"]]
    if not all(content.count(target) == 1 for target in targets):
        print(
            f"{prefix} exact_line_hits={sum(content.count(target) == 1 for target in targets)}/{len(targets)} "
            f"tables={len(tables)} grid_matches={str(grid_matches).lower()} ocr={str(used_ocr).lower()}"
        )
        return Case(True, False, "payload_failed", trace, one_attempt)
    title, *rows, note = [content.index(target) for target in targets]
    row_order = rows == sorted(rows)
    order = "".join(label for _, label in sorted(((title, "T"), (rows[0], "B"), (note, "N"))))
    table_between_title_and_note = title < rows[0] <= rows[-1] < note
    payload = used_ocr and grid_matches and row_order
    print(
        f"{prefix} renders={renders} backend_attempts={reads} "
        f"tables={len(tables)} exact_rows={len(rows)} "
        f"grid_matches={str(grid_matches).lower()} rows_in_order={str(row_order).lower()} "
        f"order={order} table_between={str(table_between_title_and_note).lower()} "
        f"ocr={str(used_ocr).lower()}"
    )
    return Case(
        True, payload and table_between_title_and_note, order if payload else "payload_failed", trace, one_attempt
    )


def main(cli: Path, fixture_dir: Path) -> int:
    expected = json.loads((fixture_dir / "expected.json").read_text())
    if not (len(expected["rows"]) == 11 and all(len(row) == 5 for row in expected["rows"])):
        raise SystemExit("fixture oracle requires eleven rows and five columns")
    results = {
        (angle, mode): check_case(cli, fixture_dir / name, angle, mode, expected)
        for mode in FORMAT
        for name, angle in FIXTURES
    }
    completed = sum(case.completed for case in results.values())
    output_passed = sum(case.output_pass for case in results.values())
    trace_complete = sum(case.trace_complete for case in results.values())
    single_attempt = sum(case.one_render_one_attempt for case in results.values())
    known_red = all(
        results[angle, mode].output_pass and results[angle, mode].order == "TBN" for mode in FORMAT for angle in (0, 90)
    ) and all(not results[270, mode].output_pass and results[270, mode].order == "TNB" for mode in FORMAT)
    print(
        f"attempted_cases={len(results)}/6 completed_cases={completed}/6 output_passed={output_passed}/6 "
        f"trace_complete={trace_complete}/6 one_render_one_backend_attempt={single_attempt}/6 "
        f"exact_reporter_output_red={str(known_red).lower()}"
    )
    return int((completed, output_passed, trace_complete, single_attempt) != (6, 6, 6, 6))


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1]), Path(sys.argv[2])))

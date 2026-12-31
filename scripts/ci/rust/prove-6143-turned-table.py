"""Check the exact synthetic table payload and report only route and ordering receipts."""

import json
import os
import re
import subprocess
import sys
from pathlib import Path

TARGET = "xberg::pdf::ocr::turned_table_proof"
FIELDS = {
    "render": ("page", "clamped"),
    "read": (),
    "direct batch": ("pages",),
    "direct read frame": (
        "page",
        "local_correction",
        "had_processed_frame",
        "typed_processed_frame",
        "normalized",
        "correction_written",
    ),
    "publication gate": (
        "page",
        "raster_mapped",
        "paragraphs_mapped",
        "paragraphs_in_points",
        "correction_available",
        "preserve_order",
        "attempted",
        "tables",
    ),
}
FIXTURES = (("upright.pdf", 0), ("turned.pdf", 90), ("turned270.pdf", 270))
FORMAT = ("plain", "markdown")


def trace_custody(trace: str, prefix: str) -> tuple[bool, int, int]:
    events = {stage: [] for stage in FIELDS}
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
                return False, len(events["render"]), len(events["read"])
            events[stage].append(values)
            break

    trace_matched = all(len(rows) == 1 for rows in events.values())
    if not trace_matched:
        print(
            f"{prefix} trace_counts="
            + ",".join(f"{stage.replace(' ', '_')}:{len(rows)}" for stage, rows in events.items())
        )
    for stage, rows in events.items():
        for row in rows[:8]:
            fields = " ".join(f"{key}={row[key]}" for key in FIELDS[stage])
            print(f"{prefix} stage={stage.replace(' ', '_')}" + (f" {fields}" if fields else ""))
    route = trace_matched and (
        events["render"][0]["page"]
        == events["direct read frame"][0]["page"]
        == events["publication gate"][0]["page"]
        == "1"
        and events["direct batch"][0]["pages"] == "1"
    )

    return route, len(events["render"]), len(events["read"])


def check_case(cli: Path, path: Path, angle: int, mode: str, expected: dict) -> tuple[bool, str]:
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
    prefix = f"angle={angle} format={mode}"
    if result.returncode:
        print(f"{prefix} cli_exit={result.returncode}")
        return False, "extraction_failed"

    route, renders, reads = trace_custody(result.stderr.decode(errors="replace"), prefix)

    document = json.loads(result.stdout)["result"]
    used_ocr = document["extraction_method"] in {"ocr", "mixed"}
    tables = document["tables"]
    expected_rows = expected["rows"]
    grid_matches = len(tables) == 1 and tables[0]["cells"] == expected_rows
    content = [" ".join(line.strip("| ").replace("|", " ").split()) for line in document["content"].splitlines()]
    targets = [expected["title"], *(" ".join(row) for row in expected_rows), expected["note"]]
    if not all(content.count(target) == 1 for target in targets):
        print(
            f"{prefix} exact_line_hits={sum(content.count(target) == 1 for target in targets)}/{len(targets)} "
            f"tables={len(tables)} grid_matches={str(grid_matches).lower()} ocr={str(used_ocr).lower()}"
        )
        return False, "payload_failed"
    title, *rows, note = [content.index(target) for target in targets]
    row_order = rows == sorted(rows)
    order = "".join(label for _, label in sorted(((title, "T"), (rows[0], "B"), (note, "N"))))
    table_between_title_and_note = title < rows[0] <= rows[-1] < note
    payload = route and used_ocr and grid_matches and row_order
    print(
        f"{prefix} renders={renders} reads={reads} "
        f"tables={len(tables)} exact_rows={len(rows)} "
        f"grid_matches={str(grid_matches).lower()} rows_in_order={str(row_order).lower()} "
        f"order={order} table_between={str(table_between_title_and_note).lower()} "
        f"ocr={str(used_ocr).lower()} direct_route={str(route).lower()}"
    )
    return payload and table_between_title_and_note, order if payload else "payload_failed"


def main(cli: Path, fixture_dir: Path) -> int:
    expected = json.loads((fixture_dir / "expected.json").read_text())
    if not (len(expected["rows"]) == 11 and all(len(row) == 5 for row in expected["rows"])):
        raise SystemExit("fixture oracle requires eleven rows and five columns")
    results = {}
    for mode in FORMAT:
        for name, angle in FIXTURES:
            results[angle, mode] = check_case(cli, fixture_dir / name, angle, mode, expected)
    passed = sum(passed for passed, _ in results.values())
    known_red = all(results[angle, mode] == (True, "TBN") for mode in FORMAT for angle in (0, 90)) and all(
        results[270, mode] == (False, "TNB") for mode in FORMAT
    )
    print(f"executed_cases={len(results)}/6 passed={passed}/6 exact_reporter_red={str(known_red).lower()}")
    return int(passed != 6)


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1]), Path(sys.argv[2])))

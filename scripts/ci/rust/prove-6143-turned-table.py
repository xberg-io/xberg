"""Check the exact synthetic table payload and report only route and ordering receipts."""

import json
import os
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

FIXTURES = (("upright.pdf", 0), ("turned.pdf", 90), ("turned270.pdf", 270))
FORMAT = ("plain", "markdown")


@dataclass(frozen=True)
class Case:
    completed: bool
    output_pass: bool
    order: str


def check_case(cli: Path, path: Path, angle: int, mode: str, expected: dict) -> Case:
    prefix = f"angle={angle} format={mode}"
    incomplete = Case(False, False, "extraction_failed")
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
            env={**os.environ, "NO_COLOR": "1", "RUST_LOG": "error"},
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

    try:
        document = json.loads(result.stdout)["result"]
        used_ocr = document["extraction_method"] in {"ocr", "mixed"}
        tables = document["tables"]
        content = [
            " ".join(line.strip("| ").replace("|", " ").split())
            for line in document["content"].splitlines()
        ]
        expected_rows = expected["rows"]
        grid_matches = len(tables) == 1 and tables[0]["cells"] == expected_rows
    except (KeyError, TypeError, ValueError):
        print(f"{prefix} output_envelope_valid=false")
        return incomplete
    targets = [
        expected["title"],
        *(" ".join(row) for row in expected_rows),
        expected["note"],
    ]
    if not all(content.count(target) == 1 for target in targets):
        print(
            f"{prefix} exact_line_hits={sum(content.count(target) == 1 for target in targets)}/{len(targets)} "
            f"tables={len(tables)} grid_matches={str(grid_matches).lower()} ocr={str(used_ocr).lower()}"
        )
        return Case(True, False, "payload_failed")
    title, *rows, note = [content.index(target) for target in targets]
    row_order = rows == sorted(rows)
    order = "".join(
        label for _, label in sorted(((title, "T"), (rows[0], "B"), (note, "N")))
    )
    table_between_title_and_note = title < rows[0] <= rows[-1] < note
    payload = used_ocr and grid_matches and row_order
    print(
        f"{prefix} tables={len(tables)} exact_rows={len(rows)} "
        f"grid_matches={str(grid_matches).lower()} rows_in_order={str(row_order).lower()} "
        f"order={order} table_between={str(table_between_title_and_note).lower()} "
        f"ocr={str(used_ocr).lower()}"
    )
    return Case(
        True,
        payload and table_between_title_and_note,
        order if payload else "payload_failed",
    )


def main(cli: Path, fixture_dir: Path) -> int:
    expected = json.loads((fixture_dir / "expected.json").read_text())
    if not (
        len(expected["rows"]) == 11 and all(len(row) == 5 for row in expected["rows"])
    ):
        raise SystemExit("fixture oracle requires eleven rows and five columns")
    results = {
        (angle, mode): check_case(cli, fixture_dir / name, angle, mode, expected)
        for mode in FORMAT
        for name, angle in FIXTURES
    }
    completed = sum(case.completed for case in results.values())
    output_passed = sum(case.output_pass for case in results.values())
    ordered = sum(case.order == "TBN" for case in results.values())
    print(
        f"attempted_cases={len(results)}/6 completed_cases={completed}/6 output_passed={output_passed}/6 order_tbn={ordered}/6"
    )
    return int((len(results), completed, output_passed, ordered) != (6, 6, 6, 6))


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1]), Path(sys.argv[2])))

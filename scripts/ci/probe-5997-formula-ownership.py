"""Local, report-only Markdown receipt for the pinned public Gutenberg p458 PDF."""

import argparse
import hashlib
import json
import os
import re
import subprocess
import unicodedata
from collections import Counter, defaultdict
from pathlib import Path
from typing import Any

FIXTURE_SHA256 = "f073871cd757fe2c2e29b4da24f1d92c42bd3ded897653d39e6f10791a8f90f0"
TABLE_ROW = re.compile(r"(?m)^[ \t]*\|[^\n]*\|[ \t]*$")
DISPLAY_MATH = re.compile(r"(?<!\\)\$\$(.*?)(?<!\\)\$\$", re.DOTALL)
INLINE_MATH = re.compile(r"(?<![\\$])\$([^$\n]+?)(?<!\\)\$(?!\$)")
EXERCISE_31 = re.compile(r"(?m)^[ \t]*(?:\|[ \t]*)?31[.)](?=\s|\|)")
EXERCISE_32 = re.compile(r"(?m)^[ \t]*(?:\|[ \t]*)?32[.)](?=\s|\|)")


def compact(text: str) -> str:
    text = unicodedata.normalize("NFKC", text)
    text = re.sub(r"\\(?:left|right|bigg?|Bigg?)\b", "", text)
    text = re.sub(r"\\infty\b", "∞", text)
    text = text.translate(
        str.maketrans(
            {
                "∫": "int",
                "√": "sqrt",
                "π": "pi",
                "\N{MINUS SIGN}": "-",
                "\N{FRACTION SLASH}": "/",
            }
        )
    )
    return re.sub(r"[\s\\{}$]", "", text).casefold()


# Strict repeat witnesses use the strings quoted in the issue. Row components
# below are only supporting evidence when a table or formula splits those strings.
REPEATED_FORMULA = {
    "exercise33": compact(r"f(\sec\frac{1}{2}x+\tan\frac{1}{2}x)\sqrt{\sin xdx}"),
    "exercise34_second": compact(
        r"\frac{x^{2}dx}{(x^{2}+a^{2})(x^{2}+b^{2})}=\frac{\pi}{2(a+b)}"
    ),
}
COMPONENTS = {
    "exercise33": ("sec", "tan", "sinx"),
    "exercise34_second": ("x2+a2", "x2+b2", "pi", "a+b"),
}
FRAGMENTS_31 = {
    "dx_equals_a": "dx=a",
    "negative_infinity": "-∞",
    "integral": "int",
    "infinity": "∞",
    "two": "2",
}


def count_witnesses(values: list[str]) -> dict[str, object]:
    values = [compact(value) for value in values]
    return {
        "items": len(values),
        "sin_x": sum(value.count("sinx") for value in values),
        **{
            label: {
                "exact": sum(value.count(needle) for value in values),
                "all_components_in_item": sum(
                    all(
                        component in value.replace("^", "")
                        for component in COMPONENTS[label]
                    )
                    for value in values
                ),
            }
            for label, needle in REPEATED_FORMULA.items()
        },
    }


def exercise_31(markdown: str) -> dict[str, object]:
    starts = list(EXERCISE_31.finditer(markdown))
    ends = list(EXERCISE_32.finditer(markdown))
    window_ok = len(starts) == len(ends) == 1 and starts[0].end() < ends[0].start()
    window = markdown[starts[0].end() : ends[0].start()] if window_ok else markdown
    lines = [
        compact(line.strip().strip("|")) for line in window.splitlines() if line.strip()
    ]
    display_rows = [
        compact(row)
        for display in DISPLAY_MATH.findall(window)
        for row in re.split(r"\\\\|\n", display)
        if row.strip()
    ]
    first_rows = sum(
        row.count("int") >= 2 and "=" in row and "sqrt" in row for row in display_rows
    )
    second_rows = sum(
        row.startswith("=") and row.count("int") == 1 and "sqrt" in row
        for row in display_rows
    )
    return {
        "label31_matches": len(starts),
        "label32_matches": len(ends),
        "scope": "exercise31" if window_ok else "whole_page_unattributed",
        "singleton_lines": {
            label: lines.count(fragment) for label, fragment in FRAGMENTS_31.items()
        },
        "display_rows": len(display_rows),
        "first_row_shape": first_rows if window_ok else None,
        "second_row_shape": second_rows if window_ok else None,
        "tex_sized_round_delimiters": len(
            re.findall(r"\\(?:left|right|bigg?|Bigg?)[ \t]*[()]", window)
        )
        if window_ok
        else None,
    }


def markdown_publication(content: str) -> dict[str, object]:
    table_rows = TABLE_ROW.findall(content)
    outside_tables = TABLE_ROW.sub("", content)
    displays = DISPLAY_MATH.findall(outside_tables)
    inlines = INLINE_MATH.findall(DISPLAY_MATH.sub("", outside_tables))
    return {
        "content_sha256": hashlib.sha256(content.encode()).hexdigest(),
        "exercise31": exercise_31(content),
        "all_markdown": count_witnesses([content]),
        "markdown_table_rows": count_witnesses(table_rows),
        "markdown_formulas_outside_tables": count_witnesses(displays + inlines),
    }


def publication(result: dict[str, Any]) -> dict[str, object]:
    tables = result.get("tables", [])
    nodes = result["document"]["nodes"]
    if not nodes:
        raise ValueError("missing structured document")
    grid_rows = [" ".join(row) for table in tables for row in table["cells"]]
    formula_nodes = []
    annotated_math = []
    for node in nodes:
        content_node = node["content"]
        if content_node["node_type"] == "formula":
            formula_nodes.append(content_node["text"])
        for annotation in node.get("annotations", []):
            kind = annotation["kind"]
            if (
                kind.get("annotation_type") == "custom"
                and kind.get("name") == "xberg.math"
            ):
                text = content_node["text"].encode()
                start, end = annotation["start"], annotation["end"]
                if not 0 <= start < end <= len(text):
                    raise ValueError("bad math annotation range")
                annotated_math.append(text[start:end].decode())
    return {
        **markdown_publication(result["content"]),
        "table_shapes": [
            [len(table["cells"]), max(map(len, table["cells"]), default=0)]
            for table in tables
        ],
        "document_table_rows": count_witnesses(grid_rows),
        "structured_table_nodes": sum(
            node["content"]["node_type"] == "table" for node in nodes
        ),
        "structured_formula_nodes": count_witnesses(formula_nodes),
        "structured_math_annotations": count_witnesses(annotated_math),
        "public_formulas": count_witnesses(
            [formula["latex"] for formula in result.get("formulas", [])]
        ),
    }


def native_table_publishers(tables: list[dict], trace: bytes) -> dict[str, object]:
    stages = defaultdict(Counter)
    for origin, digest in re.findall(
        rb"^proof5997 native_table origin=(ruled|tagged|heuristic|retained) sha=([a-f0-9]{64})$",
        trace,
        re.MULTILINE,
    ):
        stages[origin.decode()][digest.decode()] += 1
    published = []
    for table in tables:
        cells = table["cells"]
        encoded = json.dumps(cells, ensure_ascii=False, separators=(",", ":")).encode()
        key = hashlib.sha256(encoded).hexdigest()
        owners = [
            owner
            for owner in ("ruled", "tagged", "heuristic")
            for _ in range(stages[owner][key])
        ]
        intent = (
            "unattributed"
            if not owners
            else owners[0]
            if len(owners) == 1
            else "ambiguous"
        )
        published.append(
            {
                "rows": len(cells),
                "columns": max(map(len, cells), default=0),
                "origin": intent,
                "retained_matches": stages["retained"][key],
                "sin_x": count_witnesses([" ".join(row) for row in cells])["sin_x"],
            }
        )
    return {
        "stage_counts": {
            name: stages[name].total()
            for name in ("ruled", "tagged", "heuristic", "retained")
        },
        "published": published,
    }


def extract(args: argparse.Namespace, label: str, *flags: str) -> tuple[bytes, bytes]:
    command = [
        str(args.cli.resolve()),
        "extract",
        str(args.fixture.resolve()),
        "--no-config-discovery",
        "--no-cache",
        "--content-format",
        "markdown",
        *flags,
    ]
    try:
        process = subprocess.run(
            command,
            capture_output=True,
            check=False,
            timeout=180,
            env={**os.environ, "XBERG_PROOF_5997_NATIVE_TABLES": "1"},
        )
    except (OSError, subprocess.TimeoutExpired):
        raise SystemExit(f"{label}: extraction unavailable or timed out") from None
    if process.returncode:
        raise SystemExit(f"{label}: extraction failed with exit {process.returncode}")
    return process.stdout, process.stderr


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("cli_sha256")
    parser.add_argument("fixture", type=Path)
    args = parser.parse_args()
    for label, path, expected in (
        ("cli", args.cli, args.cli_sha256),
        ("fixture", args.fixture, FIXTURE_SHA256),
    ):
        try:
            with path.open("rb") as handle:
                observed = hashlib.file_digest(handle, "sha256").hexdigest()
        except OSError:
            raise SystemExit(f"{label}: input unavailable") from None
        if observed != expected:
            raise SystemExit(f"{label}: input digest mismatch")
    print(
        json.dumps({"cli_sha256": args.cli_sha256, "fixture_sha256": FIXTURE_SHA256}),
        flush=True,
    )

    text, _ = extract(args, "reporter_text", "--format", "text")
    if not text.strip():
        raise SystemExit("reporter_text: empty extraction")
    text_sha = hashlib.sha256(text).hexdigest()
    print(json.dumps({"leg": "reporter_text", "content_sha256": text_sha}), flush=True)
    rows = {}
    for label, switches, structure in (
        ("reporter_json", (), False),
        ("auto", (), True),
        ("native", ("--ocr-mode", "disabled"), True),
        (
            "native_without_tables",
            ("--ocr-mode", "disabled", "--no-pdf-extract-tables"),
            True,
        ),
    ):
        structure_flags = (
            ("--config-json", '{"include_document_structure":true}')
            if structure
            else ()
        )
        output, stderr = extract(
            args, label, "--format", "json", *switches, *structure_flags
        )
        try:
            result = json.loads(output)["result"]
            content = result["content"]
            method = result["extraction_method"]
            ocr_used = result["metadata"].get("ocr_used", False)
            if (
                result["mime_type"] != "application/pdf"
                or not content.strip()
                or method not in ("native", "mixed", "ocr")
                or type(ocr_used) is not bool
            ):
                raise ValueError("unexpected PDF result")
            receipt = (
                publication(result) if structure else markdown_publication(content)
            )
            rows[label] = {
                "leg": label,
                "method": method,
                "ocr_used": ocr_used,
                **receipt,
            }
            if label in {"native", "native_without_tables"}:
                rows[label]["table_publishers"] = native_table_publishers(
                    result.get("tables", []), stderr
                )
        except (ValueError, KeyError, TypeError, AttributeError):
            raise SystemExit(
                f"{label}: unexpected PDF or structured document envelope"
            ) from None
        print(json.dumps(rows[label]), flush=True)

    auto = rows["auto"]
    native = rows["native"]
    no_tables = rows["native_without_tables"]
    route = {
        "reads": 1 + len(rows),
        "reporter_text_equals_reporter_json": text_sha
        == rows["reporter_json"]["content_sha256"],
        "structured_projection_equals_reporter_text": text_sha
        == auto["content_sha256"],
        "auto_equals_native_markdown": auto["content_sha256"]
        == native["content_sha256"],
        "no_tables_control_empty": not no_tables["table_shapes"]
        and no_tables["structured_table_nodes"] == 0,
    }
    print(json.dumps(route), flush=True)
    if any(row["method"] != "native" or row["ocr_used"] for row in rows.values()):
        raise SystemExit("route: expected four native PDF readings without OCR")
    publishers = native["table_publishers"]
    no_table_publishers = no_tables["table_publishers"]
    if not publishers["stage_counts"]["retained"] or any(
        no_table_publishers["stage_counts"].values()
    ):
        raise SystemExit(
            "control: missing native publication or unexpected disabled-table probe"
        )
    if (
        native["document_table_rows"]["sin_x"] != 2
        or no_tables["document_table_rows"]["sin_x"] != 0
    ):
        raise SystemExit("control: sine witness no longer reproduces on this revision")
    if (
        not route["reporter_text_equals_reporter_json"]
        or not route["no_tables_control_empty"]
    ):
        raise SystemExit(
            "control: reporter projection or table-disable witness differed"
        )


if __name__ == "__main__":
    main()

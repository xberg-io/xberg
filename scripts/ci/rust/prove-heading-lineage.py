"""Verify detached PDF prose and adjacent table behavior without emitting fixture text."""

import argparse
import hashlib
import html
import itertools
import json
import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
# The issue's two 47-word blocks and the unchanged amount-row blocks from its RED receipt.
EXPECTED_PASSAGE = "35ea17a46505f97dab17707e617d8bc30c399e050e05d3b6e54a3f1e728faa5b"
INTERLEAVED_PASSAGE = "7bd4e6c86c2fe481c23813e9e2dd2b8e8c6bc7610c196b4e0fd623144c895b9a"
SECOND_PASSAGE = "80fc7091a5eadd9a4419e527905f44690de6bf057ce9c26cf1a771a5403843ca"
CURRENCY_TABLES = (
    "f918d44bf2e2e5e3f6dabcddf8158a15cea43ca3f31de99e1977577c90caec03",
    "02e410be83793d7a2883de66b9c8f07a83d181541ed77e6a72215be12023b276",
)


def require(condition: bool, message: str) -> None:
    if not condition:
        raise SystemExit(message)


def digest(text: str) -> str:
    return hashlib.sha256(text.encode()).hexdigest()


def token_digests(text: str, width: int) -> list[str]:
    tokens = re.findall(r"\w+", text.casefold())
    return [digest(" ".join(tokens[i : i + width])) for i in range(len(tokens) - width + 1)]


def extract(cli: Path, path: Path, content_format: str, *extra: str) -> dict:
    result = subprocess.run(
        [
            cli,
            "extract",
            path,
            "--no-config-discovery",
            "--no-cache",
            "--content-format",
            content_format,
            "--format",
            "json",
            *extra,
        ],
        cwd=ROOT,
        capture_output=True,
        check=False,
    )
    require(result.returncode == 0, f"Native CLI failed for {path.name}: exit={result.returncode}")
    document = json.loads(result.stdout)["result"]
    stages = set()
    pairs = set()
    for line in result.stderr.decode(errors="replace").splitlines():
        if match := re.fullmatch(r"proof5995 stage=([a-z_]+)(?: [a-z_]+=(?:[0-9]+|true|false))+", line):
            stages.add(match[1])
            if match[1] == "stacked_pair_gate":
                require(line.endswith(" agrees=true"), "Diagnostic row-gate predicates disagree with native decision")
                pairs.add(int(line.split(" pair=", 1)[1].split(" ", 1)[0]))
            print(line)
    require(
        {"final_native_spans", "before_dehyphenation", "after_dehyphenation"} <= stages,
        "Missing native ordering or dehyphenation attribution",
    )
    require(pairs == {0, 1} and "stacked_column_ownership" in stages, "Missing checked row-gate or ownership receipts")
    print(
        f"assembly_hook_entered={int('assembled_paragraph_entered' in stages)} "
        f"assembly_input_fragment_observed={int('assembly' in stages)} "
        f"assembly_output_fragment_observed={int('assembled_paragraph' in stages)}"
    )
    require(document["extraction_method"] == "native", f"Unexpected extraction route for {path.name}")
    return document


def currency_rows(markdown: str) -> list[list[list[str]]]:
    tables = []
    for is_table, block in itertools.groupby(markdown.splitlines(), lambda line: line.strip().startswith("|")):
        if is_table:
            rows = [
                [" ".join(cell.split()) for cell in line.strip().strip("|").split("|")] for line in block if "$" in line
            ]
            if rows:
                tables.append(rows)
    return tables


def federal_proof(cli: Path, fixture: Path) -> None:
    markdown = extract(cli, fixture, "markdown")["content"]
    decoded = html.unescape(markdown)
    heading_forms = {
        "hyphenated": r"\bphysician-administered\b",
        "fused": r"\bphysicianadministered\b",
        "wrapped": r"\bphysician-\s+administered\b",
        "word_end_hyphen": r"\bphysician-(?=\s|$)",
        "standalone_administered": r"(?<!-)\badministered\b",
    }
    heading_counts = {name: len(re.findall(pattern, decoded, re.IGNORECASE)) for name, pattern in heading_forms.items()}
    print(f"federal_heading_forms={json.dumps(heading_counts, sort_keys=True)}")
    windows = token_digests(markdown, 47)
    expected = windows.count(EXPECTED_PASSAGE)
    second = windows.count(SECOND_PASSAGE)
    interleaved = windows.count(INTERLEAVED_PASSAGE)
    require(
        expected == second == 1
        and interleaved == 0
        and windows.index(EXPECTED_PASSAGE) < windows.index(SECOND_PASSAGE),
        f"Column prose witnesses: first={expected}, second={second}, interleaved={interleaved}",
    )
    tables = currency_rows(markdown)
    receipts = [digest(json.dumps(rows, ensure_ascii=False, separators=(",", ":"))) for rows in tables]
    require(
        sorted(receipts) == sorted(CURRENCY_TABLES),
        f"Currency row association changed: {[len(rows) for rows in tables]}",
    )
    print(
        f"federal_expected_prose={expected} interleaved_prose={interleaved} "
        f"federal_second_prose={second} amount_rows={[len(rows) for rows in tables]}"
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("fixture", type=Path)
    args = parser.parse_args()
    federal_proof(args.cli, args.fixture)

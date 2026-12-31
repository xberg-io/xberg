"""Verify native PDF table and prose behavior without emitting fixture text."""

import argparse
import hashlib
import itertools
import json
import re
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
PUBLIC_CORPUS = "https://storage.googleapis.com/xberg-test-documents/objects/"
JAPAN_URL = "https://www.soumu.go.jp/johotsusintokei/whitepaper/ja/r05/pdf/01fuchuu.pdf"
JAPAN_SHA = "97eef6d3ff3c387f987254c9fd1ef1bec00f769041ebba61c3ecf58be9e69c30"
FEDERAL_SHA = "1fa30813f5615e289cc27b23ae717b18b01c68862221b31e23e6cf09b39915f9"
HCBS_SHA = "43c72adcadf87cec364e05851c53f62e64e745f80d3ff158ca12f1b1838c4e57"

RULED_FILTER = "pdf::native::table::ruled_tier_tests"
COLUMN_FILTERS = (
    "three_prose_columns",
    "horizontal_rtl_prose_can_prove_the_middle_column",
    "rotated_or_vertical_tracks_do_not_prove_a_horizontal_three_column_page",
    "crossing_fragments_do_not_make_a_midpoint_split_gh5110",
    "a_three_column_page_with_crossing_middle_column_uses_column_aware",
    "a_centered_crossing_title_keeps_balanced_columns_recognized",
    "table_grid_is_not_prose_column_evidence",
)
REPEATED_HEADER_FILTER = "pdf::native::hierarchy::repeated_header_columns"
REPEATED_HEADER_TESTS = {
    "halves_under_a_repeated_header_are_read_one_after_the_other",
    "only_the_text_flow_reads_the_halves_one_after_the_other",
    "halves_of_one_line_holdings_are_read_one_after_the_other",
    "a_wide_table_with_repeated_column_groups_is_left_alone",
    "only_the_first_repeated_rows_are_tried_as_the_header",
    "halves_whose_headers_differ_are_left_alone",
    "a_line_crossing_the_gutter_below_the_header_keeps_the_page_whole",
}
# The issue's two 47-word blocks and the unchanged amount-row blocks from its RED receipt.
EXPECTED_PASSAGE = "35ea17a46505f97dab17707e617d8bc30c399e050e05d3b6e54a3f1e728faa5b"
INTERLEAVED_PASSAGE = "7bd4e6c86c2fe481c23813e9e2dd2b8e8c6bc7610c196b4e0fd623144c895b9a"
SECOND_PASSAGE_START = "95a7e74dc54b193e31f88f35b3ec4f548c9f05fd8bef40bc545e3559ebb6ca6c"
CURRENCY_TABLES = (
    "f918d44bf2e2e5e3f6dabcddf8158a15cea43ca3f31de99e1977577c90caec03",
    "02e410be83793d7a2883de66b9c8f07a83d181541ed77e6a72215be12023b276",
)
# Two prose starts from the checked-in p15 reference and its existing wrapped-measure ID.
HCBS_PROSE = (
    "c2f03f6ae5a7d9e21783bfec589200fd49a834d6c8ec5c326056c9ec0b4f3ed2",
    "280852ef11163720552dccca410b7ef60a81d822d47c4d693d13fa300f4bc768",
)
HCBS_ROW = "db98f2e3a816947c702156eaa1aca9127f372298f19620028d81e4e4e31c025b"


def require(condition: bool, message: str) -> None:
    if not condition:
        raise SystemExit(message)


def digest(text: str) -> str:
    return hashlib.sha256(text.encode()).hexdigest()


def token_digests(text: str, width: int) -> list[str]:
    tokens = re.findall(r"\w+", text.casefold())
    return [digest(" ".join(tokens[i : i + width])) for i in range(len(tokens) - width + 1)]


def collected_test_binary(artifacts: Path) -> Path:
    records = (json.loads(line) for line in artifacts.read_text().splitlines())
    binaries = {
        Path(record["executable"])
        for record in records
        if record.get("reason") == "compiler-artifact"
        and record.get("executable")
        and record["target"]["name"] == "xberg"
        and Path(record["target"]["src_path"]) == ROOT / "crates/xberg/src/lib.rs"
        and record["profile"]["test"]
    }
    require(len(binaries) == 1, f"Expected one xberg library harness, found {len(binaries)}")
    return binaries.pop()


def unit_tests(artifacts: Path) -> None:
    binary = collected_test_binary(artifacts)
    filters = (RULED_FILTER, *COLUMN_FILTERS, REPEATED_HEADER_FILTER)
    cwd = ROOT / "crates/xberg"
    listed = subprocess.run([binary, "--list", *filters], cwd=cwd, capture_output=True, text=True, check=False)
    names = re.findall(r"^(\S+): test$", listed.stdout, re.MULTILINE)
    ruled = sum(name.startswith(f"{RULED_FILTER}::") for name in names)
    columns = [sum(selector in name for name in names) for selector in COLUMN_FILTERS]
    headers = {name.rsplit("::", 1)[-1] for name in names if name.startswith(f"{REPEATED_HEADER_FILTER}::")}
    expected = 12 + len(COLUMN_FILTERS) + len(REPEATED_HEADER_TESTS)
    require(
        listed.returncode == 0
        and len(names) == expected
        and ruled == 12
        and columns == [1] * len(COLUMN_FILTERS)
        and headers == REPEATED_HEADER_TESTS,
        f"Wrong unit collection: exit={listed.returncode}, tests={len(names)}, ruled={ruled}, "
        f"column={columns}, repeated_headers={sorted(headers)}",
    )
    result = subprocess.run([binary, *filters], cwd=cwd, capture_output=True, text=True, check=False)
    passed = re.findall(r"^test (\S+) \.\.\. ok$", result.stdout, re.MULTILINE)
    require(
        result.returncode == 0 and sorted(passed) == sorted(names),
        f"Unit proof failed: passed={len(passed)}/{expected}",
    )
    print(f"unit_passed={len(passed)} ruled={ruled} column={sum(columns)} repeated_header={len(headers)}", flush=True)


def fetch(path: Path, url: str, expected: str) -> None:
    result = subprocess.run(
        [
            "curl",
            "--fail",
            "--silent",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-time",
            "60",
            "--max-filesize",
            "2000000",
            "--output",
            path,
            url,
        ],
        capture_output=True,
        check=False,
    )
    require(result.returncode == 0, f"Could not fetch public fixture {path.name}: exit={result.returncode}")
    require(hashlib.sha256(path.read_bytes()).hexdigest() == expected, f"Fixture digest mismatch: {path.name}")
    print(f"fixture={path.name} sha256={expected}", flush=True)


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
    require(document["extraction_method"] == "native", f"Unexpected extraction route for {path.name}")
    return document


def japanese_proof(cli: Path, fixture: Path) -> None:
    result = extract(cli, fixture, "plain", "--extract-pages", "--ocr-language", "jpn")
    tables = result["tables"]
    shapes = [(len(table["cells"]), len(table["cells"][0])) for table in tables if table["page_number"] == 1]
    require(
        shapes == [(9, 3), (5, 2)] and len(tables) == 7,
        f"Unexpected native table shapes: {shapes}, total={len(tables)}",
    )
    first_page = next(page for page in result["pages"] if page["page_number"] == 1)
    page_sha = digest(first_page["content"])
    full_sha = digest(result["content"])
    require(page_sha == "0b24ba84714d65a97e26ee3f31676777b484a644a311fd92a72bd11cd3fbae26", "Page-one Plain changed")
    require(
        full_sha == "a32d6daa7bf873390188ad8b8124d9a0781222420b882291b624620da45a5eeb", "Whole-document Plain changed"
    )
    print(
        f"japanese_page_one_shapes={shapes} total={len(tables)} page_plain_sha={page_sha} document_plain_sha={full_sha}"
    )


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
    windows = token_digests(markdown, 47)
    expected, interleaved = windows.count(EXPECTED_PASSAGE), windows.count(INTERLEAVED_PASSAGE)
    require(
        expected == 1 and interleaved == 0, f"Column prose witnesses: expected={expected}, interleaved={interleaved}"
    )
    tables = currency_rows(markdown)
    receipts = [digest(json.dumps(rows, ensure_ascii=False, separators=(",", ":"))) for rows in tables]
    require(
        sorted(receipts) == sorted(CURRENCY_TABLES),
        f"Currency row association changed: {[len(rows) for rows in tables]}",
    )
    second_start = SECOND_PASSAGE_START in token_digests(markdown, 8)
    print(
        f"federal_expected_prose={expected} interleaved_prose={interleaved} "
        f"amount_rows={[len(rows) for rows in tables]} second_passage_start={second_start}"
    )


def hcbs_control(cli: Path, fixture: Path) -> None:
    result = extract(cli, fixture, "markdown", "--no-ocr")
    windows = token_digests(result["content"], 18)
    hits = [windows.count(witness) for witness in HCBS_PROSE]
    require(
        hits == [1, 1] and windows.index(HCBS_PROSE[0]) < windows.index(HCBS_PROSE[1]),
        f"Prior prose control changed: {hits}",
    )
    rows = sum(
        token_digests(row[0], 4)[:1] == [HCBS_ROW]
        for table in result["tables"]
        for row in table["cells"][1:]
        if len(row) > 1 and sum(bool(cell.strip()) for cell in row) > 1
    )
    require(rows >= 1, "Prior HCBS wrapped measure row disappeared")
    print(f"hcbs_prose={hits} wrapped_measure_rows={rows}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("artifacts", type=Path)
    parser.add_argument("cli", type=Path)
    args = parser.parse_args()
    unit_tests(args.artifacts)
    with tempfile.TemporaryDirectory(prefix="xberg-native-pdf-proof-") as temp_dir:
        directory = Path(temp_dir)
        japan = directory / "01fuchuu.pdf"
        federal = directory / "fr-2025-20251-partb-rates-p7.pdf"
        hcbs = directory / "fr-2026-08190-hcbs-p15.pdf"
        fetch(japan, JAPAN_URL, JAPAN_SHA)
        fetch(federal, PUBLIC_CORPUS + FEDERAL_SHA, FEDERAL_SHA)
        fetch(hcbs, PUBLIC_CORPUS + HCBS_SHA, HCBS_SHA)
        japanese_proof(args.cli, japan)
        federal_proof(args.cli, federal)
        hcbs_control(args.cli, hcbs)

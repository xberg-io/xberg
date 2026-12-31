"""Read an OCR snapshot trace and expose only checked fixture and scalar receipts."""

import argparse
import hashlib
import json
import re
import subprocess
from pathlib import Path

MANIFEST = Path("crates/xberg/tests/fixtures/pdf/regression_pages.sha256")
SELECTOR = "regression_pages_match_their_ocr_layout_snapshots"
EXPECTED_PAGES = 341
PRIOR_FAILURES = 64
KIND_PREFIXES = ("crates/xberg/", "crates/xberg-native-pdf/", "vendored/")


def checked_fixture_keys() -> dict[str, str]:
    hashes = {}
    for line in MANIFEST.read_text(encoding="utf-8").splitlines():
        match = re.fullmatch(r"([0-9a-f]{64})  ([A-Za-z0-9._-]+\.pdf)", line)
        if not match:
            raise ValueError("bad fixture manifest row")
        digest, name = match.groups()
        key = hashlib.sha256(name.encode()).hexdigest()
        if key in hashes:
            raise ValueError("duplicate fixture manifest key")
        hashes[key] = digest
    if len(hashes) != 342:
        raise ValueError("unexpected fixture manifest count")
    return hashes


def panic_sites(log: str) -> list[dict[str, str | int]]:
    tree = subprocess.check_output(["git", "ls-files", "-z", "--", "crates", "vendored"]).decode().split("\0")
    approved = {path for path in tree if path.startswith(KIND_PREFIXES) and path.endswith(".rs")}
    sites = []
    for found in re.finditer(r"\bproof5996 panic ([^\r\n]+):([0-9]{1,7}):([0-9]{1,5})$", log, re.MULTILINE):
        path, line, column = found.groups()
        path = path.removeprefix(f"{Path.cwd()}/")
        if path in approved:
            sites.append({"path": path, "line": int(line), "column": int(column)})
        elif re.fullmatch(r"/rustc/[0-9a-f]+/library/[A-Za-z_./]+\.rs", path):
            sites.append({"category": "rust_std"})
        else:
            sites.append({"category": "unapproved_source"})
    return sites


def mismatch_inventory(
    log: str, fixture_keys: dict[str, str], finished: dict[str, str], expected: int | None
) -> tuple[list[dict[str, object]], dict[str, int]]:
    pattern = re.compile(
        r"\bproof5996 mismatch route=(ocr_layout) pdf_sha256=([0-9a-f]{64}) "
        r"category=(whitespace_only|reordered_or_resegmented|changed_nonspace|snapshot_unreadable|extraction_error) "
        r"removed_tokens=([0-9]{1,12}) added_tokens=([0-9]{1,12}) "
        r"removed_scalars=([0-9]{1,12}) added_scalars=([0-9]{1,12})$"
    )
    outcomes = {fixture_keys[key]: outcome for key, outcome in finished.items()}
    if len(outcomes) != len(finished):
        raise ValueError("ambiguous finished fixture digest")
    rows = {}
    counts: dict[str, int] = {}
    for line in log.splitlines():
        if "proof5996 mismatch" not in line:
            continue
        found = pattern.search(line)
        if not found:
            raise ValueError("malformed mismatch row")
        route, digest, category, *counts_text = found.groups()
        outcome = "error" if category == "extraction_error" else "ok"
        if outcomes.get(digest) != outcome or digest in rows:
            raise ValueError("unapproved, duplicate or wrong-outcome mismatch digest")
        removed_tokens, added_tokens, removed_scalars, added_scalars = map(int, counts_text)
        changed = removed_scalars != 0 or added_scalars != 0
        if changed != (category == "changed_nonspace"):
            raise ValueError("mismatch category disagrees with nonspace counts")
        if category in ("snapshot_unreadable", "extraction_error") and (removed_tokens or added_tokens):
            raise ValueError("comparison counts without two readable snapshots")
        rows[digest] = {
            "route": route,
            "pdf_sha256": digest,
            "category": category,
            "removed_tokens": removed_tokens,
            "added_tokens": added_tokens,
            "removed_scalars": removed_scalars,
            "added_scalars": added_scalars,
        }
        counts[category] = counts.get(category, 0) + 1
    if len(rows) != (expected or 0):
        raise ValueError("mismatch inventory does not match the strict comparator count")
    return [rows[key] for key in sorted(rows)], counts


def receipt(log: str, fixture_keys: dict[str, str]) -> dict[str, object]:
    started: set[str] = set()
    finished: dict[str, str] = {}
    for found in re.finditer(
        r"\bproof5996 phase=(read_start|read_finish) key=([0-9a-f]{64})(?: outcome=(ok|error))?$", log, re.MULTILINE
    ):
        phase, key, outcome = found.groups()
        if key not in fixture_keys:
            raise ValueError("unapproved page progress key")
        if phase == "read_start" and key not in started and outcome is None:
            started.add(key)
        elif phase == "read_finish" and key in started and key not in finished and outcome is not None:
            finished[key] = outcome
        else:
            raise ValueError("invalid or duplicate page progress row")
    compared = re.findall(r"\bproof5996 stage=compared pages=([0-9]+) failures=([0-9]+)$", log, re.MULTILINE)
    if compared:
        if len(compared) != 1 or len(started) != EXPECTED_PAGES or len(finished) != EXPECTED_PAGES:
            raise ValueError("completed comparison lacks distinct page receipts")
        compared_pages, comparison_failures = map(int, compared[0])
        if compared_pages != EXPECTED_PAGES or not 0 <= comparison_failures <= compared_pages:
            raise ValueError("completed comparison has unexpected page count")
    else:
        compared_pages, comparison_failures = None, None
    unfinished = started - finished.keys()
    errors = {key for key, outcome in finished.items() if outcome == "error"}
    stages = re.findall(
        r"\bproof5996 stage=(entered|inputs_verified|snapshots_verified)(?: pages=[0-9]+)?$", log, re.MULTILINE
    )
    if stages != ["entered", "inputs_verified", "snapshots_verified"][: len(stages)]:
        raise ValueError("unexpected OCR preflight stage order")
    if started and "snapshots_verified" not in stages:
        raise ValueError("page progress without verified snapshots")
    sites = panic_sites(log)
    mismatches, mismatch_counts = mismatch_inventory(log, fixture_keys, finished, comparison_failures)
    return {
        "selector": SELECTOR,
        "rust_test_collected": [int(n) for n in re.findall(r"^running ([0-9]+) tests?$", log, re.MULTILINE)],
        "compiler_codes": sorted(set(re.findall(r"^error\[(E[0-9]{4})\]:", log, re.MULTILINE)))[:12],
        "stack_overflow": bool(re.search(r"^thread .* has overflowed its stack$", log, re.MULTILINE)),
        "allocator_failure": bool(re.search(r"^memory allocation of [0-9]+ bytes failed$", log, re.MULTILINE)),
        "runtime_abort": "process didn't exit successfully:" in log,
        "stages": stages,
        "pages_started": len(started),
        "pages_finished": len(finished),
        "pages_with_extraction_error": len(errors),
        "unfinished_pdf_sha256": sorted(fixture_keys[key] for key in unfinished)[:8],
        "read_error_pdf_sha256": sorted(fixture_keys[key] for key in errors)[:8],
        "compared_pages": compared_pages,
        "comparison_failures": comparison_failures,
        "panics_observed": len(sites),
        "panic_categories": sorted({str(site.get("category", "repo_source")) for site in sites}),
        "prior_comparison_failures": PRIOR_FAILURES,
        "failure_count_delta": None if comparison_failures is None else comparison_failures - PRIOR_FAILURES,
        "mismatch_counts": mismatch_counts,
        "mismatches": mismatches,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("status", type=int)
    parser.add_argument("log", type=Path)
    parser.add_argument("elapsed", type=int)
    args = parser.parse_args()
    log = args.log.read_text(encoding="utf-8", errors="replace")
    try:
        result = receipt(log, checked_fixture_keys())
    except ValueError as error:
        raise SystemExit(str(error)) from None
    rows = result.pop("mismatches")
    for row in rows:
        print(json.dumps(row), flush=True)
    print(json.dumps({"cargo_exit": args.status, "elapsed_seconds": args.elapsed, **result}), flush=True)
    if result["rust_test_collected"] != [1] or not result["stages"]:
        raise SystemExit("receipt did not observe the selected OCR snapshot test")
    if (
        result["compared_pages"] == EXPECTED_PAGES
        and result["comparison_failures"] != 0
        and (
            args.status != 101
            or not re.search(r"^test result: FAILED\. 0 passed; 1 failed; 0 ignored;", log, re.MULTILINE)
        )
    ):
        raise SystemExit("strict mismatch inventory lacks the selected test's failed final summary")
    if args.status == 0 and (
        result["compared_pages"] != EXPECTED_PAGES
        or result["comparison_failures"] != 0
        or not re.search(r"^test result: ok\. 1 passed; 0 failed; 0 ignored;", log, re.MULTILINE)
    ):
        raise SystemExit("successful exit without one complete green OCR comparison")


if __name__ == "__main__":
    main()

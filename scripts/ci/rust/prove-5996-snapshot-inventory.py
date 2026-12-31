"""Summarize #5996 snapshots with public fixture names and hashes only."""

import argparse
import re
from collections import Counter
from pathlib import Path

MANIFEST = Path("crates/xberg/tests/fixtures/pdf/regression_pages.sha256")
TESTS = {
    "native": ("regression_pages_match_their_markdown_snapshots", 342),
    "ocr": ("regression_pages_match_their_ocr_layout_snapshots", 341),
}
# Triage from #5996. A prior stale label calls for a fresh output review before refresh.
PROTECTED = {
    "native": {
        "arxiv-2302.00681v1-p3",
        "arxiv-2302.00681v1-p5",
        "arxiv-2305.08917v2-p2",
        "arxiv-2405.00399v1-p16",
        "fr-2025-20251-partb-rates-p7",
        "gutenberg-33283-p84",
        "gutenberg-38769-p458",
        "gutenberg-38769-p74",
    },
    "ocr": {
        "arxiv-2302.00681v1-p3",
        "arxiv-2302.00681v1-p5",
        "arxiv-2305.08917v2-p2",
        "arxiv-2403.02163v1-p5",
        "arxiv-2403.02163v1-p7",
        "arxiv-2405.00399v1-p16",
        "fr-2025-20251-partb-rates-p7",
        "gutenberg-33283-p84",
        "gutenberg-38769-p458",
        "gutenberg-38769-p74",
        "synthetic-symbol-bracket-pieces-3685",
    },
}

PRIOR_STALE = {
    "native": {
        "arxiv-2305.08917v2-p12",
        "arxiv-2403.00970v1-p3",
        "arxiv-2403.01153v1-p3",
        "arxiv-2403.01153v1-p4",
        "arxiv-2403.02507v1-p3",
        "arxiv-2405.00569v2-p12",
        "arxiv-2405.00569v2-p9",
        "fr-2025-00737-cmp-p4",
        "gutenberg-38769-p412",
        "gutenberg-38769-p437",
        "gutenberg-38769-p490",
        "irs-p946--2024-p7",
    },
    "ocr": {
        "arxiv-2305.08917v2-p12",
        "arxiv-2403.00970v1-p3",
        "arxiv-2403.01153v1-p2",
        "arxiv-2403.01153v1-p3",
        "arxiv-2403.01153v1-p4",
        "arxiv-2403.01333v1-p5",
        "arxiv-2403.02507v1-p3",
        "arxiv-2403.02894v1-p2",
        "arxiv-2403.02894v1-p4",
        "arxiv-2403.02894v1-p5",
        "arxiv-2405.00569v2-p12",
        "arxiv-2405.00569v2-p21",
        "arxiv-2405.00569v2-p4",
        "arxiv-2405.00569v2-p9",
        "budget-fy1997-historical-tables-p23",
        "budget-fy2012-historical-tables-p355",
        "budget-fy2012-historical-tables-p50",
        "fr-2025-04604-nofa-p5",
        "fr-2026-08190-hcbs-p12",
        "gsa-sf1449-p1",
        "gsa-sf1449-p2",
        "gutenberg-36670-p133",
        "gutenberg-38769-p281",
        "gutenberg-38769-p319",
        "gutenberg-38769-p412",
        "gutenberg-38769-p437",
        "gutenberg-38769-p490",
        "irs-f1040--2024-p2",
        "irs-f4562--2024-p1",
        "irs-f8829--2024-p1",
        "irs-f941--2024-p3",
        "irs-fw9--2024-p4",
        "irs-p946--2024-p4",
        "nasa-naca-report-1135-p25",
        "nasa-naca-report-1135-p40",
        "nist-fips-197-upd1-p31",
        "nist-sp800-22r1a-p126",
        "nist-sp800-22r1a-p17",
        "nist-sp800-22r1a-p34",
        "nist-sp800-22r1a-p64",
        "nist-sp800-22r1a-p74",
        "nist-sp811-2008-p34",
        "nist-sp811-2008-p7",
        "plos-journal.pcbi.1010783-p11",
        "plos-journal.pcbi.1010783-p15",
        "plos-journal.pcbi.1012696-p8",
        "synthetic-display-math-escapes-3705",
        "synthetic-low-confidence-retry-3667",
        "treasury-frusg-fy2025-p66",
        "treasury-frusg-fy2025-p67",
        "usgs-dr1160-p14",
        "usgs-dr1160-p25",
        "usgs-mcs2024-copper-p2",
        "usgs-ofr20221090-p26",
    },
}


def manifest_entries() -> dict[str, str]:
    entries = {}
    for line in MANIFEST.read_text(encoding="utf-8").splitlines():
        digest, name = line.split()
        if name in entries or not re.fullmatch(r"[0-9a-f]{64}", digest):
            raise ValueError(f"invalid or repeated manifest entry: {name}")
        entries[name] = digest
    if len(entries) != TESTS["native"][1]:
        raise ValueError(f"found {len(entries)} pinned PDFs")
    for route in TESTS:
        names = {name.removesuffix(".pdf") for name in entries}
        if PROTECTED[route] & PRIOR_STALE[route] or not (PROTECTED[route] | PRIOR_STALE[route]) <= names:
            raise ValueError(f"invalid prior triage entries for the {route} route")
    return entries


def diagnose(route: str, exit_code: int, elapsed: int, selector: str, log: str) -> None:
    collections = re.findall(r"^running ([0-9]+) tests?$", log, re.MULTILINE)
    outcomes = re.findall(rf"^test {re.escape(selector)} \.\.\. (ok|FAILED|ignored)(?:,.*)?$", log, re.MULTILINE)
    codes = sorted(set(re.findall(r"^error\[(E[0-9]{4})\]:", log, re.MULTILINE)))
    signals = sorted(
        set(re.findall(r"^.*process didn't exit successfully: .*\(signal: ([0-9]{1,2}),", log, re.MULTILINE))
    )
    categories = {
        "compile": r"^error: could not compile ",
        "link": r"^error: linking with ",
        "test_panic": rf"^thread '{re.escape(selector)}' .*panicked at ",
        "stack_overflow": r"^thread .* has overflowed its stack$",
        "allocator": r"^memory allocation of [0-9]+ bytes failed$",
        "disk_full": r"^error: .*No space left on device",
        "execution_failure": r"^error: test failed,",
        "abnormal_exit": r"^.*process didn't exit successfully:",
    }
    recognized = [label for label, pattern in categories.items() if re.search(pattern, log, re.MULTILINE)]
    print(
        f"route={route} selector={selector} cargo_exit={exit_code} elapsed_s={elapsed} "
        f"collected={','.join(collections[:3]) or '-'} outcome={','.join(outcomes[:3]) or '-'} "
        f"compiler_codes={','.join(codes[:12]) or '-'} signals={','.join(signals[:8]) or '-'} "
        f"recognized={','.join(recognized) or '-'}",
        flush=True,
    )


def inventory(route: str, exit_code: int, log_path: Path, elapsed: int, manifest: dict[str, str]) -> bool:
    selector, expected = TESTS[route]
    log = log_path.read_text(encoding="utf-8", errors="replace")
    diagnose(route, exit_code, elapsed, selector, log)
    if f"test {selector} ... ok" in log and exit_code == 0:
        if not re.search(r"^test result: ok\. 1 passed; 0 failed; 0 ignored;", log, re.MULTILINE):
            raise ValueError(f"{route} did not run exactly one snapshot test")
        print(f"route={route} collected=1 verified_pages={expected} failed_pages=0", flush=True)
        return True
    if exit_code != 101 or f"test {selector} ... FAILED" not in log:
        raise ValueError(f"{route} did not complete its snapshot comparison (cargo status {exit_code})")
    if not re.search(r"^test result: FAILED\. 0 passed; 1 failed; 0 ignored;", log, re.MULTILINE):
        raise ValueError(f"{route} ran an unexpected number of snapshot tests")
    match = re.search(
        r"^(\d+) of (\d+) regression pages failed:\nSnapshot failure inventory:\n(.*?)\nSnapshot failure details:",
        log,
        re.MULTILINE | re.DOTALL,
    )
    if not match or int(match[2]) != expected:
        raise ValueError(f"{route} did not report the complete {expected}-page inventory")
    count = int(match[1])
    seen = set()
    states: Counter[str] = Counter()
    for line in match[3].splitlines():
        row = re.fullmatch(r"  ([A-Za-z0-9._-]+\.pdf): (.+); pdf_sha256=([0-9a-f]{64})", line)
        if not row or manifest.get(row[1]) != row[3] or row[1] in seen:
            raise ValueError(f"{route} has an invalid or repeated inventory row")
        seen.add(row[1])
        stem = row[1].removesuffix(".pdf")
        hashes = re.fullmatch(
            r"snapshot mismatch; expected_sha256=([0-9a-f]{64}); actual_sha256=([0-9a-f]{64})", row[2]
        )
        state = "unclassified"
        if stem in PROTECTED[route]:
            state = "protected"
        elif stem in PRIOR_STALE[route]:
            state = "previously_stale"
        if not hashes:
            state = "read_error"
        states[state] += 1
        expected_hash, actual_hash = hashes.groups() if hashes else ("-", "-")
        print(
            f"route={route} page={row[1]} triage={state} pdf_sha256={row[3]} expected={expected_hash} actual={actual_hash}"
        )
    if len(seen) != count or not 1 <= count <= expected:
        raise ValueError(f"{route} recorded {len(seen)} rows and announced {count}")
    print(f"route={route} collected=1 verified_pages={expected} failed_pages={count} states={dict(states)}", flush=True)
    return False


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("native_exit", type=int)
    parser.add_argument("native_log", type=Path)
    parser.add_argument("ocr_exit", type=int)
    parser.add_argument("ocr_log", type=Path)
    parser.add_argument("--native-elapsed", type=int, default=0)
    parser.add_argument("--ocr-elapsed", type=int, default=0)
    args = parser.parse_args()
    manifest = manifest_entries()
    passed = 0
    for route, status, log, elapsed in (
        ("native", args.native_exit, args.native_log, args.native_elapsed),
        ("ocr", args.ocr_exit, args.ocr_log, args.ocr_elapsed),
    ):
        try:
            passed += inventory(route, status, log, elapsed, manifest)
        except (OSError, ValueError) as error:
            print(f"route={route} inventory_unavailable={error}", flush=True)
    if passed != len(TESTS):
        raise SystemExit("Page snapshot acceptance is incomplete. See the route receipts above.")


if __name__ == "__main__":
    main()

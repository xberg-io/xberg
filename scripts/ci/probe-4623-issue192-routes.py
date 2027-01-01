"""Run four native CLI publications on the pinned public issue-192 PDF."""
from collections import Counter
import hashlib
import itertools
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

BASE = "d3f95fbfb0ce02035e70417b4ecd24b9159adebb"
FIXTURE_SHA = "705af4b4e52a68d4d574216618a7d037001d9fbd1b7fa5a75aba25c903e230d9"
PATCH_SHA = "3b4650f041579b00d16ba474a9ce5d156564bcbf9d5d4b8e5cce6257dde59683"
CONFIG_SHA = "5067713e6e463d4d2717dc0fffc858f8d32965ff646cd3522a70efca884a4d45"


def digest(data):
    return hashlib.sha256(data).hexdigest()


def require(condition, reason):
    if not condition:
        raise SystemExit(reason)


def main():
    require(len(sys.argv) == 6, "proof4623 status=invalid_arguments")
    checkout, binary, fixture, oracle = [Path(arg).resolve() for arg in sys.argv[1:5]]
    expected_binary = sys.argv[5]
    head = subprocess.run(
        ["git", "-C", str(checkout), "rev-parse", "HEAD"], capture_output=True, check=True, text=True
    ).stdout.strip()
    require(head == BASE, "proof4623 status=wrong_source")
    require(digest(binary.read_bytes()) == expected_binary, "proof4623 status=wrong_binary")
    public_pdf = fixture.read_bytes()
    require(len(public_pdf) == 169520 and digest(public_pdf) == FIXTURE_SHA, "proof4623 status=wrong_fixture")
    patch = oracle.read_bytes()
    require(digest(patch) == PATCH_SHA, "proof4623 status=wrong_oracle")
    targets = re.findall(rb'^\+const EXPECTED_WORDS: \[&str; 2\] = \["([A-Za-z]+)", "([A-Za-z]+)"\];$', patch, re.M)
    require(len(targets) == 1, "proof4623 status=wrong_oracle_shape")
    words = [token.decode() for token in targets[0]]
    config = checkout / "scripts/ci/corpus-baseline/config.json"
    require(digest(config.read_bytes()) == CONFIG_SHA, "proof4623 status=wrong_config")
    print(f"proof4623 source={head} binary_sha256={expected_binary} fixture_sha256={FIXTURE_SHA}")
    completed = 0
    qualified = 0
    with tempfile.TemporaryDirectory(prefix="4623-issue192-cli-") as scratch:
        scratch = Path(scratch)
        pdf = scratch / "issue-192-example.pdf"
        pdf.write_bytes(public_pdf)
        for fmt, tables in itertools.product(("plain", "markdown"), (False, True)):
            label = f"{fmt}_{'tables_on' if tables else 'tables_off'}"
            cache = scratch / label
            cache.mkdir()
            try:
                run = subprocess.run(
                    [
                        str(binary), "extract", str(pdf), "--config", str(config), "--format", "json",
                        "--content-format", fmt, "--no-ocr", "--no-cache",
                        "--pdf-extract-tables" if tables else "--no-pdf-extract-tables",
                    ],
                    capture_output=True, timeout=90,
                    env={**os.environ, "XBERG_CACHE_DIR": str(cache), "XBERG_OFFLINE": "1", "HF_HUB_OFFLINE": "1"},
                )
            except subprocess.TimeoutExpired:
                print(f"proof4623 case={label} status=timeout")
                continue
            if run.returncode:
                print(f"proof4623 case={label} status=cli_exit exit={run.returncode}")
                continue
            try:
                result = json.loads(run.stdout)["result"]
                content = result["content"]
                table_count = len(result.get("tables", []))
                counts = Counter(token for token in re.split(r"[^\w]+|_", content) if token)
            except (KeyError, TypeError, ValueError):
                print(f"proof4623 case={label} status=invalid_json")
                continue
            completed += 1
            native = result.get("extraction_method") == "native"
            hits = [counts[word] for word in words]
            text_bytes = content.encode()
            split_counts = [
                sum(
                    len(re.findall(rf"(?<!\w){word[:i]}[^\S\r\n]+{word[i:]}(?!\w)", content))
                    for i in range(1, len(word))
                )
                for word in words
            ]
            case_passed = native and all(hits) and (tables or table_count == 0)
            qualified += int(case_passed)
            print(
                f"proof4623 case={label} status=complete native={int(native)} tables={table_count} "
                f"bytes={len(text_bytes)} sha256={digest(text_bytes)} tokens={sum(counts.values())} "
                f"whole={hits[0]},{hits[1]} split_inline={split_counts[0]},{split_counts[1]} "
                f"qualified={int(case_passed)}"
            )
    print(f"proof4623 completed={completed} qualified={qualified}")
    return 0 if qualified == 4 else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, subprocess.SubprocessError, UnicodeError):
        sys.exit("proof4623 status=setup_failure")

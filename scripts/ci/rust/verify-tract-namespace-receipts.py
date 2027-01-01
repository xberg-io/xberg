"""Require a passing test in each provisioned no-ORT namespace."""

import argparse
import re
from collections import Counter
from pathlib import Path

REQUIRED = ("sceptre_ocr", "doc_orientation", "layout", "paddle_ocr")
PASSED = re.compile(r"test ([A-Za-z0-9_]+)::\S+(?: - should panic)? \.\.\. ok")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    args = parser.parse_args()
    passed: Counter[str] = Counter()
    with args.log.open(encoding="utf-8", errors="replace") as log:
        for line in log:
            if match := PASSED.fullmatch(line.rstrip("\r\n")):
                passed[match[1]] += 1
    missing = [namespace for namespace in REQUIRED if not passed[namespace]]
    if missing:
        parser.exit(1, f"no-ORT namespaces without a passing test: {', '.join(missing)}\n")
    print("no-ORT passed by namespace:", ", ".join(f"{namespace}={passed[namespace]}" for namespace in REQUIRED))


if __name__ == "__main__":
    main()

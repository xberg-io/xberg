#!/usr/bin/env python3
"""Check and summarize the managed Xberg assembly's Cobertura report."""

import os
from pathlib import Path
import sys
import xml.etree.ElementTree as ET


def main():
    reports = sorted(Path(sys.argv[1]).rglob("*.cobertura.xml"))
    if len(reports) != 1:
        raise SystemExit(f"Expected one C# coverage report, found {len(reports)}")
    coverage = ET.parse(reports[0]).getroot()
    covered = int(coverage.attrib["lines-covered"])
    total = int(coverage.attrib["lines-valid"])
    classes = coverage.findall(".//class")
    if not (0 < covered <= total) or not any(c.get("name", "").startswith("Xberg.") for c in classes):
        raise SystemExit("C# coverage must contain executed lines in the Xberg managed binding")
    summary = (
        f"### C# binding E2E coverage\n\n"
        f"Managed line coverage: **{100 * covered / total:.2f}%** ({covered}/{total}).\n\n"
        "Scope: the Xberg managed assembly; native Rust code and the E2E test assembly are excluded.\n"
    )
    print(summary)
    if path := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(path, "a", encoding="utf-8") as output:
            output.write(summary)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Verify that the PHP E2E suite exercised the shipped facade."""

import sys
import xml.etree.ElementTree as ET
from pathlib import Path

report, expected = map(Path, sys.argv[1:])
files = ET.parse(report).findall(".//file")  # noqa: S314 - local PHPUnit-generated coverage report
if len(files) != 1 or Path(files[0].attrib["name"]).resolve() != expected.resolve():
    sys.exit("PHP coverage must contain exactly the shipped Xberg.php facade")

lines = files[0].findall("line")
if not any(line.get("type") == "stmt" and int(line.get("count", "0")) > 0 for line in lines):
    sys.exit("PHP coverage contains no executed facade statements")
if not any(
    line.get("type") == "method" and line.get("name") == "extract" and int(line.get("count", "0")) > 0 for line in lines
):
    sys.exit("PHP coverage did not execute Xberg::extract")
print("PHP coverage includes executed Xberg::extract and facade statements")

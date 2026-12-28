#!/usr/bin/env python3
"""Summarize SwiftPM's LLVM coverage for the managed Xberg targets."""

import json
import sys
from pathlib import Path


def main() -> None:
    report, output = map(Path, sys.argv[1:])
    repo = Path(__file__).resolve().parents[2]
    sources = repo / "packages/swift/Sources"
    roots = [(sources / name).resolve() for name in ("Xberg", "RustBridge")]
    files: dict[str, dict[str, int]] = {}

    for group in json.loads(report.read_text(encoding="utf-8"))["data"]:
        for entry in group["files"]:
            source = Path(entry["filename"]).resolve()
            if source.suffix == ".swift" and any(source.is_relative_to(root) for root in roots):
                name = str(source.relative_to(repo))
                if name in files:
                    raise SystemExit(f"Duplicate managed Swift coverage record for {name}")
                lines = entry["summary"]["lines"]
                files[name] = {"covered": lines["covered"], "total": lines["count"]}

    covered = sum(lines["covered"] for lines in files.values())
    total = sum(lines["total"] for lines in files.values())
    if not 0 < covered <= total:
        raise SystemExit("SwiftPM reported no executed managed Xberg lines")

    output.write_text(
        json.dumps({"lines": {"covered": covered, "total": total}, "files": files}, sort_keys=True, indent=2) + "\n",
        encoding="utf-8",
    )
    print("### Swift managed binding coverage\n")
    print(f"Swift wrapper line coverage: **{covered / total:.1%}** ({covered}/{total}).\n")
    print("Scope: SwiftPM-reported Swift files in the Xberg and RustBridge targets. Native C and Rust are excluded.")


if __name__ == "__main__":
    main()

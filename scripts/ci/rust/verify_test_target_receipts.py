"""Match every selected Rust integration target to its Cargo execution receipt."""

from __future__ import annotations

import argparse
import json
import re
import sys
from dataclasses import asdict, dataclass
from pathlib import Path

RUNNING = re.compile(r"^\s*Running (.+?) \(.+\)\s*$")
RESULT = re.compile(
    r"^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; "
    r"(\d+) measured; (\d+) filtered out; finished in .+$"
)


class ReceiptError(ValueError):
    """The Cargo log does not account for exactly the selected test targets."""


@dataclass(frozen=True)
class TargetReceipt:
    name: str
    source: str


@dataclass(frozen=True)
class Receipt:
    selected_targets: int
    observed_targets: int
    passed: int
    failed: int
    ignored: int
    measured: int

    @property
    def executed_cases(self) -> int:
        return self.passed + self.failed + self.measured


def load_target_sources(path: Path) -> dict[str, str]:
    sources: dict[str, str] = {}
    for line_number, line in enumerate(path.read_text().splitlines(), 1):
        fields = line.split("\t")
        if len(fields) != 3 or not all(fields):
            raise ReceiptError(f"invalid Cargo target metadata at line {line_number}")
        name, source_path, manifest_path = fields
        source = Path(source_path)
        manifest_dir = Path(manifest_path).parent
        try:
            relative_source = source.relative_to(manifest_dir).as_posix()
        except ValueError as exc:
            raise ReceiptError(f"test target source is outside its crate: {name}") from exc
        if name in sources:
            raise ReceiptError(f"duplicate Cargo test target metadata: {name}")
        sources[name] = relative_source
    if not sources:
        raise ReceiptError("Cargo metadata contains no xberg integration-test targets")
    return sources


def load_expected_targets(path: Path, sources: dict[str, str]) -> list[TargetReceipt]:
    names = path.read_text().splitlines()
    if not names or any(not name for name in names):
        raise ReceiptError("selected integration-test target list is empty or malformed")
    if len(names) != len(set(names)):
        raise ReceiptError("selected integration-test target list contains duplicates")
    unknown = [name for name in names if name not in sources]
    if unknown:
        raise ReceiptError(f"selected target is absent from Cargo metadata: {unknown[0]}")
    return [TargetReceipt(name, sources[name]) for name in names]


def source_matches(running_source: str, expected_source: str) -> bool:
    normalized = running_source.replace("\\", "/")
    return normalized == expected_source or normalized.endswith(f"/{expected_source}")


def parse_receipts(expected: list[TargetReceipt], lines: list[str]) -> Receipt:
    if not expected:
        raise ReceiptError("selected integration-test target list is empty")
    if len({target.name for target in expected}) != len(expected):
        raise ReceiptError("selected integration-test target list contains duplicates")
    if len({target.source for target in expected}) != len(expected):
        raise ReceiptError("multiple selected targets share a source path")

    running_target: TargetReceipt | None = None
    observed: set[str] = set()
    counts = {"passed": 0, "failed": 0, "ignored": 0, "measured": 0}
    by_source = {target.source: target for target in expected}

    for line_number, line in enumerate(lines, 1):
        running = RUNNING.match(line)
        if running:
            if running_target is not None:
                raise ReceiptError(f"Cargo started another target before completing {running_target.name}")
            matches = [target for source, target in by_source.items() if source_matches(running[1], source)]
            if len(matches) != 1:
                raise ReceiptError(f"unmatched or ambiguous Cargo Running marker at line {line_number}")
            running_target = matches[0]
            if running_target.name in observed:
                raise ReceiptError(f"duplicate Cargo Running marker for {running_target.name}")
            continue

        result = RESULT.match(line)
        if result:
            if running_target is None:
                raise ReceiptError(f"Cargo result summary has no preceding Running marker at line {line_number}")
            state, passed, failed, ignored, measured, _filtered = result.groups()
            if running_target.name in observed:
                raise ReceiptError(f"duplicate Cargo result summary for {running_target.name}")
            if state == "ok" and int(failed) != 0:
                raise ReceiptError(f"Cargo result summary contradicts its status for {running_target.name}")
            for key, value in zip(counts, (passed, failed, ignored, measured), strict=True):
                counts[key] += int(value)
            observed.add(running_target.name)
            running_target = None

    if running_target is not None:
        raise ReceiptError(f"Cargo did not complete a result summary for {running_target.name}")
    missing = sorted({target.name for target in expected} - observed)
    if missing:
        raise ReceiptError(f"Cargo did not produce a result summary for {missing[0]}")
    return Receipt(len(expected), len(observed), **counts)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target-metadata", type=Path, required=True)
    parser.add_argument("--selected-targets", type=Path, required=True)
    parser.add_argument("--cargo-log", type=Path, required=True)
    args = parser.parse_args()
    try:
        sources = load_target_sources(args.target_metadata)
        expected = load_expected_targets(args.selected_targets, sources)
        log = args.cargo_log.read_text(encoding="utf-8", errors="replace")
        receipt = parse_receipts(expected, log.splitlines())
    except (OSError, ReceiptError) as exc:
        print(f"::error::{exc}", file=sys.stderr)
        return 1
    print(json.dumps(asdict(receipt) | {"executed_cases": receipt.executed_cases}, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

"""Compare paired ARM shard receipts without publishing raw test output."""

import argparse
import json
import os
import re
from collections import Counter
from pathlib import Path

HOSTED_FEATURE_NOTICE = "Linux aarch64: using full-no-candle (full pulls candle -> gemm-f16 needs fullfp16)"
SHARDS = {"0": "lib", "1": "workspace"}
RUNNING = re.compile(r"^\s*Running (?:.*?[`(])[^`(\s]*/([\w-]+)-[0-9a-f]{12,}(?=[` )])")
TEST_FAILED = re.compile(r"^test ([\w:\-]+) \.\.\. FAILED$")
RESULT = re.compile(r"^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;")
BUILD_ERROR = re.compile(r"^\s*error(?:\[E\d+\]|: (?:could not compile|linking with|failed to run custom build))")


def collect(args: argparse.Namespace) -> None:
    selected = set(args.selected.read_text().splitlines())
    report = re.sub(r"\x1b\[[0-9;]*m", "", args.log.read_text(encoding="utf-8", errors="replace"))
    # The wrapper repeats failed tests and the prior tail after the real invocation exits. ~keep
    report = report.split("\n=== Test execution failed ===\n", 1)[0]
    shard = args.shard
    phase = "lib" if shard == "0" else "integration"
    executables: dict[tuple[str, str], tuple[int, int, int]] = {}
    failures: set[tuple[str, str, str]] = set()
    current = None
    capture_names = False
    for line in report.splitlines():
        if line.startswith("disk after lib+benches:"):
            phase = "integration"
            current = None
        elif line.startswith("=== cargo test --workspace (all features, excluding xberg) ==="):
            phase = "workspace"
            current = None
        elif target := RUNNING.match(line):
            current = (phase, target[1])
            capture_names = True
        elif current is not None:
            if line == "failures:":
                capture_names = False
            if capture_names and (failure := TEST_FAILED.match(line)):
                failures.add((*current, failure[1]))
            if result := RESULT.match(line):
                executables[current] = tuple(map(int, result.groups()))
    integration = {target: counts for (stage, target), counts in executables.items() if stage == "integration"}
    phase_passed: Counter[str] = Counter()
    for (stage, _), (passed, _, _) in executables.items():
        phase_passed[stage] += passed
    coverage = re.findall(rf"^xberg integration-test targets in shard {shard}/2: (\d+)$", report, flags=re.MULTILINE)
    reported = re.findall(
        rf"^xberg integration-test cases passed in shard {shard}/2: (\d+)$", report, flags=re.MULTILINE
    )
    counts = {name: integration[name] for name in sorted(selected & integration.keys())}
    receipt = {
        "variant": args.variant,
        "shard": shard,
        "source": args.source,
        "status": args.status,
        "arm_profile": HOSTED_FEATURE_NOTICE in report,
        "selected": sorted(selected),
        "declared_count": list(map(int, coverage)),
        "candidate_pass_receipt": list(map(int, reported)),
        "integration": counts,
        "phase_passed": dict(phase_passed),
        "build_errors": sum(bool(BUILD_ERROR.match(line)) for line in report.splitlines()),
        "failures": sorted("/".join(identity) for identity in failures),
    }
    args.out.write_text(json.dumps(receipt, indent=2) + "\n")
    print_receipt(receipt)


def print_receipt(receipt: dict) -> None:
    print(
        f"ARM {receipt['variant']} shard={receipt['shard']} source={receipt['source']} status={receipt['status']} "
        f"selected={len(receipt['selected'])} executed={len(receipt['integration'])} "
        f"integration_passes={sum(counts[0] for counts in receipt['integration'].values())} "
        f"phase_passed={receipt['phase_passed']} build_errors={receipt['build_errors']}"
    )
    for failure in receipt["failures"]:
        print(f"failed {receipt['variant']} shard={receipt['shard']} {failure}")


def compare(args: argparse.Namespace) -> None:
    receipts = [json.loads(path.read_text()) for path in sorted(args.directory.rglob("*.json"))]
    indexed = {(receipt["variant"], receipt["shard"]): receipt for receipt in receipts}
    expected = {(variant, shard) for variant in ("baseline", "candidate") for shard in SHARDS}
    if len(receipts) != 4 or indexed.keys() != expected:
        raise SystemExit(f"Expected four ARM receipts, found {len(receipts)} with keys={sorted(indexed)}")
    problems = []
    for shard, secondary in SHARDS.items():
        baseline, candidate = [indexed[variant, shard] for variant in ("baseline", "candidate")]
        for receipt in (baseline, candidate):
            print_receipt(receipt)
            complete = (
                receipt["source"] == os.environ["BASELINE" if receipt["variant"] == "baseline" else "GITHUB_SHA"]
                and receipt["arm_profile"]
                and receipt["selected"]
                and receipt["declared_count"] == [len(receipt["selected"])]
                and receipt["selected"] == sorted(receipt["integration"])
                and receipt["phase_passed"].get(secondary, 0) > 0
                and sum(counts[0] for counts in receipt["integration"].values()) > 0
                and receipt["build_errors"] == 0
                and (receipt["status"] == 0 or bool(receipt["failures"]))
            )
            if not complete:
                problems.append(f"{receipt['variant']} shard {shard} did not complete comparable coverage")
        if baseline["selected"] != candidate["selected"]:
            problems.append(f"shard {shard} changed integration selection")
        after = candidate["integration"]
        lost = [
            target
            for target, counts in baseline["integration"].items()
            if sum(after.get(target, [])[:2]) < sum(counts[:2])
        ]
        if lost:
            problems.append(f"shard {shard} ran fewer cases in {lost}")
        if sorted(set(candidate["failures"]) - set(baseline["failures"])):
            problems.append(f"shard {shard} has candidate-only named failures")
        if candidate["status"] != 0 and baseline["status"] == 0:
            problems.append(f"shard {shard} regressed the test command exit status")
        passed_in_successful_suites = sum(counts[0] for counts in after.values() if counts[1] == 0)
        if candidate["candidate_pass_receipt"] != [passed_in_successful_suites] or passed_in_successful_suites == 0:
            problems.append(f"shard {shard} lacks the candidate's actual passing-suite receipt")
    if problems:
        raise SystemExit("\n".join(problems))
    green = sum(receipt["status"] == 0 for receipt in receipts)
    print(f"ARM comparison complete: 4/4 paired test steps, {green}/4 test commands exited zero")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    trace = commands.add_parser("collect")
    trace.add_argument("--variant", choices=("baseline", "candidate"), required=True)
    trace.add_argument("--shard", choices=tuple(SHARDS), required=True)
    trace.add_argument("--source", required=True)
    trace.add_argument("--status", type=int, required=True)
    trace.add_argument("--selected", type=Path, required=True)
    trace.add_argument("--log", type=Path, required=True)
    trace.add_argument("--out", type=Path, required=True)
    result = commands.add_parser("compare")
    result.add_argument("directory", type=Path)
    args = parser.parse_args()
    (collect if args.command == "collect" else compare)(args)


if __name__ == "__main__":
    main()

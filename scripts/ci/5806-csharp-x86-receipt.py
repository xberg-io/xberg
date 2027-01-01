"""Validate the safe scalar receipts for the #5806/#6132 x86 C# E2E proof."""

import argparse
import hashlib
import xml.etree.ElementTree as ET
from pathlib import Path

TARGET = "x86_64-unknown-linux-gnu"
TEST_SOURCE_BLOB = "72a6af303fd185d02cdd6a22dbb29c8bb3033c93"
EXPECTED_TESTS = (
    "Test_ApiClassifyChunksOwned",
    "Test_ApiMapUrlSitemap",
    "Test_ApiMaxSimRank",
    "Test_ApiMaxSimScore",
    "Test_ApiRedactExternal",
    "Test_ApiTableToMarkdown",
)
ARTIFACTS = (
    "target/release/libxberg_ffi.so",
    "target/release/xberg",
    "crates/xberg-ffi/include/xberg.h",
)


def fail(message: str) -> None:
    raise SystemExit(message)


def sha256(path: Path) -> str:
    try:
        with path.open("rb") as stream:
            return hashlib.file_digest(stream, "sha256").hexdigest()
    except OSError:
        fail("artifact file unavailable")


def local_name(tag: str) -> str:
    return tag.rsplit("}", 1)[-1]


def validate_artifact_receipt(root: Path, source_sha: str, ffi_source_hash: str) -> dict[str, str]:
    receipt_path = root / "target/release/xberg-e2e-ffi.receipt"
    try:
        lines = receipt_path.read_text(encoding="utf-8").splitlines()
    except OSError:
        fail("FFI receipt unavailable")
    fields: dict[str, str] = {}
    digests: dict[str, str] = {}
    for line in lines:
        if "=" in line and not line.startswith("sha256="):
            key, value = line.split("=", 1)
            fields[key] = value
        elif "  " in line:
            digest, artifact = line.split("  ", 1)
            digests[artifact] = digest
    if fields != {"source": source_sha, "target": TARGET, "ffi_source_hash": ffi_source_hash}:
        fail("FFI source/target provenance mismatch")
    if set(digests) != set(ARTIFACTS):
        fail("FFI receipt artifact set mismatch")
    for artifact in ARTIFACTS:
        if sha256(root / artifact) != digests[artifact]:
            fail("FFI artifact digest mismatch")
    return digests


def validate_trx(path: Path) -> tuple[int, int, int, int]:
    try:
        root = ET.parse(path).getroot()
    except (OSError, ET.ParseError):
        fail("TRX unavailable or invalid")
    counters = next((node for node in root.iter() if local_name(node.tag) == "Counters"), None)
    if counters is None:
        fail("TRX counters missing")
    try:
        total = int(counters.attrib["total"])
        executed = int(counters.attrib["executed"])
        passed = int(counters.attrib["passed"])
        failed = int(counters.attrib["failed"])
        not_executed = int(counters.attrib.get("notExecuted", "0"))
        not_runnable = int(counters.attrib.get("notRunnable", "0"))
    except (KeyError, ValueError):
        fail("TRX counters invalid")
    results = [node for node in root.iter() if local_name(node.tag) == "UnitTestResult"]
    if total <= 0 or passed <= 0 or failed != 0 or not_executed != 0 or not_runnable != 0:
        fail("TRX includes zero-work, failed, or skipped cases")
    if executed != total or len(results) != total or passed != total:
        fail("TRX counters do not match completed test results")
    outcomes: dict[str, list[str]] = {name: [] for name in EXPECTED_TESTS}
    for result in results:
        name = result.attrib.get("testName", "")
        short_name = name.rsplit(".", 1)[-1]
        if short_name in outcomes:
            outcomes[short_name].append(result.attrib.get("outcome", ""))
    if any(outcomes[name] != ["Passed"] for name in EXPECTED_TESTS):
        fail("one or more corrected C# E2E cases did not pass exactly once")
    return total, executed, passed, not_executed + not_runnable


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--trx", type=Path)
    parser.add_argument("--artifact-only", action="store_true")
    parser.add_argument("--artifact-root", type=Path, required=True)
    parser.add_argument("--source-sha", required=True)
    parser.add_argument("--ffi-source-hash", required=True)
    parser.add_argument("--test-source-blob", required=True)
    args = parser.parse_args()
    if args.test_source_blob != TEST_SOURCE_BLOB:
        fail("C# E2E source blob mismatch")
    digests = validate_artifact_receipt(args.artifact_root, args.source_sha, args.ffi_source_hash)
    if args.artifact_only:
        print(
            f"5806 artifact source={args.source_sha} target={TARGET} ffi_source_hash={args.ffi_source_hash} "
            f"native_sha={digests[ARTIFACTS[0]]} cli_sha={digests[ARTIFACTS[1]]} "
            f"header_sha={digests[ARTIFACTS[2]]} test_source_blob={args.test_source_blob}"
        )
        return
    if args.trx is None:
        fail("TRX path required")
    total, executed, passed, skipped = validate_trx(args.trx)
    print(
        f"5806 source={args.source_sha} target={TARGET} ffi_source_hash={args.ffi_source_hash} "
        f"native_sha={digests[ARTIFACTS[0]]} cli_sha={digests[ARTIFACTS[1]]} "
        f"header_sha={digests[ARTIFACTS[2]]} test_source_blob={args.test_source_blob} "
        f"total={total} executed={executed} passed={passed} failed=0 skipped={skipped} "
        f"selected=6 cases=" + ",".join(f"{name}:passed" for name in EXPECTED_TESTS)
    )


if __name__ == "__main__":
    main()

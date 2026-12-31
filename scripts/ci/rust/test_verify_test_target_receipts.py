"""Focused controls for per-target Cargo execution receipts."""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

import pytest
from verify_test_target_receipts import ReceiptError, TargetReceipt, parse_receipts

EXPECTED = [TargetReceipt("alpha", "tests/alpha.rs"), TargetReceipt("beta", "tests/nested/beta.rs")]


def assert_receipt_error(expected: list[TargetReceipt], lines: list[str], message: str) -> None:
    with pytest.raises(ReceiptError, match=message):
        parse_receipts(expected, lines)


def test_completed_targets_are_correlated_to_running_markers_and_summaries() -> None:
    lines = [
        "     Running tests/alpha.rs (target/debug/deps/alpha-abc123)",
        "running 2 tests",
        "test alpha::first ... ok",
        "test alpha::second ... ok",
        "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s",
        "     Running crates/xberg/tests/nested/beta.rs (target/debug/deps/beta-def456)",
        "running 0 tests",
        "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s",
    ]

    receipt = parse_receipts(EXPECTED, lines)

    assert receipt.selected_targets == 2
    assert receipt.observed_targets == 2
    assert receipt.passed == 2
    assert receipt.executed_cases == 2


def test_failed_result_is_still_a_completed_target_receipt() -> None:
    lines = [
        "Running tests/alpha.rs (target/debug/deps/alpha-abc123)",
        "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s",
    ]

    receipt = parse_receipts(EXPECTED[:1], lines)

    assert receipt.observed_targets == 1
    assert receipt.failed == 1


def test_missing_target_summary_fails_even_when_another_target_passed() -> None:
    lines = [
        "Running tests/alpha.rs (target/debug/deps/alpha-abc123)",
        "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s",
        "Running tests/nested/beta.rs (target/debug/deps/beta-def456)",
    ]

    assert_receipt_error(EXPECTED, lines, "did not complete a result summary for beta")


def test_duplicate_running_marker_fails() -> None:
    lines = [
        "Running tests/alpha.rs (target/debug/deps/alpha-abc123)",
        "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s",
        "Running tests/alpha.rs (target/debug/deps/alpha-abc123)",
        "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s",
    ]

    assert_receipt_error(EXPECTED[:1], lines, "duplicate Cargo Running marker for alpha")


def test_duplicate_selected_target_fails_before_reading_the_log() -> None:
    duplicate = [EXPECTED[0], EXPECTED[0]]

    assert_receipt_error(duplicate, [], "selected integration-test target list contains duplicates")


def test_unmatched_and_empty_receipts_fail() -> None:
    assert_receipt_error(
        EXPECTED[:1], ["Running tests/other.rs (target/debug/deps/other-abc123)"], "unmatched or ambiguous"
    )
    assert_receipt_error([], [], "selected integration-test target list is empty")


@pytest.mark.parametrize("output_valid", [True, False])
def test_cli_preserves_receipt_validation_in_a_binary_log(tmp_path: Path, output_valid: bool) -> None:
    selected = tmp_path / "selected.txt"
    selected.write_text("alpha\n")
    metadata = tmp_path / "metadata.tsv"
    metadata.write_text("alpha\t/project/tests/alpha.rs\t/project/Cargo.toml\n")
    cargo_log = tmp_path / "cargo.log"
    marker = b"Running tests/alpha.rs (target/debug/deps/alpha-abc123)"
    if not output_valid:
        marker = marker.replace(b"alpha.rs", b"alpha\xff.rs")
    cargo_log.write_bytes(
        b"diagnostic \xff\n" + marker + b"\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; "
        b"0 filtered out; finished in 0.01s\n"
    )

    completed = subprocess.run(
        [
            sys.executable,
            str(Path(__file__).with_name("verify_test_target_receipts.py")),
            "--target-metadata",
            str(metadata),
            "--selected-targets",
            str(selected),
            "--cargo-log",
            str(cargo_log),
        ],
        capture_output=True,
        text=True,
        check=False,
    )

    if output_valid:
        assert completed.returncode == 0, completed.stderr
        assert json.loads(completed.stdout)["observed_targets"] == 1
    else:
        assert completed.returncode == 1
        assert "unmatched or ambiguous Cargo Running marker" in completed.stderr

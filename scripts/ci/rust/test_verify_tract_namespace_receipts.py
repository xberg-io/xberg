"""Check that the no-ORT receipt gate rejects vacuous passes."""

import subprocess
import sys
import tempfile
from pathlib import Path

import pytest

CHECKER = Path(__file__).with_name("verify-tract-namespace-receipts.py")
PASS_LINES = (
    "test sceptre_ocr::tests::preprocessing ... ok",
    "test doc_orientation::tests::input_shape ... ok",
    "test layout::tests::input_bounds - should panic ... ok",
    "test paddle_ocr::tests::selected_backend ... ok",
)


def run_checker(lines: tuple[str, ...], prefix: bytes = b"") -> subprocess.CompletedProcess[str]:
    with tempfile.TemporaryDirectory() as root:
        log = Path(root) / "tract.log"
        log.write_bytes(prefix + ("\n".join(lines) + "\n").encode())
        return subprocess.run([sys.executable, str(CHECKER), str(log)], capture_output=True, text=True, check=False)


def test_accepts_a_passing_test_in_each_namespace() -> None:
    result = run_checker(("running 4 tests", *PASS_LINES, "test result: ok. 4 passed; 0 failed; 0 ignored;"))
    assert result.returncode == 0, result.stderr
    assert "sceptre_ocr=1, doc_orientation=1, layout=1, paddle_ocr=1" in result.stdout


def test_rejects_an_ignored_namespace_despite_a_positive_suite_total() -> None:
    result = run_checker(
        (
            "paddle_ocr::tests::selected_backend: test",
            "running 4 tests",
            *PASS_LINES[:-1],
            "test paddle_ocr::tests::selected_backend ... ignored",
            "test result: ok. 3 passed; 0 failed; 1 ignored;",
        )
    )
    assert result.returncode == 1
    assert result.stderr == "no-ORT namespaces without a passing test: paddle_ocr\n"


def test_rejects_a_namespace_name_only_present_inside_another_module() -> None:
    result = run_checker((*PASS_LINES[:-1], "test others::paddle_ocr::test ... ok"))
    assert result.returncode == 1
    assert result.stderr == "no-ORT namespaces without a passing test: paddle_ocr\n"


@pytest.mark.parametrize("keep_paddle", [True, False])
def test_unrelated_malformed_output_keeps_the_same_receipt_verdict(keep_paddle: bool) -> None:
    lines = PASS_LINES if keep_paddle else PASS_LINES[:-1]
    result = run_checker(lines, prefix=b"unrelated runner output: \xff\n")
    if keep_paddle:
        assert result.returncode == 0, result.stderr
        assert "paddle_ocr=1" in result.stdout
    else:
        assert result.returncode == 1
        assert result.stderr == "no-ORT namespaces without a passing test: paddle_ocr\n"

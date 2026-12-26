"""Exercise the C header freshness check with a stand-in for cbindgen."""

import contextlib
import importlib.util
import io
import tempfile
import unittest
from collections.abc import Iterator
from pathlib import Path

SPEC = importlib.util.spec_from_file_location("freshness", Path(__file__).with_name("check-ffi-header-freshness.py"))
assert SPEC
assert SPEC.loader
freshness = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(freshness)

FFI_HEADER, GO_HEADER = freshness.HEADERS
GENERATED = "int32_t xberg_first(void);\nint32_t xberg_second(void);\n"
STALE = "int32_t xberg_first(void);\n"


@contextlib.contextmanager
def tree(ffi: str, go: str) -> Iterator[Path]:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        for name, text in [(FFI_HEADER, ffi), (GO_HEADER, go)]:
            path = root / name
            path.parent.mkdir(parents=True)
            path.write_text(text, encoding="utf-8")
        yield root


def write_generated(root: Path) -> None:
    for name in freshness.HEADERS:
        (root / name).write_text(GENERATED, encoding="utf-8")


def run(root: Path) -> tuple[int, str]:
    output = io.StringIO()
    with contextlib.redirect_stdout(output):
        status = freshness.main(root, write_generated)
    return status, output.getvalue()


class HeaderFreshnessTests(unittest.TestCase):
    def test_current_headers_pass(self) -> None:
        with tree(GENERATED, GENERATED) as root:
            assert run(root) == (0, "2 C headers match cbindgen\n")

    def test_a_missing_declaration_fails_in_either_header(self) -> None:
        for ffi, go, stale in [(STALE, GENERATED, FFI_HEADER), (GENERATED, STALE, GO_HEADER)]:
            with self.subTest(stale=stale), tree(ffi, go) as root:
                status, output = run(root)
                assert status == 1, output
                assert f"+++ generated/{stale}\n" in output
                assert "+int32_t xberg_second(void);\n" in output
                assert output.count("+++ generated/") == 1
                assert (root / stale).read_text(encoding="utf-8") == GENERATED

    def test_a_run_that_writes_nothing_fails_and_keeps_the_headers(self) -> None:
        with tree(GENERATED, STALE) as root:
            raised = False
            try:
                freshness.main(root, lambda _: None)
            except FileNotFoundError:
                raised = True
            assert raised
            assert (root / FFI_HEADER).read_text(encoding="utf-8") == GENERATED
            assert (root / GO_HEADER).read_text(encoding="utf-8") == STALE


if __name__ == "__main__":
    unittest.main()

"""Extract a known fixture through the C ABI of a built xberg FFI library.

Usage: smoke_test_ffi.py <unpacked-archive-dir> <fixture> <expected-substring>
"""

import ctypes
import json
import os
import pathlib
import sys

LIBRARY_NAMES = ("libxberg_ffi.so", "libxberg_ffi.dylib", "xberg_ffi.dll")


def load(root: pathlib.Path) -> ctypes.CDLL:
    """Load the only FFI library under `root` and declare the calls the smoke makes."""
    found = [path for name in LIBRARY_NAMES for path in root.rglob(name)]
    if len(found) != 1:
        sys.exit(f"SMOKE TEST FAILED: expected one xberg_ffi library under {root}, found {found}")
    if hasattr(os, "add_dll_directory"):
        os.add_dll_directory(str(found[0].parent.resolve()))
    library = ctypes.CDLL(str(found[0].resolve()))
    handle = ctypes.c_uint64
    for name, restype, argtypes in (
        ("xberg_extract_input_from_json", handle, [ctypes.c_char_p]),
        ("xberg_extraction_config_from_json", handle, [ctypes.c_char_p]),
        ("xberg_extract", handle, [handle, handle]),
        ("xberg_extraction_result_to_json", ctypes.c_void_p, [handle]),
        ("xberg_free_string", None, [ctypes.c_void_p]),
        ("xberg_last_error_context", ctypes.c_char_p, []),
    ):
        function = getattr(library, name)
        function.restype = restype
        function.argtypes = argtypes
    return library


def main() -> None:
    """Run one extraction and compare the content of the first result."""
    if len(sys.argv) != 4:
        sys.exit("usage: smoke_test_ffi.py <unpacked-archive-dir> <fixture> <expected-substring>")
    root, fixture, expected = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2]), sys.argv[3]
    library = load(root)

    def checked(value: int | None, call: str) -> int:
        if not value:
            detail = library.xberg_last_error_context()
            sys.exit(f"SMOKE TEST FAILED: {call} failed: {detail!r}")
        return value

    request = {"kind": "uri", "uri": str(fixture.resolve())}
    input_handle = checked(library.xberg_extract_input_from_json(json.dumps(request).encode()), "input")
    config_handle = checked(library.xberg_extraction_config_from_json(b"{}"), "config")
    result_handle = checked(library.xberg_extract(input_handle, config_handle), "xberg_extract")
    pointer = checked(library.xberg_extraction_result_to_json(result_handle), "result serialisation")
    output = json.loads(ctypes.string_at(pointer).decode())
    library.xberg_free_string(pointer)

    results = output.get("results") or []
    if not results or expected not in results[0].get("content", ""):
        sys.exit(f"SMOKE TEST FAILED: {expected!r} not found in {results!r}")
    print(f"SMOKE TEST PASSED: found {expected!r} in extracted content")


if __name__ == "__main__":
    main()

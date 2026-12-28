"""Exercise the release guard against complete and incomplete JNI artifacts."""

import struct
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

GUARD = Path(__file__).with_name("verify-android-jni.py")
LIBRARY = "libxberg_jni.so"


def elf(
    machine: int,
    needed: tuple[str, ...] = ("libc.so",),
    imports: tuple[str, ...] = (),
    alignment: int = 16384,
) -> bytes:
    """One load segment holding the whole file, and a dynamic segment listing `needed`."""
    header = bytearray(64)
    header[:7] = b"\x7fELF\x02\x01\x01"
    struct.pack_into("<HH", header, 16, 3, machine)
    struct.pack_into("<I", header, 20, 1)
    struct.pack_into("<Q", header, 32, 64)
    struct.pack_into("<3H", header, 52, 64, 56, 2)
    strings = b"\0"
    offsets = []
    for name in needed:
        offsets.append(len(strings))
        strings += name.encode() + b"\0"
    start = 64 + 2 * 56
    strings_at = start + (len(needed) + 2) * 16
    dynamic = b"".join(struct.pack("<qQ", 1, offset) for offset in offsets)
    dynamic += struct.pack("<qQqQ", 5, strings_at, 0, 0)
    size = strings_at + len(strings)
    load = struct.pack("<II6Q", 1, 5, 0, 0, 0, size, size, alignment)
    table = struct.pack("<II6Q", 2, 6, start, start, 0, len(dynamic), len(dynamic), 8)
    body = dynamic + strings
    if imports:
        names = b"\0"
        symbols = bytes(24)
        for name in imports:
            symbols += struct.pack("<IBBHQQ", len(names), 1 << 4, 0, 0, 0, 0)
            names += name.encode() + b"\0"
        symbols_at = start + len(body)
        names_at = symbols_at + len(symbols)
        sections = bytes(64)
        sections += struct.pack("<IIQQQQIIQQ", 0, 11, 0, 0, symbols_at, len(symbols), 2, 1, 8, 24)
        sections += struct.pack("<IIQQQQIIQQ", 0, 3, 0, 0, names_at, len(names), 0, 0, 1, 0)
        struct.pack_into("<Q", header, 40, names_at + len(names))
        struct.pack_into("<2H", header, 58, 64, 3)
        body += symbols + names + sections
    return bytes(header) + load + table + body


class AndroidJniGuardTests(unittest.TestCase):
    def check_guard(self, *args: Path | str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, str(GUARD), *map(str, args)],
            capture_output=True,
            text=True,
            check=False,
        )

    def test_staging_requires_both_matching_libraries_before_copying(self) -> None:
        for payload, expected in [
            (None, "No such file"),
            (b"", "ELF64"),
            (elf(62), "expected arm64-v8a"),
            (elf(183)[:-1], "truncated ELF segment"),
            (elf(183), ""),
        ]:
            with self.subTest(expected=expected), tempfile.TemporaryDirectory() as directory:
                source = Path(directory) / "artifacts"
                destination = Path(directory) / "jniLibs"
                for abi, data in [("x86_64", elf(62)), ("arm64-v8a", payload)]:
                    if data is not None:
                        path = source / abi / LIBRARY
                        path.parent.mkdir(parents=True)
                        path.write_bytes(data)
                result = self.check_guard("stage", source, destination)
                if expected:
                    assert result.returncode == 1, result.stderr
                    assert expected in result.stderr
                    assert not destination.exists()
                else:
                    assert result.returncode == 0, result.stderr
                    assert (destination / "arm64-v8a" / LIBRARY).read_bytes() == elf(183)
                    assert (destination / "x86_64" / LIBRARY).read_bytes() == elf(62)

    def test_aar_requires_both_matching_jni_entries(self) -> None:
        for payload, expected in [
            (None, "found 0"),
            (b"", "ELF64"),
            (elf(183), "expected x86_64"),
            (elf(62)[:64], "truncated ELF program header table"),
            (elf(62), ""),
        ]:
            with self.subTest(expected=expected), tempfile.TemporaryDirectory() as directory:
                aar = Path(directory) / "release.aar"
                with zipfile.ZipFile(aar, "w") as archive:
                    archive.writestr(f"jni/arm64-v8a/{LIBRARY}", elf(183))
                    if payload is not None:
                        archive.writestr(f"jni/x86_64/{LIBRARY}", payload)
                result = self.check_guard("verify-aar", aar)
                assert result.returncode == int(bool(expected)), result.stderr
                if expected:
                    assert expected in result.stderr

    def test_load_segments_must_be_aligned_to_16_kb_pages(self) -> None:
        for abi, machine in [("arm64-v8a", 183), ("x86_64", 62)]:
            for alignment, expected in [
                (4096, "ELF load segment aligned to 4096 bytes, below 16384"),
                (16384, ""),
                (65536, ""),
            ]:
                with self.subTest(abi=abi, alignment=alignment), tempfile.TemporaryDirectory() as directory:
                    aar = Path(directory) / "release.aar"
                    libraries = {"arm64-v8a": elf(183), "x86_64": elf(62), abi: elf(machine, alignment=alignment)}
                    with zipfile.ZipFile(aar, "w") as archive:
                        for name, data in libraries.items():
                            archive.writestr(f"jni/{name}/{LIBRARY}", data)
                    result = self.check_guard("verify-aar", aar)
                    assert result.returncode == int(bool(expected)), result.stderr
                    assert expected in result.stderr

    def test_needed_libraries_must_be_system_or_packaged(self) -> None:
        shared = elf(183, ("libc++_shared.so", "libc.so"))
        for extra, expected in [
            ({}, "NEEDED libc++_shared.so is neither"),
            ({"jni/x86_64/libc++_shared.so": elf(62)}, "NEEDED libc++_shared.so is neither"),
            ({"jni/arm64-v8a/libc++_shared.so": elf(183, ("libmissing.so",))}, "NEEDED libmissing.so is neither"),
            ({"jni/arm64-v8a/libc++_shared.so": elf(183)}, ""),
        ]:
            with self.subTest(extra=list(extra), expected=expected), tempfile.TemporaryDirectory() as directory:
                aar = Path(directory) / "release.aar"
                with zipfile.ZipFile(aar, "w") as archive:
                    archive.writestr(f"jni/arm64-v8a/{LIBRARY}", shared)
                    archive.writestr(f"jni/x86_64/{LIBRARY}", elf(62))
                    for name, data in extra.items():
                        archive.writestr(name, data)
                result = self.check_guard("verify-aar", aar)
                assert result.returncode == int(bool(expected)), result.stderr
                assert expected in result.stderr

    def test_libraries_newer_than_min_sdk_are_rejected_and_directory_records_skipped(self) -> None:
        for needed, expected in [("libaaudio.so", "NEEDED libaaudio.so is neither"), ("libvulkan.so", "")]:
            with self.subTest(needed=needed), tempfile.TemporaryDirectory() as directory:
                aar = Path(directory) / "release.aar"
                with zipfile.ZipFile(aar, "w") as archive:
                    archive.writestr("jni/arm64-v8a/", b"")
                    archive.writestr("jni/arm64-v8a/nested/", b"")
                    archive.writestr(f"jni/arm64-v8a/{LIBRARY}", elf(183, (needed,)))
                    archive.writestr(f"jni/x86_64/{LIBRARY}", elf(62))
                result = self.check_guard("verify-aar", aar)
                assert result.returncode == int(bool(expected)), result.stderr
                assert expected in result.stderr

    def test_cxx_imports_need_a_system_provider(self) -> None:
        system = ("libc.so", "libstdc++.so")
        for needed, imports, expected in [
            (system, ("_Znwm", "__cxa_guard_acquire", "__cxa_atexit", "malloc"), ""),
            (system, ("__cxa_throw",), "1 unresolved C++ symbols, such as __cxa_throw"),
            (("libc.so",), ("_Znwm",), "1 unresolved C++ symbols, such as _Znwm"),
        ]:
            with self.subTest(imports=imports, needed=needed), tempfile.TemporaryDirectory() as directory:
                aar = Path(directory) / "release.aar"
                with zipfile.ZipFile(aar, "w") as archive:
                    archive.writestr(f"jni/arm64-v8a/{LIBRARY}", elf(183, needed, imports))
                    archive.writestr(f"jni/x86_64/{LIBRARY}", elf(62))
                result = self.check_guard("verify-aar", aar)
                assert result.returncode == int(bool(expected)), result.stderr
                assert expected in result.stderr

    def test_staging_rejects_a_library_that_is_not_staged_with_it(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "artifacts"
            destination = Path(directory) / "jniLibs"
            for abi, data in [("x86_64", elf(62)), ("arm64-v8a", elf(183, ("libc++_shared.so",)))]:
                (source / abi).mkdir(parents=True)
                (source / abi / LIBRARY).write_bytes(data)
            (source / "arm64-v8a" / "libc++_shared.so").write_bytes(elf(183))
            result = self.check_guard("stage", source, destination)
            assert result.returncode == 1, result.stderr
            assert "NEEDED libc++_shared.so" in result.stderr
            assert not destination.exists()


if __name__ == "__main__":
    unittest.main()

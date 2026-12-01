import os
import subprocess
import sys
import tarfile
from pathlib import Path

import pytest

SCRIPT = Path(__file__).parent / "verify-php-macos-extension.sh"
HOMEBREW_DYLIB = "/opt/homebrew/opt/libpng/lib/libpng16.16.dylib"

pytestmark = pytest.mark.skipif(sys.platform != "darwin", reason="needs otool and clang")


def build_extension(directory: Path, import_name: str | None, kind: str = "-dynamiclib", target: str = "15.0") -> Path:
    """Compile a real Mach-O xberg.so, optionally importing a dylib by install name."""
    source = directory / "ext.c"
    source.write_text("int ext(void) { return 0; }\n")
    extension = directory / "xberg.so"
    command = ["clang", kind, f"-mmacosx-version-min={target}", "-o", str(extension), str(source)]
    if import_name is not None:
        dep_source = directory / "dep.c"
        dep_source.write_text("int dep(void) { return 1; }\n")
        dep = directory / "dep.dylib"
        subprocess.run(
            ["clang", "-dynamiclib", "-install_name", import_name, "-o", str(dep), str(dep_source)], check=True
        )
        command += [str(dep)]
    subprocess.run(command, check=True)
    return extension


def archive_of(directory: Path, *members: Path) -> Path:
    archive = directory / "php_xberg.tgz"
    with tarfile.open(archive, "w:gz") as tar:
        for member in members:
            tar.add(member, arcname=member.name)
    return archive


def run(archive: Path, floor: str = "15.0") -> subprocess.CompletedProcess[str]:
    env = {**os.environ, "MACOSX_DEPLOYMENT_TARGET": floor}
    return subprocess.run([str(SCRIPT), str(archive)], capture_output=True, text=True, check=False, env=env)


def test_homebrew_import_is_rejected(tmp_path: Path) -> None:
    result = run(archive_of(tmp_path, build_extension(tmp_path, HOMEBREW_DYLIB)))
    assert result.returncode == 1
    assert HOMEBREW_DYLIB in result.stderr


def test_bundle_without_an_install_name_is_still_checked(tmp_path: Path) -> None:
    extension = build_extension(tmp_path, HOMEBREW_DYLIB, kind="-bundle")
    assert (
        subprocess.run(["otool", "-D", str(extension)], capture_output=True, text=True, check=True).stdout.count("\n")
        == 1
    )
    result = run(archive_of(tmp_path, extension))
    assert result.returncode == 1
    assert HOMEBREW_DYLIB in result.stderr


def test_system_only_imports_pass(tmp_path: Path) -> None:
    result = run(archive_of(tmp_path, build_extension(tmp_path, None)))
    assert result.returncode == 0, result.stderr
    assert "checked 1 imports" in result.stderr or "checked 2 imports" in result.stderr


def test_codec_import_under_a_system_path_is_rejected(tmp_path: Path) -> None:
    result = run(archive_of(tmp_path, build_extension(tmp_path, "/usr/lib/libdav1d.7.dylib")))
    assert result.returncode == 1
    assert "heifer decodes these in-process" in result.stderr


def test_extension_above_the_deployment_floor_is_rejected(tmp_path: Path) -> None:
    result = run(archive_of(tmp_path, build_extension(tmp_path, None, target="26.0")))
    assert result.returncode == 1
    assert "above the 15.0 floor" in result.stderr

"""Only the glibc platform package is restricted by `libc`; the musl one must install on any linux host."""

from __future__ import annotations

import io
import json
import sys
import tarfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import package_cli_npm as pkg

BASE = {"license": "MIT", "author": "x", "repository": "r"}


def archive(path: Path) -> Path:
    with tarfile.open(path, "w:gz") as tar:
        data = b"bin"
        info = tarfile.TarInfo("xberg-cli/xberg")
        info.size = len(data)
        info.mode = 0o755
        tar.addfile(info, io.BytesIO(data))
    return path


def manifest(tmp_path: Path, triple: str) -> dict:
    target = next(t for t in pkg.TARGETS if t.triple == triple)
    pkg.package_one(target, archive(tmp_path / "a.tar.gz"), "2.0.0", BASE, tmp_path / "out")
    return json.loads((tmp_path / "out" / target.suffix / "package.json").read_text())


def test_gnu_package_is_restricted_to_glibc(tmp_path: Path) -> None:
    assert manifest(tmp_path, "x86_64-unknown-linux-gnu")["libc"] == ["glibc"]


def test_musl_package_has_no_libc_restriction(tmp_path: Path) -> None:
    assert "libc" not in manifest(tmp_path, "x86_64-unknown-linux-musl")

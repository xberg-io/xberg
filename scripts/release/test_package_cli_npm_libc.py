"""Manifests written by package_cli_npm: the `libc` restriction and the download path's digests."""

from __future__ import annotations

import hashlib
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


def test_root_package_carries_the_digests_of_the_verified_archives(tmp_path: Path) -> None:
    archives = tmp_path / "archives"
    archives.mkdir()
    name = "xberg-cli-x86_64-unknown-linux-gnu.tar.gz"
    digest = hashlib.sha256(archive(archives / name).read_bytes()).hexdigest()
    (archives / pkg.SUMS_NAME).write_text(f"{digest}  {name}\n{'0' * 64}  not-packaged.tar.gz\n")
    root_manifest = tmp_path / "package.json"
    root_manifest.write_text(json.dumps(BASE))

    pkg.package_all(archives, "2.0.0-rc.1", tmp_path / "out", root_manifest)

    written = json.loads((tmp_path / "out" / "root" / "cli-checksums.json").read_text())
    assert written == {"tag": "v2.0.0-rc.1", "assets": {name: digest}}

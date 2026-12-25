"""Tests for the download fallback: release selection, digest verification and installed payload."""

from __future__ import annotations

import hashlib
import io
import json
import tarfile
from pathlib import Path

import pytest
from xberg_cli import downloader

_TAG = "v9.8.7"
_ASSET = "xberg-cli-x86_64-unknown-linux-gnu.tar.gz"
_DOWNLOAD = f"https://example.invalid/{_ASSET}"
_API = f"https://api.github.com/repos/xberg-io/xberg/releases/tags/{_TAG}"
_MEMBERS = {"xberg": b"#!/bin/sh\n", "libonnxruntime.so": b"runtime"}


def _archive() -> bytes:
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
        for name, payload in _MEMBERS.items():
            info = tarfile.TarInfo(f"xberg-cli/{name}")
            info.size = len(payload)
            archive.addfile(info, io.BytesIO(payload))
    return buffer.getvalue()


# gzip stamps the build time into its header, so the archive is built once and reused.
_BYTES = _archive()


@pytest.fixture
def urls(tmp_path: Path, monkeypatch) -> list[str]:
    """Serve one release offline to a linux x86_64 host and record every requested URL."""
    requested: list[str] = []
    release = {"tag_name": _TAG, "assets": [{"name": _ASSET, "browser_download_url": _DOWNLOAD}]}

    def fake_get(url: str, accept: str | None = None) -> bytes:  # noqa: ARG001
        requested.append(url)
        return _BYTES if url == _DOWNLOAD else json.dumps(release).encode()

    monkeypatch.setattr(downloader, "_http_get", fake_get)
    monkeypatch.setattr(downloader, "__version__", "9.8.7")
    monkeypatch.setattr(downloader, "CHECKSUMS_PATH", tmp_path / "cli-checksums.json")
    monkeypatch.setattr(downloader.platform, "system", lambda: "Linux")
    monkeypatch.setattr(downloader.platform, "machine", lambda: "x86_64")
    monkeypatch.setattr(downloader, "_glibc_version", lambda: "2.39")
    monkeypatch.setattr(downloader.Path, "home", lambda: tmp_path / "home")
    monkeypatch.delenv("XBERG_BINARY", raising=False)
    monkeypatch.delenv("XBERG_CLI_VERSION", raising=False)
    return requested


def _write_checksums(digest: str | None = None) -> None:
    assets = {_ASSET: digest or hashlib.sha256(_BYTES).hexdigest()}
    downloader.CHECKSUMS_PATH.write_text(json.dumps({"tag": _TAG, "assets": assets}))


def _cache(tmp_path: Path) -> Path:
    return tmp_path / "home" / ".cache" / "xberg-cli" / _TAG


def test_should_download_its_own_release_and_keep_the_libraries_beside_the_binary(
    tmp_path: Path, urls: list[str]
) -> None:
    _write_checksums()
    cache = _cache(tmp_path)
    cache.mkdir(parents=True)
    (cache / "xberg").write_bytes(b"old single-file install")
    (cache / "xberg").chmod(0o755)

    binary = downloader.ensure_binary()

    assert urls == [_API, _DOWNLOAD]
    assert binary == str(cache / "xberg")
    assert (cache / "xberg").read_bytes() == b"#!/bin/sh\n"
    assert (cache / "libonnxruntime.so").read_bytes() == b"runtime"
    assert downloader.ensure_binary() == binary
    assert urls == [_API, _DOWNLOAD]


def test_should_refuse_a_download_whose_digest_differs(tmp_path: Path, urls: list[str]) -> None:
    _write_checksums("0" * 64)

    with pytest.raises(RuntimeError, match="checksum mismatch"):
        downloader.ensure_binary()

    assert not _cache(tmp_path).exists()


def test_should_refuse_an_archive_with_no_shipped_digest(urls: list[str]) -> None:
    downloader.CHECKSUMS_PATH.write_text(json.dumps({"tag": _TAG, "assets": {}}))

    with pytest.raises(RuntimeError, match="no checksum for"):
        downloader.ensure_binary()

    assert urls == [_API]


def test_should_refuse_to_download_without_a_checksum_file(urls: list[str]) -> None:
    with pytest.raises(RuntimeError, match=r"refusing to download an unverified v9\.8\.7 binary"):
        downloader.ensure_binary()

    assert urls == []


def test_should_refuse_a_version_override_naming_another_release(monkeypatch, urls: list[str]) -> None:
    _write_checksums()
    monkeypatch.setenv("XBERG_CLI_VERSION", "v1.0.0")

    with pytest.raises(RuntimeError, match="is refused"):
        downloader.ensure_binary()

    assert urls == []


@pytest.mark.parametrize(("glibc", "libc"), [("2.36", "musl"), (None, "musl"), ("2.39", "gnu"), ("2.41", "gnu")])
def test_should_select_the_musl_build_where_the_gnu_binary_cannot_load(
    monkeypatch, urls: list[str], glibc: str | None, libc: str
) -> None:
    monkeypatch.setattr(downloader, "_glibc_version", lambda: glibc)

    assert downloader._target_triple() == f"x86_64-unknown-linux-{libc}"

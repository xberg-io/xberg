"""Resolve, download, verify, and run the native xberg binary.

The download is taken from the release matching this package version: query the
GitHub releases API for that tag and pick the asset whose name contains the
platform target triple. It is installed only when its digest matches the one in
``cli-checksums.json``, which ships inside this package.
All diagnostics go to stderr.
"""

from __future__ import annotations

import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path, PurePosixPath
from urllib.error import URLError
from urllib.parse import quote, urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener

from . import __version__

REPO = "xberg-io/xberg"
BIN_NAME = "xberg"
PKG_NAME = "xberg-cli"
VERSION_ENV = "XBERG_CLI_VERSION"
_USER_AGENT = "xberg-cli-python-proxy"
MALLOC_MAGAZINES_ENV = "MallocMaxMagazines"
CHECKSUMS_PATH = Path(__file__).parent / "cli-checksums.json"
_COMPLETE_MARKER = ".xberg-complete"
_TAG_RE = re.compile(r"v\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?")
# The GNU CLI binary references GLIBC_2.39 symbols; the statically linked musl build runs on older hosts.
_MIN_GNU_GLIBC = (2, 39)


def _glibc_version() -> str | None:
    """Return the host glibc version, or ``None`` when the host libc is not glibc."""
    try:
        value = os.confstr("CS_GNU_LIBC_VERSION")
    except (AttributeError, OSError, ValueError):
        return None
    name, _, version = (value or "").partition(" ")
    return version if name == "glibc" and version else None


def _prefer_musl() -> bool:
    version = _glibc_version()
    if version is None:
        return True
    try:
        parts = tuple(int(part) for part in version.split("."))
    except ValueError:
        return False
    return parts < _MIN_GNU_GLIBC


def _target_triple() -> str:
    system = platform.system().lower()
    machine = platform.machine().lower()

    if system == "windows":
        if machine in {"amd64", "x86_64"}:
            return "x86_64-pc-windows-msvc"
        raise RuntimeError(f"unsupported Windows arch: {machine}")
    if system == "linux":
        libc = "musl" if _prefer_musl() else "gnu"
        if machine in {"amd64", "x86_64"}:
            return f"x86_64-unknown-linux-{libc}"
        if machine in {"aarch64", "arm64"}:
            return f"aarch64-unknown-linux-{libc}"
        raise RuntimeError(f"unsupported Linux arch: {machine}")
    if system == "darwin":
        if machine in {"aarch64", "arm64"}:
            return "aarch64-apple-darwin"
        if machine in {"amd64", "x86_64"}:
            raise RuntimeError(
                "Intel macOS (x86_64) is not supported; xberg-io ships Apple Silicon (arm64) builds only"
            )
        raise RuntimeError(f"unsupported macOS arch: {machine}")
    raise RuntimeError(f"unsupported platform: {system} {machine}")


def _binary_name() -> str:
    return f"{BIN_NAME}.exe" if platform.system().lower() == "windows" else BIN_NAME


class _HttpsOnlyRedirectHandler(HTTPRedirectHandler):
    """Reject any redirect whose target is not https (downgrade/SSRF guard)."""

    def redirect_request(  # noqa: PLR0917 -- overrides HTTPRedirectHandler's fixed positional signature
        self, req, fp, code, msg, headers, newurl
    ):  # type: ignore[no-untyped-def]
        if urlsplit(newurl).scheme.lower() != "https":
            raise URLError(f"refusing non-https redirect to: {newurl}")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


_opener = build_opener(_HttpsOnlyRedirectHandler())


def _http_get(url: str, accept: str | None = None) -> bytes:
    if urlsplit(url).scheme.lower() != "https":
        raise RuntimeError(f"refusing non-https URL: {url}")
    headers = {"User-Agent": _USER_AGENT}
    if accept:
        headers["Accept"] = accept
    request = Request(url, headers=headers)
    try:
        with _opener.open(request, timeout=60) as response:
            if response.status != 200:
                raise RuntimeError(f"HTTP {response.status} for {url}")
            return response.read()
    except URLError as exc:
        raise RuntimeError(f"failed to fetch {url}: {exc}") from exc


def _asset_score(name: str) -> int:
    lowered = name.lower()
    score = 0
    if BIN_NAME.lower() in lowered:
        score += 2
    if "cli" in lowered:
        score += 1
    if "binstall" in lowered:
        score -= 4
    return score


def _read_checksums() -> dict | None:
    """Return the digests shipped with this package, or ``None`` when it carries none."""
    try:
        text = CHECKSUMS_PATH.read_text(encoding="utf-8")
    except FileNotFoundError:
        return None
    data = json.loads(text)
    tag, assets = data.get("tag"), data.get("assets")
    if not isinstance(tag, str) or not _TAG_RE.fullmatch(tag) or not isinstance(assets, dict):
        raise RuntimeError(f"malformed {CHECKSUMS_PATH.name}")
    return data


def _resolve_release(tag: str) -> dict:
    """Return the archive asset of release `tag` for this platform."""
    triple = _target_triple()
    api_url = f"https://api.github.com/repos/{REPO}/releases/tags/{quote(tag, safe='')}"
    release = json.loads(_http_get(api_url, accept="application/vnd.github+json"))
    assets = release.get("assets") or []

    archives = [
        a
        for a in assets
        if triple in (a.get("name") or "").lower()
        and ((a.get("name") or "").lower().endswith(".tar.gz") or (a.get("name") or "").lower().endswith(".zip"))
    ]
    if not archives:
        raise RuntimeError(f'no release asset matching target triple "{triple}" in {REPO} release {tag}')
    archives.sort(key=lambda a: _asset_score(a.get("name") or ""), reverse=True)
    return archives[0]


def _verify_digest(archive_path: Path, asset_name: str, expected: str) -> None:
    digest = hashlib.sha256(archive_path.read_bytes()).hexdigest()
    if digest != expected.lower():
        raise RuntimeError(f"checksum mismatch for {asset_name} (expected {expected}, got {digest})")
    print(f"Checksum verified for {asset_name}.", file=sys.stderr)


def _is_within(base: Path, target: Path) -> bool:
    """True if `target`'s resolved path stays inside `base`."""
    base_resolved = base.resolve()
    try:
        target.resolve().relative_to(base_resolved)
    except ValueError:
        return False
    return True


def _reject_unsafe_member(name: str) -> None:
    """Reject absolute paths and any `..` component (zip-slip / tar-slip)."""
    normalized = name.replace("\\", "/")
    pure = PurePosixPath(normalized)
    if pure.is_absolute() or normalized.startswith("/"):
        raise RuntimeError(f"refusing absolute path in archive: {name}")
    if len(normalized) >= 2 and normalized[1] == ":":
        raise RuntimeError(f"refusing absolute path in archive: {name}")
    if any(part == ".." for part in pure.parts):
        raise RuntimeError(f"refusing parent-directory escape in archive: {name}")


def _safe_extract(archive_path: Path, asset_name: str, dest: Path) -> None:
    """Extract a tar/zip, validating every member stays within `dest`.

    Does not rely on extractall() defaults or the 3.12-only ``filter='data'``:
    each member name is rejected up front if it is absolute or contains ``..``,
    and the resolved destination path is re-checked against ``dest``.
    """
    dest = dest.resolve()
    dest.mkdir(parents=True, exist_ok=True)

    if asset_name.lower().endswith(".zip"):
        with zipfile.ZipFile(archive_path) as zf:
            for member in zf.namelist():
                _reject_unsafe_member(member)
                if not _is_within(dest, dest / member):
                    raise RuntimeError(f"refusing archive entry escaping dest: {member}")
            for member in zf.namelist():
                zf.extract(member, dest)
    else:
        with tarfile.open(archive_path, "r:gz") as tf:
            for member in tf.getmembers():
                _reject_unsafe_member(member.name)
                if not _is_within(dest, dest / member.name):
                    raise RuntimeError(f"refusing archive entry escaping dest: {member.name}")
                if member.islnk() or member.issym():
                    link_target = dest / member.name
                    if not _is_within(dest, link_target.parent / member.linkname):
                        raise RuntimeError(f"refusing link escaping dest: {member.name}")
            tf.extractall(dest)  # noqa: S202 (members validated above)


def _find_binary(root: Path, name: str) -> Path | None:
    """Return the shallowest file called `name`; its directory is the archive's payload."""
    candidates = [candidate for candidate in root.rglob(name) if candidate.is_file()]
    return min(candidates, key=lambda candidate: len(candidate.parts), default=None)


def _is_complete(cache: Path, tag: str) -> bool:
    """True when `cache` holds a whole verified install, not only the executable."""
    binary = cache / _binary_name()
    try:
        marker = (cache / _COMPLETE_MARKER).read_text(encoding="utf-8")
    except OSError:
        return False
    return marker == tag and binary.is_file() and os.access(binary, os.X_OK)


def _install(payload: Path, cache: Path, tag: str) -> None:
    """Copy the payload directory into a staging directory and move it into place."""
    staging = Path(tempfile.mkdtemp(prefix=f".{tag}-", dir=cache.parent))
    try:
        shutil.copytree(payload, staging, dirs_exist_ok=True)
        staging.chmod(0o700)
        if platform.system().lower() != "windows":
            for name in (_binary_name(), f"{BIN_NAME}.bin"):
                if (staging / name).is_file():
                    (staging / name).chmod(0o755)
        (staging / _COMPLETE_MARKER).write_text(tag, encoding="utf-8")
        if cache.exists():
            shutil.rmtree(cache)
        staging.rename(cache)
    except OSError:
        # Another process may have finished the same install first.
        if not _is_complete(cache, tag):
            raise
    finally:
        shutil.rmtree(staging, ignore_errors=True)


def ensure_binary() -> str:
    """Ensure the native binary exists locally, downloading if necessary."""
    override = os.getenv("XBERG_BINARY")
    if override:
        return override

    checksums = _read_checksums()
    tag = checksums["tag"] if checksums else f"v{__version__}"
    pinned = os.getenv(VERSION_ENV)
    if pinned and pinned != tag:
        raise RuntimeError(
            f"{VERSION_ENV}={pinned} is refused: this package can only verify {tag}. "
            f"Install the {PKG_NAME} version that matches the release you want."
        )

    cache = Path.home() / ".cache" / PKG_NAME / tag
    binary_path = cache / _binary_name()
    if _is_complete(cache, tag):
        return str(binary_path)
    if not checksums:
        raise RuntimeError(
            f"{CHECKSUMS_PATH.name} is missing from this package; refusing to download an unverified {tag} binary"
        )

    archive = _resolve_release(tag)
    expected = checksums["assets"].get(archive["name"])
    if not expected:
        raise RuntimeError(
            f"no checksum for {archive['name']} in {CHECKSUMS_PATH.name}; refusing to install an unverified binary"
        )

    print(f"Downloading {BIN_NAME} {tag} asset {archive['name']}...", file=sys.stderr)
    with tempfile.TemporaryDirectory() as tmpdir:
        tmp = Path(tmpdir)
        archive_path = tmp / Path(archive["name"]).name
        archive_path.write_bytes(_http_get(archive["browser_download_url"]))
        _verify_digest(archive_path, archive["name"], expected)
        extract_dir = tmp / "extract"
        extract_dir.mkdir()
        _safe_extract(archive_path, archive["name"], extract_dir)
        found = _find_binary(extract_dir, _binary_name())
        if not found:
            raise RuntimeError(f"binary {_binary_name()} not found after extracting {archive['name']}")
        cache.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        _install(found.parent, cache, tag)

    print(f"{BIN_NAME} installed.", file=sys.stderr)
    return str(binary_path)


def native_env() -> dict[str, str] | None:
    """Return the environment for the native binary, or ``None`` to inherit this one unchanged.

    On macOS one libmalloc magazine lowers the CLI's peak RSS and wall time (ADR 0022). libmalloc
    reads the variable before ``main``, so only the launcher can set it; a value the user already
    set, even an empty one, is kept.
    """
    if platform.system().lower() != "darwin" or MALLOC_MAGAZINES_ENV in os.environ:
        return None
    return {**os.environ, MALLOC_MAGAZINES_ENV: "1"}


def run(args: list[str]) -> int:
    """Run the native binary with the given args, returning its exit code."""
    binary_path = ensure_binary()
    completed = subprocess.run([binary_path, *args], check=False, env=native_env())
    return completed.returncode

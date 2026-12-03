#!/usr/bin/env python3
"""Digest, verify and extract the private OmniDocBench reference cache.

`test_documents/.reference-ocr-cache/omnidocbench/corpus.lock.fragment.json` pins every cached
page and ground-truth file (path, SHA-256, size) relative to `.reference-ocr-cache`. The same
manifest is committed at `scripts/data/omnidocbench-reference-lock.json` so CI can verify a
restored cache without the original import.

    reference_cache_manifest.py digest --manifest LOCK
    reference_cache_manifest.py verify --manifest LOCK --cache-root DIR
    reference_cache_manifest.py create-archive --manifest LOCK --cache-root DIR --archive TAR
    reference_cache_manifest.py verify-archive --manifest LOCK --archive TAR
    reference_cache_manifest.py extract-archive --manifest LOCK --archive TAR --destination DIR
"""

from __future__ import annotations

import argparse
import hashlib
import json
import shutil
import sys
import tarfile
from pathlib import Path, PurePosixPath

SCRIPT_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPT_DIR))
from corpus_cache_manifest import atomic_swap  # noqa: E402

ARCHIVE_PREFIX = PurePosixPath(".reference-ocr-cache")
# The import writes this into the cache; it is the manifest itself, not a payload file. ~keep
IGNORED_CACHE_FILES = frozenset({"omnidocbench/corpus.lock.fragment.json"})
HASH_CHUNK_SIZE = 1024 * 1024
# Publication retries compare the archive object's MD5 against a freshly built archive, so the
# bytes must not depend on when or where the cache was materialized. Every member carries this
# fixed timestamp, uid/gid 0 and empty owner names. ~keep
REPRODUCIBLE_MTIME = 0
REPRODUCIBLE_FILE_MODE = 0o644
REPRODUCIBLE_DIRECTORY_MODE = 0o755


def load_objects(manifest_path: Path) -> dict[str, dict]:
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    if not isinstance(manifest, dict) or manifest.get("schema") != 1:
        raise ValueError(f"{manifest_path}: unsupported reference cache manifest")
    objects = manifest.get("objects")
    if not isinstance(objects, dict) or not objects:
        raise ValueError(f"{manifest_path}: manifest has no objects")
    for path, identity in objects.items():
        if not isinstance(path, str) or not path or ".." in PurePosixPath(path).parts:
            raise ValueError(f"{manifest_path}: invalid object path {path!r}")
        if not isinstance(identity, dict) or identity.get("size", -1) < 0:
            raise ValueError(f"{manifest_path}: {path}: invalid identity")
    return objects


def manifest_digest(manifest_path: Path) -> str:
    objects = load_objects(manifest_path)
    payload = json.dumps(
        [
            {"path": path, "sha256": identity["sha256"], "size": identity["size"]}
            for path, identity in sorted(objects.items())
        ],
        sort_keys=True,
        separators=(",", ":"),
    ).encode()
    return hashlib.sha256(payload).hexdigest()


def _sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as document:
        for chunk in iter(lambda: document.read(HASH_CHUNK_SIZE), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _verify_file(path: Path, relative: str, identity: dict) -> None:
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"reference cache is missing a regular file: {relative}")
    size = path.stat().st_size
    if size != identity["size"]:
        raise ValueError(f"{relative}: size {size}, expected {identity['size']}")
    if _sha256_file(path) != identity["sha256"]:
        raise ValueError(f"{relative}: sha256 does not match the manifest")


def verify_cache(manifest_path: Path, cache_root: Path) -> int:
    objects = load_objects(manifest_path)
    # `.reference-ocr-cache` is shared with other reference corpora (XFUND): only inspect the
    # top-level directories this manifest pins. ~keep
    owned_roots = {PurePosixPath(path).parts[0] for path in objects}
    actual: set[str] = set()
    for path in cache_root.rglob("*"):
        relative = path.relative_to(cache_root).as_posix()
        if PurePosixPath(relative).parts[0] not in owned_roots:
            continue
        if path.is_symlink():
            raise ValueError(f"reference cache contains a symbolic link: {relative}")
        if path.is_file():
            actual.add(relative)
    missing = sorted(set(objects) - actual)
    if missing:
        raise ValueError(f"reference cache is missing expected file: {missing[0]}")
    extra = sorted(actual - set(objects) - IGNORED_CACHE_FILES)
    if extra:
        raise ValueError(f"reference cache contains unexpected file: {extra[0]}")
    for relative, identity in objects.items():
        _verify_file(cache_root / relative, relative, identity)
    return len(objects)


def _archive_paths(objects: dict[str, dict]) -> dict[PurePosixPath, str]:
    return {ARCHIVE_PREFIX / PurePosixPath(path): identity["sha256"] for path, identity in objects.items()}


def _tar_info(name: str, *, directory: bool, size: int = 0) -> tarfile.TarInfo:
    info = tarfile.TarInfo(name)
    info.mtime = REPRODUCIBLE_MTIME
    info.uid = 0
    info.gid = 0
    info.uname = ""
    info.gname = ""
    info.mode = REPRODUCIBLE_DIRECTORY_MODE if directory else REPRODUCIBLE_FILE_MODE
    info.type = tarfile.DIRTYPE if directory else tarfile.REGTYPE
    info.size = 0 if directory else size
    return info


def create_archive(manifest_path: Path, cache_root: Path, archive_path: Path) -> int:
    """Write the manifest's objects as a byte-reproducible uncompressed tar.

    Only locked objects are archived (the fragment the import leaves behind is not one), in sorted
    member order and with normalized owner, mode and mtime, so identical cache content produces
    identical bytes. A published object is immutable, and a publication retry compares its MD5
    with the rebuilt archive, so an mtime- or order-dependent archive would wedge every retry.
    """
    files = _archive_paths(load_objects(manifest_path))
    entries = sorted(
        set(files) | {parent for path in files for parent in path.parents if parent != PurePosixPath(".")},
    )
    archive_path.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(archive_path, mode="w:", format=tarfile.GNU_FORMAT) as archive:
        for path in entries:
            relative = PurePosixPath(*path.parts[len(ARCHIVE_PREFIX.parts) :])
            source = cache_root / relative
            if path not in files:
                archive.addfile(_tar_info(str(path), directory=True))
                continue
            if source.is_symlink() or not source.is_file():
                raise ValueError(f"reference cache is missing a regular file: {relative}")
            with source.open("rb") as payload:
                archive.addfile(_tar_info(str(path), directory=False, size=source.stat().st_size), payload)
    return len(files)


def verify_archive(manifest_path: Path, archive_path: Path) -> int:
    expected = _archive_paths(load_objects(manifest_path))
    expected_directories = {parent for path in expected for parent in path.parents if parent != PurePosixPath(".")}
    seen: set[PurePosixPath] = set()
    with tarfile.open(archive_path, mode="r:") as archive:
        for member in archive:
            path = PurePosixPath(member.name.removeprefix("./"))
            if path.is_absolute() or ".." in path.parts or path in seen:
                raise ValueError(f"unsafe or duplicate archive member: {member.name}")
            seen.add(path)
            if member.isdir():
                if path not in expected_directories:
                    raise ValueError(f"unexpected archive directory: {member.name}")
            elif member.isfile():
                if path not in expected:
                    raise ValueError(f"unexpected archive file: {member.name}")
                source = archive.extractfile(member)
                if source is None:
                    raise ValueError(f"could not read archive member: {member.name}")
                digest = hashlib.sha256()
                with source:
                    while chunk := source.read(HASH_CHUNK_SIZE):
                        digest.update(chunk)
                if digest.hexdigest() != expected[path]:
                    raise ValueError(f"archive digest mismatch for {member.name}")
            else:
                raise ValueError(f"unsupported archive member type: {member.name}")
    missing = sorted(expected.keys() - seen)
    if missing:
        raise ValueError(f"archive is missing expected file: {missing[0]}")
    return len(expected)


def extract_archive(manifest_path: Path, archive_path: Path, destination: Path) -> int:
    count = verify_archive(manifest_path, archive_path)
    expected = _archive_paths(load_objects(manifest_path))
    destination.mkdir(parents=True, exist_ok=True)
    if any(destination.iterdir()):
        raise ValueError(f"archive extraction destination is not empty: {destination}")
    with tarfile.open(archive_path, mode="r:") as archive:
        for member in archive:
            path = PurePosixPath(member.name.removeprefix("./"))
            target = destination.joinpath(*path.parts)
            if member.isdir():
                target.mkdir(parents=True, exist_ok=True)
                continue
            if path not in expected:
                continue
            source = archive.extractfile(member)
            if source is None:
                raise ValueError(f"could not read archive member: {member.name}")
            target.parent.mkdir(parents=True, exist_ok=True)
            with source, target.open("xb") as output:
                shutil.copyfileobj(source, output)
    return count


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser()
    subcommands = parser.add_subparsers(dest="command", required=True)

    digest = subcommands.add_parser("digest")
    digest.add_argument("--manifest", type=Path, required=True)

    verify = subcommands.add_parser("verify")
    verify.add_argument("--manifest", type=Path, required=True)
    verify.add_argument("--cache-root", type=Path, required=True)

    verify_archive_parser = subcommands.add_parser("verify-archive")
    verify_archive_parser.add_argument("--manifest", type=Path, required=True)
    verify_archive_parser.add_argument("--archive", type=Path, required=True)

    create = subcommands.add_parser("create-archive")
    create.add_argument("--manifest", type=Path, required=True)
    create.add_argument("--cache-root", type=Path, required=True)
    create.add_argument("--archive", type=Path, required=True)

    extract = subcommands.add_parser("extract-archive")
    extract.add_argument("--manifest", type=Path, required=True)
    extract.add_argument("--archive", type=Path, required=True)
    extract.add_argument("--destination", type=Path, required=True)

    swap = subcommands.add_parser("atomic-swap")
    swap.add_argument("--current", type=Path, required=True)
    swap.add_argument("--replacement", type=Path, required=True)
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    try:
        if args.command == "digest":
            print(manifest_digest(args.manifest))
        elif args.command == "verify":
            count = verify_cache(args.manifest, args.cache_root)
            print(f"Verified {count} OmniDocBench reference files.")
        elif args.command == "verify-archive":
            count = verify_archive(args.manifest, args.archive)
            print(f"Verified OmniDocBench archive membership for {count} files.")
        elif args.command == "create-archive":
            count = create_archive(args.manifest, args.cache_root, args.archive)
            print(f"Created a reproducible OmniDocBench archive for {count} files.")
        elif args.command == "extract-archive":
            count = extract_archive(args.manifest, args.archive, args.destination)
            print(f"Safely extracted the OmniDocBench archive ({count} files).")
        else:
            atomic_swap(args.current, args.replacement)
            print("Atomically installed the verified OmniDocBench reference cache.")
    except (OSError, ValueError, json.JSONDecodeError, tarfile.TarError) as error:
        print(f"OmniDocBench reference cache validation failed: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

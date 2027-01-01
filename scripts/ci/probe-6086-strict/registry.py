#!/usr/bin/env python3
"""Verify the locked AVC registry crate and actual Cargo compile receipts."""

import hashlib
import json
from pathlib import Path, PurePosixPath
import re
import sys
import tarfile
import tomllib

NAME = "xberg-rust-h264"
VERSION = "0.6.1"
SOURCE = "registry+https://github.com/rust-lang/crates.io-index"
RELEASE_COMMIT = "d8fd3f78bb710539b0fd1524026851c93333b882"
CHECKSUM = "0a7457a9ddf93d3a76b67912f5ffad8cf8a114e52ccfaf2210f4d1e70a90c3eb"
LOCKS = (
    "Cargo.lock",
    "crates/xberg/fuzz/Cargo.lock",
    "e2e/rust/Cargo.lock",
    "packages/elixir/native/xberg_nif/Cargo.lock",
    "packages/ruby/ext/xberg_rb/native/Cargo.lock",
)


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def verify_locks():
    manifest = tomllib.loads(Path("crates/xberg/Cargo.toml").read_text())
    require(
        manifest["dependencies"]["rust_h264"] == {"package": NAME, "version": "=" + VERSION, "optional": True},
        "AVC dependency is not the exact optional registry package",
    )
    require("dep:rust_h264" in manifest["features"]["heic"], "heic no longer enables the registry decoder")
    for path in LOCKS:
        lock = tomllib.loads(Path(path).read_text())
        rows = [package for package in lock["package"] if package["name"] in (NAME, "rust_h264")]
        require(
            len(rows) == 1 and tuple(rows[0].get(key) for key in ("name", "version", "source", "checksum"))
            == (NAME, VERSION, SOURCE, CHECKSUM),
            f"registry pin differs: {path}",
        )
    print(f"proof6086 lockfiles={len(LOCKS)} registry={NAME}@{VERSION} sha256={CHECKSUM}")


def verify_compiled_package(message):
    target = message["target"]
    src = Path(target["src_path"]).resolve(strict=True)
    crate_root = src.parent.parent
    versioned_name = f"{NAME}-{VERSION}"
    registry = crate_root.parent.parent.parent
    require(
        crate_root.name == versioned_name and src.relative_to(crate_root) == Path("src/lib.rs")
        and crate_root.parent.parent.name == "src" and registry.name == "registry",
        "compiler package source is outside the expected registry source directory",
    )
    archive = registry / "cache" / crate_root.parent.name / (versioned_name + ".crate")
    with archive.open("rb") as stream:
        require(hashlib.file_digest(stream, "sha256").hexdigest() == CHECKSUM, "actual Cargo archive checksum differs")
    checked = set()
    with tarfile.open(archive, "r:gz") as artifact:
        for member in artifact:
            path = PurePosixPath(member.name)
            require(path.parts and path.parts[0] == versioned_name and ".." not in path.parts, "unexpected archive path")
            rel = Path(*path.parts[1:])
            selected = (
                rel.parts[:1] == ("src",) or rel.name in (".cargo_vcs_info.json", "Cargo.toml", "LICENSE-APACHE", "LICENSE-MIT")
            )
            if not selected or member.isdir():
                continue
            require(member.isfile() and rel not in checked, "unexpected decoder source archive entry")
            entry = artifact.extractfile(member)
            require(entry is not None, "decoder archive entry could not be opened")
            with entry, (crate_root / rel).open("rb") as extracted:
                require(
                    hashlib.file_digest(entry, "sha256").digest() == hashlib.file_digest(extracted, "sha256").digest(),
                    "compiled registry source differs from the verified archive",
                )
            checked.add(rel)
    actual_sources = {path.relative_to(crate_root) for path in (crate_root / "src").rglob("*") if path.is_file()}
    require(bool(actual_sources) and actual_sources == {path for path in checked if path.parts[0] == "src"},
            "compiled registry source inventory differs")
    require(
        {Path(name) for name in (".cargo_vcs_info.json", "src/lib.rs", "Cargo.toml", "LICENSE-APACHE", "LICENSE-MIT")}
        <= checked, "compiled package provenance checks are incomplete",
    )
    vcs = json.loads((crate_root / ".cargo_vcs_info.json").read_text())
    require(vcs.get("git") == {"sha1": RELEASE_COMMIT} and vcs.get("path_in_vcs") == "",
            "compiled registry package has unexpected release commit")
    print(f"proof6086 cargo_archive_sha256={CHECKSUM} release_commit={RELEASE_COMMIT}"
          f" registry_files_verified={len(checked)}")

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


def verify_messages(mode, logfile, status):
    messages = [json.loads(line) for line in Path(logfile).read_text().splitlines() if line.startswith("{")]
    artifacts = [m for m in messages if m.get("reason") == "compiler-artifact"]
    completed = sum(m.get("reason") == "build-finished" and m.get("success") is True for m in messages)
    package_id = f"{SOURCE}#{NAME}@{VERSION}"
    decoder = [
        m for m in artifacts if m["package_id"] == package_id and m["target"]["name"] == "rust_h264"
        and m["fresh"] is False
        and any(("/wasm32-unknown-unknown/" in path) == (mode == "wasm") for path in m["filenames"])
    ]
    if mode == "wasm":
        product = [
            m for m in artifacts if m["target"]["name"] == "xberg"
            and {"wasm-target", "heic", "ocr-wasm"} <= set(m["features"])
            and any("/wasm32-unknown-unknown/" in path for path in m["filenames"])
        ]
    else:
        product = [
            m for m in artifacts if m["target"]["name"] == "xberg" and "bin" in m["target"]["kind"]
            and m.get("executable") and {"heic", "ocr"} <= set(m["features"])
        ]
    codes = sorted({
        code for m in messages if m.get("reason") == "compiler-message" and m["message"]["level"] == "error"
        if re.fullmatch(r"E[0-9]{4}", code := (m["message"].get("code") or {}).get("code", ""))
    })
    print(f"proof6086 profile={mode} cargo_exit={status} completed={completed} "
          f"product_artifacts={len(product)} fresh_registry_compiles={len(decoder)} "
          f"compiler_codes={','.join(codes) or 'none'}")
    require(status == "0" and completed == len(product) == len(decoder) == 1, "actual registry compile not qualified")
    verify_compiled_package(decoder[0])


def verify_ship_archive(target_dir, logfile, status):
    version = tomllib.loads(Path("Cargo.toml").read_text())["workspace"]["package"]["version"]
    release = Path(".github/workflows/publish.yaml").read_text()
    publishes = re.search(r"(?m)^  PUBLISH_CRATES: >-\n((?:    [^\n]+\n)+)", release)
    require(publishes is not None, "release crate manifest missing")
    crates = publishes.group(1).split()
    require(len(crates) == len(set(crates)) == 9 and "xberg" in crates, "release crate list changed")
    log = Path(logfile).read_text(errors="replace")
    checked = set(re.findall(rf"Verifying (\S+) v{re.escape(version)}(?:\s|$)", log))
    summary = f"Verified {len(crates)} of {len(crates)} crate package(s)"
    reported = log.splitlines().count(summary)
    codes = sorted(set(re.findall(r"(?m)^error\[(E[0-9]{4})\]", log)))
    print(f"proof6086 packaging_exit={status} crates_reported={len(checked)} "
          f"release_summary={reported} compiler_codes={','.join(codes) or 'none'}")
    require(status == "0" and checked == set(crates) and reported == 1, "release-matched crate verification incomplete")
    artifacts = [Path(target_dir) / "package" / f"{name}-{version}.crate" for name in crates]
    require(all(path.is_file() and path.stat().st_size > 0 for path in artifacts), "release archives incomplete")
    archive = Path(target_dir) / "package" / f"xberg-{version}.crate"
    with tarfile.open(archive, "r:gz") as artifact:
        def load(name):
            entry = artifact.extractfile(f"xberg-{version}/{name}")
            require(entry is not None, f"packaged {name} missing")
            with entry:
                return tomllib.loads(entry.read().decode())
        manifest = load("Cargo.toml")
        lock = load("Cargo.lock")
    require(
        manifest["package"]["name"] == "xberg" and manifest["package"]["version"] == version
        and manifest["dependencies"]["rust_h264"] == {"package": NAME, "version": "=" + VERSION, "optional": True}
        and "dep:rust_h264" in manifest["features"]["heic"],
        "normalized Xberg archive does not retain the exact AVC registry dependency",
    )
    decoder = [package for package in lock["package"] if package["name"] in (NAME, "rust_h264")]
    require(
        len(decoder) == 1 and tuple(decoder[0].get(key) for key in ("name", "version", "source", "checksum"))
        == (NAME, VERSION, SOURCE, CHECKSUM),
        "shipped Xberg lock does not retain the exact AVC package checksum",
    )
    with archive.open("rb") as stream:
        archive_sha = hashlib.file_digest(stream, "sha256").hexdigest()
    print(f"proof6086 release_archives={len(artifacts)} xberg_archive_sha256={archive_sha} "
          f"normalized_registry={NAME}@{VERSION} normalized_checksum={CHECKSUM}")


def main():
    if len(sys.argv) == 2 and sys.argv[1] == "locks":
        verify_locks()
    elif len(sys.argv) == 5 and sys.argv[1] == "messages" and sys.argv[2] in ("native", "wasm"):
        verify_messages(*sys.argv[2:])
    elif len(sys.argv) == 5 and sys.argv[1] == "release":
        verify_ship_archive(*sys.argv[2:])
    else:
        raise SystemExit("usage: verify-registry.py locks | messages {native,wasm} LOG STATUS | release TARGET_DIR LOG STATUS")


if __name__ == "__main__":
    main()

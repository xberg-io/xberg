#!/usr/bin/env python3
"""Write or verify the SHA-256 manifest of a pinned OmniDocBench download.

The manifest covers exactly `OmniDocBench.json` (annotation revision) and every `ori_pdfs/*.pdf`
(PDF revision); both revisions come from `data/omnidocbench-upstream.json`.

`write` checks every local file against the Hub tree of its pinned revision (LFS SHA-256, or the
Git blob SHA-1 for non-LFS files) before recording its SHA-256, so the first manifest is not
trust-on-first-use. `verify` needs no network and fails on any missing, extra or changed file.

Usage:
    omnidocbench_manifest.py write  <dataset_dir> [--manifest PATH] [--upstream PATH]
    omnidocbench_manifest.py verify <dataset_dir> [--manifest PATH] [--upstream PATH]
"""

from __future__ import annotations

import argparse
import hashlib
import json
import sys
import urllib.request
from pathlib import Path

DATA_DIR = Path(__file__).resolve().parent / "data"
DEFAULT_UPSTREAM = DATA_DIR / "omnidocbench-upstream.json"
DEFAULT_MANIFEST = DATA_DIR / "omnidocbench-sha256.json"
SOURCE_KEY = "omnidocbench-v1"
ANNOTATIONS = "OmniDocBench.json"
PDF_DIR = "ori_pdfs"
HUB_TREE_URL = "https://huggingface.co/api/datasets/{repo}/revision/{revision}?blobs=true"
CHUNK = 1024 * 1024
HUB_TIMEOUT_SECONDS = 120


def load_source(upstream: Path) -> dict:
    """Return the pinned OmniDocBench registry entry."""
    return json.loads(upstream.read_text(encoding="utf-8"))["sources"][SOURCE_KEY]


def local_files(dataset_dir: Path) -> dict[str, Path]:
    """Map manifest-relative paths to the local files the manifest covers."""
    files: dict[str, Path] = {}
    annotations = dataset_dir / ANNOTATIONS
    if annotations.is_file():
        files[ANNOTATIONS] = annotations
    pdf_dir = dataset_dir / PDF_DIR
    if pdf_dir.is_dir():
        for path in sorted(pdf_dir.iterdir()):
            if path.is_file() and path.suffix.lower() == ".pdf":
                files[f"{PDF_DIR}/{path.name}"] = path
    return files


def digests(path: Path) -> tuple[str, str, int]:
    """Return (sha256, git blob sha1, size) for one file in a single pass."""
    size = path.stat().st_size
    sha256 = hashlib.sha256()
    blob = hashlib.sha1(f"blob {size}\0".encode(), usedforsecurity=False)
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(CHUNK), b""):
            sha256.update(chunk)
            blob.update(chunk)
    return sha256.hexdigest(), blob.hexdigest(), size


def hub_tree(repo: str, revision: str) -> dict[str, dict]:
    """Fetch the file listing of one pinned dataset revision (metadata only)."""
    url = HUB_TREE_URL.format(repo=repo, revision=revision)
    with urllib.request.urlopen(url, timeout=HUB_TIMEOUT_SECONDS) as response:  # noqa: S310  fixed https URL
        payload = json.load(response)
    if payload.get("sha") != revision:
        raise ValueError(f"hub returned revision {payload.get('sha')!r}, expected {revision}")
    return {entry["rfilename"]: entry for entry in payload["siblings"]}


def expected_upstream(source: dict) -> dict[str, tuple[dict, str]]:
    """Upstream entries the download must contain, keyed by manifest path, with their revision."""
    repo = source["dataset"]
    annotation_tree = hub_tree(repo, source["dataset_revision"])
    pdf_tree = hub_tree(repo, source["pdf_revision"])
    expected = {ANNOTATIONS: (annotation_tree[ANNOTATIONS], source["dataset_revision"])}
    for name, entry in pdf_tree.items():
        if name.startswith(f"{PDF_DIR}/") and name.lower().endswith(".pdf"):
            expected[name] = (entry, source["pdf_revision"])
    return expected


def check_against_hub(path: str, entry: dict, sha256: str, blob_sha1: str, size: int) -> None:
    """Fail unless the local bytes are the bytes the pinned Hub tree names."""
    if entry.get("size") != size:
        raise ValueError(f"{path}: size {size} differs from pinned upstream {entry.get('size')}")
    lfs = entry.get("lfs")
    if lfs:
        if lfs.get("sha256") != sha256:
            raise ValueError(f"{path}: sha256 {sha256} differs from pinned upstream LFS {lfs.get('sha256')}")
    elif entry.get("blobId") != blob_sha1:
        raise ValueError(f"{path}: git blob {blob_sha1} differs from pinned upstream {entry.get('blobId')}")


def write_manifest(dataset_dir: Path, manifest: Path, source: dict) -> int:
    """Verify every local file against the pinned Hub trees and record its SHA-256."""
    files = local_files(dataset_dir)
    expected = expected_upstream(source)
    missing = sorted(set(expected) - set(files))
    extra = sorted(set(files) - set(expected))
    if missing or extra:
        raise ValueError(f"download does not match pinned upstream: missing={missing[:5]} extra={extra[:5]}")
    if len(expected) != source["pdf_count"] + 1:
        raise ValueError(f"pinned upstream lists {len(expected) - 1} PDFs, registry says {source['pdf_count']}")
    entries = {}
    for path, local in files.items():
        sha256, blob_sha1, size = digests(local)
        entry, revision = expected[path]
        check_against_hub(path, entry, sha256, blob_sha1, size)
        entries[path] = {"sha256": sha256, "size": size, "revision": revision}
    if entries[ANNOTATIONS]["sha256"] != source["annotations_sha256"]:
        raise ValueError("OmniDocBench.json sha256 differs from the registry pin")
    payload = {
        "schema_version": 1,
        "dataset": source["dataset"],
        "dataset_revision": source["dataset_revision"],
        "pdf_revision": source["pdf_revision"],
        "files": dict(sorted(entries.items())),
    }
    manifest.parent.mkdir(parents=True, exist_ok=True)
    manifest.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    return len(entries)


def verify_manifest(dataset_dir: Path, manifest: Path, source: dict) -> int:
    """Fail on any file that is missing, unlisted or changed relative to the committed manifest."""
    if not manifest.is_file():
        raise ValueError(f"manifest {manifest} not found; create it once with --write-manifest")
    payload = json.loads(manifest.read_text(encoding="utf-8"))
    if (payload["dataset_revision"], payload["pdf_revision"]) != (source["dataset_revision"], source["pdf_revision"]):
        raise ValueError("manifest revisions differ from data/omnidocbench-upstream.json")
    pinned = payload["files"]
    if not pinned:
        raise ValueError("manifest lists no files")
    files = local_files(dataset_dir)
    missing = sorted(set(pinned) - set(files))
    extra = sorted(set(files) - set(pinned))
    if missing or extra:
        raise ValueError(f"download does not match manifest: missing={missing[:5]} extra={extra[:5]}")
    for path, local in files.items():
        sha256, _, size = digests(local)
        if (sha256, size) != (pinned[path]["sha256"], pinned[path]["size"]):
            raise ValueError(f"{path}: sha256/size differ from manifest")
    return len(files)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("mode", choices=["write", "verify"])
    parser.add_argument("dataset_dir", type=Path)
    parser.add_argument("--manifest", type=Path, default=DEFAULT_MANIFEST)
    parser.add_argument("--upstream", type=Path, default=DEFAULT_UPSTREAM)
    args = parser.parse_args(argv)
    source = load_source(args.upstream)
    try:
        if args.mode == "write":
            count = write_manifest(args.dataset_dir, args.manifest, source)
            print(f"wrote {count} verified pins to {args.manifest}")
        else:
            count = verify_manifest(args.dataset_dir, args.manifest, source)
            print(f"verified {count} files against {args.manifest}")
    except (OSError, ValueError, KeyError) as error:
        print(f"omnidocbench manifest: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())

#!/usr/bin/env python3
"""Fail when an OmniDocBench cohort fixture does not resolve to its materialised page.

The cohort manifests are committed, but their documents and ground truth live in the gitignored
`test_documents/.reference-ocr-cache/omnidocbench` restored from the private benchmark bucket. A
missing page must fail the job instead of leaving the cohort quietly short, so this check asserts
that every manifest member, every descriptor asset and every pinned object exists and matches its
recorded SHA-256.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import sys
from pathlib import Path

COHORTS = {
    "omnidocbench-native-v1": 100,
    "omnidocbench-ocr-v1": 50,
}
ASSET_KEYS = ("markdown_file", "text_file", "formulas_json")
SIDECAR_KEYS = (
    "table_html_ground_truth",
    "ignorable_ground_truth",
    "structural_ground_truth",
    "layout_ground_truth",
)
CACHE_DIRECTORY = Path("test_documents") / ".reference-ocr-cache"
HASH_CHUNK_SIZE = 1024 * 1024
DEFAULT_LOCK = Path("tools/benchmark-harness/scripts/data/omnidocbench-reference-lock.json")


def repo_root() -> Path:
    return Path(__file__).resolve().parents[3]


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as document:
        for chunk in iter(lambda: document.read(HASH_CHUNK_SIZE), b""):
            digest.update(chunk)
    return digest.hexdigest()


def cache_key(descriptor_path: Path, relative: str, cache_root: Path) -> str:
    """Resolve a descriptor asset the way the harness does and return its reference-lock key.

    The harness resolves a fixture path against the descriptor's own directory and rejects an
    absolute one, so this does the same instead of discarding everything before a cache marker: a
    path such as `/missing/.reference-ocr-cache/<locked key>` must fail here, not pass because a
    same-suffixed object happens to be in the lock, and only be rejected later by the benchmark.
    """
    asset = Path(relative)
    if asset.is_absolute():
        raise ValueError(f"{relative}: absolute asset paths are not allowed")
    resolved = (descriptor_path.parent / asset).resolve()
    try:
        return resolved.relative_to(cache_root).as_posix()
    except ValueError:
        raise ValueError(f"{relative}: does not resolve under {CACHE_DIRECTORY}") from None


def descriptor_assets(descriptor: dict) -> list[str]:
    assets = [descriptor["document"]]
    for key in ASSET_KEYS:
        if value := descriptor.get("ground_truth", {}).get(key):
            assets.append(value)
    for key in SIDECAR_KEYS:
        if identity := descriptor.get("metadata", {}).get(key):
            assets.append(identity["file"])
    return assets


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=repo_root())
    parser.add_argument("--lock", type=Path, default=DEFAULT_LOCK)
    parser.add_argument("--cohorts", nargs="+", default=sorted(COHORTS))
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    root = args.root.resolve()
    lock_path = args.lock if args.lock.is_absolute() else root / args.lock
    fixtures_root = root / "tools/benchmark-harness/fixtures-reference"
    cache_root = (root / CACHE_DIRECTORY).resolve()

    lock = json.loads(lock_path.read_text(encoding="utf-8"))
    if lock.get("schema") != 1 or not isinstance(lock.get("objects"), dict):
        raise SystemExit(f"{lock_path}: unsupported reference lock shape")
    objects: dict[str, dict] = lock["objects"]

    failures: list[str] = []
    fixtures = 0
    assets = 0
    for cohort in args.cohorts:
        expected = COHORTS.get(cohort)
        if expected is None:
            raise SystemExit(f"unknown cohort {cohort!r}; expected one of {sorted(COHORTS)}")
        manifest_path = root / "tools/benchmark-harness/cohorts" / f"{cohort}.json"
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        if len(manifest["fixtures"]) != expected:
            failures.append(f"{cohort}: manifest lists {len(manifest['fixtures'])} fixtures, expected {expected}")

        for relative in manifest["fixtures"]:
            descriptor_path = fixtures_root / relative
            if not descriptor_path.is_file():
                failures.append(f"{cohort}: missing descriptor {descriptor_path}")
                continue
            descriptor = json.loads(descriptor_path.read_text(encoding="utf-8"))
            fixtures += 1
            for asset in descriptor_assets(descriptor):
                try:
                    key = cache_key(descriptor_path, asset, cache_root)
                except ValueError as error:
                    failures.append(f"{cohort}: {relative}: {error}")
                    continue
                if key not in objects:
                    failures.append(f"{cohort}: {relative} names {key}, absent from {lock_path.name}")
                    continue
                target = cache_root / key
                if not target.is_file():
                    failures.append(f"{cohort}: {relative} is missing {target}")
                    continue
                assets += 1

    for key, identity in objects.items():
        target = cache_root / key
        if not target.is_file():
            failures.append(f"reference lock object is missing: {target}")
            continue
        if target.stat().st_size != identity["size"]:
            failures.append(f"{key}: size {target.stat().st_size}, expected {identity['size']}")
            continue
        if sha256_file(target) != identity["sha256"]:
            failures.append(f"{key}: sha256 does not match the reference lock")

    if failures:
        for failure in failures[:20]:
            print(f"::error::{failure}", file=sys.stderr)
        print(f"{len(failures)} OmniDocBench fixture resolution failure(s)", file=sys.stderr)
        return 1

    print(
        f"Resolved {fixtures} fixtures ({assets} pinned assets) across {len(args.cohorts)} cohorts; "
        f"verified all {len(objects)} reference-lock objects against {lock_path}."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

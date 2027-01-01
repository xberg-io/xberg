"""Summarize Markdown corpus runs without uploading extraction output."""

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import tempfile
import zipfile
from collections import Counter
from pathlib import Path

SHARDS = ("0/2", "1/2")
CACHE_PAGE_SIZE = 100
CACHE_OUTCOMES = {"restored", "missing", "digest-mismatch", "invalid-zip"}


def pin_cache() -> None:
    repo = os.environ["GITHUB_REPOSITORY"]
    ordered = {}
    unavailable = truncated = unverifiable = 0
    for part in range(len(SHARDS)):
        name = f"corpus-readings-{part}"
        result = subprocess.run(
            ["gh", "api", f"repos/{repo}/actions/artifacts?name={name}&per_page={CACHE_PAGE_SIZE}"],
            capture_output=True,
            check=False,
        )
        if result.returncode:
            unavailable += 1
            continue
        page = json.loads(result.stdout)
        artifacts = page["artifacts"][:CACHE_PAGE_SIZE]
        truncated += max(0, page["total_count"] - len(artifacts))
        for artifact in artifacts:
            workflow = artifact.get("workflow_run") or {}
            owner = workflow.get("head_repository_id")
            if (
                artifact["expired"]
                or artifact["name"] != name
                or workflow.get("head_branch") != "main"
                or owner is None
                or owner != workflow.get("repository_id")
            ):
                continue
            digest = re.fullmatch(r"sha256:([0-9a-f]{64})", artifact.get("digest") or "")
            if digest is None:
                unverifiable += 1
                continue
            artifact_id = int(artifact["id"])
            ordered[artifact_id] = (artifact["created_at"], artifact_id, digest[1])
    snapshot = {
        "artifacts": [(artifact_id, digest) for _, artifact_id, digest in sorted(ordered.values())],
        "unavailable_lists": unavailable,
        "truncated_entries": truncated,
        "unverifiable_entries": unverifiable,
    }
    value = json.dumps(snapshot, separators=(",", ":"))
    print(f"Pinned scan cache: {value}")
    with Path(os.environ["GITHUB_OUTPUT"]).open("a", encoding="utf-8") as output:
        output.write(f"snapshot={value}\n")


def restore_cache(readings: Path, receipt: Path) -> None:
    repo = os.environ["GITHUB_REPOSITORY"]
    snapshot = json.loads(os.environ["CACHE_SNAPSHOT"])
    readings.mkdir(parents=True, exist_ok=True)
    restored = []
    for artifact_id, digest in snapshot["artifacts"]:
        with tempfile.TemporaryDirectory() as folder:
            status = restore_cache_artifact(repo, artifact_id, digest, Path(folder), readings)
        restored.append([artifact_id, digest, status])
        print(f"Scan cache artifact {artifact_id}: {status}")
    receipt.write_text(json.dumps(restored) + "\n", encoding="utf-8")


def restore_cache_artifact(repo: str, artifact_id: int, digest: str, folder: Path, readings: Path) -> str:
    zip_path = folder / "readings.zip"
    with zip_path.open("wb") as archive:
        result = subprocess.run(
            ["gh", "api", f"repos/{repo}/actions/artifacts/{artifact_id}/zip"],
            stdout=archive,
            stderr=subprocess.DEVNULL,
            check=False,
        )
    if result.returncode:
        return "missing"
    with zip_path.open("rb") as archive:
        if hashlib.file_digest(archive, "sha256").hexdigest() != digest:
            return "digest-mismatch"
    unpacked = folder / "readings"
    try:
        with zipfile.ZipFile(zip_path) as archive:
            archive.extractall(unpacked)
    except (OSError, RuntimeError, zipfile.BadZipFile):
        return "invalid-zip"
    if not unpacked.is_dir():
        return "invalid-zip"
    shutil.copytree(unpacked, readings, dirs_exist_ok=True)
    return "restored"


def manifest(path: Path) -> tuple[list[str], dict[str, str]]:
    lines = path.read_text(encoding="utf-8").splitlines()
    rows = [line.split("\t", 2) for line in lines if line and not line.startswith("#")]
    documents = {row[0]: row[1] for row in rows}
    if len(documents) != len(rows):
        raise ValueError(f"Duplicate document in {path.name}")
    return lines, documents


def record(words: Path, reference: Path, checker: Path, cache: Path, output: Path) -> None:
    mode, shard = os.environ["MODE"], os.environ["SHARD"]
    corpus, candidate = os.environ["CORPUS"], os.environ["GITHUB_SHA"]
    reference_commit = os.environ["REFERENCE_BUILD"] if mode == "grade" else None
    outcome = os.environ.get("READ_OUTCOME") or "skipped"
    checker_exit = unread_scans = None
    if checker.is_file():
        checker_exit, unread_scans = map(int, checker.read_text(encoding="utf-8").split())
    receipt = {
        "candidate": candidate,
        "corpus": corpus,
        "shard": shard,
        "mode": mode,
        "outcome": outcome,
        "checker_exit": checker_exit,
        "cache": json.loads(cache.read_text(encoding="utf-8")) if cache.is_file() else None,
        "unread_scans": unread_scans,
        "universe": None,
        "statuses": {},
        "words_graded": False,
        "reference_size": None,
        "comparable": 0,
        "findings": 0,
        "complete": False,
    }
    if (path := words / "manifest.tsv").is_file():
        lines, documents = manifest(path)
        sizes = [int(match[1]) for line in lines if (match := re.fullmatch(r"# universe (\d+)", line))]
        statuses = Counter(documents.values())
        receipt["statuses"] = dict(statuses)
        if len(sizes) == 1:
            receipt["universe"] = sizes[0]
        findings_path = words / "findings.json"
        if findings_path.is_file():
            findings = json.loads(findings_path.read_text(encoding="utf-8"))
            receipt["words_graded"] = findings["words_graded"] is True
            receipt["findings"] = len(findings["rows"]) + len(findings["run"])
            in_reference = True
            if mode == "grade":
                _, expected = manifest(reference / "manifest.tsv")
                receipt["reference_size"] = len(expected)
                in_reference = documents.keys() <= expected.keys()
                receipt["comparable"] = sum(expected.get(path) == status == "ok" for path, status in documents.items())
            receipt["complete"] = (
                checker_exit is not None
                and len(sizes) == 1
                and sizes[0] > 0
                and bool(statuses["ok"])
                and f"# documents {len(documents)}" in lines
                and f"# test_documents {corpus}" in lines
                and "# output-format markdown" in lines
                and in_reference
                and findings["shard"] == shard
                and findings["scope"] == "all"
                and findings["reference"]["commit"] == reference_commit
                and receipt["words_graded"] == (mode == "grade")
                and (mode == "baseline" or receipt["comparable"] > 0)
            )
    output.write_text(json.dumps(receipt) + "\n", encoding="utf-8")


def aggregate(directory: Path) -> None:
    mode, attempt = os.environ["MODE"], os.environ["GITHUB_RUN_ATTEMPT"]
    corpus, candidate = os.environ["CORPUS"], os.environ["GITHUB_SHA"]
    counts: Counter[str] = Counter()
    documents: set[str] = set()
    universes: set[int] = set()
    reference_sizes: set[int] = set()
    complete = successful = unread_scans = 0
    cache_evidence = {}
    rows = [
        f"Markdown corpus {mode} at `{candidate}`. Corpus `{corpus or 'unavailable'}`.",
        "| Shard | Outcome | Checker exit | Read OK | Read errors | Timed out | Words graded | Comparable reads | Finding rows | Unread scans |",
        "| --- | --- | ---: | ---: | ---: | ---: | --- | ---: | ---: | ---: |",
    ]
    if mode == "grade":
        rows[1:1] = [f"Reference build `{os.environ['REFERENCE_BUILD']}`.", ""]
    else:
        rows.insert(1, "")
    for index, shard in enumerate(SHARDS):
        part = directory / f"markdown-corpus-shard-{index}-attempt-{attempt}"
        path = part / "markdown-receipt.json"
        if not path.is_file():
            rows.append(f"| {shard} | Missing receipt | — | — | — | — | — | — | — | — |")
            continue
        receipt = json.loads(path.read_text(encoding="utf-8"))
        cache_evidence[shard] = receipt["cache"]
        statuses = Counter(receipt["statuses"])
        counts.update(statuses)
        exit_status, unread = receipt["checker_exit"], receipt["unread_scans"]
        unread_scans += unread or 0
        checker = exit_status if exit_status is not None else "—"
        scan_count = unread if unread is not None else "—"
        if statuses:
            rows.append(
                f"| {shard} | {receipt['outcome']} | {checker} | {statuses['ok']} | {statuses['error']} | "
                f"{statuses['timeout']} | {receipt['words_graded']} | {receipt['comparable']} | "
                f"{receipt['findings']} | {scan_count} |"
            )
        else:
            rows.append(f"| {shard} | {receipt['outcome']} | {checker} | — | — | — | — | — | — | {scan_count} |")
        if receipt["universe"] is not None:
            universes.add(receipt["universe"])
        if receipt["reference_size"] is not None:
            reference_sizes.add(receipt["reference_size"])
        manifest_path = part / "markdown-words" / "manifest.tsv"
        current = manifest(manifest_path)[1] if manifest_path.is_file() else {}
        if (
            receipt["candidate"] == candidate
            and receipt["corpus"] == corpus
            and receipt["shard"] == shard
            and receipt["mode"] == mode
            and receipt["complete"]
            and Counter(current.values()) == statuses
            and documents.isdisjoint(current)
        ):
            complete += 1
            successful += receipt["outcome"] == "success" and exit_status == 0 and unread == 0
        documents.update(current)
    skipped = next(iter(universes)) - len(documents) if len(universes) == 1 else None
    rows.append("")
    rows.append(f"Complete receipts: {complete}/{len(SHARDS)}. Successful shards: {successful}/{len(SHARDS)}.")
    unreported = skipped if skipped is not None else "unknown"
    rows.append(f"Read totals: {dict(sorted(counts.items()))}. Unreported documents: {unreported}.")
    rows.append(f"Unread scan findings: {unread_scans}.")
    cache_matches, cache_rows = compare_caches(cache_evidence)
    write_summary([*rows, "", *cache_rows])
    same_corpus = mode == "baseline" or reference_sizes == {len(documents)}
    if complete != len(SHARDS):
        raise SystemExit("Incomplete Markdown receipts. Fix the shard error and start a fresh workflow dispatch.")
    if not cache_matches:
        raise SystemExit("Markdown shards used different scan cache evidence. Start a fresh workflow dispatch.")
    if not (successful == len(SHARDS) and skipped == 0 and same_corpus):
        raise SystemExit("Markdown corpus reads were incomplete or returned findings")


def compare_caches(evidence_by_shard: dict[str, list | None]) -> tuple[bool, list[str]]:
    snapshot = json.loads(os.environ.get("CACHE_SNAPSHOT") or "null")
    if snapshot is None:
        return False, ["No scan cache snapshot was pinned."]
    selected = snapshot["artifacts"]
    rows = [
        (
            f"Scan cache artifacts selected: {len(selected)}. Lists unavailable: {snapshot['unavailable_lists']}. "
            f"Truncated entries: {snapshot['truncated_entries']}. Unverifiable entries: {snapshot['unverifiable_entries']}."
        )
    ]
    caches = []
    for shard in SHARDS:
        evidence = evidence_by_shard.get(shard)
        if (
            evidence is None
            or [entry[:2] for entry in evidence] != selected
            or any(entry[2] not in CACHE_OUTCOMES for entry in evidence)
        ):
            rows.append(f"Shard {shard}: no matching scan cache receipt.")
            continue
        caches.append(evidence)
        misses = [f"{artifact_id} ({status})" for artifact_id, _, status in evidence if status != "restored"]
        restored = len(evidence) - len(misses)
        rows.append(f"Shard {shard}: {len(evidence)} selected, {restored} restored, {len(misses)} missing.")
        if misses:
            rows.append(f"Shard {shard} cache fallback: {', '.join(misses)}.")
    return len(caches) == len(SHARDS) and caches[0] == caches[1], rows


def write_summary(rows: list[str]) -> None:
    summary = "\n".join(rows) + "\n"
    print(summary, end="")
    with Path(os.environ["GITHUB_STEP_SUMMARY"]).open("a", encoding="utf-8") as report:
        report.write(summary)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    shard = commands.add_parser("shard")
    for name in ("words", "reference", "checker", "cache", "output"):
        shard.add_argument(name, type=Path)
    commands.add_parser("aggregate").add_argument("directory", type=Path)
    commands.add_parser("pin-cache")
    restore = commands.add_parser("restore-cache")
    restore.add_argument("readings", type=Path)
    restore.add_argument("receipt", type=Path)
    args = parser.parse_args()
    if args.command == "shard":
        record(args.words, args.reference, args.checker, args.cache, args.output)
    elif args.command == "aggregate":
        aggregate(args.directory)
    elif args.command == "pin-cache":
        pin_cache()
    else:
        restore_cache(args.readings, args.receipt)


if __name__ == "__main__":
    main()

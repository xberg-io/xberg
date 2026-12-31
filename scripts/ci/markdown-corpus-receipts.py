"""Summarize Markdown corpus runs without uploading extraction output."""

import argparse
import json
import os
import re
from collections import Counter
from pathlib import Path

SHARDS = ("0/2", "1/2")


def manifest(path: Path) -> tuple[list[str], dict[str, str]]:
    lines = path.read_text(encoding="utf-8").splitlines()
    rows = [line.split("\t", 2) for line in lines if line and not line.startswith("#")]
    documents = {row[0]: row[1] for row in rows}
    if len(documents) != len(rows):
        raise ValueError(f"Duplicate document in {path.name}")
    return lines, documents


def record(words: Path, reference: Path, checker: Path, output: Path) -> None:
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
    summary = "\n".join(rows) + "\n"
    print(summary, end="")
    with Path(os.environ["GITHUB_STEP_SUMMARY"]).open("a", encoding="utf-8") as report:
        report.write(summary)
    same_corpus = mode == "baseline" or reference_sizes == {len(documents)}
    if complete != len(SHARDS):
        raise SystemExit("Incomplete Markdown receipts. Fix the shard error and start a fresh workflow dispatch.")
    if not (successful == len(SHARDS) and skipped == 0 and same_corpus):
        raise SystemExit("Markdown corpus reads were incomplete or returned findings")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    shard = commands.add_parser("shard")
    for name in ("words", "reference", "checker", "output"):
        shard.add_argument(name, type=Path)
    commands.add_parser("aggregate").add_argument("directory", type=Path)
    args = parser.parse_args()
    if args.command == "shard":
        record(args.words, args.reference, args.checker, args.output)
    else:
        aggregate(args.directory)


if __name__ == "__main__":
    main()

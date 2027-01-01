#!/usr/bin/env python3
"""Measure the three #5203 MSG cases and relay scalar results only."""

import hashlib
import json
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile

REFERENCE = "1c0f457ec35307984aee079fe07e6aa892f68e1f"
MIME = "application/vnd.ms-outlook"
FIXTURES = (
    ("email/attachment.msg", "78d4806d6e90bbed42fbcaf1047409e660183ba4cd7f5ca286cb1aa636054980", 8),
    ("email/test_email.msg", "aaf05866b1fb408e8449e18a7125a797eb39f523c41569426dbd2775806160df", 14),
    ("email/unicode.msg", "3c67dc70854b994e469fc14496d23bf778e718831806ebafc72436c840439f9c", 9),
)
SCORER = "scripts/ci/corpus-baseline.py"


def require(condition, stage):
    if not condition:
        raise SystemExit(f"proof5203 qualified=0 stage={stage}")


def main():
    if sys.argv[1:] == ["--list-paths"]:
        print("\n".join(rel for rel, _, _ in FIXTURES))
        return
    cli, corpus, reference = (Path(arg).resolve() for arg in sys.argv[1:])
    paths = {rel for rel, _, _ in FIXTURES}
    for rel, sha, _ in FIXTURES:
        fixture = corpus / rel
        require(fixture.is_file() and hashlib.sha256(fixture.read_bytes()).hexdigest() == sha, "fixture_pin")

    grader = runpy.run_path(SCORER)
    require((reference / "commit.txt").read_text().strip() == REFERENCE, "reference_commit")
    old_records = grader["load_reference"](reference)
    numbers_reference = grader["newer_base"](reference)
    require(old_records is not None and numbers_reference is not None, "reference_grading")
    for rel, _, _ in FIXTURES:
        require(rel in old_records and old_records[rel]["status"] == "ok", "reference_scope")
        old, numbers = grader["lists_in"](reference, rel), grader["lists_in"](numbers_reference, rel)
        require(old is not None and sum(old.words.values()) == old_records[rel]["words"] > 0, "reference_words")
        require(numbers is not None, "reference_numbers")

    with tempfile.TemporaryDirectory(prefix="proof5203-") as directory:
        private = Path(directory)
        only = private / "only"
        only.write_text("\n".join(rel for rel, _, _ in FIXTURES) + "\n")
        ledger = private / "ledger.tsv"
        ledger.touch()
        require(grader["read_ledger"](ledger) == set(), "ledger")
        out = private / "result"
        score = subprocess.run(
            [
                sys.executable, SCORER, "run", "--exe", str(cli), "--root", str(corpus),
                "--reference", str(reference), "--require-reference", "--reference-commit", REFERENCE,
                "--out", str(out), "--ledger", str(ledger), "--only", str(only), "--noise-passes", "1",
                "--jobs", "3", "--timeout", "900", "--retry-budget", "0", "--time-limit", "5400",
                "--scan-limit", "600",
            ],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=6000, check=False,
        )
        require(score.returncode in (0, 1) and (out / "findings.json").is_file(), "scorer_exit")
        findings = json.loads((out / "findings.json").read_text())
        require(
            findings["scope"] == "only" and findings["reference"]["commit"] == REFERENCE
            and findings["words_graded"] is True and not findings["run"]
            and len(findings["ok"]) == len(paths) and set(findings["ok"]) == paths,
            "scorer_qualification",
        )
        rows = {row["path"]: row for row in findings["rows"]}
        require(
            len(rows) == len(findings["rows"]) and set(rows) <= paths
            and all(row["kind"] == "lost" for row in rows.values())
            and score.returncode == int(bool(rows)),
            "scorer_findings",
        )
        current_records = grader["load_reference"](out)
        require(current_records is not None and set(current_records) == paths, "measured_scope")
        results = []
        for ordinal, (rel, _, prior) in enumerate(FIXTURES, 1):
            record = current_records[rel]
            old = grader["lists_in"](reference, rel)
            old_numbers = grader["lists_in"](numbers_reference, rel).numbers
            now = grader["lists_in"](out, rel)
            require(
                record["status"] == "ok" and record["mime"] == MIME and record["noise"] == 0
                and now is not None and sum(now.words.values()) == record["words"] > 0,
                "measured_document",
            )
            word_loss = sum(grader["lost_words"](rel, old.words, now.words, (old.other, now.other), set(), []).values())
            number_loss = sum(grader["lost_numbers"](
                rel, grader["missing_numbers"](old_numbers, now.numbers), old_numbers, now.numbers, set(), []
            ).values())
            row = rows.get(rel, {})
            graded_total = int(row.get("lost_real", 0))
            graded_numbers = int(row.get("lost_numbers", 0))
            graded_words = graded_total - graded_numbers
            require(graded_words >= 0 and graded_numbers >= 0, "grader_counts")
            results.append((word_loss, number_loss, graded_words, graded_numbers))
            print(
                f"proof5203 case={ordinal} read=1 reference_words={sum(old.words.values())} current_words={record['words']} "
                f"raw_word_loss={word_loss} raw_number_loss={number_loss} "
                f"reference_numbers={sum(old_numbers.values())} current_numbers={sum(now.numbers.values())} "
                f"prior_word_loss={prior} prior_number_loss=0 delta_word_loss={word_loss - prior} "
                f"graded_word_loss={graded_words} graded_number_loss={graded_numbers}",
                flush=True,
            )
        totals = tuple(map(sum, zip(*results, strict=True)))
        print(
            f"proof5203 qualified=1 documents=3 ledger_entries=0 scorer_exit={score.returncode} "
            f"raw_word_loss={totals[0]} raw_number_loss={totals[1]} prior_word_loss=31 prior_number_loss=0 "
            f"graded_word_loss={totals[2]} graded_number_loss={totals[3]}",
            flush=True,
        )


if __name__ == "__main__":
    try:
        main()
    except Exception:
        sys.exit("proof5203 qualified=0 stage=unexpected")

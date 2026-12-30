"""Run the standard corpus grader on five documents and report numeric receipts."""

import json
from pathlib import Path
import subprocess
import sys
import tempfile

REFERENCE = "1c0f457ec35307984aee079fe07e6aa892f68e1f"
STATUS = {"ok": 0, "error": 1, "timeout": 2}


def manifest(folder):
    records = {}
    for line in (folder / "manifest.tsv").read_text(encoding="utf-8").splitlines():
        if line.startswith("#") or not line:
            continue
        document, status, words, ocr, _noise, duration, *_ = line.split("\t")
        records[document] = STATUS.get(status, 3), int(words), int(ocr), int(duration)
    return records


def verify(executable, reference, selection):
    documents = selection.read_text(encoding="utf-8").splitlines()
    if len(documents) != 5 or len(set(documents)) != 5:
        return 2
    if (reference / "commit.txt").read_text(encoding="utf-8").strip() != REFERENCE:
        return 2
    original = manifest(reference)
    if any(original.get(name, (3, 0))[0] != 0 or original[name][1] == 0 for name in documents):
        return 2
    if not all((Path("test_documents") / name).is_file() for name in documents):
        return 2
    with tempfile.TemporaryDirectory(prefix="xberg-5542-full-") as directory:
        private = Path(directory)
        output = private / "results"
        command = [
            sys.executable, "scripts/ci/corpus-baseline.py", "run",
            "--exe", str(executable), "--root", "test_documents", "--out", str(output),
            "--only", str(selection), "--reference", str(reference), "--require-reference",
            "--ledger", str(private / "no-acceptances.tsv"), "--jobs", "1",
            "--timeout", "480", "--retry-budget", "0", "--noise-passes", "1",
            "--time-limit", "3550", "--scan-limit", "120",
        ]
        run = subprocess.run(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
        found = json.loads((output / "findings.json").read_text(encoding="utf-8"))
        measured = manifest(output)
        if found["reference"]["commit"] != REFERENCE or not found["words_graded"]:
            return 2
        if found["scope"] != "only" or set(measured) != set(documents) or run.returncode not in (0, 1):
            return 2
        rows = {row["path"]: row for row in found["rows"]}
        if not rows.keys() <= set(documents):
            return 2
        for case, document in enumerate(documents, 1):
            status, words, ocr, seconds = measured[document]
            row = rows.get(document, {})
            print(
                f"case={case} status={status} reference_words={original[document][1]} words={words} "
                f"ocr={ocr} seconds={seconds} graded_ok={int(document in found['ok'])} "
                f"lost={int(row.get('lost_real', 0))} numbers={int(row.get('lost_numbers', 0))} "
                f"partial={int(bool(row.get('partial', False)))}"
            )
        print(f"cases=5 grader_exit={run.returncode} regression_rows={len(rows)} run_findings={len(found['run'])}")
        return 0


if __name__ == "__main__":
    try:
        result = verify(*(Path(value) for value in sys.argv[1:]))
    except (OSError, ValueError, TypeError, KeyError, IndexError):
        result = 2
    if result:
        print("receipt_valid=0")
    sys.exit(result)

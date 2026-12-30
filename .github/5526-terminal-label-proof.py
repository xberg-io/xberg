"""Verify the rebased PDF reading order with fixed aggregate receipts."""

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile


CENTERED_FOOTER_TEST = (
    "pipeline::reading_order::xycut::tests::terminal_label_reads_centered_page_number_after_both_columns"
)
PAGE = 60
EXPECTED_WORDS = ("plumbing", "slogan")
MIXED_WORD = "plumbgan"
SUMMARIES = re.compile(
    r"^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured;",
    re.MULTILINE,
)


def receipt(line):
    print(line, flush=True)
    with Path(os.environ["GITHUB_STEP_SUMMARY"]).open("a", encoding="utf-8") as summary:
        summary.write(line + "\n")


def cargo(*args):
    with tempfile.TemporaryFile(mode="w+t", encoding="utf-8") as log:
        process = subprocess.run(["cargo", *args], stdout=log, stderr=subprocess.STDOUT, check=False)
        log.seek(0)
        return process.returncode, log.read()


def check_suite(label, args, expected, required_case=None):
    status, log = cargo(*args)
    launches = re.findall(r"^running (\d+) tests?$", log, re.MULTILINE)
    summaries = SUMMARIES.findall(log)
    selected = sum(map(int, launches))
    passed = sum(int(row[1]) for row in summaries)
    failed = sum(int(row[2]) for row in summaries)
    ignored = sum(int(row[3]) for row in summaries)
    measured = sum(int(row[4]) for row in summaries)
    case_passes = (
        len(re.findall(rf"^test {re.escape(required_case)} \.\.\. ok$", log, re.MULTILINE))
        if required_case
        else 0
    )
    receipt(
        f"{label} exit={status} launches={len(launches)} summaries={len(summaries)} "
        f"selected={selected} passed={passed} failed={failed} ignored={ignored} "
        f"measured={measured} centered_footer_passes={case_passes}"
    )
    if (
        status
        or len(launches) != 1
        or len(summaries) != 1
        or summaries[0][0] != "ok"
        or selected != expected
        or passed != selected
        or failed
        or ignored
        or measured
        or (required_case and case_passes != 1)
    ):
        raise SystemExit(1)


def verified_fixture():
    root = Path("test_documents")
    relative = os.environ["PUBLIC_FIXTURE"]
    manifest = json.loads((root / "corpus.lock.json").read_text(encoding="utf-8"))
    item = manifest["objects"][relative]
    path = root / relative
    with path.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    valid = path.stat().st_size == item["size"] and digest == item["sha256"]
    receipt(f"public_fixture_manifest_matches={int(valid)}")
    if not valid:
        raise SystemExit(1)
    return path


def verify_public_page(binary, fixture, fmt):
    process = subprocess.run(
        [
            binary, "extract", str(fixture), "--format", "json", "--content-format", fmt,
            "--no-cache", "--config-json", '{"pages":{"extract_pages":true}}',
        ],
        capture_output=True,
        check=False,
        timeout=240,
    )
    if process.returncode:
        receipt(f"public_{fmt} exit={process.returncode} selected_pages=0 matched_words=0 mixed_words=0")
        return False

    document = json.loads(process.stdout)["result"]
    if isinstance(document, list):
        (document,) = document
    pages = [page for page in document["pages"] if page["page_number"] == PAGE]
    words = re.findall(r"[^\W_]+", pages[0]["content"].casefold()) if len(pages) == 1 else []
    matched = sum(word in words for word in EXPECTED_WORDS)
    mixed = words.count(MIXED_WORD)
    receipt(f"public_{fmt} exit=0 selected_pages={len(pages)} matched_words={matched} mixed_words={mixed}")
    return len(pages) == 1 and matched == len(EXPECTED_WORDS) and mixed == 0


def main():
    fixture = verified_fixture()
    check_suite(
        "xy_cut", ["test", "--locked", "-p", "xberg-native-pdf", "--lib", "pipeline::reading_order::xycut"],
        170, CENTERED_FOOTER_TEST,
    )
    check_suite(
        "public_entry", ["test", "--locked", "-p", "xberg", "--features", "pdf",
                         "--test", "pdf_mixed_column_lines_4799"],
        2,
    )
    status, _ = cargo("build", "--locked", "-p", "xberg-cli", "--no-default-features", "--features",
                      "core-cli,pdf-surface", "--bin", "xberg")
    receipt(f"public_cli_build_exit={status}")
    if status:
        raise SystemExit(1)

    passed = sum(verify_public_page("./target/debug/xberg", fixture, fmt) for fmt in ("plain", "markdown"))
    receipt(f"public_modes_passed={passed} public_modes_expected=2")
    if passed != 2:
        raise SystemExit(1)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, TypeError, subprocess.TimeoutExpired) as error:
        receipt(f"proof_exception={type(error).__name__}")
        raise SystemExit(1) from None

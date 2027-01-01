"""Publish only counts comparing stock MSG extraction to body and child stages."""

import json
import runpy
import subprocess
import sys
from collections import Counter
from pathlib import Path

FIXTURES = ("email/attachment.msg", "email/test_email.msg", "email/unicode.msg")
BODY_ROUTES = {"plain", "html", "html_fallback", "rtf", "empty"}
MAX_BYTES = 16 * 1024 * 1024
MIME = "application/vnd.ms-outlook"


def capture(command, *, timeout, input_bytes=None):
    completed = subprocess.run(
        command,
        input=input_bytes,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        timeout=timeout,
        check=False,
    )
    if completed.returncode != 0 or len(completed.stdout) > 8 * MAX_BYTES:
        raise ValueError()
    return json.loads(completed.stdout)


def assembled(document):
    full = document["full_assembled"]
    return document["assembled"] if full is None else full


def stages(document, tokenize):
    result = {body: tokenize(document[body] or "") for body in ("plain", "html", "rtf", "structured")}
    result["any_body"] = result["plain"] | result["html"] | result["rtf"]
    for stage in ("non_image_children", "embedded_children"):
        counts = Counter()
        for text in document[stage]:
            counts.update(tokenize(text))
        result[stage] = counts
    result["known_sources"] = result["any_body"] | result["non_image_children"] | result["embedded_children"]
    result["diagnostic_assembly"] = tokenize(assembled(document))
    return result


def compare(grader, reference, number_reference, rel, parent, document):
    words = grader["words_of"](parent)
    numbers = grader["numbers_of"](parent)
    other = grader["other_readings"](parent)
    expected = grader["lists_in"](reference, rel)
    expected_numbers = grader["lists_in"](number_reference, rel)
    if expected is None or expected_numbers is None:
        raise ValueError()
    missing_words = Counter(grader["lost_words"](rel, expected.words, words, (expected.other, other), set(), []))
    missing_numbers = Counter(
        grader["lost_numbers"](
            rel,
            grader["missing_numbers"](expected_numbers.numbers, numbers),
            expected_numbers.numbers,
            numbers,
            set(),
            [],
        )
    )
    row = {
        "fixture": rel,
        "body_route": document["body_route"],
        "stock_parent_read": 1,
        "diagnostic_parent_matches_stock": int(parent == assembled(document)),
    }
    for body in ("plain", "html", "rtf"):
        row[f"{body}_present"] = int(document[body] is not None)
    for count in ("parsed_attachments", "parsed_embedded", "image_children", "ordinary_warnings", "embedded_warnings"):
        row[count] = document[count]
        if type(row[count]) is not int or row[count] < 0:
            raise ValueError()
    for name in ("non_image_children", "embedded_children"):
        row[name] = len(document[name])
    for unit, missing, tokenizer in (
        ("word", missing_words, grader["words_of"]),
        ("number", missing_numbers, grader["numbers_of"]),
    ):
        witnesses = stages(document, tokenizer)
        row[f"{unit}_deficit"] = missing.total()
        for witness, tokens in witnesses.items():
            row[f"{unit}_{witness}_overlap"] = (missing & tokens).total()
        row[f"{unit}_without_known_source"] = (missing - witnesses["known_sources"]).total()
    return row


def main():
    selector_path, corpus_path, ref_path, probe, cli = sys.argv[1:]
    selector = runpy.run_path(selector_path)
    reference = Path(ref_path)
    if (
        tuple(selector["DOCUMENTS"]) != FIXTURES
        or (reference / "commit.txt").read_text().strip() != selector["REFERENCE"]
    ):
        raise ValueError()
    grader = runpy.run_path("scripts/ci/corpus-baseline.py")
    number_reference = grader["newer_base"](reference)
    if number_reference is None:
        raise ValueError()

    rows = []
    for rel in FIXTURES:
        fixture = str(Path(corpus_path).resolve() / rel)
        stock = capture(
            [
                cli,
                "extract",
                fixture,
                "--config",
                "scripts/ci/corpus-baseline/config.json",
                "--format",
                "json",
                "--no-cache",
                "--ocr-no-cache",
            ],
            timeout=900,
        )["result"]
        parent = stock["content"]
        if stock["mime_type"] != MIME or not isinstance(parent, str) or not parent.strip() or len(parent) > MAX_BYTES:
            raise ValueError()
        document = capture([probe], timeout=900, input_bytes=json.dumps(fixture).encode())
        if document["body_route"] not in BODY_ROUTES:
            raise ValueError()
        rows.append(compare(grader, reference, number_reference, rel, parent, document))

    for row in rows:
        print(json.dumps(row), flush=True)
    print(
        json.dumps(
            {
                "selected_documents": len(FIXTURES),
                "stock_parent_reads": len(rows),
                "diagnostic_reads": len(rows),
                "prior_image_proof_word_deficit": 525,
                "prior_image_proof_number_deficit": 3,
                "prior_image_proof_children": 5,
                "current_stock_word_deficit": sum(row["word_deficit"] for row in rows),
                "current_stock_number_deficit": sum(row["number_deficit"] for row in rows),
            }
        ),
        flush=True,
    )


if __name__ == "__main__":
    try:
        main()
    except (AttributeError, LookupError, OSError, RuntimeError, TypeError, ValueError, subprocess.TimeoutExpired):
        print("attribution_failed=1", flush=True)
        sys.exit(1)

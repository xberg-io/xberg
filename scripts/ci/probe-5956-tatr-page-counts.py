"""Locate the public TATR token deficits using the archived Plain recorder."""

import argparse
import hashlib
import importlib.util
import json
from pathlib import Path

FIXTURE = "pdf/tatr.pdf"
ALIAS = "pdf/large.pdf"
FIXTURE_SHA = "9ed56fdf6cdac02a1b559b59e787b18eb26bf67fbcc216f7d4ba33e72a83d593"
TOKENIZER_SHA = "1ec2718d2165f764176ab0a62c9a657dec0c70e36c4382741249510ad348d38b"
LEDGER_SHA = "ce4a27baa8fa58b192f9f55376997a4821385b9381bd5729bd0c04c35c20462f"
REFERENCE_COMMIT = "1c0f457ec35307984aee079fe07e6aa892f68e1f"
TOKENS = ("X", "P")


def read_document(path):
    doc = json.loads(path.read_bytes())["result"]
    content = doc["content"]
    if doc["mime_type"] != "application/pdf" or not isinstance(content, str) or not content.strip():
        raise ValueError("invalid extraction")
    return doc


def token_pair(counts):
    return [counts[token] for token in TOKENS]


def report(**fields):
    print(json.dumps(fields, sort_keys=True), flush=True)


def page_rows(check, full, selected):
    if selected["content"] != full["content"]:
        return None, "content_bytes"
    if selected["extraction_method"] != full["extraction_method"]:
        return None, "method"
    if bool(selected["metadata"].get("ocr_used")) != bool(full["metadata"].get("ocr_used")):
        return None, "ocr"
    if selected.get("tables", []) != full.get("tables", []):
        return None, "table_shape"
    pages = selected.get("pages")
    if not isinstance(pages, list) or not (1 < len(pages) <= 128):
        return None, "page_count"
    if [page["page_number"] for page in pages] != list(range(1, len(pages) + 1)):
        return None, "page_ordinals"
    counts = [check.words_of(page["content"]) for page in pages]
    full_counts = check.words_of(full["content"])
    sums = sum((sum(row.values()) for row in counts))
    if sums != sum(full_counts.values()):
        return None, "total_page_word_sum"
    if [sum(row[token] for row in counts) for token in TOKENS] != token_pair(full_counts):
        return None, "target_page_word_sum"
    if sum(bool(row) for row in counts) == 0:
        return None, "empty_pages"
    return counts, "ok"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("fixture", "reference", "tokenizer", "ledger", "recorder", "recorder-pages", "current", "current-pages"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    args = parser.parse_args()
    for path, digest in ((args.fixture, FIXTURE_SHA), (args.tokenizer, TOKENIZER_SHA), (args.ledger, LEDGER_SHA)):
        if hashlib.sha256(path.read_bytes()).hexdigest() != digest:
            raise ValueError("pin")
    spec = importlib.util.spec_from_file_location("pinned_tatr_grader", args.tokenizer)
    if spec is None or spec.loader is None:
        raise ValueError("grader")
    check = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(check)
    ref = args.reference
    if (
        (ref / "commit.txt").read_text().strip() != REFERENCE_COMMIT
        or check.TOKENIZER_VERSION != 2
        or check.tokenizer_of(ref / "manifest.tsv") != 2
        or check.words_format(ref) != 2
        or check.reference_output_format(ref) != "plain"
        or "# test_documents e0c684de8beb8817b16d1ba451d56bdc38b7df72"
        not in (ref / "manifest.tsv").read_text().splitlines()
    ):
        raise ValueError("reference provenance")
    manifest = check.load_manifest(ref)
    if any(manifest[name]["status"] != "ok" for name in (FIXTURE, ALIAS)):
        raise ValueError("reference read status")
    want = check.reference_words(ref, FIXTURE)
    alternate = check.reference_other(ref, FIXTURE)
    if want != check.reference_words(ref, ALIAS) or alternate != check.reference_other(ref, ALIAS):
        raise ValueError("reference alias identity")
    if token_pair(want) != [14, 2] or sum(want.values()) <= 0:
        raise ValueError("reference target count")
    ledger = check.read_ledger(args.ledger)
    qualified = True
    page_counts = {}
    for lane, full_path, page_path in (
        ("recorder", args.recorder, args.recorder_pages),
        ("current", args.current, args.current_pages),
    ):
        full = read_document(full_path)
        text = full["content"]
        words, other = check.words_of(text), check.other_readings(text)
        method = full.get("extraction_method")
        native = method == "native" and not bool(full.get("metadata", {}).get("ocr_used"))
        losses = {
            alias: token_pair(check.lost_words(alias, want, words, (alternate, other), ledger, []))
            for alias in (FIXTURE, ALIAS)
        }
        total = sum(words.values())
        exact_reference = words == want and other == alternate
        targets_reference = token_pair(words) == token_pair(want) and token_pair(other) == token_pair(alternate)
        ordinary_ok = native and (
            targets_reference and total == sum(want.values())
            if lane == "recorder"
            else token_pair(words) == [0, 1] and token_pair(other) == [0, 0]
            and total == 8141 and all(v == [14, 1] for v in losses.values())
        )
        report(case=lane, native=native, total=total, archived_total=sum(want.values()),
               X_P=token_pair(words), alternate_X_P=token_pair(other),
               missing_X_P=losses, exact_reference=exact_reference, ordinary_ok=ordinary_ok)
        rows, reason = page_rows(check, full, read_document(page_path))
        page_counts[lane] = rows
        qualified &= ordinary_ok and rows is not None
        report(case=lane + "_pages", reason=reason, pages=len(rows) if rows else 0)
    recorder, current = page_counts.values()
    if not qualified or len(recorder) != len(current):
        raise ValueError("paired proof did not qualify")
    changed = 0
    for page, (before, after) in enumerate(zip(recorder, current, strict=True), 1):
        a, b = token_pair(before), token_pair(after)
        if a != b:
            changed += 1
            report(case="page_delta", page=page, recorder_X_P=a, current_X_P=b,
                   recorder_words=sum(before.values()), current_words=sum(after.values()))
    if changed == 0:
        raise ValueError("no localized discrepancy")
    report(case="paired_result", extractions=4, pages=len(recorder), changed_pages=changed)


if __name__ == "__main__":
    try:
        main()
    except Exception as exc:
        # Keep JSON, text, file paths and exception payloads private to the runner.
        report(case="rejected", category=type(exc).__name__)
        raise SystemExit(1) from None

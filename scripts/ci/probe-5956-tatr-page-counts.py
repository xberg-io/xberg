"""Attribute the frozen TATR X/P deficits to exact native Plain page ordinals."""

import argparse
from collections import Counter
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
REFERENCE_CORPUS = "e0c684de8beb8817b16d1ba451d56bdc38b7df72"
TOKENS = ("X", "P")
DEFICITS = [14, 1]


def report(**fields):
    print(json.dumps(fields, sort_keys=True), flush=True)


def token_pair(counts):
    return [counts.get(token, 0) for token in TOKENS]


class SchemaError(ValueError):
    def __init__(self, schema, field):
        self.schema = schema
        self.field = field


def require_fields(record, schema, *fields):
    if not isinstance(record, dict):
        raise SchemaError(schema, "object")
    for field in fields:
        if field not in record:
            raise SchemaError(schema, field)


def read_document(path):
    envelope = json.loads(path.read_bytes())
    require_fields(envelope, "envelope", "result")
    doc = envelope["result"]
    require_fields(doc, "document", "content", "mime_type", "metadata")
    require_fields(doc["metadata"], "metadata")
    content = doc["content"]
    if doc["mime_type"] != "application/pdf" or not isinstance(content, str) or not content.strip():
        raise ValueError("invalid extraction")
    return doc


def native(doc):
    return doc.get("extraction_method") == "native" and not bool(doc["metadata"].get("ocr_used"))


def page_count(doc):
    format_metadata = doc["metadata"].get("format") or {}
    count = format_metadata.get("page_count")
    if format_metadata.get("format_type") == "pdf" and type(count) is int and 1 < count <= 128:
        return count
    return None


def combined(rows):
    counts = Counter()
    for row in rows:
        counts.update(row)
    return counts


def page_rows(check, full, selected):
    if selected["content"] != full["content"]:
        return None, "content_bytes"
    if not native(selected):
        return None, "method_or_ocr"
    if selected.get("tables", []) != full.get("tables", []):
        return None, "table_payload"
    pages = selected.get("pages")
    expected = page_count(full)
    if expected is None or expected != page_count(selected):
        return None, "source_page_inventory"
    if not isinstance(pages, list) or len(pages) != expected:
        return None, "page_count"
    for page in pages:
        require_fields(page, "page", "page_number", "content")
    if [page["page_number"] for page in pages] != list(range(1, expected + 1)):
        return None, "page_ordinals"
    counts = [check.words_of(page["content"]) for page in pages]
    full_counts = check.words_of(full["content"])
    observed = combined(counts)
    if observed != full_counts:
        report(case="page_parity_mismatch", literal_missing=(full_counts - observed).total(),
               literal_extra=(observed - full_counts).total(),
               whole_X_P=token_pair(full_counts), combined_X_P=token_pair(observed))
        return None, "literal_word_multiset"
    other = [check.other_readings(page["content"]) for page in pages]
    other_sum = combined(other)
    full_other = check.other_readings(full["content"])
    if token_pair(other_sum) != token_pair(full_other):
        return None, "alternate_target_sum"
    if not any(counts):
        return None, "empty_pages"
    return list(zip(counts, other, strict=True)), "ok"


def compare_lane(check, want, alternate, ledger, lane, full_path, selected_path):
    full = read_document(full_path)
    text = full["content"]
    words, other = check.words_of(text), check.other_readings(text)
    losses = {
        alias: token_pair(check.lost_words(alias, want, words, (alternate, other), ledger, []))
        for alias in (FIXTURE, ALIAS)
    }
    total = sum(words.values())
    literal_exact = words == want and other == alternate
    if lane == "recorder":
        ordinary_ok = native(full) and literal_exact and all(value == [0, 0] for value in losses.values())
    else:
        ordinary_ok = (
            native(full) and token_pair(words) == [0, 1] and token_pair(other) == [0, 0]
            and total > 0 and all(value == DEFICITS for value in losses.values())
        )
    report(case=lane, native=native(full), total=total, archived_total=sum(want.values()),
           X_P=token_pair(words), alternate_X_P=token_pair(other),
           missing_X_P=losses, exact_reference=literal_exact, ordinary_ok=ordinary_ok,
           previous_stock_words=8141 if lane == "current" else None)
    rows, reason = page_rows(check, full, read_document(selected_path))
    report(case=lane + "_pages", reason=reason, pages=len(rows) if rows else 0,
           source_pages=page_count(full))
    return rows, ordinary_ok and rows is not None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("fixture", "reference", "tokenizer", "ledger", "recorder", "recorder-pages"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    for name in ("current", "current-pages"):
        parser.add_argument(f"--{name}", type=Path)
    args = parser.parse_args()
    if (args.current is None) != (args.current_pages is None):
        raise ValueError("current lane must be complete")
    if args.fixture.stat().st_size != 2_636_957:
        raise ValueError("fixture size")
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
        or f"# test_documents {REFERENCE_CORPUS}" not in (ref / "manifest.tsv").read_text().splitlines()
    ):
        raise ValueError("reference provenance")
    manifest = check.load_manifest(ref)
    require_fields(manifest, "manifest", FIXTURE, ALIAS)
    for alias in (FIXTURE, ALIAS):
        require_fields(manifest[alias], "manifest_row", "status", "words", "ocr")
    want = check.reference_words(ref, FIXTURE)
    alternate = check.reference_other(ref, FIXTURE)
    if (
        any(manifest[name]["status"] != "ok" or manifest[name]["words"] != want.total()
            or manifest[name]["ocr"] != 0 for name in (FIXTURE, ALIAS))
        or want != check.reference_words(ref, ALIAS) or alternate != check.reference_other(ref, ALIAS)
        or token_pair(want) != [14, 2] or not want
    ):
        raise ValueError("reference alias identity or counts")
    ledger = check.read_ledger(args.ledger)
    recorder, recorder_ok = compare_lane(check, want, alternate, ledger, "recorder", args.recorder, args.recorder_pages)
    if args.current is None:
        report(case="recorder_checkpoint", extractions=2, pages=len(recorder) if recorder else 0,
               qualified=recorder_ok)
        if not recorder_ok:
            raise ValueError("recorder did not qualify")
        return
    current, current_ok = compare_lane(check, want, alternate, ledger, "current", args.current, args.current_pages)
    if not recorder_ok or not current_ok:
        raise ValueError("paired lanes did not qualify")
    if len(recorder) != len(current):
        raise ValueError("page inventory disagreement")
    owners = []
    ambiguous = []
    extraneous = [0, 0]
    for page, ((before, before_alt), (after, after_alt)) in enumerate(zip(recorder, current, strict=True), 1):
        a, b = token_pair(before), token_pair(after)
        a_alt, b_alt = token_pair(before_alt), token_pair(after_alt)
        missing = [max(0, first - second) for first, second in zip(a, b, strict=True)]
        extra = [max(0, second - first) for first, second in zip(a, b, strict=True)]
        extraneous = [total + gain for total, gain in zip(extraneous, extra, strict=True)]
        if a != b or a_alt != b_alt:
            graded = [
                token_pair(check.lost_words(alias, before, after, (before_alt, after_alt), ledger, []))
                for alias in (FIXTURE, ALIAS)
            ]
            report(case="page_delta", page=page, recorder_X_P=a, current_X_P=b,
                   recorder_alt_X_P=a_alt, current_alt_X_P=b_alt, missing_X_P=missing, gained_X_P=extra,
                   graded_X_P=graded, recorder_words=before.total(), current_words=after.total())
            if not any(missing) or any(row != missing for row in graded):
                ambiguous.append(page)
            else:
                owners.append((page, missing))
    total_owners = [sum(counts[index] for _, counts in owners) for index in range(len(TOKENS))]
    if ambiguous or not owners or total_owners != DEFICITS or any(extraneous):
        report(case="unqualified_page_owners", ambiguous_pages=ambiguous, owned_X_P=total_owners, gained_X_P=extraneous)
        raise ValueError("page loss ownership does not reconcile")
    report(case="paired_result", extractions=4, pages=len(recorder), owner_pages=[page for page, _ in owners],
           owned_X_P=total_owners, gained_X_P=extraneous)


if __name__ == "__main__":
    try:
        main()
    except SchemaError as exc:
        report(case="rejected", category="schema", schema=exc.schema, field=exc.field)
        raise SystemExit(1) from None
    except (Exception, SystemExit) as exc:
        # The frozen grader can raise SystemExit with source-derived values. Relay only the category.
        if isinstance(exc, SystemExit) and exc.code == 0:
            raise
        report(case="rejected", category=type(exc).__name__)
        raise SystemExit(1) from None

"""Measure the reported public TATR token deficits against the archived Plain reference."""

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


def read_result(check, raw):
    doc = json.loads(raw.read_bytes())["result"]
    content = doc["content"]
    if doc["mime_type"] != "application/pdf" or not isinstance(content, str) or not content.strip():
        raise ValueError()
    method = doc["extraction_method"]
    if method not in ("native", "mixed", "ocr"):
        raise ValueError()
    words = check.words_of(content)
    if not words:
        raise ValueError()
    return content, words, check.other_readings(content), method, bool(doc.get("metadata", {}).get("ocr_used"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("fixture", "reference", "tokenizer", "ledger", "reported", "followup", "current"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    args = parser.parse_args()
    for path, digest in ((args.fixture, FIXTURE_SHA), (args.tokenizer, TOKENIZER_SHA), (args.ledger, LEDGER_SHA)):
        if hashlib.sha256(path.read_bytes()).hexdigest() != digest:
            raise ValueError()
    spec = importlib.util.spec_from_file_location("pinned_tatr_grader", args.tokenizer)
    if spec is None or spec.loader is None:
        raise ValueError()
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
        raise ValueError()
    manifest = check.load_manifest(ref)
    if any(manifest[name]["status"] != "ok" for name in (FIXTURE, ALIAS)):
        raise ValueError()
    want = check.reference_words(ref, FIXTURE)
    alternate = check.reference_other(ref, FIXTURE)
    if want != check.reference_words(ref, ALIAS) or alternate != check.reference_other(ref, ALIAS):
        raise ValueError()
    if want["X"] < 14 or want["P"] < 1:
        raise ValueError()
    ledger = check.read_ledger(args.ledger)
    historical = None
    for lane in ("reported", "followup", "current"):
        content, words, other, method, ocr = read_result(check, getattr(args, lane))
        expected = {}
        for name in (FIXTURE, ALIAS):
            loss = check.lost_words(name, want, words, (alternate, other), ledger, [])
            expected[name] = [loss.get(token, 0) for token in TOKENS]
        if lane == "reported":
            historical = all(counts == [14, 1] for counts in expected.values())
        print(json.dumps({
            "lane": lane,
            "method": method,
            "ocr_used": ocr,
            "words": sum(words.values()),
            "reference_X_P": [want[token] for token in TOKENS],
            "literal_X_P": [words[token] for token in TOKENS],
            "alternate_X_P": [other[token] for token in TOKENS],
            "graded_missing_X_P_by_alias": expected,
            "math_glyph_counts": [content.count(glyph) for glyph in ("∑", "∏", "∫")],
        }), flush=True)
    print(json.dumps({"completed_reads": 3, "reported_X14_P1_reproduced": historical}), flush=True)
    if not historical:
        raise SystemExit("Historical X/P receipt did not match the issue; attribution is unqualified")


if __name__ == "__main__":
    try:
        main()
    except (AttributeError, LookupError, OSError, TypeError, ValueError):
        raise SystemExit("Pinned TATR historical comparison did not complete") from None

"""Compare one public arXiv page with the pinned Plain corpus reference."""

import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
from types import ModuleType

FIXTURE = "pdf/regression_pages/arxiv-2305.08917v2-p2.pdf"
FIXTURE_SHA256 = "ec749091afdcb2cd3dd2e6f8b0131154b74f1a9f0aab5799523e7b24ae3c2bc5"
TOKENIZER_SHA256 = "1ec2718d2165f764176ab0a62c9a657dec0c70e36c4382741249510ad348d38b"
LEDGER_SHA256 = "ce4a27baa8fa58b192f9f55376997a4821385b9381bd5729bd0c04c35c20462f"
REFERENCE_COMMIT = "1c0f457ec35307984aee079fe07e6aa892f68e1f"
TOKENS = ("P", "Q", "VU", "X", "XY")
REFERENCE_COUNTS = (2, 2, 2, 2, 1)


def load_grader(tokenizer_path: Path) -> ModuleType:
    spec = importlib.util.spec_from_file_location("pinned_corpus_baseline", tokenizer_path)
    if spec is None or spec.loader is None:
        raise ValueError
    grader = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(grader)
    return grader


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture", type=Path, required=True)
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--tokenizer", type=Path, required=True)
    parser.add_argument("--ledger", type=Path, required=True)
    parser.add_argument("--current", type=Path, required=True)
    args = parser.parse_args()

    for path, digest in (
        (args.fixture, FIXTURE_SHA256),
        (args.tokenizer, TOKENIZER_SHA256),
        (args.ledger, LEDGER_SHA256),
    ):
        if hashlib.sha256(path.read_bytes()).hexdigest() != digest:
            raise ValueError

    grader = load_grader(args.tokenizer)
    reference = args.reference
    if (
        (reference / "commit.txt").read_text().strip() != REFERENCE_COMMIT
        or grader.TOKENIZER_VERSION != 2
        or grader.tokenizer_of(reference / "manifest.tsv") != 2
        or grader.words_format(reference) != 2
        or grader.reference_output_format(reference) != "plain"
        or "# test_documents e0c684de8beb8817b16d1ba451d56bdc38b7df72"
        not in (reference / "manifest.tsv").read_text().splitlines()
    ):
        raise ValueError
    if grader.load_manifest(reference)[FIXTURE]["status"] != "ok":
        raise ValueError

    expected = grader.reference_words(reference, FIXTURE)
    alternate = grader.reference_other(reference, FIXTURE)
    reference_target = [expected[token] for token in TOKENS]
    if tuple(reference_target) != REFERENCE_COUNTS:
        raise ValueError

    document = json.loads(args.current.read_bytes())["result"]
    content = document["content"]
    if (
        document["mime_type"] != "application/pdf"
        or not isinstance(content, str)
        or not content.strip()
        or document["extraction_method"] not in ("native", "mixed", "ocr")
    ):
        raise ValueError
    words = grader.words_of(content)
    other = grader.other_readings(content)
    if not words:
        raise ValueError
    missing = grader.lost_words(FIXTURE, expected, words, (alternate, other), grader.read_ledger(args.ledger), [])
    print(
        json.dumps(
            {
                "case": "arxiv_2305_08917_p2",
                "fixture_sha256": FIXTURE_SHA256,
                "method": document["extraction_method"],
                "ocr_used": bool(document.get("metadata", {}).get("ocr_used")),
                "reference_words": sum(expected.values()),
                "current_words": sum(words.values()),
                "reference_targets": reference_target,
                "current_targets": [words[token] for token in TOKENS],
                "alternate_targets": [other[token] for token in TOKENS],
                "graded_missing_targets": [missing.get(token, 0) for token in TOKENS],
                "read_count": 1,
            },
            sort_keys=True,
        ),
        flush=True,
    )


if __name__ == "__main__":
    try:
        main()
    except Exception as exc:
        print(json.dumps({"case": "rejected", "category": type(exc).__name__}), flush=True)
        raise SystemExit(1) from None

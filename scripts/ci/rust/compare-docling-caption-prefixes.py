"""Compare runner-local prefix receipts without printing any PDF text."""

import argparse
import hashlib
import json
import re
from collections import Counter
from pathlib import Path

HISTORICAL_PREFIX_SHA = "bdfa470cedbc17fd703a36120f7c9e58ca3dc75d66937ffd83cc8bcad9fd5003"


def words(text: str) -> list[str]:
    return re.findall(r"[^ \t\r\n]+", text)


def paragraphs(prefix: str) -> list[list[str]]:
    if not prefix.endswith("\n\n"):
        raise ValueError("the page lacks a separate caption paragraph")
    return [words(paragraph) for paragraph in prefix[:-2].split("\n\n")]


def structural_words(nodes: list[list]) -> list[tuple]:
    signature = []
    for content, parent, children in nodes:
        content = content.copy()
        if content["node_type"] == "paragraph":
            content["text"] = paragraphs(content["text"] + "\n\n")
        signature.append((content, parent, children))
    return signature


def compare(historical: Path, candidate: Path) -> None:
    old_prefix, old_nodes = json.loads(historical.read_bytes())
    new_prefix, new_nodes = json.loads(candidate.read_bytes())
    old_sha = hashlib.sha256(old_prefix.encode("utf-8")).hexdigest()
    new_sha = hashlib.sha256(new_prefix.encode("utf-8")).hexdigest()
    old_words = words(old_prefix)
    new_words = words(new_prefix)
    missing = (Counter(old_words) - Counter(new_words)).total()
    additional = (Counter(new_words) - Counter(old_words)).total()
    old_paragraphs, new_paragraphs = paragraphs(old_prefix), paragraphs(new_prefix)
    historical_attested = old_sha == HISTORICAL_PREFIX_SHA
    same_order = old_words == new_words
    same_paragraphs = old_paragraphs == new_paragraphs
    same_structure = structural_words(old_nodes) == structural_words(new_nodes)
    print(
        f"prefix historical_attested={historical_attested} exact_bytes={old_sha == new_sha} "
        f"historical_sha256={old_sha} candidate_sha256={new_sha} "
        f"words={len(old_words)}/{len(new_words)} missing={missing} additional={additional} "
        f"ordered_exact={same_order} paragraphs={len(old_paragraphs)}/{len(new_paragraphs)} "
        f"same_paragraphs={same_paragraphs} nodes={len(old_nodes)}/{len(new_nodes)} "
        f"same_structure={same_structure}"
    )
    if not (historical_attested and old_words and old_nodes and same_order and same_paragraphs and same_structure):
        raise SystemExit("The historical prefix is unverified or evidence of text and structure parity is incomplete.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("historical", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    compare(args.historical, args.candidate)

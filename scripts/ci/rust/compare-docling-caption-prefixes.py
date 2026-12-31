"""Compare runner-local prefix receipts without printing any PDF text."""

import argparse
import hashlib
import json
import re
from collections import Counter
from difflib import SequenceMatcher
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


def report_word_alignment(old_words: list[str], new_words: list[str]) -> None:
    matcher = SequenceMatcher(None, old_words, new_words, autojunk=False)
    edits = [(tag, a, b - a, c, d - c) for tag, a, b, c, d in matcher.get_opcodes() if tag != "equal"]
    for tag, old_start, old_length, new_start, new_length in edits[:12]:
        print(
            f"prefix token_edit={tag} old_start={old_start} old_count={old_length} "
            f"new_start={new_start} new_count={new_length}"
        )
    print(f"prefix token_edit_runs={len(edits)}")


def report_structure(old: list, new: list) -> None:
    types_differ = []
    topology_differs = []
    content_differs = []
    for index, ((old_content, old_parent, old_children), (new_content, new_parent, new_children)) in enumerate(
        zip(old, new, strict=False)
    ):
        if old_content.get("node_type") != new_content.get("node_type"):
            types_differ.append(index)
        if (old_parent, old_children) != (new_parent, new_children):
            topology_differs.append(index)
        if old_content != new_content:
            content_differs.append(index)
    print(
        f"prefix structure_extra={abs(len(old) - len(new))} "
        f"type_positions={len(types_differ)} first_type_positions={types_differ[:12]} "
        f"edge_positions={len(topology_differs)} first_edge_positions={topology_differs[:12]} "
        f"content_positions={len(content_differs)} first_content_positions={content_differs[:12]}"
    )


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
    old_structure, new_structure = structural_words(old_nodes), structural_words(new_nodes)
    same_structure = old_structure == new_structure
    print(
        f"prefix historical_attested={historical_attested} exact_bytes={old_sha == new_sha} "
        f"historical_sha256={old_sha} candidate_sha256={new_sha} "
        f"words={len(old_words)}/{len(new_words)} missing={missing} additional={additional} "
        f"ordered_exact={same_order} paragraphs={len(old_paragraphs)}/{len(new_paragraphs)} "
        f"same_paragraphs={same_paragraphs} nodes={len(old_nodes)}/{len(new_nodes)} "
        f"same_structure={same_structure}"
    )
    report_word_alignment(old_words, new_words)
    changed_paragraphs = [
        index for index, (old, new) in enumerate(zip(old_paragraphs, new_paragraphs, strict=False)) if old != new
    ]
    print(
        f"prefix paragraph_positions={len(changed_paragraphs)} first_paragraph_positions={changed_paragraphs[:12]} "
        f"paragraph_extra={abs(len(old_paragraphs) - len(new_paragraphs))}"
    )
    for index in changed_paragraphs[:12]:
        old, new = old_paragraphs[index], new_paragraphs[index]
        old_counts, new_counts = Counter(old), Counter(new)
        print(
            f"prefix paragraph={index} old_words={len(old)} new_words={len(new)} "
            f"missing={(old_counts - new_counts).total()} added={(new_counts - old_counts).total()}"
        )
    report_structure(old_structure, new_structure)
    if not (historical_attested and old_words and old_nodes and same_order and same_paragraphs and same_structure):
        raise SystemExit("The historical prefix is unverified or evidence of text and structure parity is incomplete.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("historical", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    compare(args.historical, args.candidate)

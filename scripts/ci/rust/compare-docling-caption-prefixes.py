"""Compare runner-local prefix receipts without printing any PDF text."""

import argparse
import hashlib
import json
import re
from collections import Counter
from difflib import SequenceMatcher
from pathlib import Path

KNOWN_SUBSTITUTIONS = (34, 109, 434)
KNOWN_EDGE_CHANGES = (305, 306)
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


def find_windows(source: list[str], phrase: list[str]) -> int:
    if not phrase:
        return 0
    return sum(source[index : index + len(phrase)] == phrase for index, word in enumerate(source) if word == phrase[0])


def report_word_alignment(old_words: list[str], new_words: list[str], digital: list[str]) -> None:
    matcher = SequenceMatcher(None, old_words, new_words, autojunk=False)
    edits = [(tag, a, b - a, c, d - c) for tag, a, b, c, d in matcher.get_opcodes() if tag != "equal"]
    expected = [("replace", index, 1, index, 1) for index in KNOWN_SUBSTITUTIONS]
    print(f"prefix token_edit_runs={len(edits)} known_substitution_sites={edits == expected}")
    for index in KNOWN_SUBSTITUTIONS:
        if ("replace", index, 1, index, 1) not in edits:
            print(f"digital prefix_position={index} substitution_observed=false")
            continue
        left = old_words[index - 2 : index]
        right = old_words[index + 1 : index + 3]
        if left != new_words[index - 2 : index] or right != new_words[index + 1 : index + 3]:
            print(f"digital prefix_position={index} substitution_observed=true stable_context=false")
            continue
        if not digital:
            print(f"digital prefix_position={index} substitution_observed=true source_comparison=unverified")
            continue
        windows = [
            digital[at + 2]
            for at in range(len(digital) - 4)
            if digital[at : at + 2] == left and digital[at + 3 : at + 5] == right
        ]
        historical, candidate = old_words[index], new_words[index]
        old_exact = windows.count(historical)
        new_exact = windows.count(candidate)
        old_folded = sum(word.casefold() == historical.casefold() for word in windows)
        new_folded = sum(word.casefold() == candidate.casefold() for word in windows)
        print(
            f"digital prefix_position={index} substitution_observed=true stable_context=true "
            f"contexts={len(windows)} historical_exact={old_exact} candidate_exact={new_exact} "
            f"historical_casefold={old_folded} candidate_casefold={new_folded} "
            f"context_unambiguous={len(windows) == 1}"
        )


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


def owner_signature(nodes: list[list], index: int | None) -> tuple | None:
    if index is None:
        return None
    content, _, _, page = nodes[index]
    kind = content["node_type"]
    text = content.get("text", "")
    return (kind, page, words(text)) if isinstance(text, str) else (kind, page, [])


def source_matches(signature: tuple | None, digital: list[str]) -> int:
    if signature is None:
        return 0
    _, page, tokens = signature
    return find_windows(digital, tokens) if page == 9 else 0


def report_edge_owners(
    old_indices: list[int], new_indices: list[int], old_full: list, new_full: list, digital: list[str]
) -> None:
    unresolved = 0
    for position in KNOWN_EDGE_CHANGES:
        if position >= min(len(old_indices), len(new_indices)):
            print(f"edge position={position} present=false")
            unresolved += 1
            continue
        old, new = old_full[old_indices[position]], new_full[new_indices[position]]
        old_parent, new_parent = owner_signature(old_full, old[1]), owner_signature(new_full, new[1])
        old_children = [owner_signature(old_full, index) for index in old[2]]
        new_children = [owner_signature(new_full, index) for index in new[2]]
        digital_parent = (
            f"{source_matches(old_parent, digital)}/{source_matches(new_parent, digital)}" if digital else "unverified"
        )
        same_parent_text = old_parent is not None and old_parent == new_parent and bool(old_parent[2])
        unresolved += 1
        print(
            f"edge position={position} present=true changed={(old[1], old[2]) != (new[1], new[2])} "
            f"old_parent={old_parent is not None} new_parent={new_parent is not None} "
            f"same_parent_text={same_parent_text} child_counts={len(old_children)}/{len(new_children)} "
            f"same_positioned_child_contents={old_children == new_children} "
            f"digital_parent_text_matches={digital_parent}"
        )
    # A digital Plain reading supplies text, not the OCR structure hierarchy.
    print(f"edge hierarchy_unresolved={unresolved}")


def compare(historical: Path, candidate: Path, digital_path: Path | None) -> None:
    digital = words(digital_path.read_text()) if digital_path is not None else []
    if not digital:
        print("digital source_comparison=unverified")
    old_prefix, old_indices, old_full = json.loads(historical.read_bytes())
    new_prefix, new_indices, new_full = json.loads(candidate.read_bytes())
    old_nodes = [old_full[index][:3] for index in old_indices]
    new_nodes = [new_full[index][:3] for index in new_indices]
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
    report_word_alignment(old_words, new_words, digital)
    report_edge_owners(old_indices, new_indices, old_full, new_full, digital)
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
    parser.add_argument("--digital", type=Path, help="optional text extracted from the pinned digital page nine")
    args = parser.parse_args()
    compare(args.historical, args.candidate, args.digital)

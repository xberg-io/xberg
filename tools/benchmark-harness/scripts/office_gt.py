#!/usr/bin/env python3
"""Generate markdown and plaintext ground truth for office, ebook and HTML documents.

The benchmark scores pandoc in the docx, pptx, xlsx, html, epub and odt cohorts, so its own output
cannot be the ground truth there. This walks each format with a reader that is not a benchmarked
framework (and never xberg) and renders the result in the conventions the scorer parses: ATX
headings, `-`/`1.` list items, GFM pipe tables and `![](image)` image placeholders.

| Format             | Reader (`ground_truth.source`)       |
| ------------------ | ------------------------------------ |
| docx               | python-docx body walk                |
| pptx               | python-pptx shape walk               |
| xlsx, xlsm         | openpyxl cached cell values          |
| odt, ods, odp      | odfpy element walk                   |
| epub               | stdlib zipfile OPF spine + html walk |
| html, htm, xhtml   | stdlib html.parser DOM walk          |

Usage:
    office_gt.py DOC [DOC ...] [--text]          # print markdown (or plaintext) to stdout
    office_gt.py --fixtures 'tools/benchmark-harness/fixtures/**/*.json' --diff
    office_gt.py --fixtures 'tools/benchmark-harness/fixtures/**/*.json' --test-documents PATH

`--fixtures` touches only fixtures whose current `ground_truth.source` names a benchmarked framework
(any `expected_frameworks` entry, plus xberg) or a source passed with `--also-source`. `--diff`
reports the token-level change per fixture and writes nothing.
"""

from __future__ import annotations

import argparse
import contextlib
import json
import re
import sys
import unicodedata
from collections import Counter
from dataclasses import dataclass
from pathlib import Path, PurePosixPath

from office_gt_blocks import render_markdown, render_text
from office_gt_docx import docx_blocks
from office_gt_markup import epub_blocks, html_file_blocks
from office_gt_odf import odf_blocks
from office_gt_ooxml import pptx_blocks, xlsx_blocks
from office_gt_text import EXTRACTORS as TEXT_EXTRACTORS

READER_SOURCES = {
    "docx": "python-docx",
    "pptx": "python-pptx",
    "xlsx": "openpyxl",
    "xlsm": "openpyxl",
    "odt": "odfpy",
    "ods": "odfpy",
    "odp": "odfpy",
    "epub": "epub_spine",
    "html": "html_parser",
    "htm": "html_parser",
    "xhtml": "html_parser",
    **{kind: source for kind, (source, _) in TEXT_EXTRACTORS.items()},
}


# ---------------------------------------------------------------------------------------------
# Dispatch
# ---------------------------------------------------------------------------------------------

_EXTRACTORS = {
    "docx": docx_blocks,
    "pptx": pptx_blocks,
    "xlsx": xlsx_blocks,
    "xlsm": xlsx_blocks,
    "odt": odf_blocks,
    "ods": odf_blocks,
    "odp": odf_blocks,
    "epub": epub_blocks,
    "html": html_file_blocks,
    "htm": html_file_blocks,
    "xhtml": html_file_blocks,
    **{kind: reader for kind, (_, reader) in TEXT_EXTRACTORS.items()},
}


def convert(path: Path, file_type: str | None = None) -> tuple[str, str, str]:
    """(markdown, text, reader source name) for one document."""
    kind = (file_type or path.suffix.lstrip(".")).lower()
    if kind not in _EXTRACTORS:
        raise ValueError(f"unsupported format: {kind}")
    blocks = _EXTRACTORS[kind](path)
    return render_markdown(blocks), render_text(blocks), READER_SOURCES[kind]


# ---------------------------------------------------------------------------------------------
# Fixture rewrite and diff
# ---------------------------------------------------------------------------------------------

_MD_LINK = re.compile(r"!?\[([^\]]*)\]\([^)]*\)")


def tokenize(text: str) -> list[str]:
    """Approximates the harness's `quality::tokenize` (NFKC, lowercase, alphanumerics plus `.`/`,`)."""
    text = unicodedata.normalize("NFKC", _MD_LINK.sub(r"\1", text)).lower().replace("|", " ")
    tokens = []
    for word in text.split():
        kept = "".join(ch for ch in word if ch.isalnum() or ch in ".,").strip(".,")
        if kept:
            tokens.append(kept)
    return tokens


def token_f1(old: list[str], new: list[str]) -> float:
    """Multiset token F1 between two token lists (1.0 when both are empty)."""
    if not old and not new:
        return 1.0
    common = sum((Counter(old) & Counter(new)).values())
    return 2 * common / (len(old) + len(new))


def structure_counts(md: str) -> dict[str, int]:
    """Line-level counts of headings, list items, tables and images in markdown."""
    lines = md.splitlines()
    return {
        "H": sum(1 for line in lines if re.match(r"#{1,6}\s", line)),
        "L": sum(1 for line in lines if re.match(r"\s*([-*+]|\d{1,9}[.)])\s", line)),
        "T": sum(1 for line in lines if re.match(r"\|?\s*:?-{3,}:?\s*(\|\s*:?-{3,}:?\s*)*\|?\s*$", line)),
        "I": len(re.findall(r"!\[", md)),
    }


def _resolve(fixture_path: Path, relative: str, test_documents: Path | None) -> Path:
    parts = PurePosixPath(relative).parts
    if test_documents is not None and "test_documents" in parts:
        return test_documents.joinpath(*parts[parts.index("test_documents") + 1 :])
    return (fixture_path.parent / relative).resolve()


def _ground_truth_span(text: str) -> tuple[int, int]:
    """[start, end) of the `ground_truth` object's braces in fixture JSON text."""
    match = re.search(r'"ground_truth"\s*:\s*\{', text)
    if not match:
        raise ValueError("fixture has no ground_truth object")
    depth, in_string, escaped = 0, False, False
    for index in range(match.end() - 1, len(text)):
        char = text[index]
        if in_string:
            escaped = not escaped and char == "\\"
            if char == '"' and not escaped:
                in_string = False
            continue
        if char == '"':
            in_string = True
        elif char == "{":
            depth += 1
        elif char == "}":
            depth -= 1
            if depth == 0:
                return match.end() - 1, index + 1
    raise ValueError("unterminated ground_truth object")


def update_fixture_text(text: str, source: str, markdown_file: str | None = None) -> str:
    """Set `ground_truth.source` (and optionally add `markdown_file`) without reformatting the JSON."""
    start, end = _ground_truth_span(text)
    block = text[start:end]
    block, count = re.subn(r'("source"\s*:\s*)"(?:[^"\\]|\\.)*"', lambda m: f'{m.group(1)}"{source}"', block, count=1)
    if count != 1:
        raise ValueError("ground_truth has no source field")
    if markdown_file is not None:
        indent = re.match(r'\{(\s*)"', block)
        lead = indent.group(1) if indent else " "
        block = "{" + f"{lead}{json.dumps('markdown_file')}: {json.dumps(markdown_file)}," + block[1:]
    updated = text[:start] + block + text[end:]
    ground_truth = json.loads(updated)["ground_truth"]
    if ground_truth.get("source") != source or (
        markdown_file is not None and ground_truth.get("markdown_file") != markdown_file
    ):
        raise ValueError("fixture edit did not produce the expected ground_truth")
    return updated


def competitor_names(fixture_dir: Path) -> set[str]:
    """Every framework any fixture benchmarks, plus xberg itself."""
    names = {"xberg"}
    for path in fixture_dir.rglob("*.json"):
        with contextlib.suppress(OSError, ValueError, AttributeError, TypeError):
            names |= set(json.loads(path.read_text("utf-8")).get("expected_frameworks") or [])
    return names


@dataclass
class _Options:
    diff: bool
    test_documents: Path | None
    replace_sources: set[str]
    add_markdown: bool


def process_fixture(path: Path, options: _Options) -> tuple[str, str]:
    """(status, detail) for one fixture: rewrite or diff its ground truth, or say why it was skipped."""
    raw = path.read_text("utf-8")
    fixture = json.loads(raw)
    ground_truth = fixture.get("ground_truth")
    if not isinstance(ground_truth, dict):
        return "skip", "no ground_truth"
    source = ground_truth.get("source", "")
    if source not in options.replace_sources:
        return "skip", f"source {source!r} is not a benchmarked framework"
    kind = (fixture.get("file_type") or Path(fixture.get("document", "")).suffix.lstrip(".")).lower()
    if kind not in _EXTRACTORS:
        return "skip", f"no independent reader for {kind}"
    text_rel, md_rel = ground_truth.get("text_file"), ground_truth.get("markdown_file")
    added_md = None
    if md_rel is None and options.add_markdown and text_rel:
        md_rel = added_md = re.sub(r"\.txt$", "", text_rel) + ".md"
    document = _resolve(path, fixture["document"], options.test_documents)
    md, txt, reader = convert(document, kind)
    if not txt.strip() and not md.strip():
        return "error", f"{reader} produced nothing for {document}"
    targets = [(rel, content) for rel, content in ((text_rel, txt), (md_rel, md)) if rel]
    if options.diff:
        return "diff", _diff_report(path, options, source, reader, targets)
    for rel, content in targets:
        target = _resolve(path, rel, options.test_documents)
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content, encoding="utf-8", newline="\n")
    path.write_text(update_fixture_text(raw, reader, added_md), encoding="utf-8", newline="\n")
    return "rewrite", f"{source} -> {reader} ({', '.join(rel for rel, _ in targets)})"


def _diff_report(path: Path, options: _Options, source: str, reader: str, targets: list[tuple[str, str]]) -> str:
    parts = [f"{source} -> {reader}"]
    for rel, content in targets:
        target = _resolve(path, rel, options.test_documents)
        old = target.read_text("utf-8", errors="replace") if target.exists() else ""
        if rel.endswith(".md"):
            before, after = structure_counts(old), structure_counts(content)
            parts.append("md " + " ".join(f"{key} {before[key]}->{after[key]}" for key in before))
            if not target.exists():
                parts.append("md new file")
            continue
        old_tokens, new_tokens = tokenize(old), tokenize(content)
        removed = (Counter(old_tokens) - Counter(new_tokens)).most_common(5)
        added = (Counter(new_tokens) - Counter(old_tokens)).most_common(5)
        parts.append(
            f"txt F1 {token_f1(old_tokens, new_tokens):.3f} tokens {len(old_tokens)}->{len(new_tokens)}"
            f" -{[token for token, _ in removed]} +{[token for token, _ in added]}"
        )
    return "  ".join(parts)


def process_fixtures(pattern: str, options: _Options) -> int:
    """Rewrite or diff every fixture matching `pattern`; returns the process exit code."""
    pattern_path = Path(pattern)
    base = Path(pattern_path.anchor) if pattern_path.is_absolute() else Path()
    relative = str(pattern_path.relative_to(base)) if pattern_path.is_absolute() else pattern
    paths = sorted(p for p in base.glob(relative) if p.suffix == ".json")
    if not paths:
        print(f"no fixture matches {pattern}", file=sys.stderr)
        return 2
    statuses: Counter[str] = Counter()
    for path in paths:
        try:
            status, detail = process_fixture(path, options)
        except Exception as exc:
            status, detail = "error", f"{type(exc).__name__}: {exc}"
        statuses[status] += 1
        if status != "skip" or not detail.startswith("source"):
            print(f"{status:7} {path}  {detail}")
    print(f"{len(paths)} fixtures: " + ", ".join(f"{count} {status}" for status, count in sorted(statuses.items())))
    return 1 if statuses["error"] else 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("documents", nargs="*", type=Path, help="documents to convert and print")
    parser.add_argument("--text", action="store_true", help="print the plaintext ground truth instead of markdown")
    parser.add_argument("--fixtures", help="glob of fixture JSON files whose ground truth to rewrite")
    parser.add_argument("--diff", action="store_true", help="with --fixtures: report differences, write nothing")
    parser.add_argument("--test-documents", type=Path, help="test_documents checkout that fixture paths resolve into")
    parser.add_argument(
        "--also-source",
        action="append",
        default=[],
        help="also replace ground truth whose source is this (repeatable), e.g. odfpy",
    )
    parser.add_argument(
        "--add-markdown",
        action="store_true",
        help="write a .md next to the .txt for fixtures that declare none, and add markdown_file",
    )
    args = parser.parse_args(argv)
    if args.fixtures:
        fixture_dir = Path(__file__).resolve().parent.parent / "fixtures"
        options = _Options(
            diff=args.diff,
            test_documents=args.test_documents.resolve() if args.test_documents else None,
            replace_sources=competitor_names(fixture_dir) | set(args.also_source),
            add_markdown=args.add_markdown,
        )
        return process_fixtures(args.fixtures, options)
    if not args.documents:
        parser.error("give documents to convert or --fixtures")
    for document in args.documents:
        md, txt, _ = convert(document)
        sys.stdout.write(txt if args.text else md)
    return 0


if __name__ == "__main__":
    sys.exit(main())

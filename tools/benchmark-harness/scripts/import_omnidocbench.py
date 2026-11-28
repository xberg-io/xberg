"""Import OmniDocBench pages as private, reference-only benchmark fixtures.

OmniDocBench's dataset card allows research use only, not commercial use, and its pages are
third-party documents. So, like the XFUND cohort, nothing derived from it is committed except
descriptors and the cohort selection:

  - fixtures-reference/omnidocbench/<id>.json      committed descriptor, `metadata.opt_in`
  - test_documents/.reference-ocr-cache/omnidocbench/pdf/<id>.pdf              original PDF page
  - test_documents/.reference-ocr-cache/omnidocbench/ground_truth/pdf/<id>.*   ground truth:
      .md / .txt            text ground truth: the categories upstream's end2end evaluation scores
      .html                 the source HTML of every table, in reading order (real rowspan/colspan)
      .structural.json      typed structural sidecar built from .md + .html (build_structural_sidecar)
      .formulas.json        display formulas as LaTeX, for the formula-quality scorer
      .ignorable.json       blocks upstream neither rewards nor penalizes (headers, footers, page
                            numbers, page footnotes, captions, ...), with furniture flagged
      .layout.json          every original annotation, bound to the PDF and annotation hashes
  - corpus.lock.fragment.json in the cache root: path/sha256/size pins to merge into
    test_documents/reference_ocr/corpus.lock.json before publishing to the private bucket.

Modes:
    import_omnidocbench.py <dataset_dir> <repo_root>                    every page with a PDF
    import_omnidocbench.py <dataset_dir> <repo_root> --stratify          freeze a stratified subset
    import_omnidocbench.py <dataset_dir> <repo_root> --select <lock>     re-import a frozen subset

`--stratify` picks `--target` pages stratified by page_attribute data_source x language x layout
(deterministic for a `--seed`), writes the selection lock `cohorts/<name>.selection.json` and the
cohort manifest `cohorts/<name>.json`. `--select` re-imports exactly the pages a lock names. Both
require OmniDocBench.json to match the SHA-256 pinned in data/omnidocbench-upstream.json.

Ground-truth rules follow upstream `src/dataset/end2end_dataset.py` at the pinned evaluator
revision: blocks are ordered by the annotation `order`, blocks joined by a `truncated` relation
are concatenated in order, and `ignore: true` blocks are dropped. OmniDocBench titles carry no
level (no title attribute names one), so every title is a level-2 heading unless an annotation
supplies an integer `title_level`/`level`; fixtures record `heading_levels: "unannotated"`.
"""

from __future__ import annotations

import argparse
import hashlib
import html
import json
import os
import re
import shutil
import sys
from collections import defaultdict
from dataclasses import dataclass, field
from html.parser import HTMLParser
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPT_DIR))
from build_structural_sidecar import build_for_markdown_file  # noqa: E402

DEFAULT_UPSTREAM = SCRIPT_DIR / "data" / "omnidocbench-upstream.json"
UPSTREAM_SOURCE_KEY = "omnidocbench-v1"
FIXTURE_SUBDIR = "omnidocbench"
CACHE_SUBDIR = Path("test_documents") / ".reference-ocr-cache" / "omnidocbench"
LOCK_FRAGMENT = "corpus.lock.fragment.json"
DEFAULT_COHORT_NAME = "omnidocbench-v1"
DEFAULT_TARGET_PAGES = 150
DEFAULT_SEED = 20261128
DEFAULT_BATCH_SIZE = 10
DEFAULT_TITLE_LEVEL = 2
MAX_HEADING_LEVEL = 6
SMALL_DOCUMENT_BYTES = 500_000
STRATA_ATTRIBUTES = ("data_source", "language", "layout")

# The same competitor set the committed native PDF cohorts expect (native-pdf-structured-v1). ~keep
COMPETITOR_FRAMEWORKS = [
    "xberg",
    "docling",
    "liteparse",
    "markitdown",
    "mineru",
    "pdfminer",
    "pdfplumber",
    "pdftotext",
    "pymupdf4llm",
    "pypdf",
    "tika",
    "unstructured",
]

# Upstream end2end scores these text categories (`gt_mix` minus its ignore list). ~keep
SCORED_TEXT_CATEGORIES = {"text_block", "title", "code_txt", "code_txt_caption", "reference"}
TABLE_CATEGORY = "table"
FORMULA_CATEGORY = "equation_isolated"
# Upstream matches these but drops the matches before scoring (`filtered_out_ignore`). ~keep
UPSTREAM_IGNORED_CATEGORIES = {
    "figure_caption",
    "figure_footnote",
    "table_caption",
    "table_footnote",
    "code_algorithm",
    "code_algorithm_caption",
    "header",
    "footer",
    "page_footnote",
    "page_number",
    "equation_caption",
}
FURNITURE_CATEGORIES = {"header", "footer", "page_number", "page_footnote"}


@dataclass
class PageGroundTruth:
    """Ground truth projected from one or more annotated pages."""

    blocks: list[str] = field(default_factory=list)
    tables_html: list[str] = field(default_factory=list)
    formulas: list[str] = field(default_factory=list)
    ignorable: list[dict] = field(default_factory=list)

    @property
    def markdown(self) -> str:
        """The Markdown text ground truth: blocks in reading order."""
        return "\n\n".join(self.blocks)


def _order_key(block: dict) -> int | float:
    order = block.get("order")
    return order if isinstance(order, (int, float)) and not isinstance(order, bool) else 0


def _relation_kind(relation: dict) -> str | None:
    return relation.get("relation_type", relation.get("relation"))


def merge_truncated_blocks(page: dict) -> list[dict]:
    """Return the page's non-ignored blocks in reading order, truncated paragraphs merged.

    Mirrors upstream `get_page_elements` + `get_sorted_text_list`: a `truncated` relation joins
    blocks into one group (transitively), whose text is the members' text concatenated in
    `order`; a group containing an ignored block is dropped whole.
    """
    groups: list[set] = []
    for relation in page.get("extra", {}).get("relation", []) or []:
        if _relation_kind(relation) != "truncated":
            continue
        merged = {relation["source_anno_id"], relation["target_anno_id"]}
        remaining = []
        for group in groups:
            if group & merged:
                merged |= group
            else:
                remaining.append(group)
        remaining.append(merged)
        groups = remaining

    grouped_ids = set().union(*groups) if groups else set()
    by_id: dict = {}
    blocks: list[dict] = []
    for block in page.get("layout_dets", []):
        anno_id = block.get("anno_id")
        if anno_id in grouped_ids:
            by_id[anno_id] = block
        elif not block.get("ignore", False):
            blocks.append(block)

    for group in groups:
        members = [by_id[anno_id] for anno_id in group if anno_id in by_id]
        if not members or any(member.get("ignore", False) for member in members):
            continue
        members.sort(key=_order_key)
        first = members[0]
        blocks.append(
            {
                "category_type": first.get("category_type"),
                "order": first.get("order"),
                "anno_id": first.get("anno_id"),
                "attribute": first.get("attribute", {}),
                "text": "".join(member.get("text", "") or "" for member in members),
            }
        )

    return sorted(blocks, key=_order_key)


def title_level(block: dict) -> int:
    """Heading level from an explicit integer annotation, else the documented default."""
    attribute = block.get("attribute") or {}
    for value in (attribute.get("title_level"), attribute.get("level"), block.get("level")):
        if isinstance(value, int) and not isinstance(value, bool) and 1 <= value <= MAX_HEADING_LEVEL:
            return value
    return DEFAULT_TITLE_LEVEL


def strip_math_delimiters(latex: str) -> str:
    r"""Remove the `$$ $$`, `\\[ \\]` or `$ $` wrapper OmniDocBench stores around display LaTeX."""
    body = latex.strip()
    while True:
        if (len(body) >= 4 and body.startswith("$$") and body.endswith("$$")) or (
            body.startswith("\\[") and body.endswith("\\]")
        ):
            body = body[2:-2].strip()
        elif len(body) >= 2 and body.startswith("$") and body.endswith("$"):
            body = body[1:-1].strip()
        else:
            return body


class _TableGridParser(HTMLParser):
    """Collect the rows of the outermost table; nested tables contribute only text."""

    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.rows: list[list[tuple[str, int, int]]] = []
        self._depth = 0
        self._cell: list[str] | None = None
        self._span = (1, 1)

    @staticmethod
    def _span_value(value: str | None) -> int:
        try:
            return max(1, int(value or 1))
        except ValueError:
            return 1

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        if tag == "table":
            self._depth += 1
        elif self._depth != 1:
            if tag == "br" and self._cell is not None:
                self._cell.append(" ")
        elif tag == "tr":
            self.rows.append([])
        elif tag in ("td", "th"):
            if not self.rows:
                self.rows.append([])
            values = dict(attrs)
            self._cell = []
            self._span = (self._span_value(values.get("rowspan")), self._span_value(values.get("colspan")))
        elif tag == "br" and self._cell is not None:
            self._cell.append(" ")

    def handle_endtag(self, tag: str) -> None:
        if tag == "table":
            self._depth -= 1
        elif self._depth == 1 and tag in ("td", "th") and self._cell is not None:
            text = " ".join("".join(self._cell).split())
            self.rows[-1].append((text, *self._span))
            self._cell = None

    def handle_data(self, data: str) -> None:
        if self._cell is not None:
            self._cell.append(data)


def _occupy(occupied: dict, origin: tuple[int, int], text: str, span: tuple[int, int]) -> None:
    for dr in range(span[0]):
        for dc in range(span[1]):
            occupied[(origin[0] + dr, origin[1] + dc)] = text if dr == 0 and dc == 0 else ""


def html_table_to_grid(table_html: str) -> list[list[str]]:
    """Expand an HTML table into a rectangular grid, honoring rowspan and colspan.

    A spanning cell's text sits at its top-left position; the other positions it covers are
    empty, so no cell shifts into a neighbouring column and no text is duplicated.
    """
    parser = _TableGridParser()
    parser.feed(table_html)
    parser.close()
    occupied: dict[tuple[int, int], str] = {}
    n_rows = 0
    for row_index, row in enumerate(parser.rows):
        col = 0
        for text, rowspan, colspan in row:
            while (row_index, col) in occupied:
                col += 1
            _occupy(occupied, (row_index, col), text, (rowspan, colspan))
            n_rows = max(n_rows, row_index + rowspan)
            col += colspan
    if not occupied:
        return []
    n_cols = max(c for _, c in occupied) + 1
    return [[occupied.get((r, c), "") for c in range(n_cols)] for r in range(n_rows)]


def grid_to_gfm(grid: list[list[str]]) -> str:
    """Render a grid as a GFM pipe table whose first row is the header."""

    def row(cells: list[str]) -> str:
        return "| " + " | ".join(cell.replace("|", "\\|") for cell in cells) + " |"

    lines = [row(grid[0]), "|" + "|".join(["---"] * len(grid[0])) + "|"]
    lines.extend(row(cells) for cells in grid[1:])
    return "\n".join(lines)


def _ignorable_entry(block: dict, page_no: object) -> dict:
    category = block.get("category_type", "")
    return {
        "page_no": page_no,
        "anno_id": block.get("anno_id"),
        "order": block.get("order"),
        "category_type": category,
        "furniture": category in FURNITURE_CATEGORIES,
        "text": (block.get("text") or "").strip(),
    }


def convert_page(page: dict, into: PageGroundTruth | None = None) -> PageGroundTruth:
    """Project one annotated page onto text, table, formula and ignorable ground truth."""
    truth = into if into is not None else PageGroundTruth()
    page_no = page.get("page_info", {}).get("page_no")
    for block in merge_truncated_blocks(page):
        category = block.get("category_type", "")
        text = (block.get("text") or "").strip()
        if category in UPSTREAM_IGNORED_CATEGORIES:
            truth.ignorable.append(_ignorable_entry(block, page_no))
        elif category == "title":
            if text:
                truth.blocks.append(f"{'#' * title_level(block)} {text}")
        elif category == "code_txt":
            if text:
                truth.blocks.append(f"```\n{text}\n```")
        elif category in SCORED_TEXT_CATEGORIES:
            if text:
                truth.blocks.append(text)
        elif category == TABLE_CATEGORY:
            table_html = (block.get("html") or "").strip()
            if table_html.startswith("&lt;"):
                table_html = html.unescape(table_html)
            grid = html_table_to_grid(table_html) if table_html else []
            if grid:
                truth.blocks.append(grid_to_gfm(grid))
                truth.tables_html.append(table_html)
            elif text:
                truth.blocks.append(text)
        elif category == FORMULA_CATEGORY:
            body = strip_math_delimiters(block.get("latex") or block.get("text") or "")
            if body:
                truth.blocks.append(f"$$\n{body}\n$$")
                truth.formulas.append(body)
    return truth


def strip_markdown_to_text(md: str) -> str:
    """Strip markdown syntax to produce plain text."""
    lines = []
    in_code = False
    in_formula = False

    for line in md.split("\n"):
        if line.startswith("```"):
            in_code = not in_code
            continue
        if line.startswith("$$"):
            in_formula = not in_formula
            continue
        if in_code or in_formula:
            lines.append(line)
            continue

        stripped = re.sub(r"^#{1,6}\s+", "", line)
        if stripped.startswith("|") and stripped.endswith("|"):
            if re.match(r"^\|[-|: ]+\|$", stripped):
                continue
            stripped = re.sub(r"\s*(?<!\\)\|\s*", " ", stripped).replace("\\|", "|").strip()
        stripped = re.sub(r"\*{1,3}([^*]+)\*{1,3}", r"\1", stripped)

        if stripped:
            lines.append(stripped)

    return "\n".join(lines)


def group_pages_by_pdf(pages: list[dict]) -> dict[str, list[dict]]:
    """Group OmniDocBench pages by their source PDF."""
    if not isinstance(pages, list):
        raise ValueError("invalid source page identity: expected a page list")
    groups: dict[str, list[dict]] = defaultdict(list)
    seen: set[tuple[str, int]] = set()

    for page in pages:
        page_info = page.get("page_info") if isinstance(page, dict) else None
        if not isinstance(page_info, dict):
            raise ValueError("invalid source page identity: missing page_info")
        image_path = page_info.get("image_path")
        page_no = page_info.get("page_no")
        if not isinstance(image_path, str) or not image_path.strip() or "\x00" in image_path:
            raise ValueError("invalid source page identity: missing image_path")
        if not isinstance(page_no, int) or isinstance(page_no, bool) or page_no < 0:
            raise ValueError("invalid source page identity: page_no must be nonnegative")

        basename = os.path.splitext(os.path.basename(image_path))[0]
        pdf_name = re.sub(r"_p\d+$", "", basename)
        if not pdf_name.strip() or pdf_name in {".", ".."} or (pdf_name, page_no) in seen:
            raise ValueError("invalid source page identity: empty or duplicate document page")
        seen.add((pdf_name, page_no))

        groups[pdf_name].append(page)

    for pdf_name in groups:
        groups[pdf_name].sort(key=lambda p: p.get("page_info", {}).get("page_no", 0))

    return groups


def fixture_name_for(pdf_name: str) -> str:
    """A filesystem-safe fixture id; lossy sanitizing gets a hash suffix so ids stay unique."""
    sanitized = re.sub(r"[^a-zA-Z0-9_-]", "_", f"omnidoc_{pdf_name}")
    if sanitized == f"omnidoc_{pdf_name}":
        return sanitized
    return f"{sanitized}_{hashlib.sha256(pdf_name.encode('utf-8')).hexdigest()[:8]}"


def find_pdf_by_stem_prefix(directory: Path, pdf_name: str) -> Path | None:
    """Return a PDF in `directory` whose stem is a prefix match for `pdf_name`, either way."""
    for pdf_file in sorted(directory.glob("*.pdf")):
        if pdf_name.startswith(pdf_file.stem) or pdf_file.stem.startswith(pdf_name):
            return pdf_file
    return None


def find_pdf_for_document(pdf_name: str, pages: list[dict], ori_pdfs_dir: Path) -> Path | None:
    """Find the original PDF file for a document group."""
    if not ori_pdfs_dir.exists():
        return None

    for ext in (".pdf", ".PDF"):
        candidate = ori_pdfs_dir / f"{pdf_name}{ext}"
        if candidate.exists():
            return candidate

    for pdf_file in sorted(ori_pdfs_dir.rglob("*.pdf")):
        if pdf_file.stem == pdf_name:
            return pdf_file

    if not pages:
        return None

    image_path = pages[0].get("page_info", {}).get("image_path", "")
    parts = image_path.split("/")
    if len(parts) < 2:
        return None

    subdir_path = ori_pdfs_dir / parts[0]
    if not subdir_path.exists():
        return None

    return find_pdf_by_stem_prefix(subdir_path, pdf_name)


def strata_key(pages: list[dict]) -> tuple[str, ...]:
    """The (data_source, language, layout) stratum of a document, from its first page."""
    attributes = pages[0].get("page_info", {}).get("page_attribute", {}) or {}
    return tuple(str(attributes.get(name) or "unknown") for name in STRATA_ATTRIBUTES)


def allocate(sizes: dict[tuple[str, ...], int], target: int) -> dict[tuple[str, ...], int]:
    """Split `target` picks across strata in proportion to size (largest remainder).

    Every stratum gets at least one pick when there are no more strata than picks, and no stratum
    gets more than it holds. Ties break on the stratum key, so the result is deterministic.
    """
    total = sum(sizes.values())
    if target < 1 or target > total:
        raise ValueError(f"cannot select {target} of {total} eligible pages")
    floor_one = len(sizes) <= target
    quota = {key: target * size / total for key, size in sizes.items()}
    counts = {key: min(sizes[key], max(1 if floor_one else 0, int(quota[key]))) for key in sizes}
    while sum(counts.values()) < target:
        grow = [key for key in sizes if counts[key] < sizes[key]]
        best = min(grow, key=lambda key: (-(quota[key] - counts[key]), key))
        counts[best] += 1
    while sum(counts.values()) > target:
        floor = 1 if floor_one else 0
        shrink = [key for key in sizes if counts[key] > floor]
        worst = min(shrink, key=lambda key: (quota[key] - counts[key], key))
        counts[worst] -= 1
    return counts


def seeded_rank(seed: int, pdf_name: str) -> str:
    """Order-independent, seed-dependent rank of a document within its stratum."""
    return hashlib.sha256(f"{seed}:{pdf_name}".encode()).hexdigest()


def stratified_selection(
    strata: dict[str, tuple[str, ...]], target: int, seed: int
) -> tuple[list[str], dict[tuple[str, ...], tuple[int, int]]]:
    """Pick `target` documents stratified by key; return them sorted by (stratum, name)."""
    members: dict[tuple[str, ...], list[str]] = defaultdict(list)
    for pdf_name, key in strata.items():
        members[key].append(pdf_name)
    counts = allocate({key: len(names) for key, names in members.items()}, target)
    chosen: list[str] = []
    for key in sorted(members):
        ranked = sorted(members[key], key=lambda name: seeded_rank(seed, name))
        chosen.extend(sorted(ranked[: counts[key]]))
    summary = {key: (len(members[key]), counts[key]) for key in sorted(members)}
    return chosen, summary


# Outcomes of importing a single OmniDocBench document group; `main` uses these to keep its
# summary counters, so they must stay in sync with the branches in `import_single_document`. ~keep
IMPORT_STATUS_EXISTS = "exists"
IMPORT_STATUS_NO_PDF = "no_pdf"
IMPORT_STATUS_EMPTY = "empty"
IMPORT_STATUS_CREATED = "created"


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as document:
        for chunk in iter(lambda: document.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def layout_ground_truth(pdf_path: Path, pages: list[dict]) -> bytes:
    """Retain independent annotations before lossy text/Markdown projection."""
    annotations = json.dumps(pages, sort_keys=True, separators=(",", ":"), ensure_ascii=False, allow_nan=False)
    payload = {
        "schema_version": 1,
        "source": "omnidocbench",
        "document": {"sha256": sha256_file(pdf_path), "size_bytes": pdf_path.stat().st_size},
        "annotations_sha256": hashlib.sha256(annotations.encode("utf-8")).hexdigest(),
        "page_count": len(pages),
        "annotation_count": sum(len(page.get("layout_dets", [])) for page in pages),
        "pages": pages,
    }
    return (json.dumps(payload, indent=2, ensure_ascii=False, allow_nan=False) + "\n").encode("utf-8")


def attach_layout_ground_truth(fixture: dict, fixture_path: Path, layout_path: Path, payload: bytes) -> None:
    """Backfill old fixtures while rejecting changes to an already frozen identity."""
    identity = {
        "file": os.path.relpath(layout_path, fixture_path.parent),
        "sha256": hashlib.sha256(payload).hexdigest(),
    }
    metadata = fixture.setdefault("metadata", {})
    previous = metadata.get("layout_ground_truth")
    if previous is not None and previous != identity:
        raise ValueError(f"layout ground truth identity mismatch: {fixture_path}")
    if layout_path.exists() and layout_path.read_bytes() != payload:
        raise ValueError(f"layout ground truth identity mismatch: {layout_path}")
    if not layout_path.exists():
        layout_path.write_bytes(payload)
    metadata["layout_ground_truth"] = identity


def place_pdf(pdf_path: Path, pdf_out_dir: Path | None, fixture_name: str) -> Path:
    """Copy the source PDF into the private cache (if requested) without replacing other bytes."""
    if pdf_out_dir is None:
        return pdf_path
    target = pdf_out_dir / f"{fixture_name}.pdf"
    if target.exists():
        if sha256_file(target) != sha256_file(pdf_path):
            raise ValueError(f"layout ground truth identity mismatch: {target}")
        return target
    pdf_out_dir.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(pdf_path, target)
    return target


def _write_sidecar(path: Path, payload: bytes, fixture_dir: Path) -> dict:
    path.write_bytes(payload)
    return {"file": os.path.relpath(path, fixture_dir), "sha256": hashlib.sha256(payload).hexdigest()}


def _json_bytes(payload: object) -> bytes:
    return (json.dumps(payload, indent=2, ensure_ascii=False, allow_nan=False) + "\n").encode("utf-8")


def write_ground_truth(
    truth: PageGroundTruth, fixture_name: str, gt_dir: Path, fixtures_dir: Path
) -> tuple[dict, dict]:
    """Write the text ground truth and its sidecars; return (ground_truth, sidecar identities)."""
    gt_md_path = gt_dir / f"{fixture_name}.md"
    gt_txt_path = gt_dir / f"{fixture_name}.txt"
    gt_md_path.write_text(truth.markdown, encoding="utf-8")
    gt_txt_path.write_text(strip_markdown_to_text(truth.markdown), encoding="utf-8")

    sidecars: dict[str, dict] = {}
    if truth.tables_html:
        tables = "\n".join(truth.tables_html) + "\n"
        sidecars["table_html_ground_truth"] = _write_sidecar(
            gt_dir / f"{fixture_name}.html", tables.encode("utf-8"), fixtures_dir
        )
    ignorable = {
        "schema_version": 1,
        "source": "omnidocbench",
        "upstream_ignored_categories": sorted(UPSTREAM_IGNORED_CATEGORIES),
        "furniture_categories": sorted(FURNITURE_CATEGORIES),
        "blocks": truth.ignorable,
    }
    sidecars["ignorable_ground_truth"] = _write_sidecar(
        gt_dir / f"{fixture_name}.ignorable.json", _json_bytes(ignorable), fixtures_dir
    )
    structural_path = build_for_markdown_file(gt_md_path)
    sidecars["structural_ground_truth"] = {
        "file": os.path.relpath(structural_path, fixtures_dir),
        "sha256": sha256_file(structural_path),
    }

    ground_truth: dict = {
        "text_file": os.path.relpath(gt_txt_path, fixtures_dir),
        "markdown_file": os.path.relpath(gt_md_path, fixtures_dir),
    }
    if truth.formulas:
        formulas_path = gt_dir / f"{fixture_name}.formulas.json"
        formulas_path.write_bytes(_json_bytes({"formulas": truth.formulas}))
        ground_truth["formulas_json"] = os.path.relpath(formulas_path, fixtures_dir)
    return ground_truth, sidecars


def fixture_metadata(pdf_name: str, doc_pages: list[dict], size: int, provenance: dict) -> dict:
    """Descriptor metadata: strata attributes, private-reference flags and pinned revisions."""
    page_attr = doc_pages[0].get("page_info", {}).get("page_attribute", {}) or {}
    return {
        "description": f"OmniDocBench: {page_attr.get('data_source', 'unknown')} (reference-only, private bucket)",
        "source": "omnidocbench",
        "dataset": "omnidocbench",
        "redistribute": "reference",
        "opt_in": True,
        "size_category": "small" if size < SMALL_DOCUMENT_BYTES else "medium",
        "language": page_attr.get("language", "unknown"),
        "layout": page_attr.get("layout", "unknown"),
        "data_source": page_attr.get("data_source", "unknown"),
        "page_count": len(doc_pages),
        "heading_levels": "unannotated",
        "omnidocbench": {
            "page_id": pdf_name,
            "dataset_revision": provenance.get("dataset_revision", "unpinned"),
            "pdf_revision": provenance.get("pdf_revision", "unpinned"),
            "evaluator_revision": provenance.get("evaluator_revision", "unpinned"),
        },
    }


def import_single_document(
    pdf_name: str,
    doc_pages: list[dict],
    ori_pdfs_dir: Path,
    fixtures_dir: Path,
    gt_dir: Path,
    *,
    pdf_out_dir: Path | None = None,
    provenance: dict | None = None,
) -> str:
    """Import one OmniDocBench document group into a fixture and ground truth, if possible."""
    fixture_name = fixture_name_for(pdf_name)
    fixture_path = fixtures_dir / f"{fixture_name}.json"
    layout_path = gt_dir / f"{fixture_name}.layout.json"

    pdf_path = find_pdf_for_document(pdf_name, doc_pages, ori_pdfs_dir)
    if pdf_path is None:
        return IMPORT_STATUS_NO_PDF

    layout_payload = layout_ground_truth(pdf_path, doc_pages)
    if fixture_path.exists():
        fixture = json.loads(fixture_path.read_text(encoding="utf-8"))
        document_path = place_pdf(pdf_path, pdf_out_dir, fixture_name)
        if (fixtures_dir / fixture["document"]).resolve() != document_path.resolve():
            raise ValueError(f"layout ground truth identity mismatch: {fixture_path}")
        before = json.dumps(fixture, sort_keys=True)
        attach_layout_ground_truth(fixture, fixture_path, layout_path, layout_payload)
        if json.dumps(fixture, sort_keys=True) != before:
            fixture_path.write_text(json.dumps(fixture, indent=2) + "\n", encoding="utf-8")
        return IMPORT_STATUS_EXISTS

    truth = PageGroundTruth()
    for page in doc_pages:
        convert_page(page, truth)
    if not truth.markdown.strip():
        return IMPORT_STATUS_EMPTY

    provenance = provenance or {}
    staged: dict = {"metadata": {}}
    attach_layout_ground_truth(staged, fixture_path, layout_path, layout_payload)
    document_path = place_pdf(pdf_path, pdf_out_dir, fixture_name)
    ground_truth, sidecars = write_ground_truth(truth, fixture_name, gt_dir, fixtures_dir)
    ground_truth["source"] = "omnidocbench"
    ground_truth["revision"] = provenance.get("dataset_revision", "unpinned")

    size = document_path.stat().st_size
    metadata = fixture_metadata(pdf_name, doc_pages, size, provenance)
    metadata["layout_ground_truth"] = staged["metadata"]["layout_ground_truth"]
    metadata.update(sidecars)
    fixture = {
        "document": os.path.relpath(document_path, fixtures_dir),
        "file_type": "pdf",
        "file_size": size,
        "expected_frameworks": list(COMPETITOR_FRAMEWORKS),
        "metadata": metadata,
        "ground_truth": ground_truth,
    }
    fixture_path.write_text(json.dumps(fixture, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    return IMPORT_STATUS_CREATED


def load_upstream(path: Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8"))["sources"][UPSTREAM_SOURCE_KEY]


def check_frozen(path: Path, payload: dict) -> str:
    """Serialize a frozen JSON payload; fail if an existing file at `path` holds anything else."""
    data = json.dumps(payload, indent=2, ensure_ascii=False) + "\n"
    if path.exists() and path.read_text(encoding="utf-8") != data:
        raise ValueError(f"frozen file differs, refusing to overwrite: {path}")
    return data


def write_frozen(path: Path, payload: dict) -> None:
    """Write a frozen JSON file, refusing to change one that already exists."""
    data = check_frozen(path, payload)
    if path.exists():
        return
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(data, encoding="utf-8")


def write_lock_fragment(cache_root: Path) -> int:
    """Pin every cached file (relative to the .reference-ocr-cache root) for bucket publishing."""
    base = cache_root.parent
    objects = {}
    for path in sorted(cache_root.rglob("*")):
        if path.is_file() and path.name != LOCK_FRAGMENT:
            objects[path.relative_to(base).as_posix()] = {"sha256": sha256_file(path), "size": path.stat().st_size}
    (cache_root / LOCK_FRAGMENT).write_text(json.dumps({"schema": 1, "objects": objects}, indent=2) + "\n")
    return len(objects)


def eligible_documents(doc_groups: dict[str, list[dict]], ori_pdfs_dir: Path) -> dict[str, tuple[str, ...]]:
    """Documents that have an original PDF and nonempty text ground truth, with their stratum."""
    eligible = {}
    for pdf_name, pages in sorted(doc_groups.items()):
        if find_pdf_for_document(pdf_name, pages, ori_pdfs_dir) is None:
            continue
        truth = PageGroundTruth()
        for page in pages:
            convert_page(page, truth)
        if truth.markdown.strip():
            eligible[pdf_name] = strata_key(pages)
    return eligible


def build_selection(args: argparse.Namespace, eligible: dict, annotations_sha256: str, source: dict) -> dict:
    chosen, summary = stratified_selection(eligible, args.target, args.seed)
    return {
        "schema_version": 1,
        "name": args.cohort_name,
        "dataset": source["dataset"],
        "dataset_revision": source["dataset_revision"],
        "pdf_revision": source["pdf_revision"],
        "evaluator_revision": source["evaluator_revision"],
        "annotations_sha256": annotations_sha256,
        "seed": args.seed,
        "target": args.target,
        "batch_size": args.batch_size,
        "strata_attributes": list(STRATA_ATTRIBUTES),
        "eligible_documents": len(eligible),
        "strata": [
            {**dict(zip(STRATA_ATTRIBUTES, key, strict=True)), "available": available, "selected": selected}
            for key, (available, selected) in summary.items()
        ],
        "documents": [
            {"page_id": name, **dict(zip(STRATA_ATTRIBUTES, eligible[name], strict=True))} for name in chosen
        ],
    }


def parse_args(argv: list[str] | None) -> tuple[argparse.ArgumentParser, argparse.Namespace]:
    parser = argparse.ArgumentParser(
        description="Import OmniDocBench pages as private reference fixtures.",
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument("omnidocbench_dir", type=Path)
    parser.add_argument("repo_root", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--stratify", action="store_true", help="freeze a stratified subset and import it")
    mode.add_argument("--select", type=Path, metavar="SELECTION", help="re-import a frozen selection lock")
    parser.add_argument("--target", type=int, default=DEFAULT_TARGET_PAGES)
    parser.add_argument("--seed", type=int, default=DEFAULT_SEED)
    parser.add_argument("--batch-size", type=int, default=DEFAULT_BATCH_SIZE)
    parser.add_argument("--cohort-name", default=DEFAULT_COHORT_NAME)
    parser.add_argument("--upstream", type=Path, default=DEFAULT_UPSTREAM)
    parser.add_argument("--cache-root", type=Path, help=f"default: <repo_root>/{CACHE_SUBDIR}")
    parser.add_argument("--expected-documents", type=int)
    parser.add_argument("--expected-pages", type=int)
    args = parser.parse_args(argv)
    if any(count is not None and count < 1 for count in (args.expected_documents, args.expected_pages)):
        parser.error("expected counts must be a positive integer")
    if args.stratify and (args.target < 1 or args.batch_size < 1 or args.target % args.batch_size):
        parser.error("--target must be a positive multiple of --batch-size")
    return parser, args


def resolve_selection(
    args: argparse.Namespace, doc_groups: dict, ori_pdfs_dir: Path, annotations_sha256: str, source: dict
) -> dict | None:
    """Build (`--stratify`) or load and check (`--select`) the selection lock; None imports all."""
    if args.stratify:
        return build_selection(args, eligible_documents(doc_groups, ori_pdfs_dir), annotations_sha256, source)
    if not args.select:
        return None
    selection = json.loads(args.select.read_text(encoding="utf-8"))
    if selection.get("annotations_sha256") != annotations_sha256:
        raise ValueError("selection lock was frozen from different annotations")
    if (selection.get("dataset_revision"), selection.get("pdf_revision")) != (
        source["dataset_revision"],
        source["pdf_revision"],
    ):
        raise ValueError("selection lock revisions differ from the upstream pin")
    return selection


def freeze_cohort(selection: dict, imported: list[str], cohorts_dir: Path) -> Path:
    """Write the selection lock and the cohort manifest, refusing to change frozen copies."""
    name = selection["name"]
    cohort = {
        "schema_version": 1,
        "name": name,
        "batch_size": selection["batch_size"],
        "ocr_enabled": False,
        "fixtures": [f"{FIXTURE_SUBDIR}/{fixture_name_for(doc)}.json" for doc in imported],
    }
    write_frozen(cohorts_dir / f"{name}.selection.json", selection)
    write_frozen(cohorts_dir / f"{name}.json", cohort)
    return cohorts_dir / f"{name}.json"


def import_documents(
    doc_groups: dict[str, list[dict]], ori_pdfs_dir: Path, cache_root: Path, fixtures_dir: Path, provenance: dict
) -> tuple[dict[str, int], int, list[str]]:
    """Import documents in the given order; return status counts, validated pages, imported ids."""
    gt_dir = cache_root / "ground_truth" / "pdf"
    fixtures_dir.mkdir(parents=True, exist_ok=True)
    gt_dir.mkdir(parents=True, exist_ok=True)
    counts: dict[str, int] = defaultdict(int)
    validated_pages = 0
    imported: list[str] = []
    for pdf_name, doc_pages in doc_groups.items():
        status = import_single_document(
            pdf_name,
            doc_pages,
            ori_pdfs_dir,
            fixtures_dir,
            gt_dir,
            pdf_out_dir=cache_root / "pdf",
            provenance=provenance,
        )
        counts[status] += 1
        if status in (IMPORT_STATUS_CREATED, IMPORT_STATUS_EXISTS):
            validated_pages += len(doc_pages)
            imported.append(pdf_name)
        if status == IMPORT_STATUS_CREATED and counts[status] % 50 == 0:
            print(f"  {counts[status]} fixtures created...", file=sys.stderr)
    return counts, validated_pages, imported


def print_summary(counts: dict[str, int], validated_pages: int, fixtures_dir: Path, cache_root: Path) -> None:
    validated_documents = counts[IMPORT_STATUS_CREATED] + counts[IMPORT_STATUS_EXISTS]
    print("\nDone:", file=sys.stderr)
    print(f"  Created: {counts[IMPORT_STATUS_CREATED]}", file=sys.stderr)
    print(f"  Existing text fixtures (layout verified/backfilled): {counts[IMPORT_STATUS_EXISTS]}", file=sys.stderr)
    print(f"  Skipped (no PDF found): {counts[IMPORT_STATUS_NO_PDF]}", file=sys.stderr)
    print(f"  Skipped (empty content): {counts[IMPORT_STATUS_EMPTY]}", file=sys.stderr)
    print(
        f"  Validated import identities: {validated_documents} documents, {validated_pages} annotated pages",
        file=sys.stderr,
    )
    print(f"  Fixtures: {fixtures_dir}", file=sys.stderr)
    print(f"  Private cache: {cache_root} (pins in {LOCK_FRAGMENT})", file=sys.stderr)


def main(argv: list[str] | None = None) -> None:
    parser, args = parse_args(argv)
    omnidoc_dir = args.omnidocbench_dir.resolve()
    repo_root = args.repo_root.resolve()
    json_path = omnidoc_dir / "OmniDocBench.json"
    ori_pdfs_dir = omnidoc_dir / "ori_pdfs"
    if not json_path.exists():
        print(f"ERROR: {json_path} not found. Run download_omnidocbench.sh first.", file=sys.stderr)
        sys.exit(1)

    source = load_upstream(args.upstream)
    annotations_sha256 = sha256_file(json_path)
    pinned = annotations_sha256 == source["annotations_sha256"]
    if (args.stratify or args.select) and not pinned:
        parser.error(f"OmniDocBench.json sha256 {annotations_sha256} differs from the pin in {args.upstream}")
    provenance = (
        {key: source[key] for key in ("dataset_revision", "pdf_revision", "evaluator_revision")} if pinned else {}
    )

    print(f"Loading {json_path}...", file=sys.stderr)
    with open(json_path, encoding="utf-8") as f:
        pages = json.load(f)
    harness = repo_root / "tools" / "benchmark-harness"
    try:
        doc_groups = dict(sorted(group_pages_by_pdf(pages).items()))
        names = [fixture_name_for(name) for name in doc_groups]
        if len(set(names)) != len(names):
            raise ValueError("invalid source page identity: two documents map to one fixture id")
        print(f"Loaded {len(pages)} pages, {len(doc_groups)} documents", file=sys.stderr)
        selection = resolve_selection(args, doc_groups, ori_pdfs_dir, annotations_sha256, source)
        if selection is not None:
            selected = [entry["page_id"] for entry in selection["documents"]]
            missing = [name for name in selected if name not in doc_groups]
            if missing or len(set(selected)) != len(selected):
                raise ValueError(f"selection names unknown or duplicate documents: {missing[:5]}")
            check_frozen(harness / "cohorts" / f"{selection['name']}.selection.json", selection)
            doc_groups = {name: doc_groups[name] for name in selected}
    except ValueError as error:
        parser.error(str(error))

    fixtures_dir = harness / "fixtures-reference" / FIXTURE_SUBDIR
    cache_root = (args.cache_root or repo_root / CACHE_SUBDIR).resolve()
    counts, validated_pages, imported = import_documents(doc_groups, ori_pdfs_dir, cache_root, fixtures_dir, provenance)

    validated_documents = counts[IMPORT_STATUS_CREATED] + counts[IMPORT_STATUS_EXISTS]
    if validated_documents == 0 or validated_pages == 0:
        parser.error("no documents and pages were validated; matching source PDFs and nonempty text are required")
    for expected, actual, kind in (
        (args.expected_documents, validated_documents, "documents"),
        (args.expected_pages, validated_pages, "pages"),
    ):
        if expected is not None and actual != expected:
            parser.error(f"expected {expected} validated {kind}, found {actual}")

    if selection is not None:
        if imported != list(doc_groups):
            parser.error(f"selected documents failed to import: {[d for d in doc_groups if d not in imported][:5]}")
        try:
            cohort_path = freeze_cohort(selection, imported, harness / "cohorts")
        except ValueError as error:
            parser.error(str(error))
        print(f"  Cohort: {cohort_path} ({len(imported)} fixtures)", file=sys.stderr)

    write_lock_fragment(cache_root)
    print_summary(counts, validated_pages, fixtures_dir, cache_root)


if __name__ == "__main__":
    main()

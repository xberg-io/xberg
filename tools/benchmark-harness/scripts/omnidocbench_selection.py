"""Stratified, text-layer-aware selection of OmniDocBench pages into frozen cohorts.

Used by import_omnidocbench.py; kept separate so the selection rules can be read and tested alone.
"""

from __future__ import annotations

import hashlib
import shutil
import subprocess
from collections import defaultdict
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from pathlib import Path

STRATA_ATTRIBUTES = ("data_source", "language", "layout")
SELECTION_SCHEMA_VERSION = 2

# A page whose first-page text layer has fewer non-space characters than this is treated as a
# scan: text-layer extractors return ~nothing for it, so it belongs in the OCR cohort. ~keep
MIN_TEXT_LAYER_CHARS = 50
TEXT_LAYER_PROBE = ("pdftotext", "-l", "1", "-enc", "UTF-8")
TEXT_LAYER_TIMEOUT_SECONDS = 60
# page_attribute.language -> Tesseract language; "other" has no defined script, so such scans
# cannot get a correct OCR language and are left out of the OCR cohort. ~keep
TESSERACT_LANGUAGES = {
    "english": "eng",
    "simplified_chinese": "chi_sim",
    "traditional_chinese": "chi_tra",
    "en_ch_mixed": "chi_sim+eng",
}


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


def text_layer_chars(pdf_path: Path) -> int:
    """Non-space characters poppler's pdftotext extracts from the first page."""
    executable = shutil.which(TEXT_LAYER_PROBE[0])
    if executable is None:
        raise ValueError("pdftotext (poppler-utils) is required to classify text layers")
    result = subprocess.run(
        [executable, *TEXT_LAYER_PROBE[1:], str(pdf_path), "-"],
        capture_output=True,
        check=False,
        timeout=TEXT_LAYER_TIMEOUT_SECONDS,
    )
    if result.returncode != 0:
        raise ValueError(f"pdftotext failed on {pdf_path}: {result.stderr.decode('utf-8', 'replace').strip()}")
    return sum(1 for character in result.stdout.decode("utf-8", "replace") if not character.isspace())


def classify_text_layer(chars: int, language: str) -> dict:
    """Text-layer class of a page; a scan also gets its Tesseract language (None if unmapped)."""
    has_text_layer = chars >= MIN_TEXT_LAYER_CHARS
    entry: dict = {"text_layer_chars": chars, "has_text_layer": has_text_layer}
    if not has_text_layer:
        entry["ocr_language"] = TESSERACT_LANGUAGES.get(language)
    return entry


def cohort_names(prefix: str) -> tuple[str, str, str]:
    """(native cohort, OCR cohort, selection lock) names for a cohort prefix."""
    return f"{prefix}-native-v1", f"{prefix}-ocr-v1", f"{prefix}-v1"


def split_by_text_layer(eligible: dict, classes: dict, prefix: str) -> dict[str, dict]:
    """Native pool (text layer present) and OCR pool (scan with a mapped OCR language)."""
    native, ocr, _ = cohort_names(prefix)
    return {
        native: {name: key for name, key in eligible.items() if classes[name]["has_text_layer"]},
        ocr: {
            name: key
            for name, key in eligible.items()
            if not classes[name]["has_text_layer"] and classes[name].get("ocr_language")
        },
    }


def build_selection(eligible: dict, classes: dict, plan: dict, source: dict) -> dict:
    """Stratify each text-layer pool separately into its own cohort and describe it in one lock.

    `plan` holds `prefix`, `native_target`, `ocr_target`, `seed`, `batch_size` and the
    `annotations_sha256` of the annotations the selection was drawn from.
    """
    native, ocr, lock_name = cohort_names(plan["prefix"])
    targets = {native: plan["native_target"], ocr: plan["ocr_target"]}
    cohorts = {}
    for name, pool in split_by_text_layer(eligible, classes, plan["prefix"]).items():
        try:
            chosen, summary = stratified_selection(pool, targets[name], plan["seed"])
        except ValueError as error:
            raise ValueError(f"{name}: {error}") from error
        cohorts[name] = {
            "ocr_enabled": name == ocr,
            "target": targets[name],
            "eligible_documents": len(pool),
            "strata": [
                {**dict(zip(STRATA_ATTRIBUTES, key, strict=True)), "available": available, "selected": selected}
                for key, (available, selected) in summary.items()
            ],
            "documents": [
                {"page_id": doc, **dict(zip(STRATA_ATTRIBUTES, pool[doc], strict=True)), **classes[doc]}
                for doc in chosen
            ],
        }
    unmapped = sum(
        1 for name in eligible if not classes[name]["has_text_layer"] and not classes[name].get("ocr_language")
    )
    return {
        "schema_version": SELECTION_SCHEMA_VERSION,
        "name": lock_name,
        "dataset": source["dataset"],
        "dataset_revision": source["dataset_revision"],
        "pdf_revision": source["pdf_revision"],
        "evaluator_revision": source["evaluator_revision"],
        "annotations_sha256": plan["annotations_sha256"],
        "seed": plan["seed"],
        "batch_size": plan["batch_size"],
        "strata_attributes": list(STRATA_ATTRIBUTES),
        "text_layer": {
            "probe": " ".join(TEXT_LAYER_PROBE),
            "min_non_space_chars": MIN_TEXT_LAYER_CHARS,
            "ocr_languages": TESSERACT_LANGUAGES,
        },
        "eligible_documents": len(eligible),
        "scans_without_ocr_language": unmapped,
        "cohorts": cohorts,
    }


def selection_documents(selection: dict) -> dict[str, dict]:
    """page_id -> lock entry across every cohort, in cohort then member order."""
    entries: dict[str, dict] = {}
    for cohort in selection["cohorts"].values():
        for entry in cohort["documents"]:
            if entry["page_id"] in entries:
                raise ValueError(f"selection names a document twice: {entry['page_id']}")
            entries[entry["page_id"]] = entry
    return entries


def text_layer_of(entry: dict) -> dict:
    keys = ("text_layer_chars", "has_text_layer", "ocr_language")
    return {key: entry[key] for key in keys if key in entry}

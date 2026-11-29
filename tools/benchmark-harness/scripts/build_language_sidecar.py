#!/usr/bin/env python3
"""Emit the ground-truth language sidecar (`ground_truth/languages.json`).

Part of issue #1696's corpus work: `plausibility_calibrate.py`'s false-positive cohorts (and any
future per-language calibration) need to know which ground-truth documents are genuinely
non-English, rather than inferring it from filenames. This script is the generator; the schema
below is the single source of truth `build_corpus.py` reads it back through.

Every `<id>.txt` under a ground-truth directory is labelled by Lingua
(`lingua-language-detector`, Apache-2.0), a detector independent of xberg. The labels grade
xberg's per-language scores, so they must not come from xberg's own language detection: that
would let the system under test decide which bucket its output is scored in. Lingua covers all
75 of its languages with the full set of models loaded, including every script in the corpus
(Latin, CJK, kana, Hangul, Arabic, Hebrew, Cyrillic).

A document gets the ISO 639-3 code of Lingua's most likely language when that language's
confidence reaches `MIN_CONFIDENCE`, and `"und"` (ISO 639-2 "undetermined") otherwise, rather
than a guess. The detector's package name and version, and the confidence bar, are recorded in
the sidecar's `provenance` so two sidecars are comparable only when they agree.

Output schema (`ground_truth/languages.json`):

    {
      "schema": 1,
      "provenance": {"detector": "lingua-language-detector", "detector_version": "2.2.0",
                     "min_confidence": 0.9},
      "languages": {"<id>": "eng" | "und" | ...}
    }

Usage (Lingua ships wheels for CPython 3.12-3.14 only):
    uv run --frozen --only-group bench-language-labels --python 3.13 \
        tools/benchmark-harness/scripts/build_language_sidecar.py <gt_dir> [<gt_dir> ...]
"""

from __future__ import annotations

import argparse
import importlib.metadata
import json
import sys
from pathlib import Path
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from collections.abc import Iterable

SIDECAR_SCHEMA_VERSION = 1
UNDETERMINED_LANGUAGE = "und"
DETECTOR_PACKAGE = "lingua-language-detector"
MIN_CONFIDENCE = 0.9


def build_detector() -> Any:
    """Build a Lingua detector over every language it supports."""
    try:
        from lingua import LanguageDetectorBuilder
    except ImportError as exc:
        raise SystemExit(
            f"{DETECTOR_PACKAGE} is not installed; run this script through "
            "`uv run --frozen --only-group bench-language-labels --python 3.13`"
        ) from exc
    return LanguageDetectorBuilder.from_all_languages().build()


def detector_provenance() -> dict[str, object]:
    return {
        "detector": DETECTOR_PACKAGE,
        "detector_version": importlib.metadata.version(DETECTOR_PACKAGE),
        "min_confidence": MIN_CONFIDENCE,
    }


def label_from_confidences(confidences: Iterable[tuple[str, float]]) -> str:
    """Return the lowercase ISO 639-3 code of the most confident language at or above the bar."""
    best = max(confidences, key=lambda item: item[1], default=None)
    if best is None or best[1] < MIN_CONFIDENCE:
        return UNDETERMINED_LANGUAGE
    return best[0].lower()


def detect_language(detector: Any, text: str) -> str:
    if not text.strip():
        return UNDETERMINED_LANGUAGE
    confidences = detector.compute_language_confidence_values(text)
    return label_from_confidences((item.language.iso_code_639_3.name, item.value) for item in confidences)


def build_sidecar(detector: Any, gt_dirs: list[Path]) -> dict[str, str]:
    languages: dict[str, str] = {}
    for gt_dir in gt_dirs:
        for txt_path in sorted(gt_dir.glob("*.txt")):
            doc_id = txt_path.stem
            languages[doc_id] = detect_language(detector, txt_path.read_text(encoding="utf-8", errors="replace"))
            print(f"  {doc_id}: {languages[doc_id]}")
    return languages


def render_sidecar(languages: dict[str, str], provenance: dict[str, object]) -> str:
    sidecar = {
        "schema": SIDECAR_SCHEMA_VERSION,
        "provenance": provenance,
        "languages": dict(sorted(languages.items())),
    }
    return json.dumps(sidecar, ensure_ascii=False, indent=2) + "\n"


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("gt_dirs", nargs="+", help="ground-truth directories to scan for *.txt files")
    parser.add_argument(
        "--out",
        default="test_documents/ground_truth/languages.json",
        help="path to write the sidecar JSON to",
    )
    args = parser.parse_args(argv)

    gt_dirs = [Path(d).resolve() for d in args.gt_dirs]
    missing = [str(d) for d in gt_dirs if not d.is_dir()]
    if missing:
        parser.error(f"ground-truth directory not found: {', '.join(missing)}")

    detector = build_detector()
    languages = build_sidecar(detector, gt_dirs)

    out_path = Path(args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(render_sidecar(languages, detector_provenance()), encoding="utf-8")
    print(f"wrote {out_path} ({len(languages)} document(s))")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))

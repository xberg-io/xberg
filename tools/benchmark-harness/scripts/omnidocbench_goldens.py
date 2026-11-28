#!/usr/bin/env python3
"""Compute golden values for the Rust OmniDocBench ports with OmniDocBench's own evaluator.

Reads the synthetic cases in data/omnidocbench-golden-cases.json, runs them through the upstream
evaluator at the revision pinned in data/omnidocbench-upstream.json, and writes
data/omnidocbench-goldens.json, which src/quality/goldens.rs checks the ports against. The cases are
synthetic, so nothing derived from the research-only dataset is committed.

Usage, from tools/benchmark-harness (Python 3.10 or 3.11, as upstream's pyproject.toml requires):

    git clone https://github.com/opendatalab/OmniDocBench <checkout>
    git -C <checkout> checkout baf13e5a009cb3bc7400ab7891b6a05d7fd330b7
    uv run --no-project --python 3.11 --with <checkout> --with 'pyarrow<15' python scripts/omnidocbench_goldens.py <checkout>

Upstream pins numpy 1.24.4 but not pyarrow, and pyarrow >= 15 needs NumPy 2, so the constraint is required.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

DATA_DIR = Path(__file__).resolve().parent / "data"
CASES = DATA_DIR / "omnidocbench-golden-cases.json"
GOLDENS = DATA_DIR / "omnidocbench-goldens.json"
UPSTREAM = DATA_DIR / "omnidocbench-upstream.json"
SOURCE_KEY = "omnidocbench-v1"


def pinned_revision() -> str:
    return json.loads(UPSTREAM.read_text(encoding="utf-8"))["sources"][SOURCE_KEY]["evaluator_revision"]


def checkout_revision(checkout: Path) -> str:
    return subprocess.run(
        ["git", "-C", str(checkout), "rev-parse", "HEAD"], check=True, capture_output=True, text=True
    ).stdout.strip()


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("checkout", type=Path, help="OmniDocBench checkout at the pinned evaluator revision")
    args = parser.parse_args(argv)

    revision = pinned_revision()
    actual = checkout_revision(args.checkout)
    if actual != revision:
        parser.error(f"{args.checkout} is at {actual}, expected the pinned evaluator revision {revision}")
    sys.path.insert(0, str(args.checkout.resolve()))

    from src.core.matching.match import match_gt2pred_simple
    from src.core.preprocess.data_preprocess import (
        normalized_formula,
        normalized_html_table,
        normalized_table,
        normalized_text,
    )
    from src.core.preprocess.extract import md_tex_filter
    from src.metrics.table_metric import TEDS

    def teds(pred: str, gt: str, structure_only: bool) -> float:
        # Upstream's TEDS stage scores a pair whose evaluation raises as 0.
        try:
            return float(TEDS(structure_only=structure_only).evaluate(pred, gt))
        except Exception:
            return 0.0

    def table_pair(pred: str, gt: str) -> dict:
        normalized_pred, normalized_gt = normalized_table(pred), normalized_table(gt)
        return {
            "teds": teds(normalized_pred, normalized_gt, False),
            "teds_structure": teds(normalized_pred, normalized_gt, True),
        }

    def page_tables(pred: list[str], gt: list[str]) -> dict:
        gt_items = [{"category_type": "table", "html": html, "order": index + 1} for index, html in enumerate(gt)]
        pred_items = [
            {"category_type": "html_table", "fine_category_type": "html_table", "content": html, "position": [i, i]}
            for i, html in enumerate(pred)
        ]
        matches, _ = match_gt2pred_simple(gt_items, pred_items, "html_table", "golden")
        matches = [match for match in matches if match["gt_idx"] != [""]]
        scores = [table_pair(match["pred"], match["gt"]) for match in matches]
        count = len(scores)
        return {
            "teds": sum(score["teds"] for score in scores) / count if count else None,
            "teds_structure": sum(score["teds_structure"] for score in scores) / count if count else None,
            "table_count": count,
        }

    cases = json.loads(CASES.read_text(encoding="utf-8"))
    goldens = {
        "evaluator_revision": revision,
        "teds": [{**case, **table_pair(case["pred"], case["gt"])} for case in cases["teds"]],
        "normalized_html_table": [
            {"input": text, "expected": normalized_html_table(text)} for text in cases["normalized_html_table"]
        ],
        "normalized_text": [{"input": text, "expected": normalized_text(text)} for text in cases["normalized_text"]],
        "normalized_formula": [
            {"input": text, "expected": normalized_formula(text)} for text in cases["normalized_formula"]
        ],
        "tables_in_output": [
            {
                "markdown": text,
                "expected": sorted(item["content"] for item in md_tex_filter(text).get("html_table", [])),
            }
            for text in cases["tables_in_output"]
        ],
        "page_tables": [{**case, **page_tables(case["pred"], case["gt"])} for case in cases["page_tables"]],
    }
    GOLDENS.write_text(json.dumps(goldens, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote {GOLDENS}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

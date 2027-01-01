#!/usr/bin/env python3
"""Run the stock OCR ownership cases and emit scalar-only receipts."""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

EVENTS = {
    "pipeline_discard": re.compile(r"proof6050 pipeline_discard collected=\d+ accepted_nonempty=\d+ retained=\d+"),
    "page_source": re.compile(
        r"proof6050 page_source accepted=(?:true|false) replacement_title=(?:true|false)"
        r" native_title=(?:true|false) assembled_title=(?:true|false)"
    ),
    "adoption": re.compile(
        r"proof6050 adoption route=auto discard_pages=\d+ visible_native=(?:true|false)"
        r" blank_ocr=(?:true|false) untrusted_pages=\d+ preserve_native=(?:true|false)"
    ),
    "restore": re.compile(
        r"proof6050 restore excluded_pages=\d+ blank_ocr_pages=\d+"
        r" native_candidates=\d+ restored_pages=\d+"
    ),
    "paddle_read": re.compile(r"proof6050 paddle_read title=(?:true|false) nonempty=(?:true|false) failures=\d+"),
    "paddle_stage": re.compile(
        r"proof6050 paddle_stage title_before=(?:true|false) title_after=(?:true|false) offered_native_rows=\d+"
    ),
    "selection_input": re.compile(
        r"proof6050 selection_input method=(?:native|mixed|ocr) text_titles=\d+ native_doc_titles=\d+"
        r" ocr_doc_titles=\d+ ocr_result_pages=\d+"
    ),
    "document": re.compile(
        r"proof6050 document stage=(?:selected_document|final_document) title_elements=\d+"
        r" native=\d+ ocr=\d+ vlm=\d+ untyped=\d+"
    ),
}


def fail(message: str) -> None:
    raise SystemExit(message)


def run_case(cli: Path, fixture: Path, mode: str, work: Path) -> tuple[dict[str, object], list[str]]:
    config = {
        "ocr_mode": {"mode": mode},
        "output_format": "plain",
        "include_document_structure": True,
        "pages": {"extract_pages": True},
        "ocr": {
            "tessdata_path": os.environ["TESSDATA_PREFIX"],
            "quality_thresholds": {
                "discard_suspected_ocr_noise": True,
                "prune_symbol_noise_lines": True,
            },
        },
    }
    plan = work / f"{fixture.stem}-{mode}.json"
    plan.write_text(json.dumps(config), encoding="utf-8")
    env = {**os.environ, "XBERG_CACHE_DIR": str(work)}
    command = [
        str(cli),
        "extract",
        str(fixture),
        "--config",
        str(plan),
        "--format",
        "json",
        "--no-cache",
        "--ocr-no-cache",
    ]
    try:
        result = subprocess.run(command, env=env, capture_output=True, timeout=360, check=False)
    except subprocess.TimeoutExpired:
        fail(f"proof6050 fixture={fixture.stem} mode={mode} timeout=1")
    events: list[str] = []
    for raw_line in result.stderr.decode(errors="replace").splitlines():
        if not raw_line.startswith("proof6050 "):
            continue
        matched = [name for name, pattern in EVENTS.items() if pattern.fullmatch(raw_line)]
        if len(matched) != 1:
            fail(f"proof6050 fixture={fixture.stem} mode={mode} malformed_event=1")
        events.append(raw_line)
    if result.returncode:
        fail(f"proof6050 fixture={fixture.stem} mode={mode} exit={result.returncode} events={len(events)}")
    try:
        document = json.loads(result.stdout)["result"]
        content = document["content"]
        pages = document["pages"]
        title_lines = sum(line.strip() == "SECTION TITLE" for line in content.splitlines())
        summary = {
            "method": document["extraction_method"],
            "pages": len(pages),
            "title_present": title_lines > 0,
            "title_lines": title_lines,
            "words": len(content.split()),
            "failures": len(document.get("ocr_page_failures", [])),
        }
    except (KeyError, TypeError, ValueError, AttributeError):
        fail(f"proof6050 fixture={fixture.stem} mode={mode} invalid_result=1 events={len(events)}")
    return summary, events


def require_event(events: list[str], prefix: str, case: str) -> str:
    matches = [event for event in events if event.startswith(prefix)]
    if len(matches) != 1:
        fail(f"proof6050 {case} {prefix.removesuffix(' ')}_events={len(matches)}")
    return matches[0]


def main() -> None:
    if len(sys.argv) != 3:
        fail("proof6050 usage=cli fixture-directory")
    cli = Path(sys.argv[1]).resolve()
    fixture_dir = Path(sys.argv[2])
    os.environ["XBERG_PROOF_6050_STOCK"] = "1"
    with tempfile.TemporaryDirectory(prefix="xberg-proof-6050-") as temporary:
        work = Path(temporary)
        same_auto, same_auto_events = run_case(cli, fixture_dir / "same-colour-title.pdf", "auto", work)
        same_force, same_force_events = run_case(cli, fixture_dir / "same-colour-title.pdf", "force", work)
        photo_auto, photo_auto_events = run_case(cli, fixture_dir / "photo-title.pdf", "auto", work)

    cases = (
        ("same_colour_auto", same_auto, same_auto_events),
        ("same_colour_force", same_force, same_force_events),
        ("photo_auto", photo_auto, photo_auto_events),
    )
    for case, summary, events in cases:
        print(
            f"proof6050 receipt case={case} method={summary['method']} pages={summary['pages']} "
            f"title_lines={summary['title_lines']} words={summary['words']} "
            f"failures={summary['failures']} events={len(events)}"
        )
        for event in events:
            print(event)

    for case, summary, events in cases[:2]:
        if summary["pages"] != 1 or summary["title_present"]:
            fail(f"proof6050 {case} pages={summary['pages']} title_lines={summary['title_lines']}")
        pipeline = require_event(events, "proof6050 pipeline_discard ", case)
        page_source = require_event(events, "proof6050 page_source ", case)
        require_event(events, "proof6050 selection_input ", case)
        require_event(events, "proof6050 document stage=selected_document ", case)
        require_event(events, "proof6050 document stage=final_document ", case)
        if "collected=1" not in pipeline or "retained=1" not in pipeline:
            fail(f"proof6050 {case} discard_receipt=unexpected")
        if "assembled_title=false" not in page_source:
            fail(f"proof6050 {case} page_source_title=unexpected")
        if case.endswith("auto"):
            adoption = require_event(events, "proof6050 adoption route=auto ", case)
            if "preserve_native=false" not in adoption:
                fail(f"proof6050 {case} preserve_native=unexpected")
        else:
            restore = require_event(events, "proof6050 restore ", case)
            if "excluded_pages=1" not in restore or "restored_pages=0" not in restore:
                fail(f"proof6050 {case} restore_receipt=unexpected")
        print(
            f"proof6050 {case} method={summary['method']} pages=1 title_lines=0"
            f" words={summary['words']} failures={summary['failures']} events={len(events)}"
        )

    paddle_read = require_event(photo_auto_events, "proof6050 paddle_read ", "photo_auto")
    require_event(photo_auto_events, "proof6050 selection_input ", "photo_auto")
    require_event(photo_auto_events, "proof6050 document stage=selected_document ", "photo_auto")
    require_event(photo_auto_events, "proof6050 document stage=final_document ", "photo_auto")
    if "title=true" not in paddle_read:
        fail("proof6050 photo_auto paddle_title=0")
    print(
        f"proof6050 photo_auto method={photo_auto['method']} pages={photo_auto['pages']}"
        f" public_title_lines={photo_auto['title_lines']} paddle_title=1 events={len(photo_auto_events)}"
    )
    print("proof6050 stock_cases=3 same_colour_routes=2 paddle_attribution=1")


if __name__ == "__main__":
    main()

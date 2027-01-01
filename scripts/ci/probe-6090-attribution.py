#!/usr/bin/env python3
"""Join proof-only 6090 attempt records and print scalar receipts only."""

from __future__ import annotations

import argparse
import collections
import json
import re
from pathlib import Path

ANSI = re.compile(r"\x1b\[[0-9;]*m")
FIELD = re.compile(r'\b([a-z][a-z0-9_]*)=(?:Some\((\d+)\)|None|"([^"]*)"|([^\s,]+))')


def parse_fields(line: str) -> dict[str, str]:
    fields: dict[str, str] = {}
    for match in FIELD.finditer(line):
        name, some_number, quoted, bare = match.groups()
        fields[name] = some_number or quoted or bare or "None"
    return fields


def summarize(paths: list[Path], allow_direct_only: bool) -> dict[str, object]:
    records: list[tuple[str, str, dict[str, str]]] = []
    log_ids: list[str] = []
    for path in paths:
        if not path.is_file() or path.stat().st_size == 0:
            raise ValueError(f"missing or empty proof log: {path.name}")
        log_id = str(path.resolve())
        log_ids.append(log_id)
        for raw in path.read_text(errors="replace").splitlines():
            line = ANSI.sub("", raw)
            if "Proof 6090 " not in line:
                continue
            fields = parse_fields(line)
            event = fields.get("event")
            if event:
                records.append((log_id, event, fields))

    def selected(event: str) -> list[tuple[str, dict[str, str]]]:
        return [(log, fields) for log, name, fields in records if name == event]

    stage_starts = collections.Counter(
        (log, fields.get("attempt_id", "missing")) for log, fields in selected("pipeline_stage_start")
    )
    stage_terminals = collections.Counter(
        (log, fields.get("attempt_id", "missing"))
        for event in ("pipeline_stage_returned", "pipeline_stage_failed")
        for log, fields in selected(event)
    )
    stage_start_fields = {
        (log, fields.get("attempt_id", "missing")): fields
        for log, fields in selected("pipeline_stage_start")
    }
    stage_start_spans = collections.Counter(
        (log, fields.get("attempt_span_id", "missing")) for log, fields in selected("pipeline_stage_start")
    )
    stage_terminal_spans = collections.Counter(
        (log, fields.get("attempt_span_id", "missing"))
        for event in ("pipeline_stage_returned", "pipeline_stage_failed")
        for log, fields in selected(event)
    )
    stage_terminal_span_ids = set(stage_terminal_spans)
    starts_by_span = set(stage_start_spans)
    decisions_by_span = collections.Counter(
        (log, fields.get("attempt_span_id", "missing")) for log, fields in selected("pipeline_stage_decision")
    )
    blank_spans = collections.Counter(
        (log, fields.get("attempt_span_id", "missing")) for log, fields in selected("pipeline_blank_gate")
    )
    blank_by_attempt = collections.Counter(
        (log, fields.get("attempt_id", "missing")) for log, fields in selected("pipeline_blank_gate")
    )
    returned_by_attempt = collections.Counter(
        (log, fields.get("attempt_id", "missing")) for log, fields in selected("pipeline_stage_returned")
    )
    return_without_blank_gate = sum((returned_by_attempt - blank_by_attempt).values())
    blank_page_mismatches = 0
    for log, fields in selected("pipeline_blank_gate"):
        start = stage_start_fields.get((log, fields.get("attempt_id", "missing")))
        if start is None or start.get("page") != fields.get("page"):
            blank_page_mismatches += 1
    detector_starts = collections.Counter(
        (log, fields.get("attempt_span_id", "missing"), fields.get("raster_id", "missing"))
        for log, fields in selected("paddle_detector_start")
    )
    detector_completions = collections.Counter(
        (log, fields.get("attempt_span_id", "missing"), fields.get("raster_id", "missing"))
        for log, fields in selected("paddle_detector_complete")
    )
    detector_start_fields = selected("paddle_detector_start")
    detector_complete_fields = selected("paddle_detector_complete")
    detector_metadata = lambda fields: (
        fields.get("original_raster_eligible", "missing"),
        fields.get("original_uniform", "missing"),
        fields.get("processed_uniform", "missing"),
        fields.get("original_width", "missing"),
        fields.get("original_height", "missing"),
        fields.get("source_width", "missing"),
        fields.get("source_height", "missing"),
    )
    detector_metadata_mismatches = sum(
        (collections.Counter(
            (log, fields.get("attempt_span_id", "missing"), fields.get("raster_id", "missing"), detector_metadata(fields))
            for log, fields in detector_start_fields
        ) - collections.Counter(
            (log, fields.get("attempt_span_id", "missing"), fields.get("raster_id", "missing"), detector_metadata(fields))
            for log, fields in detector_complete_fields
        )).values()
    )
    geometry_records = selected("paddle_detector_geometry")
    pipeline_geometry_without_stage = sum(
        fields.get("route") == "pipeline"
        and (log, fields.get("attempt_span_id", "missing")) not in starts_by_span
        for log, fields in geometry_records
    )
    pipeline_geometry_by_span = collections.Counter(
        (log, fields.get("attempt_span_id", "missing"))
        for log, fields in geometry_records if fields.get("route") == "pipeline"
    )
    pipeline_starts_by_span = collections.Counter(
        (log, fields.get("attempt_span_id", "missing"))
        for log, fields in selected("paddle_detector_start") if fields.get("route") == "pipeline"
    )
    geometry_missing_for_start = sum(
        (pipeline_starts_by_span - pipeline_geometry_by_span).values()
    )
    detector_start_without_pipeline_stage = sum(
        1 for key, count in pipeline_starts_by_span.items() if count and key not in starts_by_span
    )
    detector_start_without_stage_terminal = sum(
        1 for key, count in pipeline_starts_by_span.items() if count and key not in stage_terminal_span_ids
    )
    detector_start_without_stage_decision = sum(
        1 for key, count in pipeline_starts_by_span.items() if count and key not in decisions_by_span
    )
    detector_start_without_blank_gate = sum(
        1 for key, count in pipeline_starts_by_span.items() if count and key not in blank_spans
    )

    blank_rows = selected("pipeline_blank_gate")
    blank_mismatches = 0
    for _, fields in blank_rows:
        required = (
            "attempt_span_id", "page", "automatic_paddle", "no_admitted_images", "blank_gate_prefix",
            "blank_text", "blank_pages", "no_stage_tables", "no_stage_elements", "no_stage_formulas",
            "no_stage_failures", "prior_stage_data", "prior_stage_failures", "blank_raster_eligible",
            "blank_raster_singleton", "blank_raster_builtin_paddle", "blank_raster_supported_format",
            "blank_raster_uniform", "skip_automatic_paddle",
        )
        if any(fields.get(name) in (None, "missing") for name in required):
            blank_mismatches += 1
            continue
        prefix = all(fields[name] == "true" for name in (
            "automatic_paddle", "no_admitted_images", "blank_text", "blank_pages", "no_stage_tables",
            "no_stage_elements", "no_stage_formulas", "no_stage_failures",
        ))
        skip = prefix and fields["blank_raster_eligible"] == "true"
        blank_mismatches += fields["blank_gate_prefix"] != str(prefix).lower()
        blank_mismatches += fields["skip_automatic_paddle"] != str(skip).lower()

    raster_logs: dict[str, set[str]] = collections.defaultdict(set)
    raster_per_log: collections.Counter[tuple[str, str]] = collections.Counter()
    pipeline_backends = collections.Counter(
        fields.get("backend", "missing") for _, fields in selected("pipeline_stage_start")
    )
    decision_reasons = collections.Counter(
        fields.get("selection_reason", "missing") for _, fields in selected("pipeline_stage_decision")
    )
    for log, fields in selected("paddle_detector_start"):
        raster_id = fields.get("raster_id", "missing")
        raster_logs[raster_id].add(log)
        raster_per_log[(log, raster_id)] += 1

    pipeline_starts = sum(
        fields.get("route") == "pipeline" for _, fields in selected("paddle_detector_start")
    )
    direct_starts = sum(
        fields.get("route") != "pipeline" for _, fields in selected("paddle_detector_start")
    )
    pipeline_geometries = sum(fields.get("route") == "pipeline" for _, fields in geometry_records)
    direct_geometries = sum(fields.get("route") != "pipeline" for _, fields in geometry_records)
    result = {
        "logs": len(paths),
        "proof_records": len(records),
        "pipeline_stage_starts": sum(stage_starts.values()),
        "pipeline_stage_terminals": sum(stage_terminals.values()),
        "unmatched_pipeline_stage_starts": sum((stage_starts - stage_terminals).values()),
        "unmatched_pipeline_stage_spans": sum((stage_start_spans - stage_terminal_spans).values()),
        "pipeline_blank_gate_records": len(blank_rows),
        "blank_gate_prefix_true": sum(fields.get("blank_gate_prefix") == "true" for _, fields in blank_rows),
        "blank_gate_skip_true": sum(fields.get("skip_automatic_paddle") == "true" for _, fields in blank_rows),
        "blank_gate_singleton_rasters": sum(fields.get("blank_raster_singleton") == "true" for _, fields in blank_rows),
        "blank_gate_uniform_rasters": sum(fields.get("blank_raster_uniform") == "true" for _, fields in blank_rows),
        "blank_gate_predicate_mismatches": blank_mismatches,
        "blank_gate_page_mismatches": blank_page_mismatches,
        "returned_stages_without_blank_gate": return_without_blank_gate,
        "blank_pages_with_prior_stage_data": sum(fields.get("prior_stage_data") == "true" for _, fields in blank_rows),
        "blank_pages_with_prior_stage_failures": sum(int(fields.get("prior_stage_failures", "0")) > 0 for _, fields in blank_rows),
        "pipeline_stage_decisions": len(selected("pipeline_stage_decision")),
        "pipeline_backend_attempts": dict(sorted(pipeline_backends.items())),
        "pipeline_selection_reasons": dict(sorted(decision_reasons.items())),
        "automatic_pipeline_attempts": sum(
            fields.get("automatic_paddle") == "true" for _, fields in selected("pipeline_stage_start")
        ),
        "pipeline_detector_starts": pipeline_starts,
        "direct_or_non_pipeline_detector_starts": direct_starts,
        "detector_completions": sum(detector_completions.values()),
        "unmatched_detector_starts": sum((detector_starts - detector_completions).values()),
        "completion_without_start": sum((detector_completions - detector_starts).values()),
        "detector_raster_metadata_mismatches": detector_metadata_mismatches,
        "detector_geometry_records": len(geometry_records),
        "pipeline_detector_geometry_records": pipeline_geometries,
        "direct_or_non_pipeline_geometry_records": direct_geometries,
        "pipeline_geometry_without_stage": pipeline_geometry_without_stage,
        "pipeline_starts_missing_geometry": geometry_missing_for_start,
        "detector_start_without_pipeline_stage": detector_start_without_pipeline_stage,
        "detector_start_without_stage_terminal": detector_start_without_stage_terminal,
        "detector_start_without_stage_decision": detector_start_without_stage_decision,
        "detector_start_without_blank_gate": detector_start_without_blank_gate,
        "same_raster_repeats_within_logs": sum(max(count - 1, 0) for count in raster_per_log.values()),
        "same_raster_ids_seen_in_multiple_logs": sum(len(logs) > 1 for logs in raster_logs.values()),
        "before_deskew_uniform_fields": sum(
            "original_uniform" in fields for _, fields in selected("paddle_detector_start")
        ),
        "after_deskew_uniform_fields": sum(
            "processed_uniform" in fields for _, fields in selected("paddle_detector_start")
        ),
    }
    if result["proof_records"] == 0:
        raise ValueError("no nonzero 6090 proof trace records were found")
    if result["pipeline_stage_starts"] == 0 and not allow_direct_only:
        raise ValueError("no pipeline stage attempt records were found")
    if result["pipeline_detector_starts"] + result["direct_or_non_pipeline_detector_starts"] == 0:
        raise ValueError("no Paddle detector start records were found")
    errors = (
        result["unmatched_pipeline_stage_starts"]
        + result["unmatched_detector_starts"]
        + result["completion_without_start"]
        + result["pipeline_geometry_without_stage"]
        + result["pipeline_starts_missing_geometry"]
        + result["blank_gate_predicate_mismatches"]
        + result["blank_gate_page_mismatches"]
        + result["returned_stages_without_blank_gate"]
        + result["detector_raster_metadata_mismatches"]
    )
    result["receipt_mismatches"] = errors
    return result


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--allow-direct-only", action="store_true")
    parser.add_argument("logs", nargs="+", type=Path)
    args = parser.parse_args()
    try:
        receipt = summarize(args.logs, args.allow_direct_only)
    except (OSError, ValueError) as error:
        print(json.dumps({"proof_receipt_error": str(error)}, sort_keys=True))
        return 2
    print(json.dumps(receipt, sort_keys=True))
    return 1 if receipt["receipt_mismatches"] else 0


if __name__ == "__main__":
    raise SystemExit(main())

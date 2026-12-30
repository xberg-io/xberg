#!/usr/bin/env python3
"""Measure fixed phase counters for bounded automatic PDF reads; never print child output."""

import argparse
import re
import shlex
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REFERENCE = "1c0f457ec35307984aee079fe07e6aa892f68e1f"
DOCUMENT = 'pdf/intel_64_and_ia_32_architectures_software_developer_s_manual_combined_volumes_1_4_june_2021_325462_sdm_vol_1_2abcd_3abcd.pdf'

PREFIXES = (512, 1024)
READ_SECONDS = 480
PHASES = ("select", "prepare", "mixed_render", "mixed_read", "render", "read", "process")
MARKER = re.compile(
    rb"XBERG_5542_V1 phase=(select|prepare|mixed_render|mixed_read|render|read|process) "
    rb"event=(begin|end) ms=([0-9]{1,15})\n"
)


def record(directory):
    for line in (directory / "manifest.tsv").read_text(encoding="utf-8").splitlines():
        cells = line.split("\t")
        if len(cells) in (6, 7) and cells[0] == DOCUMENT:
            return cells
    return None


def timings(path):
    counters = {phase: {"begin": 0, "end": 0, "total": 0, "max": 0} for phase in PHASES}
    with path.open("rb") as stream:
        at_start = True
        while chunk := stream.readline(256):
            match = MARKER.fullmatch(chunk) if at_start else None
            if match:
                phase, event = (part.decode("ascii") for part in match.group(1, 2))
                ms = int(match.group(3))
                counter = counters[phase]
                counter[event] += 1
                if event == "end":
                    counter["total"] += ms
                    counter["max"] = max(counter["max"], ms)
            at_start = chunk.endswith(b"\n")
    return counters


DOC_PHASES = ("begin", "preopen", "native", "inline", "route", "reconcile")
DOC_MARKER = re.compile(
    rb"XBERG_5542_DOC_V1 phase=(begin|preopen|native|inline|route|reconcile) ms=([0-9]{1,15})\n"
)


def document_timings(path):
    intervals = {phase: {"total": 0, "max": 0, "count": 0} for phase in DOC_PHASES[1:]}
    completed = document_ms = 0
    position = 0
    previous = 0
    valid = True
    with path.open("rb") as stream:
        at_start = True
        while chunk := stream.readline(256):
            match = DOC_MARKER.fullmatch(chunk) if at_start else None
            if match:
                phase = match.group(1).decode("ascii")
                ms = int(match.group(2))
                if phase != DOC_PHASES[position] or (position and ms < previous):
                    valid = False
                elif position == 0:
                    if ms != 0:
                        valid = False
                    position = 1
                    previous = ms
                else:
                    interval = ms - previous
                    counter = intervals[phase]
                    counter["total"] += interval
                    counter["max"] = max(counter["max"], interval)
                    counter["count"] += 1
                    previous = ms
                    position += 1
                    if position == len(DOC_PHASES):
                        completed += 1
                        document_ms += ms
                        position = 0
            at_start = chunk.endswith(b"\n")
    return intervals, completed, document_ms, valid, position



# Route checkpoints are cumulative within one automatic route. Probe duration is a
# child of the routed interval. Other existing timers can overlap these intervals.
ROUTE_PHASES = ("begin", "independent", "judge", "gate", "routed", "put", "picture")
ROUTE_MARKER = re.compile(
    rb"XBERG_5542_ROUTE_V1 (?:(mode|choice)=([0-4])|"
    rb"(outer_ms|probe_ms)=([0-9]{1,15})|"
    rb"phase=(begin|independent|judge|gate|routed|put|picture) ms=([0-9]{1,15}))\n"
)


def route_timings(path):
    intervals = {phase: {"total": 0, "max": 0, "count": 0} for phase in ROUTE_PHASES[1:]}
    modes = [0] * 5
    choices = [0] * 5
    outer_count = outer_ms = auto_count = auto_ms = probe_count = probe_ms = 0
    position = previous = 0
    active_mode = None
    choice_seen = probe_seen = False
    valid = True
    with path.open("rb") as stream:
        at_start = True
        while chunk := stream.readline(256):
            match = ROUTE_MARKER.fullmatch(chunk) if at_start else None
            if match:
                mode_key, mode, duration_key, duration, phase, stamp = match.groups()
                if mode_key:
                    if mode_key == b"mode":
                        if active_mode is not None or position:
                            valid = False
                        active_mode = int(mode)
                        modes[active_mode] += 1
                        choice_seen = probe_seen = False
                    else:
                        if active_mode != 4 or position != 4 or choice_seen:
                            valid = False
                        choices[int(mode)] += 1
                        choice_seen = True
                elif duration_key:
                    ms = int(duration)
                    if duration_key == b"probe_ms":
                        if active_mode != 4 or position != 4 or not choice_seen or probe_seen:
                            valid = False
                        # Defer the bound check until the routed checkpoint.
                        current_probe = ms
                        probe_count += 1
                        probe_ms += ms
                        probe_seen = True
                    else:
                        if active_mode is None or position:
                            valid = False
                        outer_count += 1
                        outer_ms += ms
                        active_mode = None
                else:
                    phase = phase.decode("ascii")
                    ms = int(stamp)
                    if active_mode != 4 or position >= len(ROUTE_PHASES) or phase != ROUTE_PHASES[position]:
                        valid = False
                    elif position == 0:
                        if ms != 0:
                            valid = False
                        position = 1
                        previous = ms
                    elif ms < previous:
                        valid = False
                    else:
                        interval = ms - previous
                        counter = intervals[phase]
                        counter["total"] += interval
                        counter["max"] = max(counter["max"], interval)
                        counter["count"] += 1
                        if phase == "routed" and (
                            not choice_seen or (probe_seen and current_probe > interval + 1)
                        ):
                            valid = False
                        previous = ms
                        position += 1
                        if position == len(ROUTE_PHASES):
                            auto_count += 1
                            auto_ms += ms
                            position = 0
            at_start = chunk.endswith(b"\n")
    return intervals, modes, choices, outer_count, outer_ms, auto_count, auto_ms, probe_count, probe_ms, valid, position, active_mode


# Each receipt summarizes one complete per-page evaluation. No page content or identity is emitted.
SCORE_FIELDS = (
    "boundary_ms", "grade_ms", "aggregate_ms", "pages_ms", "page_count", "stats_count",
    "char_ms", "garbage_ms", "tokens_ms",
)
SCORE_MARKER = re.compile(
    rb"XBERG_5542_SCORE_V1 " + rb" ".join(
        key.encode("ascii") + rb"=([0-9]{1,15})" for key in SCORE_FIELDS
    ) + rb"\n"
)


def scoring_timings(path):
    totals = dict.fromkeys(SCORE_FIELDS, 0)
    count = 0
    valid = True
    with path.open("rb") as stream:
        at_start = True
        while chunk := stream.readline(256):
            if at_start and chunk.startswith(b"XBERG_5542_SCORE_V1"):
                match = SCORE_MARKER.fullmatch(chunk)
                if match is None:
                    valid = False
                else:
                    values = dict(zip(SCORE_FIELDS, map(int, match.groups())))
                    phase_ms = values["aggregate_ms"] + values["pages_ms"]
                    stats_ms = values["char_ms"] + values["garbage_ms"] + values["tokens_ms"]
                    if (
                        values["page_count"] == 0
                        or not 1 <= values["stats_count"] <= values["page_count"] + 1
                        or stats_ms > phase_ms + 2
                    ):
                        valid = False
                    count += 1
                    for key in SCORE_FIELDS:
                        totals[key] += values[key]
            at_start = chunk.endswith(b"\n")
    return totals, count, valid


def measure(args, private, selection, prefix):
    wrapper = private / f"auto-{prefix}-cli"
    stderr = private / f"auto-{prefix}-stderr"
    wrapper.write_text(
        f'#!/bin/sh\nexec {shlex.quote(str(args.cli.resolve()))} "$@" --pdf-page-limit {prefix} 2>>{shlex.quote(str(stderr))}\n'
    )
    wrapper.chmod(0o700)
    out = private / f"auto-{prefix}"
    command = [
        sys.executable, str(args.repository.resolve() / "scripts/ci/corpus-baseline.py"), "run",
        "--exe", str(wrapper), "--root", str(args.corpus.resolve()),
        "--out", str(out), "--only", str(selection), "--jobs", "1",
        "--timeout", str(READ_SECONDS), "--retry-budget", "0", "--noise-passes", "1",
        "--ledger", str(private / "no-acceptances.tsv"),
        "--time-limit", str(READ_SECONDS), "--scan-limit", "0",
    ]
    label = f"case=2 prefix={prefix} mode=auto"
    print(f"{label} started=1 read_cap_seconds={READ_SECONDS}", flush=True)
    begun = time.monotonic()
    result = subprocess.run(
        command, cwd=args.repository, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False,
    )
    elapsed = round(time.monotonic() - begun)
    try:
        measured = record(out)
        if measured is None:
            raise ValueError()
        status = {"ok": 0, "error": 1, "timeout": 2}.get(measured[1], 3)
        words, ocr, read_seconds = (int(measured[index]) for index in (2, 3, 5))
        if min(words, ocr, read_seconds) < 0:
            raise ValueError()
    except (OSError, ValueError, TypeError, KeyError, AttributeError):
        print(f"{label} summary=0 runner_exit={result.returncode} seconds={elapsed}", flush=True)
        status = 3
    else:
        print(
            f"{label} summary=1 read_status={status} runner_exit={result.returncode} "
            f"seconds={elapsed} read_seconds={read_seconds} words={words} ocr_used={ocr}", flush=True,
        )
    doc = document_timings(stderr) if stderr.exists() else None
    if doc is None:
        print(f"{label} document_observed=0", flush=True)
    else:
        intervals, completed, document_ms, valid, position = doc
        print(
            f"{label} document_completed={completed} document_ms={document_ms} "
            f"document_order_valid={int(valid)} pending_checkpoint={position}", flush=True,
        )
        for phase in DOC_PHASES[1:]:
            counter = intervals[phase]
            print(
                f"{label} document_phase={phase} count={counter['count']} "
                f"total_ms={counter['total']} max_ms={counter['max']}", flush=True,
            )
        if valid and not position and completed and status == 0:
            print(
                f"{label} read_minus_document_ms={max(0, read_seconds * 1000 - document_ms)} "
                f"rounded_read_seconds=1", flush=True,
            )
    route = route_timings(stderr) if stderr.exists() else None
    route_ok = False
    if route is None:
        print(f"{label} route_observed=0", flush=True)
    else:
        (intervals, modes, choices, outer_count, outer_ms, auto_count, auto_ms,
         probe_count, probe_ms, valid, pending, active_mode) = route
        route_ok = bool(valid and not pending and active_mode is None and outer_count and sum(modes) == outer_count)
        print(
            f"{label} route_order_valid={int(route_ok)} outer_count={outer_count} outer_ms={outer_ms} "
            f"auto_count={auto_count} auto_ms={auto_ms} probe_count={probe_count} probe_ms={probe_ms} "
            f"pending_checkpoint={pending} pending_outer={int(active_mode is not None)}", flush=True,
        )
        for index, count in enumerate(modes):
            print(f"{label} route_mode={index} count={count}", flush=True)
        for index, count in enumerate(choices):
            print(f"{label} gate_choice={index} count={count}", flush=True)
        for phase in ROUTE_PHASES[1:]:
            counter = intervals[phase]
            print(
                f"{label} route_phase={phase} count={counter['count']} "
                f"total_ms={counter['total']} max_ms={counter['max']}", flush=True,
            )
        if route_ok and auto_count == outer_count and auto_ms <= outer_ms:
            routed_ms = intervals["routed"]["total"]
            if probe_ms <= routed_ms + auto_count:
                print(
                    f"{label} outer_minus_auto_ms={outer_ms - auto_ms} "
                    f"routed_minus_probe_ms={max(0, routed_ms - probe_ms)} "
                    f"route_rounding_tolerance_ms={auto_count}", flush=True,
                )
            else:
                route_ok = False
    score_ok = False
    if stderr.exists():
        score, score_count, score_valid = scoring_timings(stderr)
        independent = route[0]["independent"] if route is not None else {"count": 0, "total": 0}
        score_ms = sum(score[key] for key in ("boundary_ms", "grade_ms", "aggregate_ms", "pages_ms"))
        score_ok = bool(
            score_valid and score_count > 0 and score_count == independent["count"]
            and score_ms <= independent["total"] + score_count * 2
        )
        print(f"{label} score_valid={int(score_ok)} score_count={score_count}", flush=True)
        for key in SCORE_FIELDS:
            print(f"{label} score_field={key} total={score[key]}", flush=True)
    counters = timings(stderr) if stderr.exists() else {}
    for phase in PHASES:
        counter = counters.get(phase, {"begin": 0, "end": 0, "total": 0, "max": 0})
        print(
            f"{label} phase={phase} begins={counter['begin']} ends={counter['end']} "
            f"total_ms={counter['total']} max_ms={counter['max']}", flush=True,
        )
    complete = bool(counters) and all(c["begin"] == c["end"] for c in counters.values())
    mixed = ("select", "prepare", "mixed_render", "mixed_read")
    whole = ("render", "read", "process")
    observed = bool(counters) and any(
        all(counters[phase]["end"] > 0 for phase in route) for route in (mixed, whole)
    )
    print(f"{label} balanced={int(complete)} route_observed={int(observed)}", flush=True)
    return (
        status == 0 and result.returncode == 0 and complete and observed and route_ok and score_ok
        and bool(doc and doc[3] and not doc[4] and doc[1])
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--selection-file", type=Path)
    parser.add_argument("--cli", type=Path)
    parser.add_argument("--corpus", type=Path)
    parser.add_argument("--reference", type=Path)
    parser.add_argument("--repository", type=Path)
    args = parser.parse_args()
    if args.selection_file is not None:
        args.selection_file.write_text(DOCUMENT + "\n", encoding="utf-8")
        return 0
    if not all((args.cli, args.corpus, args.reference, args.repository)):
        return 2
    if (args.reference / "commit.txt").read_text(encoding="utf-8").strip() != REFERENCE:
        print("case=2 reference_pin_ok=0")
        return 1
    reference = record(args.reference)
    if reference is None or reference[1] != "ok" or not (args.corpus / DOCUMENT).is_file():
        print("case=2 selected_documents=1 preflight=0")
        return 1
    print("case=2 selected_documents=1 reference_pin_ok=1 preflight=1", flush=True)
    with tempfile.TemporaryDirectory(prefix="xberg-5542-timing-") as directory:
        private = Path(directory)
        selection = private / "only.txt"
        selection.write_text(DOCUMENT + "\n", encoding="utf-8")
        results = [measure(args, private, selection, prefix) for prefix in PREFIXES]
    print(f"case=2 attempts={len(results)} expected={len(PREFIXES)}", flush=True)
    return int(not all(results))


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, TypeError, KeyError, AttributeError):
        print("case=2 wrapper_error=1")
        sys.exit(1)

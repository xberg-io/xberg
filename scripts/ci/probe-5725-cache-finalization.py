"""Relay only scalar OCR lifecycle receipts from the isolated Docling test child."""

import re
import sys
from pathlib import Path

log = Path(sys.argv[1]).read_text(errors="replace")
status = int(sys.argv[2])
name = sys.argv[3]
lane = sys.argv[4]
outer = re.findall(rf"^test {re.escape(name)} \.\.\. (ok|FAILED)$", log, re.M)
collected = log.splitlines().count("running 1 test")
errors = sorted(set(re.findall(r"^error\[([A-Z][0-9]{4})\]:", log, re.M)))
phase_names = ("off", "cold", "warm")
begin = log.splitlines().count("proof5725 child=begin")
end = re.findall(r"^proof5725 child=end passed=([01])$", log, re.M)
block = re.search(
    r"^proof5725 child=begin\n(.*?)^proof5725 child=end passed=[01]$", log, re.M | re.S
)
trace = {
    phase: {key: 0 for key in ("attempted", "disk_hits", "disk_misses", "lookup_errors", "accepted", "submitted", "completed", "writer_ok", "rename")}
    for phase in phase_names
}
events = (
    "admission_stopped", "admission_inline", "admission_queued", "admission_capped", "admission_closed",
    "finish_already_closed", "finish_model_mismatch", "finish_model_unreadable", "finish_loop_stopped",
    "finish_callback", "rename", "number_invalidation", "orientation_invalidation",
)
for row in trace.values():
    row.update({name: 0 for name in events})
    row.update(finish_scopes=0, finish_queued=0, finish_capped=0, finish_stopped=0, finish_invalidated=0,
               classifier_ready=0, classifier_unready=0, positive_extract_ok=0, positive_payload_ok=0)
phase = None
rounds = []
payloads = {}
counts = {}
invalid = 0
caption = []

for line in block.group(1).splitlines() if block else ():
    if match := re.fullmatch(r"proof5725 round=(off|cold|warm)", line):
        phase = match[1]
        rounds.append(phase)
    elif phase is None:
        invalid += 1
        continue
    elif match := re.fullmatch(r"proof5725 payload bytes=([0-9]{1,9}) sha256=([0-9a-f]{64}) suffix=(wrapped|joined|unmatched)", line):
        if phase in payloads:
            invalid += 1
        payloads[phase] = (int(match[1]), match[2], match[3])
    elif match := re.fullmatch(r"proof5725 lookups round=(off|cold|warm) total=([0-9]{1,5}) hits=([0-9]{1,5})", line):
        if match[1] != phase or phase in counts:
            invalid += 1
        counts[phase] = (int(match[2]), int(match[3]))
    elif match := re.fullmatch(r"proof5725 cache=lookup outcome=(hit|miss|error)", line):
        trace[phase]["attempted"] += 1
        trace[phase][{"hit": "disk_hits", "miss": "disk_misses", "error": "lookup_errors"}[match[1]]] += 1
    elif match := re.fullmatch(r"proof5725 caption match=([01]) starts=([0-9]{1,5}) tail_bytes=([0-9]{1,9}) wrapped_first_diff=([0-9]{1,9}) joined_first_diff=([0-9]{1,9})", line):
        caption.append(tuple(map(int, match.groups())))
    elif line == "proof5725 cache=usable_hit":
        trace[phase]["accepted"] += 1
    elif line == "proof5725 cache=store_submitted":
        trace[phase]["submitted"] += 1
    elif match := re.fullmatch(r"proof5725 cache=store_completed ok=([01])", line):
        trace[phase]["completed"] += 1
        trace[phase]["writer_ok"] += int(match[1])
    elif match := re.fullmatch(r"proof5725 orientation_ready=([01])", line):
        trace[phase]["classifier_ready" if match[1] == "1" else "classifier_unready"] += 1
    elif match := re.fullmatch(r"proof5725 positive_extract errors=([0-9]{1,5}) documents=([0-9]{1,5})", line):
        trace[phase]["positive_extract_ok"] += int(match.groups() == ("0", "1"))
    elif match := re.fullmatch(r"proof5725 positive_payload ocr=([01]) words=([0-9]{1,5}) anchors=([01]) psm7=([01])", line):
        trace[phase]["positive_payload_ok"] += int(match.groups() == ("1", "2", "1", "1"))
    elif match := re.fullmatch(r"proof5725 event=([a-z_]+)", line):
        if match[1] not in events:
            invalid += 1
            continue
        trace[phase][match[1]] += 1
    elif match := re.fullmatch(r"proof5725 finish queued=([0-9]{1,2}) capped=([0-9]{1,5}) stopped=([01]) invalidated=([01])", line):
        queued, capped, stopped, invalidated = map(int, match.groups())
        if queued > 64:
            invalid += 1
            continue
        trace[phase]["finish_scopes"] += 1
        trace[phase]["finish_queued"] += queued
        trace[phase]["finish_capped"] += capped
        trace[phase]["finish_stopped"] += stopped
        trace[phase]["finish_invalidated"] += invalidated
    elif not re.fullmatch(r"proof5725 cache=store_gate enabled=[01] orientation_failed=[01] stopped=[01]", line):
        invalid += 1
        continue
    print(line)

for key in phase_names:
    print(f"proof5725 phase={key}", *(f"{name}={value}" for name, value in trace[key].items()))

suffix_fail = any(payload[-1] == "unmatched" for payload in payloads.values())
print(
    f"proof5725 summary exit={status} collected={collected} named={','.join(outer) or 'none'} "
    f"rounds={len(rounds)} payloads={len(payloads)} lookup_rows={len(counts)} "
    f"child_sections={begin} invalid={invalid} caption_rows={len(caption)} "
    f"suffix_assertion={int(suffix_fail)} compiler_codes={','.join(errors) or 'none'}"
)
if errors or collected != 1 or begin != 1 or len(end) != 1 or invalid:
    sys.exit("required isolated test not qualified")
if any(trace[name]["classifier_unready"] or trace[name]["orientation_invalidation"] for name in phase_names):
    sys.exit("pinned classifier did not initialize on the production route")
if lane == "caption":
    if trace["off"]["classifier_ready"] == 0:
        sys.exit("caption classifier readiness was not observed on the production route")
    if rounds != ["off"] or set(payloads) != {"off"} or payloads["off"][0] <= 0 or len(caption) != 1 or counts:
        sys.exit("caption diagnostic incomplete")
    match, starts, tail, wrapped_diff, joined_diff = caption[0]
    if starts <= 0 or tail <= 0 or max(wrapped_diff, joined_diff) > tail:
        sys.exit("caption locator or difference invalid")
    if match == 0 and status == 101 and outer == ["FAILED"] and end == ["0"] and suffix_fail:
        print("proof5725 caption_guard=failed_at_original_suffix known_negative=1")
        sys.exit(1)
    if not (match == 1 and status == 0 and outer == ["ok"] and end == ["1"] and not suffix_fail):
        sys.exit("strict caption outcome unclassified")
    print("proof5725 caption_guard=passed")
    sys.exit(0)
if lane not in ("cache", "positive") or caption:
    sys.exit("cache lifecycle did not pass")
if rounds != list(phase_names) or set(payloads) != set(phase_names) or set(counts) != set(phase_names):
    sys.exit("cache receipt incomplete")
if len({payload[:2] for payload in payloads.values()}) != 1 or payloads["off"][0] <= 0:
    sys.exit("cache payload receipt mismatch")
for phase, row in trace.items():
    admitted = sum(row[name] for name in events if name.startswith("admission_"))
    if (
        admitted != row["submitted"]
        or row["admission_queued"] != row["finish_queued"]
        or row["admission_capped"] != row["finish_capped"]
        or row["completed"] != row["finish_callback"] + row["admission_inline"]
        or not row["rename"] <= row["writer_ok"] <= row["completed"]
    ):
        sys.exit(f"cache lifecycle accounting mismatch: {phase}")
print("proof5725 payload_identity=1 lifecycle_accounting=1")
if lane == "cache" and trace["cold"]["classifier_ready"] == 0:
    sys.exit("cache classifier readiness was not observed on the production route")
if lane == "positive" and any(
    trace[phase]["positive_extract_ok"] != 1 or trace[phase]["positive_payload_ok"] != 1
    for phase in phase_names
):
    sys.exit("positive PNG must produce exactly the two expected words at the requested PSM in every phase")
if (
    counts["off"] != (0, 0)
    or trace["off"]["attempted"] != 0
    or counts["cold"][0] <= counts["cold"][1]
    or any(trace[name]["lookup_errors"] for name in phase_names)
    or trace["cold"]["disk_misses"] == 0
    or trace["cold"]["rename"] == 0
    or trace["warm"]["rename"] != 0
    or any(trace[name]["finish_invalidated"] or trace[name]["finish_stopped"] for name in phase_names)
    or not counts["warm"][0] == counts["warm"][1] > 0
    or not trace["warm"]["attempted"] == trace["warm"]["disk_hits"] == trace["warm"]["accepted"] > 0
):
    if lane == "cache" and status == 101 and outer == ["FAILED"] and end == ["0"]:
        print("proof5725 cache_guard=failed diagnostic=qualified")
    sys.exit("cache lookup or accepted-hit receipt mismatch")

if status != 0 or outer != ["ok"] or end != ["1"]:
    sys.exit("cache assertions did not pass")
if lane == "positive" and not all(
    trace["cold"][key] == 1 for key in ("disk_misses", "admission_queued", "finish_callback", "rename")
):
    sys.exit("PNG positive did not prove exactly one persisted cold entry")
print("proof5725 cache_guard=passed full_payload_identity=1")

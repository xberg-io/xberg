#!/usr/bin/env python3
"""Count-only paired route receipts. Witness text stays in runner memory."""

import argparse
import hashlib
import json
import os
import re
import resource
import runpy
import selectors
import signal
import subprocess
import sys
import tempfile
import time
from collections import Counter
from pathlib import Path

OLD = "1c0f457ec35307984aee079fe07e6aa892f68e1f"
NEW = "2c2e95c8e3a0376cbba890d5b29cf4a87cfdc198"
CORPUS = "e0c684de8beb8817b16d1ba451d56bdc38b7df72"
REL = "pdf/algebra_topology_differential_calculus_and_optimization_theory_for_computer_science_and_machine_learning_2019_math_deep.pdf"
MAX_OUTPUT = 128 * 1024 * 1024
TIMEOUT = 900
MAX_WITNESS = 8 * 1024 * 1024
WITNESS_FRAMES = 8
STAGE = "startup"
STAGE_WIDTHS = {"G": 11, "D": 9, "F": 4}
# Match Rust char::is_whitespace for comparable internal and public stage counts.
WHITESPACE_WORD = re.compile(r"[^\x09-\x0d\x20\x85\xa0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]+")


def stage(name):
    global STAGE
    STAGE = name


def git(repo, *args):
    return (
        subprocess.check_output(["git", "-C", str(repo), *args], stderr=subprocess.DEVNULL, timeout=30).decode().strip()
    )


def require(condition):
    if not condition:
        raise ValueError("precondition")


def parse_witnesses(data, witnesses):
    offset = 0
    while offset < len(data):
        require(len(data) - offset >= 6)
        stage, slot = chr(data[offset]), data[offset + 1]
        size = int.from_bytes(data[offset + 2 : offset + 6], "big")
        offset += 6
        require(stage in ("N", "A") and slot < 4 and size <= MAX_WITNESS)
        require(size <= len(data) - offset and (stage, slot) not in witnesses)
        witnesses[stage, slot] = data[offset : offset + size].decode("utf-8", errors="strict")
        offset += size
    require(witnesses.keys() == {(stage, slot) for stage in ("N", "A") for slot in range(4)})


def run(exe, pdf, config, cache, revision, selected=None, receipts=None, witnesses=None):
    env = dict(os.environ, RUST_BACKTRACE="0", OMP_THREAD_LIMIT="1", XBERG_CACHE_DIR=str(cache))
    cache_flags = (
        ["--no-cache", "true", "--ocr-no-cache", "true"] if revision == OLD else ["--no-cache", "--ocr-no-cache"]
    )
    read_fd = write_fd = witness_read = witness_write = None
    if selected is not None:
        require(receipts is not None and witnesses is not None and len(selected) == 4)
        read_fd, write_fd = os.pipe()
        witness_read, witness_write = os.pipe()
        env["XBERG_5028_SELECTED"] = ",".join(str(i + 1) for i in selected)
        env["XBERG_5028_FD"] = str(write_fd)
        env["XBERG_5028_WITNESS_FD"] = str(witness_write)
    else:
        env.pop("XBERG_5028_SELECTED", None)
        env.pop("XBERG_5028_FD", None)
        env.pop("XBERG_5028_WITNESS_FD", None)
    try:
        proc = subprocess.Popen(
            [str(exe), "extract", str(pdf), "--config", str(config), "--format", "json", *cache_flags],
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            env=env,
            pass_fds=() if write_fd is None else (write_fd, witness_write),
            start_new_session=True,
        )
    except BaseException:
        for fd in (read_fd, witness_read):
            if fd is not None:
                os.close(fd)
        raise
    finally:
        for fd in (write_fd, witness_write):
            if fd is not None:
                os.close(fd)
    buf = bytearray()
    events = bytearray()
    witness_bytes = bytearray()
    deadline = min(time.monotonic() + TIMEOUT, GLOBAL_DEADLINE)
    try:
        with selectors.DefaultSelector() as selector:
            selector.register(proc.stdout, selectors.EVENT_READ, "stdout")
            if read_fd is not None:
                selector.register(read_fd, selectors.EVENT_READ, "receipt")
            if witness_read is not None:
                selector.register(witness_read, selectors.EVENT_READ, "witness")
            while selector.get_map():
                remaining = deadline - time.monotonic()
                require(remaining > 0)
                for key, _ in selector.select(remaining):
                    chunk = os.read(key.fd, 65536)
                    if not chunk:
                        selector.unregister(key.fileobj)
                    elif key.data == "stdout":
                        require(len(buf) + len(chunk) <= MAX_OUTPUT)
                        buf.extend(chunk)
                    elif key.data == "receipt":
                        require(len(events) + len(chunk) <= 65536)
                        events.extend(chunk)
                    else:
                        require(len(witness_bytes) + len(chunk) <= WITNESS_FRAMES * (MAX_WITNESS + 6))
                        witness_bytes.extend(chunk)
        require(proc.wait(timeout=max(0.1, deadline - time.monotonic())) == 0)
        if selected is not None:
            for line in events.splitlines():
                require(re.fullmatch(rb"[GDF] [0-3](?: [0-9]{1,20})+", line) is not None)
                tag, slot, *values = line.decode("ascii").split()
                require(len(values) == STAGE_WIDTHS[tag])
                fields = tuple(int(value) for value in values)
                require(all(value <= 2**64 - 1 for value in fields))
                key = (tag, int(slot))
                require(key not in receipts)
                receipts[key] = fields
            require(receipts.keys() == {(tag, slot) for tag in STAGE_WIDTHS for slot in range(len(selected))})
            parse_witnesses(witness_bytes, witnesses)
        doc = json.loads(buf)["result"]
        if isinstance(doc, list):
            require(len(doc) == 1)
            doc = doc[0]
        require(isinstance(doc["content"], str))
        return doc
    finally:
        if proc.poll() is None:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait()
        proc.stdout.close()
        for fd in (read_fd, witness_read):
            if fd is not None:
                os.close(fd)


GLOBAL_DEADLINE = time.monotonic() + 5400


def limit_page_file_size():
    _, hard = resource.getrlimit(resource.RLIMIT_FSIZE)
    limit = 256 * 1024 * 1024
    if hard != resource.RLIM_INFINITY:
        limit = min(limit, hard)
    resource.setrlimit(resource.RLIMIT_FSIZE, (limit, hard))


def page_measurements(doc, words_of):
    pages = doc.get("pages", [])
    require(isinstance(pages, list) and pages)
    require([p["page_number"] for p in pages] == list(range(1, len(pages) + 1)))
    return (
        [words_of(p["content"]) for p in pages],
        [sum(1 for _ in WHITESPACE_WORD.finditer(p["content"])) for p in pages],
    )


def witness_bounds(old, new, native, assembly):
    # These are multiset bounds, not evidence that an individual occurrence came
    # from a particular stage. Count shared public occurrences against witnesses
    # first for the conservative lower bounds.
    missing = old - new
    shared = old & new
    bounds = {}
    for label, witness in (("native", native), ("assembly", assembly)):
        upper = sum((missing & witness).values())
        lower = sum((missing & (witness - shared)).values())
        bounds[label + "_supported_upper"] = upper
        bounds[label + "_supported_lower"] = lower
        bounds[label + "_absent_lower"] = sum(missing.values()) - upper
    bounds["native_exceeds_assembly_upper"] = sum((missing & (native - assembly)).values())
    bounds["native_exceeds_assembly_lower"] = sum((missing & (native - assembly - shared)).values())
    return bounds


def paired_counts(ranked, missing, receipts, old_public_words, new_public_words):
    # Slot is the ordinal in the private selected-page list. Never emit a slot or page row.
    grouped = {"ocr_accepted": Counter(), "native_only": Counter()}
    for slot, page_index in enumerate(ranked):
        gate, decision, assembly = (receipts[tag, slot] for tag in STAGE_WIDTHS)
        selected = gate[0]
        native_present, native_words, _, candidate_present, candidate_words, _, accepted_present, accepted_words, _ = (
            decision
        )
        replaced, assembly_present, assembly_words, _ = assembly
        require(all(flag in (0, 1) for flag in (selected, candidate_present, accepted_present, replaced)))
        require(native_present == assembly_present == 1)
        require(not replaced or (selected and candidate_present and accepted_present))
        counts = grouped["ocr_accepted" if replaced else "native_only"]
        counts.update({
            "pages": 1,
            "missing": sum(missing[page_index].values()),
            "gate_selected": selected,
            "native_words": native_words,
            "candidate_pages": candidate_present,
            "candidate_words": candidate_words,
            "decision_accepted_pages": accepted_present,
            "decision_accepted_words": accepted_words,
            "assembly_words": assembly_words,
            "old_public_words": old_public_words[page_index],
            "new_public_words": new_public_words[page_index],
        })
    require(all(counts["pages"] == 2 for counts in grouped.values()))
    require(sum(counts["missing"] for counts in grouped.values()) == 190)
    return {
        f"{route}_{name}": count
        for route, counts in grouped.items()
        for name, count in counts.items()
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("repo", "old-src", "corpus", "reference"):
        parser.add_argument("--" + name, type=Path, required=True)
    for name in ("old-cli", "new-cli"):
        parser.add_argument("--" + name, type=Path)
    parser.add_argument("--preflight", action="store_true")
    args = parser.parse_args()
    require(git(args.repo, "rev-parse", "HEAD") == NEW)
    require(git(args.old_src, "rev-parse", "HEAD") == OLD)
    require(git(args.corpus, "rev-parse", "HEAD") == CORPUS)
    lock = json.loads(git(args.corpus, "show", f"{CORPUS}:corpus.lock.json"))
    entry = lock["objects"][REL]
    pdf = (args.corpus / REL).resolve()
    require(pdf.stat().st_size == entry["size"])
    digest = hashlib.sha256()
    with pdf.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    require(digest.hexdigest() == entry["sha256"])
    require((args.reference / "commit.txt").read_text().strip() == OLD)
    manifest = (args.reference / "manifest.tsv").read_text(encoding="utf-8")
    require(f"# test_documents {CORPUS}" in manifest.splitlines())
    require("# tokenizer 2" in manifest.splitlines() and "# output-format plain" in manifest.splitlines())
    require(any(line.startswith(REL + "\t") and line.split("\t")[1] == "ok" for line in manifest.splitlines()))
    grader = runpy.run_path(str(args.repo / "scripts/ci/corpus-baseline.py"))
    require(grader["TOKENIZER_VERSION"] == 2)
    words_of = grader["words_of"]
    reference = grader["reference_words"](args.reference, REL)
    require(bool(reference))
    configs = [
        json.loads(git(source, "show", f"{rev}:scripts/ci/corpus-baseline/config.json"))
        for source, rev in ((args.old_src, OLD), (args.repo, NEW))
    ]
    if args.preflight:
        print("preflight_ok=1", flush=True)
        return 0
    require(args.old_cli is not None and args.new_cli is not None)
    with tempfile.TemporaryDirectory(prefix="xberg-top-pages-") as tmp:
        tmp = Path(tmp)
        cache = tmp / "cache"
        cache.mkdir()
        tracked = []
        public_words = []
        whole = []
        for label, rev, exe, cfg in (
            ("old", OLD, args.old_cli, configs[0]),
            ("new", NEW, args.new_cli, configs[1]),
        ):
            plain_path = tmp / (label + "-plain.json")
            plain_path.write_text(json.dumps(cfg))
            whole.append(words_of(run(exe.resolve(), pdf, plain_path, cache, rev)["content"]))
            tracked_path = tmp / (label + "-tracked.json")
            tracked_path.write_text(json.dumps({**cfg, "pages": {"extract_pages": True}}))
            doc = run(exe.resolve(), pdf, tracked_path, cache, rev)
            require(words_of(doc["content"]) == whole[-1])
            pages, whitespace_counts = page_measurements(doc, words_of)
            require(sum(pages, Counter()) == whole[-1])
            tracked.append(pages)
            public_words.append(whitespace_counts)
        require(whole[0] == reference and len(tracked[0]) == len(tracked[1]))
        missing = [old - new for old, new in zip(*tracked, strict=True)]
        ranked = sorted(
            (i for i, words in enumerate(missing) if words),
            key=lambda i: (-sum(missing[i].values()), i),
        )[:4]
        page_missing = sum(sum(words.values()) for words in missing)
        whole_missing = sum((reference - whole[1]).values())
        selected_missing = sum(sum(missing[i].values()) for i in ranked)
        require((len(ranked), selected_missing, whole_missing, page_missing) == (4, 190, 525, 687))
        receipts = {}
        witnesses = {}
        traced = run(
            args.new_cli.resolve(), pdf, tmp / "new-tracked.json", cache, NEW,
            selected=ranked, receipts=receipts, witnesses=witnesses,
        )
        require(words_of(traced["content"]) == whole[1])
        require(page_measurements(traced, words_of) == (tracked[1], public_words[1]))
        groups = {tag: [receipts[tag, slot] for slot in range(len(ranked))] for tag in STAGE_WIDTHS}
        fields_out = {
            "attribution_valid": 1,
            "selected_count": len(ranked),
            "selected_missing": selected_missing,
            "whole_missing": whole_missing,
            "page_missing": page_missing,
        }
        names = {
            "G": ("selected", "whole", "targeted", "initial_quality", "fabricated", "implausible",
                  "no_text", "outlined", "native_script", "refused", "table_marker"),
            "D": ("native_present", "native_words", "native_alnum", "candidate_present", "candidate_words",
                  "candidate_alnum", "accepted_present", "accepted_words", "accepted_alnum"),
            "F": ("accepted", "final_present", "final_words", "final_alnum"),
        }
        for key in ("G", "D", "F"):
            rows = groups[key]
            prefix = {"G": "gate", "D": "decision", "F": "assembly"}[key]
            fields_out[prefix + "_available"] = len(rows)
            fields_out[prefix + "_unavailable"] = 4 - len(rows)
            for column, name in enumerate(names[key]):
                fields_out[prefix + "_" + name] = sum(row[column] for row in rows)
        fields_out["public_selected_words"] = sum(sum(tracked[1][i].values()) for i in ranked)
        fields_out.update(paired_counts(ranked, missing, receipts, *public_words))
        bounds_by_route = {"ocr_accepted": Counter(), "native_only": Counter()}
        for slot, page_index in enumerate(ranked):
            route = "ocr_accepted" if receipts["F", slot][0] else "native_only"
            native = words_of(witnesses["N", slot])
            assembly = words_of(witnesses["A", slot])
            bounds_by_route[route].update(witness_bounds(tracked[0][page_index], tracked[1][page_index], native, assembly))
        for route, counts in bounds_by_route.items():
            fields_out.update({route + "_" + name: count for name, count in counts.items()})
        print(" ".join(f"{key}={value}" for key, value in fields_out.items()), flush=True)
        return 0

if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception:
        print("attribution_valid=0", flush=True)
        sys.exit(2)

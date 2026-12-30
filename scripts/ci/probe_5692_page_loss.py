#!/usr/bin/env python3
"""Attribute one pinned comparison without printing page identifiers or text."""

import argparse
import json
import os
import re
import runpy
import selectors
import signal
import subprocess
import sys
import tempfile
import time
from collections import Counter
from pathlib import Path

SOURCE = "24ad6d10c873aeadc7cf47af1f44436c9df148bb"
CORPUS = "44dc82d9f7596d83f134a92646ff4ac06007cc6d"
PRODUCT_TREE = "bc068e6a3a279352fe331379204b1bbfc8523c5b"
MAX_OUTPUT = 128 * 1024 * 1024
PHASE = "preflight"


class ProofFailure(ValueError):
    def __init__(self, reason):
        super().__init__()
        self.reason = reason


def require(condition, reason="precondition"):
    if not condition:
        raise ProofFailure(reason)


def git(repo, *args):
    return subprocess.check_output(
        ["git", "-C", str(repo), *args], stderr=subprocess.DEVNULL, timeout=30
    ).decode().strip()


def read_pages(cli, file, config, cache, old=False, native=False, trace=False):
    flags = ["--no-cache", "true", "--ocr-no-cache", "true"] if old else ["--no-cache", "--ocr-no-cache"]
    if native:
        flags.append("--no-ocr")
    read_fd, write_fd = os.pipe() if trace else (None, None)
    env = dict(os.environ, RUST_BACKTRACE="0", OMP_THREAD_LIMIT="1", XBERG_CACHE_DIR=str(cache))
    env.pop("XBERG_5692_ROUTE_FD", None)
    if trace:
        env["XBERG_5692_ROUTE_FD"] = str(write_fd)
    try:
        try:
            proc = subprocess.Popen(
                [str(cli), "extract", str(file), "--config", str(config), "--format", "json", *flags],
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                env=env,
                pass_fds=(write_fd,) if trace else (),
                start_new_session=True,
            )
        finally:
            if write_fd is not None:
                os.close(write_fd)
        output, events = bytearray(), bytearray()
        deadline = time.monotonic() + 480
        try:
            with selectors.DefaultSelector() as selector:
                selector.register(proc.stdout, selectors.EVENT_READ, (output, MAX_OUTPUT))
                if trace:
                    selector.register(read_fd, selectors.EVENT_READ, (events, 4096))
                while selector.get_map():
                    remaining = deadline - time.monotonic()
                    require(remaining > 0)
                    for key, _ in selector.select(remaining):
                        chunk = os.read(key.fd, 65536)
                        if chunk:
                            buffer, limit = key.data
                            require(len(buffer) + len(chunk) <= limit)
                            buffer.extend(chunk)
                        else:
                            selector.unregister(key.fileobj)
            require(proc.wait(timeout=max(0.1, deadline - time.monotonic())) == 0, "cli_exit")
            doc = json.loads(output)["result"]
            if isinstance(doc, list):
                require(len(doc) == 1, "result_count")
                doc = doc[0]
            require(isinstance(doc["content"], str), "content_type")
            return doc, route_receipts(events)
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait()
            proc.stdout.close()
    finally:
        if read_fd is not None:
            os.close(read_fd)


def route_receipts(events):
    if not events:
        return None
    rows = {}
    for line in events.splitlines():
        require(re.fullmatch(rb"[GR](?: [0-9]{1,12})+", line) is not None)
        tag, *values = line.split()
        require(tag not in rows and len(values) == (4 if tag == b"G" else 2))
        rows[tag] = tuple(map(int, values))
    require(rows.keys() == {b"G", b"R"})
    native, whole, targeted, refused = rows[b"G"]
    settled, used_ocr = rows[b"R"]
    require(whole in (0, 1) and used_ocr in (0, 1))
    return {
        "route_available": 1,
        "native_input_words": native,
        "gate_whole": whole,
        "gate_targeted_pages": targeted,
        "gate_refused_pages": refused,
        "routed_words": settled,
        "route_used_ocr": used_ocr,
    }


def lists(grader, content):
    return grader["Lists"](grader["words_of"](content), grader["other_readings"](content), grader["numbers_of"](content))


def page_lists(grader, doc):
    pages = doc["pages"]
    require(pages and [page["page_number"] for page in pages] == list(range(1, len(pages) + 1)), "page_numbers")
    readings = [lists(grader, page["content"]) for page in pages]
    require(sum((page.words for page in readings), Counter()) == grader["words_of"](doc["content"]), "page_content_parity")
    return readings


def report_pages(grader, document, original, current, mode, number_reference):
    require(len(original) == len(current), "page_count_parity")
    losses, number_losses = [], []
    for old_page, new_page in zip(original, current, strict=True):
        lost = grader["lost_words"](
            document, old_page.words, new_page.words, (old_page.other, new_page.other), set(), [],
        )
        losses.append(sum(lost.values()))
        if number_reference:
            number_losses.append(sum(grader["missing_numbers"](old_page.numbers, new_page.numbers).values()))
    losses.sort(reverse=True)
    number_losses.sort(reverse=True)
    counts = {
        "pages": len(losses),
        "pages_with_loss": sum(count > 0 for count in losses),
        "page_lost_word_copies": sum(losses),
        "top_page_lost_word_copies": losses[0],
        "top_four_page_lost_word_copies": sum(losses[:4]),
        "number_page_reference_available": int(number_reference),
    }
    if number_reference:
        counts["page_lost_number_copies"] = sum(number_losses)
        counts["top_page_lost_number_copies"] = number_losses[0]
    print(f"case=1 mode={mode} page_comparison=1 " + " ".join(f"{key}={value}" for key, value in counts.items()), flush=True)


def main():
    global PHASE
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("repo", "old-src", "old-cli", "new-cli", "corpus", "reference", "prior-wrapper"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    prior = runpy.run_path(str(args.prior_wrapper))
    fixture, reference_revision = prior["DOCUMENT"], prior["REFERENCE"]
    require(git(args.repo, "rev-parse", "HEAD") == SOURCE)
    require(git(args.repo, "write-tree") == PRODUCT_TREE)
    require(git(args.old_src, "rev-parse", "HEAD") == reference_revision)
    require(git(args.corpus, "rev-parse", "HEAD") == CORPUS)
    require((args.reference / "commit.txt").read_text().strip() == reference_revision)
    require(prior["verify_fixture"](args.corpus))
    grader = runpy.run_path(str(args.repo / "scripts/ci/corpus-baseline.py"))
    require(grader["TOKENIZER_VERSION"] == 2 and grader["reference_output_format"](args.reference) == "plain")
    number_folder = grader["newer_base"](args.reference)
    reference = grader["lists_in"](args.reference, fixture)
    newer = grader["lists_in"](number_folder, fixture)
    require(reference is not None and newer is not None)
    configs = [json.loads(git(source, "show", "HEAD:scripts/ci/corpus-baseline/config.json"))
               for source in (args.old_src, args.repo)]
    print("case=1 selected_documents=1 fixture_hash_ok=1 reference_pin_ok=1 preflight=1", flush=True)

    with tempfile.TemporaryDirectory(prefix="xberg-5692-pairs-") as directory:
        private = Path(directory)
        cache = private / "cache"
        cache.mkdir()
        tracked = []
        for label, config in zip(("old", "new"), configs, strict=True):
            require(config.get("output_format") == "plain")
            path = private / f"{label}-tracked.json"
            path.write_text(json.dumps({**config, "pages": {**(config.get("pages") or {}), "extract_pages": True}}))
            tracked.append(path)
        doc_path = args.corpus / fixture
        PHASE = "reference_pages"
        old_doc, _ = read_pages(args.old_cli, doc_path, tracked[0], cache, old=True)
        old_pages = page_lists(grader, old_doc)
        rebuilt = lists(grader, old_doc["content"])
        require((rebuilt.words, rebuilt.other) == (reference.words, reference.other), "reference_word_parity")
        number_reference = number_folder == args.reference and rebuilt.numbers == reference.numbers

        selection = private / "only.txt"
        selection.write_text(fixture + "\n", encoding="utf-8")
        prior_args = argparse.Namespace(repository=args.repo, cli=args.new_cli, corpus=args.corpus)
        for mode in ("native", "auto"):
            PHASE = "ledger_" + mode
            require(prior["measure"](prior_args, private, selection, mode, grader, reference, newer), "prior_measure_failed")
            current = grader["lists_in"](private / mode, fixture)
            PHASE = "tracked_" + mode
            document, _ = read_pages(args.new_cli, doc_path, tracked[1], cache, native=mode == "native")
            pages = page_lists(grader, document)
            require(lists(grader, document["content"]) == current, "ledger_content_parity")
            report_pages(grader, fixture, old_pages, pages, mode, number_reference)
        PHASE = "route"
        traced, receipt = read_pages(args.new_cli, doc_path, tracked[1], cache, trace=True)
        require(traced["content"] == document["content"] and traced["pages"] == document["pages"], "trace_content_parity")
        require(traced.get("extraction_method") == document.get("extraction_method"), "trace_method_parity")
        require(traced["metadata"].get("ocr_used") == document["metadata"].get("ocr_used"), "trace_ocr_parity")
        receipt = receipt or {"route_available": 0}
        print("case=1 mode=auto route_equality=1 " + " ".join(f"{key}={value}" for key, value in receipt.items()), flush=True)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, TypeError, KeyError, AttributeError, IndexError, subprocess.SubprocessError) as error:
        if isinstance(error, ProofFailure):
            reason = error.reason
        elif isinstance(error, subprocess.TimeoutExpired):
            reason = "timeout"
        elif isinstance(error, subprocess.SubprocessError):
            reason = "subprocess"
        elif isinstance(error, OSError):
            reason = "io"
        elif isinstance(error, json.JSONDecodeError):
            reason = "json"
        elif isinstance(error, (KeyError, AttributeError, IndexError)):
            reason = "shape"
        elif isinstance(error, TypeError):
            reason = "type"
        else:
            reason = "value"
        print(f"case=1 phase={PHASE} reason={reason} comparable=0", flush=True)
        sys.exit(1)

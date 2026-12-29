#!/usr/bin/env python3
"""Count-only paired localization. No extracted text is printed or written."""
import argparse
from collections import Counter
import json
import os
from pathlib import Path
import runpy
import selectors
import signal
import subprocess
import sys
import tempfile
import time

OLD = "1c0f457ec35307984aee079fe07e6aa892f68e1f"
NEW = "00febd9653d57804df4591393add07f9c8892bcc"
CORPUS = "e0c684de8beb8817b16d1ba451d56bdc38b7df72"
REL = 'pdf/algebra_topology_differential_calculus_and_optimization_theory_for_computer_science_and_machine_learning_2019_math_deep.pdf'
MAX_OUTPUT = 128 * 1024 * 1024
TIMEOUT = 900
STAGE = "startup"


def stage(name):
    global STAGE
    STAGE = name


def git(repo, *args):
    return subprocess.check_output(
        ["git", "-C", str(repo), *args], stderr=subprocess.DEVNULL, timeout=30
    ).decode().strip()


def require(condition):
    if not condition:
        raise ValueError("precondition")


def run(exe, pdf, config, cache, revision):
    env = dict(os.environ, RUST_BACKTRACE="0", OMP_THREAD_LIMIT="1", XBERG_CACHE_DIR=str(cache))
    # The reference binary predates the paired boolean CLI switches.
    cache_flags = ["--no-cache", "true", "--ocr-no-cache", "true"] if revision == OLD else [
        "--no-cache", "--ocr-no-cache"
    ]
    proc = subprocess.Popen(
        [str(exe), "extract", str(pdf), "--config", str(config), "--format", "json", *cache_flags],
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=env, start_new_session=True,
    )
    buf = bytearray()
    deadline = time.monotonic() + TIMEOUT
    try:
        with selectors.DefaultSelector() as selector:
            selector.register(proc.stdout, selectors.EVENT_READ)
            while selector.get_map():
                remaining = deadline - time.monotonic()
                require(remaining > 0)
                for key, _ in selector.select(remaining):
                    chunk = os.read(key.fd, 65536)
                    if not chunk:
                        selector.unregister(key.fileobj)
                    else:
                        require(len(buf) + len(chunk) <= MAX_OUTPUT)
                        buf.extend(chunk)
        require(proc.wait(timeout=max(0.1, deadline - time.monotonic())) == 0)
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("repo", "old-src", "corpus", "reference"):
        parser.add_argument("--" + name, type=Path, required=True)
    for name in ("old-cli", "new-cli"):
        parser.add_argument("--" + name, type=Path)
    parser.add_argument("--preflight", action="store_true")
    args = parser.parse_args()
    stage("new_revision")
    require(git(args.repo, "rev-parse", "HEAD") == NEW)
    stage("old_revision")
    require(git(args.old_src, "rev-parse", "HEAD") == OLD)
    stage("corpus_revision")
    require(git(args.corpus, "rev-parse", "HEAD") == CORPUS)
    stage("corpus_lock")
    lock = json.loads(git(args.corpus, "show", f"{CORPUS}:corpus.lock.json"))
    entry = lock["objects"][REL]
    pdf = (args.corpus / REL).resolve()
    stage("fixture_size")
    require(pdf.stat().st_size == entry["size"])
    import hashlib
    digest = hashlib.sha256()
    with pdf.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    stage("fixture_hash")
    require(digest.hexdigest() == entry["sha256"])
    stage("reference_revision")
    require((args.reference / "commit.txt").read_text().strip() == OLD)
    stage("reference_headers")
    manifest = (args.reference / "manifest.tsv").read_text(encoding="utf-8")
    require(f"# test_documents {CORPUS}" in manifest.splitlines())
    require("# tokenizer 2" in manifest.splitlines() and "# output-format plain" in manifest.splitlines())
    require(any(line.startswith(REL + "\t") and line.split("\t")[1] == "ok" for line in manifest.splitlines()))
    stage("grader_version")
    grader = runpy.run_path(str(args.repo / "scripts/ci/corpus-baseline.py"))
    require(grader["TOKENIZER_VERSION"] == 2)
    words_of = grader["words_of"]
    stage("reference_words")
    reference = grader["reference_words"](args.reference, REL)
    require(bool(reference))
    stage("product_configs")
    for source, rev in ((args.old_src, OLD), (args.repo, NEW)):
        json.loads(git(source, "show", f"{rev}:scripts/ci/corpus-baseline/config.json"))
    if args.preflight:
        print("preflight_ok=1", flush=True)
        return 0
    require(args.old_cli is not None and args.new_cli is not None)
    with tempfile.TemporaryDirectory(prefix="xberg-paired-pages-") as tmp:
        tmp = Path(tmp)
        cache = tmp / "cache"
        cache.mkdir()
        results = []
        for label, rev, source, exe in (("old", OLD, args.old_src, args.old_cli), ("new", NEW, args.repo, args.new_cli)):
            # Use the exact config from each revision. Page tracking is the only change.
            cfg = json.loads(git(source, "show", f"{rev}:scripts/ci/corpus-baseline/config.json"))
            plain = tmp / (label + "-plain.json")
            plain.write_text(json.dumps(cfg))
            stage(label + "_plain_extract")
            whole = run(exe.resolve(), pdf, plain, cache, rev)
            cfg["pages"] = {"extract_pages": True}
            tracked = tmp / (label + "-pages.json")
            tracked.write_text(json.dumps(cfg))
            stage(label + "_tracked_extract")
            paged = run(exe.resolve(), pdf, tracked, cache, rev)
            stage(label + "_page_validation")
            pages = paged.get("pages", [])
            require(isinstance(pages, list) and pages)
            numbers = [p["page_number"] for p in pages]
            require(numbers == list(range(1, len(pages) + 1)))
            by_page = [words_of(p["content"]) for p in pages]
            whole_words = words_of(whole["content"])
            page_doc_words = words_of(paged["content"])
            summed = sum(by_page, Counter())
            results.append((whole_words, page_doc_words, summed, by_page))
        old, new = results
        same_count = len(old[3]) == len(new[3])
        old_ref_equal = old[0] == reference
        old_mode_equal = old[0] == old[1]
        new_mode_equal = new[0] == new[1]
        old_sum_equal = old[0] == old[2]
        new_sum_equal = new[0] == new[2]
        print(f"pages_old={len(old[3])} pages_new={len(new[3])} same_page_count={int(same_count)}")
        print(f"reference_words={sum(reference.values())} old_words={sum(old[0].values())} new_words={sum(new[0].values())}")
        print(f"old_reference_equal={int(old_ref_equal)} old_tracking_equal={int(old_mode_equal)} new_tracking_equal={int(new_mode_equal)}")
        print(f"old_page_sum_equal={int(old_sum_equal)} new_page_sum_equal={int(new_sum_equal)}")
        print(f"old_reference_missing={sum((reference-old[0]).values())} new_reference_missing={sum((reference-new[0]).values())}")
        # Strict equality is deliberate. Cross-page hyphens, absent pages, nondeterminism, or a stale
        # baseline invalidate attribution. Never infer a page from whole-document counts alone.
        if not (same_count and old_ref_equal and old_mode_equal and new_mode_equal and old_sum_equal and new_sum_equal):
            print("localization_valid=0")
            return 2
        losses = [sum((a-b).values()) for a, b in zip(old[3], new[3], strict=True)]
        print(f"localization_valid=1 affected_pages={sum(n > 0 for n in losses)} page_missing_copies={sum(losses)} max_page_missing={max(losses, default=0)}")
        ranked = sorted(((i, n) for i, n in enumerate(losses, 1) if n), key=lambda x: (-x[1], x[0]))[:10]
        print("top_page_deficits=" + ",".join(f"{page}:{count}" for page, count in ranked))
        return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, KeyError, TypeError, IndexError, subprocess.SubprocessError):
        print(f"localization_failed_stage={STAGE}")
        sys.exit(2)

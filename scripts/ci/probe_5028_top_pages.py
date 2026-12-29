#!/usr/bin/env python3
"""Count-only paired localization. No extracted text is printed or written."""

import argparse
import hashlib
import json
import os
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
STAGE = "startup"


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


def run(exe, pdf, config, cache, revision, limit=TIMEOUT):
    env = dict(os.environ, RUST_BACKTRACE="0", OMP_THREAD_LIMIT="1", XBERG_CACHE_DIR=str(cache))
    # The reference binary predates the paired boolean CLI switches.
    cache_flags = (
        ["--no-cache", "true", "--ocr-no-cache", "true"] if revision == OLD else ["--no-cache", "--ocr-no-cache"]
    )
    proc = subprocess.Popen(
        [str(exe), "extract", str(pdf), "--config", str(config), "--format", "json", *cache_flags],
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        env=env,
        start_new_session=True,
    )
    buf = bytearray()
    deadline = min(time.monotonic() + limit, GLOBAL_DEADLINE)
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


GLOBAL_DEADLINE = time.monotonic() + 5400


def limit_page_file_size():
    _, hard = resource.getrlimit(resource.RLIMIT_FSIZE)
    limit = 256 * 1024 * 1024
    if hard != resource.RLIM_INFINITY:
        limit = min(limit, hard)
    resource.setrlimit(resource.RLIMIT_FSIZE, (limit, hard))


def page_words(doc, words_of):
    pages = doc.get("pages", [])
    require(isinstance(pages, list) and pages)
    require([p["page_number"] for p in pages] == list(range(1, len(pages) + 1)))
    return [words_of(p["content"]) for p in pages]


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
            pages = page_words(doc, words_of)
            require(sum(pages, Counter()) == whole[-1])
            tracked.append(pages)
        require(whole[0] == reference and len(tracked[0]) == len(tracked[1]))
        missing = [old - new for old, new in zip(*tracked, strict=True)]
        ranked = sorted(
            (i for i, words in enumerate(missing) if words),
            key=lambda i: (-sum(missing[i].values()), i),
        )[:4]
        page_missing = sum(sum(words.values()) for words in missing)
        whole_missing = sum((reference - whole[1]).values())
        if not ranked:
            print(
                f"attribution_valid=1 selected_pages=0 selected_missing=0 "
                f"whole_missing={whole_missing} page_missing={page_missing} "
                "native_full_recovers=0 isolated_auto_recovers=0 isolated_native_recovers=0",
                flush=True,
            )
            return 0
        native_path = tmp / "native.json"
        native_cfg = {**configs[1], "ocr_mode": {"mode": "disabled"}}
        native_path.write_text(json.dumps({**native_cfg, "pages": {"extract_pages": True}}))
        native_pages = page_words(run(args.new_cli.resolve(), pdf, native_path, cache, NEW), words_of)
        require(len(native_pages) == len(tracked[1]))
        auto_path = tmp / "auto.json"
        auto_path.write_text(json.dumps(configs[1]))
        isolated_native_path = tmp / "native-isolated.json"
        isolated_native_path.write_text(json.dumps(native_cfg))
        total = native_present = isolated_auto_present = isolated_native_present = 0
        for index in ranked:
            require(time.monotonic() < GLOBAL_DEADLINE)
            page = index + 1
            pattern = str(tmp / "selected-%d.pdf")
            result = subprocess.run(
                ["pdfseparate", "-f", str(page), "-l", str(page), str(pdf), pattern],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=min(60, max(0.1, GLOBAL_DEADLINE - time.monotonic())),
                check=False,
                preexec_fn=limit_page_file_size,
            )
            require(result.returncode == 0)
            isolated = tmp / f"selected-{page}.pdf"
            require(isolated.is_file() and isolated.stat().st_size <= 256 * 1024 * 1024)
            auto = words_of(run(args.new_cli.resolve(), isolated, auto_path, cache, NEW, 120)["content"])
            native = words_of(run(args.new_cli.resolve(), isolated, isolated_native_path, cache, NEW, 120)["content"])
            lost = missing[index]
            full_auto = tracked[1][index]
            total += sum(lost.values())
            native_present += sum((lost & (native_pages[index] - full_auto)).values())
            isolated_auto_present += sum((lost & (auto - full_auto)).values())
            isolated_native_present += sum((lost & (native - full_auto)).values())
            isolated.unlink()
        print(
            f"attribution_valid=1 selected_pages={len(ranked)} selected_missing={total} "
            f"whole_missing={whole_missing} page_missing={page_missing} "
            f"native_full_recovers={native_present} isolated_auto_recovers={isolated_auto_present} "
            f"isolated_native_recovers={isolated_native_present}",
            flush=True,
        )
        return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, KeyError, TypeError, IndexError, subprocess.SubprocessError):
        print("attribution_valid=0", flush=True)
        sys.exit(2)

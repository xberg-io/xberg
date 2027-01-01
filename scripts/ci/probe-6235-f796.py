#!/usr/bin/env python3
"""Verify the rebuilt image, pale OCR, and normalized OCR routes with bounded receipts."""

from collections import Counter
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

FEATURES = "pdf,ocr,email,bundle-tessdata-eng"
LIB_PATH = "crates/xberg/src/lib.rs"
PALE = "ocr_pale_text_5203"
PHOTO = "ocr_sparse_photo_text_5204"
SEAM_PATH = "crates/xberg/src/extractors/image_unbinarized_retry/tests.rs"
PREFIX = "extractors::image::image_unbinarized_retry::tests::"
ORDERING = PREFIX + "two_lines_added_in_one_gap_keep_their_order_in_every_view"
BEFORE = PREFIX + "an_added_line_stands_at_the_same_place_in_the_text_and_in_the_elements"
PALE_CASES = (
    "helpers::tests::test_get_test_documents_dir",
    "helpers::tests::test_test_documents_available",
    "pale_text_of_a_screenshot_attached_to_an_outlook_message_is_read",
    "pale_text_of_a_screenshot_is_read_beside_its_black_text",
    "the_screenshot_is_the_checked_in_one",
)
PHOTO_CASES = (
    "printed_words_of_a_photo_survive_noise_in_the_second_read",
    "a_confidence_filter_on_the_elements_does_not_change_the_text_of_a_photo",
    "a_japanese_scan_takes_the_clearer_of_two_reads",
)
PALE_UNITS = (
    "ocr::processor::execution::encoded_image::tests::lost_pale_strokes_are_reported_only_for_a_raster_that_keeps_them",
    "ocr::processor::execution::encoded_image::tests::a_memory_downscale_drops_the_report_that_the_same_page_has_at_full_size",
    PREFIX + "the_second_read_of_a_scan_keeps_its_configuration_when_no_tesseract_settings_are_given",
)
SITE = {
    "crates/xberg/src/core/config/extraction/mod.rs": "archive_cfg",
    "crates/xberg/src/ocr/processor/execution/table_text_mark_tests.rs": "table_test_cfg",
    "crates/xberg/src/extractors/image.rs": "image_route",
    "crates/xberg/src/extractors/image_normalized_retry.rs": "normalized_retry",
    "crates/xberg/src/extractors/image_unbinarized_retry.rs": "unbinarized_retry",
    "crates/xberg/src/extractors/image_unbinarized_retry/apply.rs": "retry_apply",
    SEAM_PATH: "retry_ordering",
    f"crates/xberg/tests/{PALE}.rs": "pale_public",
    f"crates/xberg/tests/{PHOTO}.rs": "photo_public",
}
ENG_SHA = "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2"


def invoke(args, timeout=600, env=None):
    return subprocess.run(
        args, check=False, capture_output=True, text=True, errors="replace", timeout=timeout, env=env,
    )


def compile_targets(stage, targets):
    options = ["--lib"]
    for target in targets:
        if target != "xberg":
            options.extend(("--test", target))
    run = invoke(
        ["cargo", "test", "--locked", "-p", "xberg", "--features", FEATURES, "--no-run",
         "--message-format=json", *options],
        timeout=5800,
    )
    cargo = [json.loads(line) for line in run.stdout.splitlines() if line.startswith("{")]
    completed = sum(row.get("reason") == "build-finished" and row.get("success") is True for row in cargo)
    diagnostics = set()
    for msg in (row["message"] for row in cargo if row.get("reason") == "compiler-message"):
        if msg["level"] not in ("error", "warning"):
            continue
        category = (msg.get("code") or {}).get("code") or ""
        if not re.fullmatch(r"E[0-9]{4}|unused_imports|unused_variables|dead_code|unreachable_code", category):
            category = "other"
        spans = [
            (SITE[span["file_name"]], span["line_start"])
            for span in msg["spans"] if span["is_primary"] and span["file_name"] in SITE
        ]
        for site, line in spans or [("other", 0)]:
            if isinstance(line, int) and 0 <= line <= 100_000:
                diagnostics.add((msg["level"], category, site, line))
    for level, category, site, line in sorted(diagnostics)[:24]:
        print(f"proof6235 stage={stage} diagnostic={level} category={category} site={site} line={line}", flush=True)
    cause = next((name for needle, name in (
        ("No space left on device", "disk"), ("signal:", "signal"), ("linking with", "linker"),
        ("failed to download", "registry"),
    ) if needle in run.stderr), "none")
    artifacts = {}
    for target in targets:
        source = Path(LIB_PATH if target == "xberg" else f"crates/xberg/tests/{target}.rs").resolve()
        paths = [
            row["executable"] for row in cargo
            if row.get("reason") == "compiler-artifact" and row["target"]["name"] == target
            and Path(row["target"]["src_path"]).resolve() == source and row["profile"]["test"]
            and row.get("executable") and set(FEATURES.split(",")) <= set(row["features"])
        ]
        if len(paths) == 1 and Path(paths[0]).is_file() and os.access(paths[0], os.X_OK):
            artifacts[target] = paths[0]
    print(f"proof6235 stage={stage} compiler_exit={run.returncode} build_completed={completed} "
          f"artifacts={len(artifacts)} expected={len(targets)} diagnostics={len(diagnostics)} stderr_class={cause}", flush=True)
    return artifacts if run.returncode == 0 and completed == 1 and len(artifacts) == len(targets) else None


def report_panic(group, output):
    locations = {
        (SITE[path], int(line))
        for path, line in re.findall(r"panicked at ([^\n:]+):([0-9]{1,6}):[0-9]+:", output)
        if path in SITE
    }
    for site, line in sorted(locations)[:24]:
        print(f"proof6235 group={group} panic_site={site} line={line}", flush=True)


def names(output):
    return re.findall(r"^([a-zA-Z0-9_]+(?:::[a-zA-Z0-9_]+)*): test$", output, re.M)


def run_exact(binary, selector, group, env=None):
    try:
        listed = invoke([binary, "--list", "--exact", "--color", "never", selector], timeout=60, env=env)
        if listed.returncode or names(listed.stdout) != [selector] or "1 test, 0 benchmarks" not in listed.stdout.splitlines():
            print(f"proof6235 group={group} selector={selector} collected={len(names(listed.stdout))} execution=not_started",
                  flush=True)
            return False
        run = invoke([binary, "--exact", "--test-threads=1", "--color", "never", selector], env=env)
    except subprocess.TimeoutExpired:
        print(f"proof6235 group={group} selector={selector} execution=timeout", flush=True)
        return False
    running = run.stdout.splitlines().count("running 1 test")
    named = run.stdout.splitlines().count(f"test {selector} ... ok")
    summary = re.findall(r"^test result: ok\. 1 passed; 0 failed; 0 ignored;", run.stdout, re.M)
    ok = run.returncode == 0 and running == named == len(summary) == 1
    print(f"proof6235 group={group} selector={selector} collected=1 running={running} exit={run.returncode} passed={int(ok)}",
          flush=True)
    if not ok:
        report_panic(group, run.stdout + "\n" + run.stderr)
    return ok


def full_image_lib(binary):
    group = "image_lib"
    pattern = "extractors::image"
    whole = invoke([binary, "--list", "--color", "never", pattern], timeout=60)
    ignored = invoke([binary, "--list", "--ignored", "--color", "never", pattern], timeout=60)
    expected = names(whole.stdout)
    expected_ignored = names(ignored.stdout)
    if (
        whole.returncode or ignored.returncode or len(set(expected)) != len(expected)
        or not set(expected_ignored) <= set(expected) or not any("image_normalized_retry" in n for n in expected)
        or f"{len(expected)} tests, 0 benchmarks" not in whole.stdout.splitlines()
    ):
        print("proof6235 group=image_lib collection_invalid=1", flush=True)
        return False
    run = invoke([binary, "--test-threads=1", "--color", "never", pattern], timeout=1400)
    outcomes = re.findall(r"^test ([a-zA-Z0-9_:]+) \.\.\. (ok|ignored|FAILED)(?:, [^\n]*)?$", run.stdout, re.M)
    actual = Counter(name for name, result in outcomes if result == "ok")
    skipped = Counter(name for name, result in outcomes if result == "ignored")
    qualified = len(expected) - len(expected_ignored)
    summary = re.findall(r"^test result: ok\. ([0-9]+) passed; 0 failed; ([0-9]+) ignored;", run.stdout, re.M)
    running = run.stdout.splitlines().count(f"running {len(expected)} tests")
    ok = (
        run.returncode == 0 and qualified > 0 and running == 1
        and actual == Counter(set(expected) - set(expected_ignored)) and skipped == Counter(expected_ignored)
        and summary == [(str(qualified), str(len(expected_ignored)))]
    )
    print(f"proof6235 group=image_lib collected={len(expected)} expected_pass={qualified} "
          f"passed={sum(actual.values())} ignored={sum(skipped.values())} exit={run.returncode}", flush=True)
    if not ok:
        for name, result in outcomes:
            if result == "FAILED" and name in expected:
                print(f"proof6235 group=image_lib failed_selector={name}", flush=True)
        report_panic(group, run.stdout + "\n" + run.stderr)
    return ok


def pale_env():
    target = Path(os.environ["CARGO_TARGET_DIR"])
    paths = sorted(
        p for p in target.rglob("eng.traineddata")
        if re.search(r"/build/xberg-tesseract(?:-[^/]+|/[^/]+)/out/eng\.traineddata$", p.as_posix())
    )
    if not paths or any(hashlib.sha256(path.read_bytes()).hexdigest() != ENG_SHA for path in paths):
        return None
    print(f"proof6235 bundled_fast_english_verified={len(paths)}", flush=True)
    env = os.environ.copy()
    for key in ("TESSDATA_PREFIX", "XBERG_REQUIRE_TESSDATA"):
        env.pop(key, None)
    env.update(XBERG_TESSDATA_SYSTEM_PATHS="0", XBERG_OFFLINE="1", HF_HUB_OFFLINE="1")
    return env


def run_scratch_ordering():
    path = Path(SEAM_PATH)
    original = path.read_bytes()
    marker = b"        if shared == 0b111 || (top, shared) == (350, 0b101) {\n"
    add = (
        b"        if (top, shared) == (200, 0b110) {\n"
        b'            assert_eq!(text, ["alpha", "NEW", "bravo", "charlie"], "{case}: {text:?}");\n'
        b"        }\n"
    )
    if original.count(marker) != 1 or add in original:
        print("proof6235 group=before_only insertion_invalid=1", flush=True)
        return False
    try:
        path.write_bytes(original.replace(marker, add + marker, 1))
        binaries = compile_targets("scratch", ("xberg",))
        return binaries is not None and run_exact(binaries["xberg"], BEFORE, "before_only")
    finally:
        path.write_bytes(original)


def main():
    binaries = compile_targets("stock", ("xberg", PALE, PHOTO))
    if binaries is None:
        raise SystemExit("proof6235 qualified=0 stage=compile")
    ok = []
    try:
        ok.append(full_image_lib(binaries["xberg"]))
    except subprocess.TimeoutExpired:
        print("proof6235 group=image_lib execution=timeout", flush=True)
        ok.append(False)
    ok += [run_exact(binaries[PHOTO], case, "photo") for case in PHOTO_CASES]
    env = pale_env()
    if env is None:
        print("proof6235 bundled_fast_english_verified=0", flush=True)
        ok.extend([False] * (len(PALE_CASES) + len(PALE_UNITS)))
    else:
        listed = invoke([binaries[PALE], "--list", "--color", "never"], timeout=60, env=env)
        if listed.returncode or Counter(names(listed.stdout)) != Counter(PALE_CASES):
            print("proof6235 group=pale_public inventory_changed=1", flush=True)
            ok.extend([False] * len(PALE_CASES))
        else:
            ok += [run_exact(binaries[PALE], case, "pale_public", env) for case in PALE_CASES]
        ok += [run_exact(binaries["xberg"], case, "pale_unit", env) for case in PALE_UNITS]
    ok.append(run_exact(binaries["xberg"], ORDERING, "same_gap"))
    ok.append(run_scratch_ordering())
    print(f"proof6235 qualified_checks={sum(ok)} expected=14", flush=True)
    if len(ok) != 14 or not all(ok):
        raise SystemExit("proof6235 qualified=0 stage=assertions")


if __name__ == "__main__":
    try:
        main()
    except Exception:
        sys.exit("proof6235 qualified=0 stage=diagnostic_harness")

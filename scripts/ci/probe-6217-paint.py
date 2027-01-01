#!/usr/bin/env python3
"""Verify exact native paint cases or a single reduced Wasm compiler artifact."""

import json
import os
from pathlib import Path
import re
import subprocess
import sys

PAINT = "extractors::pdf::ocr::symbol_noise_lines::paint::tests::"
ELIGIBILITY = (
    "extractors::pdf::ocr::pipeline::page_ocr::pages::native_paint_retention::tests::"
    "background_and_verified_paint_use_separate_eligibility"
)
TARGETS = {
    "xberg": (
        ELIGIBILITY,
        PAINT + "verify_waits_for_a_recognition_permit",
        PAINT + "a_page_with_too_little_work_left_gives_no_crop",
        PAINT + "an_unadmitted_proof_is_not_cached",
    ),
    "ocr_photo_symbol_noise_2312": (
        "photograph_pdf_keeps_at_most_a_quarter_of_its_symbol_noise",
        "a_photograph_page_after_native_text_is_pruned_like_the_pdf_route",
        "a_pruned_pdf_page_carries_a_warning_naming_the_page_and_the_line_count",
        "pruned_pages_are_identical_with_the_caches_cold_warm_and_off",
    ),
    "pdf_picture_beside_page_read_4836": (
        "the_ocr_elements_of_a_moved_page_keep_their_places_on_the_page",
    ),
}

def compile_profile(profile, features, options):
    result = subprocess.run(
        ["cargo", *options, "--locked", "-p", "xberg", "--no-default-features",
         "--features", features, "--message-format=json"],
        capture_output=True, text=True, errors="replace", timeout=7000, check=False,
    )
    messages = [json.loads(line) for line in result.stdout.splitlines() if line.startswith("{")]
    completed = sum(row.get("reason") == "build-finished" and row.get("success") is True for row in messages)
    codes = {
        code for row in messages if row.get("reason") == "compiler-message" and row["message"]["level"] in ("error", "warning")
        if re.fullmatch(r"E[0-9]{4}|unused_imports|unused_variables|dead_code|unreachable_code",
                        code := (row["message"].get("code") or {}).get("code", ""))
    }
    print(f"proof6217 profile={profile} compile_exit={result.returncode} build_completed={completed} "
          f"diagnostic_codes={','.join(sorted(codes)) or 'none'}")
    if result.returncode or completed != 1:
        raise SystemExit("proof6217 qualified=0 stage=compile")
    return [row for row in messages if row.get("reason") == "compiler-artifact"]

def run_exact(binary, selector):
    listing = subprocess.run(
        [binary, "--list", "--exact", "--color", "never", selector],
        capture_output=True, text=True, errors="replace", timeout=60, check=False,
    )
    collected = listing.stdout.splitlines().count(f"{selector}: test")
    if listing.returncode or collected != 1 or "1 test, 0 benchmarks" not in listing.stdout.splitlines():
        print(f"proof6217 selector={selector} collected={collected} execution=not_started")
        return False

    result = subprocess.run(
        [binary, "--exact", "--test-threads=1", "--color", "never", selector],
        capture_output=True, text=True, errors="replace", timeout=600, check=False,
    )
    named = result.stdout.splitlines().count(f"test {selector} ... ok")
    running = result.stdout.splitlines().count("running 1 test")
    summary = re.findall(r"^test result: ok\. 1 passed; 0 failed; 0 ignored;", result.stdout, re.M)
    ok = result.returncode == 0 and running == named == len(summary) == 1
    print(f"proof6217 selector={selector} collected=1 running={running} exit={result.returncode} passed={int(ok)}")
    return ok

def main():
    profile, = sys.argv[1:]
    if profile == "wasm":
        features = "pdf,ocr-wasm"
        source = Path("crates/xberg/src/lib.rs").resolve()
        rows = compile_profile(profile, features, ("check", "--lib", "--target", "wasm32-unknown-unknown"))
        count = sum(
            row["target"]["name"] == "xberg" and Path(row["target"]["src_path"]).resolve() == source
            and {"pdf", "ocr-wasm"} <= set(row["features"])
            and any("/wasm32-unknown-unknown/" in path for path in row["filenames"])
            for row in rows
        )
        print(f"proof6217 profile=wasm artifact_count={count} expected=1")
        if count != 1:
            raise SystemExit("proof6217 qualified=0 stage=wasm_artifact")
        return

    features = "pdf,ocr,tokio-runtime,bundle-tessdata-eng"
    if profile == "layout":
        features += ",layout-detection,ort-dynamic"
    elif profile != "native":
        raise SystemExit("proof6217 qualified=0 stage=profile")
    rows = compile_profile(
        profile, features, ("test", "--no-run", "--lib", "--test", "ocr_photo_symbol_noise_2312",
                            "--test", "pdf_picture_beside_page_read_4836"),
    )
    binaries = {}
    for target in TARGETS:
        source = Path("crates/xberg/src/lib.rs" if target == "xberg" else f"crates/xberg/tests/{target}.rs").resolve()
        paths = [
            row["executable"] for row in rows if row["target"]["name"] == target
            and Path(row["target"]["src_path"]).resolve() == source and row["profile"]["test"]
            and row.get("executable") and set(features.split(",")) <= set(row["features"])
            and ((profile == "layout") == ("layout-detection" in row["features"]))
        ]
        if len(paths) != 1 or not Path(paths[0]).is_file() or not os.access(paths[0], os.X_OK):
            raise SystemExit(f"proof6217 qualified=0 stage=artifact target={target} count={len(paths)}")
        binaries[target] = paths[0]
    passed = 0
    for target, selectors in TARGETS.items():
        for selector in selectors:
            try:
                passed += run_exact(binaries[target], selector)
            except subprocess.TimeoutExpired:
                print(f"proof6217 selector={selector} execution=timeout")
    expected = sum(map(len, TARGETS.values()))
    print(f"proof6217 profile={profile} artifacts={len(binaries)} passed={passed} expected={expected}")
    if passed != expected or expected != 9:
        raise SystemExit("proof6217 qualified=0 stage=exact_execution")

if __name__ == "__main__":
    try:
        main()
    except Exception:
        sys.exit("proof6217 qualified=0 stage=diagnostic_harness")

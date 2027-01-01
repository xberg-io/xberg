#!/usr/bin/env python3
"""Check exact AVC lib-test artifacts and emit bounded compiler and test receipts."""

import json
import os
from pathlib import Path
import re
import subprocess
import sys

from registry import NAME, SOURCE, VERSION, verify_compiled_package, verify_locks

AVC = "extraction::heif::avc::tests::"
ENCODE = "core::image_encode::tests::pinned_avc_sequences_reencode_as_png"
SELECTORS = tuple(AVC + name for name in (
    "avc_sequences_decode_to_their_page",
    "an_avc_picture_matches_its_source_page",
    "the_decoder_receives_only_storage_left_after_callers_buffers",
    "ordinary_avc_sequences_obey_the_macroblock_work_limit",
    "transforms_apply_in_order_and_give_the_displayed_size",
    "a_clean_aperture_is_centred_and_never_empty",
    "clean_aperture_clips_both_edges_and_rejects_an_axis_with_no_overlap",
    "avc_metadata_stays_available_when_the_payload_exceeds_the_decode_budget",
)) + (
    "extraction::image_decode::tests::avc_audit_requires_the_decode_budget_before_progressive_decoder_construction",
    "extraction::image_decode::tests::direct_image_decode_api_calls_are_audited",
    ENCODE,
)
PROBE_PATH = Path("crates/xberg/src/core/image_encode/tests.rs")
DIAGNOSTIC_FILES = {
    "crates/xberg/src/ocr/processor/execution/table_text_mark_tests.rs": "table_test_cfg",
    "crates/xberg/src/extraction/heif/avc.rs": "avc_decoder",
    "crates/xberg/src/extraction/heif/avc/tests.rs": "avc_tests",
    "crates/xberg/src/extraction/image_decode/tests.rs": "admission_audit",
    PROBE_PATH.as_posix(): "conversion_test",
}
CONVERSION_PROBE = r"""

#[cfg(feature = "heic")]
#[test]
fn pinned_avc_sequences_reencode_as_png() {
    for bytes in [
        include_bytes!("../../../tests/fixtures/heif_sequence/grayscale.avcs").as_slice(),
        include_bytes!("../../../tests/fixtures/heif_sequence/color.avcs").as_slice(),
    ] {
        let mut image = make_image(Bytes::from_static(bytes), "heif");
        assert!(
            matches!(re_encode_default(&mut image, ImageOutputFormat::Png), Ok(true)),
            "avc_stage_conversion"
        );
        assert_eq!(image.format.as_ref(), "png", "avc_stage_format");
        let reencoded = image::load_from_memory_with_format(&image.data, ImageFormat::Png)
            .expect("avc_stage_conversion_png");
        assert_eq!((reencoded.width(), reencoded.height()), (900, 300), "avc_stage_dimensions");
        let expected = crate::extraction::heif::decode_heic_to_png(bytes, &SecurityLimits::default())
            .expect("avc_stage_decode");
        let expected = image::load_from_memory_with_format(&expected, ImageFormat::Png)
            .expect("avc_stage_decode_png")
            .into_rgba8();
        assert!(reencoded.into_rgba8() == expected, "avc_stage_pixel_parity");
    }
}
"""


def safe_category(stderr):
    indicators = {
        "linker": "linking with",
        "disk": "No space left on device",
        "signal": "signal:",
        "registry": "failed to download",
        "cargo": "could not compile",
    }
    return ",".join(key for key, phrase in indicators.items() if phrase in stderr) or "none"


def artifact_or_failure(log, stderr, status):
    messages = [json.loads(line) for line in log.splitlines() if line.startswith("{")]
    completed = sum(m.get("reason") == "build-finished" and m.get("success") is True for m in messages)
    for row in (m["message"] for m in messages if m.get("reason") == "compiler-message"):
        if row["level"] not in ("warning", "error"):
            continue
        category = (row.get("code") or {}).get("code") or ""
        if category not in ("unused_imports", "dead_code", "unused_variables", "unused_mut") and not re.fullmatch(r"E[0-9]{4}", category):
            category = "other"
        spans = [
            (DIAGNOSTIC_FILES[span["file_name"]], span["line_start"])
            for span in row["spans"] if span["is_primary"] and span["file_name"] in DIAGNOSTIC_FILES
        ]
        for label, line in spans or [("other", 0)]:
            if isinstance(line, int) and 0 <= line <= 100_000:
                print(f"proof6086 compiler_level={row['level']} category={category} site={label} line={line}")
    artifacts = [m for m in messages if m.get("reason") == "compiler-artifact"]
    decoder = [
        m for m in artifacts if m["package_id"] == f"{SOURCE}#{NAME}@{VERSION}"
        and m["target"]["name"] == "rust_h264" and m["fresh"] is False
    ]
    expected_lib = Path("crates/xberg/src/lib.rs").resolve()
    products = [
        m for m in artifacts if m["target"]["name"] == "xberg" and {"lib", "rlib"} & set(m["target"]["kind"])
        and Path(m["target"]["src_path"]).resolve() == expected_lib and m["profile"]["test"]
        and m.get("executable") and {"heic", "ocr"} <= set(m["features"])
        and not {"pdf", "bundle-tessdata-eng"} & set(m["features"])
    ]
    print(f"proof6086 build_exit={status} completed={completed} lib_artifacts={len(products)} "
          f"registry_compiles={len(decoder)} stderr_category={safe_category(stderr)}")
    if status != 0 or completed != 1 or len(products) != 1 or len(decoder) != 1:
        return None
    verify_compiled_package(decoder[0])
    artifact = Path(products[0]["executable"])
    if not artifact.is_file() or not os.access(artifact, os.X_OK):
        return None
    return artifact


def run_exact(binary, selector):
    listing = subprocess.run(
        [str(binary), "--list", "--exact", "--color", "never", selector],
        capture_output=True, text=True, errors="replace", timeout=60, check=False,
    )
    collected = listing.stdout.splitlines().count(f"{selector}: test")
    if listing.returncode != 0 or collected != 1 or "1 test, 0 benchmarks" not in listing.stdout.splitlines():
        print(f"proof6086 selector={selector} collected={collected} execution=not_started")
        return False

    result = subprocess.run(
        [str(binary), "--exact", "--test-threads=1", "--color", "never", selector],
        capture_output=True, text=True, errors="replace", timeout=180, check=False,
    )
    running = result.stdout.splitlines().count("running 1 test")
    named = re.findall(rf"^test {re.escape(selector)} \.\.\. (ok|FAILED)$", result.stdout, re.M)
    summary = re.findall(r"^test result: (ok|FAILED)\. ([0-9]+) passed; ([0-9]+) failed; ([0-9]+) ignored;", result.stdout, re.M)
    status = named[0].lower() if len(named) == 1 else "absent"
    print(f"proof6086 selector={selector} collected=1 running={running} named={status} "
          f"exit={max(result.returncode, 0)} signal={max(-result.returncode, 0)}")
    if result.returncode or named != ["ok"]:
        private = result.stdout + "\n" + result.stderr
        for path, number in re.findall(r"panicked at ([^\n:]+):([0-9]{1,6}):[0-9]+:", private):
            label = DIAGNOSTIC_FILES.get(path)
            if label:
                print(f"proof6086 selector={selector} panic_site={label} line={int(number)}")
        stages = set(re.findall(
            r"\bavc_stage_(?:conversion_png|conversion|format|dimensions|decode_png|decode|pixel_parity)\b", private
        ))
        for stage in sorted(stages):
            print(f"proof6086 selector={selector} assertion={stage}")
    return result.returncode == 0 and running == 1 and named == ["ok"] and summary == [("ok", "1", "0", "0")]


def main():
    verify_locks()
    original = PROBE_PATH.read_bytes()
    if b"pinned_avc_sequences_reencode_as_png" in original:
        raise SystemExit("proof6086 input=conversion_probe_already_present")
    try:
        PROBE_PATH.write_bytes(original + CONVERSION_PROBE.encode())
        compile_result = subprocess.run(
            ["cargo", "test", "--locked", "-p", "xberg", "--features", "heic,ocr",
             "--lib", "--no-run", "--message-format=json"],
            capture_output=True, text=True, errors="replace", timeout=6000, check=False,
        )
    finally:
        PROBE_PATH.write_bytes(original)
    binary = artifact_or_failure(compile_result.stdout, compile_result.stderr, compile_result.returncode)
    if binary is None:
        raise SystemExit("proof6086 qualified=0 stage=compile")
    passed = 0
    for selector in SELECTORS:
        try:
            passed += int(run_exact(binary, selector))
        except subprocess.TimeoutExpired:
            print(f"proof6086 selector={selector} execution=timeout")
    print(f"proof6086 ordinary_controls={len(SELECTORS)} passed={passed}")
    if passed != len(SELECTORS):
        raise SystemExit("proof6086 qualified=0 stage=exact_execution")


if __name__ == "__main__":
    try:
        main()
    except Exception:
        sys.exit("proof6086 qualified=0 stage=diagnostic_harness")

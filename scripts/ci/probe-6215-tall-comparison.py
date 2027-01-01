"""Run exact stock/candidate tall checks, then independently run all 17 remaining candidate selectors."""

import argparse
import hashlib
import os
from pathlib import Path
import re
import subprocess
import tempfile

BASE = "b2fba78e80278ff77ef63b77d1a4fffb3bc2992f"
PR = "764caccae92426d92db53e78e1d5c01e3340e55b"
TREE = "99aef37b88ce7fcd34cf63f3f332fcf1ee89b6db"
FEATURES = "pdf,ocr,tokio-runtime,bundle-tessdata-eng,layout-types"
RUNNER = "scripts/ci/rust/run-focused-pr-tests.sh"
RUNNER_BLOB = "97497a5e90c1d99f70fac938c019d4deb232bbdb"
TEST = "crates/xberg/tests/pdf_tall_scan_strips.rs"
TEST_BLOB = "3c3d7990717cd475b5937073b4040113754392b1"
TALL = "tall_gray_jpeg_recovers_every_source_word_after_render_budget_refusal"
TALL_TARGET = ("--test", "pdf_tall_scan_strips")
UNIT_MODULE = "extractors::pdf::ocr::pipeline::direct_rgb_budget_recovery::tests"
UNITS = (
    "only_a_typed_source_budget_failure_is_eligible_for_the_direct_rgb_retry",
    "retry_admission_rejects_each_nondefault_request",
    "retry_admission_requires_the_registered_builtin_tesseract",
    "rgb_certificate_rejects_a_source_one_byte_over_the_limit",
    "rgb_certificate_requires_matching_encoded_and_placed_dimensions",
    "rgb_certificate_accepts_both_pages_at_the_original_render_budget",
    "an_uncertified_second_page_disqualifies_the_document_retry",
    "rgb_certificate_rejects_a_stored_gray_jpeg",
    "rgb_certificate_rejects_a_second_painted_image",
    "two_image_reads_do_not_report_one_page_segmentation_mode",
    "a_budget_failure_without_original_pdf_bytes_is_not_recovered",
)
INTEGRATIONS = (
    "automatic_direct_rgb_budget_retry_retains_text_without_xobject_recovery",
    "explicitly_forced_minimal_direct_ocr_keeps_its_budget_refusal",
    "layout_request_keeps_the_original_rgb_render_budget_refusal",
    "minimal_direct_retry_does_not_omit_visible_paint_beside_the_rgb_scan",
    "direct_rgb_budget_retry_retains_the_producing_tesseract_segmentation_mode",
    "mixed_pipeline_retry_records_segmentation_mode_without_xobject_recovery",
)
TALL_PINS = {
    "fixtures/repros/tall-scan-strips/jpeg-tall.pdf": "c1d51612ea92e34e7ac0bac621fad1615d14508e4864402839478a45e6001da8",
    "fixtures/repros/tall-scan-strips/expected.txt": "6c63ee7f951f24aa3a40ad6384e885047697d30fb68f798a5c5892e2c725111c",
}
INTEGRATION_PINS = {
    "fixtures/repros/label-scan-over-image-budget/label-scan.pdf": "15a1fc1facb50bffc8f41f0af8539f42108b08365dc3fdafeff6c73dd9b9f6b9",
    "fixtures/repros/label-scan-over-image-budget/label-scan-two-pages.pdf": "4ac4e331d6a005e234dcea91ade7079eb1b6009c066710bbdb64d84c4dbda908",
    "fixtures/repros/label-scan-over-image-budget/label-scan-progressive.pdf": "9988818083f07da3d5c9d2fce68424209003c18ea71ae371226f1386aeb15adc",
    "fixtures/repros/label-scan-over-image-budget/label-scan-mixed-progressive.pdf": "a9044adc24ede669a408509ffc262a49d34d6ef28e526b02837a26da1c0b1500",
}
ENGLISH_SHA = "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2"
ASSERTIONS = {
    36: "configure_runtime", 54: "config_decode", 66: "runtime_build",
    72: "public_extraction", 73: "batch_errors", 74: "batch_document_count", 75: "one_document",
    94: "oracle_word_count", 95: "oracle_line_count", 96: "oracle_unique_line_count",
    97: "extraction_method", 98: "ocr_used", 99: "source_strip_warning",
    100: "document_word_order_and_content", 102: "page_count", 103: "page_number",
    104: "page_word_order_and_content", 106: "page_confidence_present",
    107: "page_confidence_word_count", 108: "page_confidence_backend",
}


def require(condition, label):
    if not condition:
        raise SystemExit(f"proof6215 guard={label} rejected=1")


def git(root, *args):
    result = subprocess.run(["git", *args], cwd=root, check=True, text=True, capture_output=True)
    return result.stdout.strip()


def digest(file):
    return hashlib.sha256(file.read_bytes()).hexdigest()


def verify_common(root, lane):
    require(git(root, "hash-object", TEST) == TEST_BLOB, f"{lane}_tall_test_blob")
    for fixture, want in TALL_PINS.items():
        require(digest(root / fixture) == want, f"{lane}_tall_assets")
    print(f"proof6215 lane={lane} test_blob={TEST_BLOB} fixture_sha={TALL_PINS[next(iter(TALL_PINS))]}", flush=True)


def verify_source(stock, candidate, product):
    require(git(stock, "rev-parse", "HEAD") == BASE and not git(stock, "status", "--porcelain"), "stock_exact")
    require(re.fullmatch(r"[0-9a-f]{40}", product), "candidate_hash")
    require(git(candidate, "show", "-s", "--format=%P", product) == f"{BASE} {PR}", "candidate_ancestry")
    require(git(candidate, "rev-parse", f"{product}^{{tree}}") == TREE, "candidate_tree")
    candidate_head = git(candidate, "rev-parse", "HEAD")
    if candidate_head != product:
        proof_paths = {".github/workflows/ci-rust.yaml", "scripts/ci/probe-6215-tall-comparison.py"}
        require(git(candidate, "show", "-s", "--format=%P", "HEAD") == product, "proof_parent")
        require(set(git(candidate, "diff", "--name-only", product, "HEAD").splitlines()) == proof_paths, "proof_scope")
    require(not git(candidate, "status", "--porcelain"), "candidate_clean")
    verify_common(stock, "stock")
    verify_common(candidate, "candidate")
    for fixture, want in INTEGRATION_PINS.items():
        require(digest(candidate / fixture) == want, "candidate_budget_assets")
    require(git(candidate, "hash-object", RUNNER) == RUNNER_BLOB, "candidate_runner_blob")
    runner = (candidate / RUNNER).read_text()
    require(f'pdf-ocr) features="{FEATURES}" ;;' in runner, "normal_pdf_ocr_profile")
    found = re.findall(r"^run_budget_retry_cases\(\) \{\n(.*?)^\}", runner, re.M | re.S)
    require(len(found) == 1, "budget_runner_function")
    body = found[0]
    require(body.count(f"run_exact {TALL} --test pdf_tall_scan_strips") == 1, "original_tall_selector")
    require(f"local module='{UNIT_MODULE}'" in body, "original_unit_module")
    require(all(re.search(rf"\b{selector}\b", body) is not None for selector in (*UNITS, *INTEGRATIONS)), "original_remaining_selectors")
    require(len(set((*UNITS, *INTEGRATIONS))) == 17, "distinct_remaining_selectors")


def cargo(root, env, target, name, receipt, list_only):
    args = ["cargo", "test", "--locked", "-p", "xberg", "--no-default-features", "--features", FEATURES,
            *target, "--", "--exact", name, "--color", "never"]
    if list_only:
        args.append("--list")
    with receipt.open("wb") as handle:
        try:
            return subprocess.run(args, cwd=root, env=env, stdout=handle, stderr=subprocess.STDOUT, timeout=1800).returncode
        except subprocess.TimeoutExpired:
            return 124


def run_case(root, env, directory, lane, name, target):
    stem = f"{lane}-{name.rsplit('::', 1)[-1]}"
    listing = directory / f"{stem}.list"
    output = directory / f"{stem}.run"
    list_rc = cargo(root, env, target, name, listing, list_only=True)
    lines = listing.read_text(errors="replace").splitlines()
    listed = list_rc == 0 and lines.count(f"{name}: test") == 1 and lines.count("1 test, 0 benchmarks") == 1
    rc = cargo(root, env, target, name, output, list_only=False) if listed else None
    run = output.read_text(errors="replace") if listed else ""
    run_lines = run.splitlines()
    passed = rc == 0 and run_lines.count(f"test {name} ... ok") == 1 and any(
        line.startswith("test result: ok. 1 passed; 0 failed; 0 ignored;") for line in run_lines
    )
    failed = rc == 101 and run_lines.count(f"test {name} ... FAILED") == 1 and any(
        line.startswith("test result: FAILED. 0 passed; 1 failed; 0 ignored;") for line in run_lines
    )
    executed = int(run_lines.count("running 1 test") == 1 and (passed or failed))
    known = "none"
    if failed and name == TALL:
        matches = re.findall(r"^thread .*panicked at (?:[^\n]*?/)?crates/xberg/tests/pdf_tall_scan_strips\.rs:(\d+):\d+:\s*$", run, re.M)
        known = ASSERTIONS.get(int(matches[0]), "unknown_tall_assertion") if len(matches) == 1 else "unknown_tall_assertion"
    errors = sorted(set(re.findall(r"^error\[([A-Z][0-9]{4})\]:", "\n".join(lines) + "\n" + run, re.M)))
    print(f"proof6215 lane={lane} selector={name} listed={int(listed)} executed={executed} "
          f"passed={int(passed and executed)} exit={rc if rc is not None else list_rc} assertion={known} "
          f"compiler_codes={','.join(errors) or 'none'}", flush=True)
    return passed and executed, failed and executed, known


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--stock", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--product", required=True)
    args = parser.parse_args()
    verify_source(args.stock, args.candidate, args.product)
    tessdata = Path(os.environ["TESSDATA_PREFIX"])
    require(digest(tessdata / "eng.traineddata") == ENGLISH_SHA, "english_model")
    env = os.environ.copy()
    env.update(CARGO_INCREMENTAL="0", CARGO_PROFILE_DEV_DEBUG="0", CARGO_PROFILE_TEST_DEBUG="0",
               RUST_MIN_STACK="16777216", RUST_BACKTRACE="short", OMP_THREAD_LIMIT="1", HF_HUB_OFFLINE="1",
               RUSTFLAGS="-D warnings -A unpredictable-function-pointer-comparisons -A mismatched-lifetime-syntaxes")
    directory = Path(tempfile.mkdtemp(prefix="6215-receipts-"))
    stock_env = dict(env, XBERG_CACHE_DIR=str(directory / "stock-cache"))
    candidate_env = dict(env, XBERG_CACHE_DIR=str(directory / "candidate-cache"))
    stock = run_case(args.stock, stock_env, directory, "stock", TALL, TALL_TARGET)
    candidate = run_case(args.candidate, candidate_env, directory, "candidate", TALL, TALL_TARGET)
    unit = [run_case(args.candidate, candidate_env, directory, "candidate", f"{UNIT_MODULE}::{case}", ("--lib",))
            for case in UNITS]
    integration = [run_case(args.candidate, candidate_env, directory, "candidate", case, ("--test", "pdf_direct_rgb_budget_recovery"))
                   for case in INTEGRATIONS]
    same_red = stock[1] and candidate[1] and stock[2] == candidate[2] and stock[2] != "unknown_tall_assertion"
    unit_pass = sum(bool(outcome[0]) for outcome in unit)
    integration_pass = sum(bool(outcome[0]) for outcome in integration)
    print(f"proof6215 tall_stock_pass={int(bool(stock[0]))} tall_candidate_pass={int(bool(candidate[0]))} "
          f"same_recognized_assertion_red={int(bool(same_red))} acceptance={int(bool(candidate[0]))}", flush=True)
    print(f"proof6215 remaining_unit={unit_pass}/11 remaining_integration={integration_pass}/6 "
          f"acceptance={int((unit_pass, integration_pass) == (11, 6))}", flush=True)
    require(candidate[0] and (stock[0] or stock[1]) and (unit_pass, integration_pass) == (11, 6), "strict_runtime")


if __name__ == "__main__":
    main()

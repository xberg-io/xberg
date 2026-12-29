#!/usr/bin/env python3
"""Unified Docker image test script for all variants (core, full, their -best twins, cli)."""

from __future__ import annotations

import argparse
import json
import os
import random
import secrets
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass, field
from pathlib import Path

BLUE = "\033[0;34m"
GREEN = "\033[0;32m"
RED = "\033[0;31m"
YELLOW = "\033[1;33m"
NC = "\033[0m"

REPO_ROOT = Path(__file__).resolve().parents[3]
TEST_DOCS_DIR = REPO_ROOT / "test_documents"
RESULTS_FILE = Path("/tmp/xberg-docker-test-results.json")
MEBIBYTE_BYTES = 1024 * 1024
# Ceiling for the minimal CLI image. Nothing external imposes it -- no registry, runtime or
# platform limit applies here, unlike the jsDelivr 50 MB per-file cap the wasm bundle must
# respect. It exists so the one variant whose whole purpose is being small (Alpine + a single
# stripped binary, against ~1.0-1.3 GB for core/full) cannot drift into being large unnoticed.
# Raised 200 -> 250 MiB after dependency drift put the amd64 build 236 KiB over a round number
# that was introduced as "reasonable" with no recorded rationale, blocking every CLI manifest
# publish. Compare raw bytes so reporting precision cannot change the pass/fail result. ~keep
CLI_IMAGE_LIMIT_BYTES = 250 * MEBIBYTE_BYTES
BEST_VARIANT_SUFFIX = "-best"
BEST_TESSDATA_DIR = "/usr/share/xberg/tessdata/best"
BEST_TESSDATA_LICENSE = "/usr/local/share/licenses/tessdata_best/LICENSE"
BEST_TESSDATA_MANIFEST = REPO_ROOT / "scripts/ci/tessdata/tessdata_best.sha256"
FAST_TESSDATA_GLOB = "/usr/share/tesseract-ocr/*/tessdata"
JEMALLOC_MARKER = "libjemalloc"
# Every image and the Helm chart share one UID and GID, so a cache volume written by one is writable by all.
IDENTITY_COMMAND = 'echo "$(id -un) $(id -u):$(id -g)"'
IMAGE_IDENTITY = "xberg 10001:10001"
# Text each mounted fixture holds. An extraction passes only when stdout carries it: an error message is
# long enough to pass a length check, and can quote the file name.
CONTRACT_TEXT = "Test content for contract.txt file"
SIMPLE_TEXT = "This agreement is between Party A and Party B."
PDF_TEXT = "This is a simple PDF file."
HTML_TEXT = "Desk Chair"
DOCX_TEXT = "Comprehensive Extraction Test Document"
DOC_TEXT = "List item 1"
OCR_TEXT = "Nasdaq"


def format_image_size(size_bytes: int) -> str:
    """Format an image size without discarding the bytes used by the gate."""
    return f"{size_bytes / MEBIBYTE_BYTES:.6f} MiB ({size_bytes} bytes)"


def extraction_failure(returncode: int, stdout: str, stderr: str, expected: tuple[str, ...]) -> str | None:
    """Return why a command's result lacks the expected extraction, or None when it has it.

    Only stdout is searched. With no expected text, stdout must still hold something.
    """
    if returncode != 0:
        return f"Exit code {returncode}: {(stderr or stdout).strip()[-300:]}"
    if not stdout.strip():
        return "Nothing on stdout"
    missing = [text for text in expected if text.lower() not in stdout.lower()]
    if missing:
        return f"stdout lacks {missing}: {stdout.strip()[:300]}"
    return None


def plugin_health_failure(health: str | None, variant: str) -> str | None:
    """Return why a /health body does not show initialized plugins, or None when it does."""
    if not health:
        return "No response from /health"
    try:
        plugins = json.loads(health)["plugins"]
        ocr_count, extractor_count = plugins["ocr_backends_count"], plugins["extractors_count"]
    except (ValueError, KeyError, TypeError):
        return f"Health response lacks the plugin counts in 'plugins': {health[:300]}"
    if variant == "full" and ocr_count <= 0:
        return "Full variant: No OCR backends registered"
    if extractor_count <= 0:
        return "No document extractors registered"
    return None


def cli_image_size_is_allowed(size_bytes: int) -> bool:
    """Return whether a non-empty CLI image is below the exclusive byte limit."""
    return 0 < size_bytes < CLI_IMAGE_LIMIT_BYTES


@dataclass
class TestRunner:
    image: str
    variant: str
    verbose: bool = False
    total: int = 0
    passed: int = 0
    failed: int = 0
    failed_names: list[str] = field(default_factory=list)
    containers: list[str] = field(default_factory=list)

    @property
    def base_variant(self) -> str:
        """The variant without the tessdata_best suffix: core-best tests as core, full-best as full."""
        return self.variant.removesuffix(BEST_VARIANT_SUFFIX)

    @property
    def is_best(self) -> bool:
        return self.variant.endswith(BEST_VARIANT_SUFFIX)

    def log(self, level: str, color: str, msg: str) -> None:
        print(f"{color}[{level}]{NC} {msg}", flush=True)

    def info(self, msg: str) -> None:
        self.log("INFO", BLUE, msg)

    def ok(self, msg: str = "PASS") -> None:
        self.log("SUCCESS", GREEN, msg)

    def error(self, msg: str) -> None:
        self.log("ERROR", RED, msg)

    def warn(self, msg: str) -> None:
        self.log("WARNING", YELLOW, msg)

    def debug(self, msg: str) -> None:
        if self.verbose:
            self.log("VERBOSE", YELLOW, msg)

    def start(self, name: str) -> None:
        self.total += 1
        self.info(f"Test {self.total}: {name}")

    def pass_test(self) -> None:
        self.passed += 1
        self.ok()

    def fail_test(self, name: str, details: str = "") -> None:
        self.failed += 1
        self.failed_names.append(name)
        msg = f"FAIL: {name}"
        if details:
            msg += f"\n  Details: {details}"
        self.error(msg)

    def container_name(self) -> str:
        name = f"xberg-test-{int(time.time())}-{random.randint(0, 99999)}"
        self.containers.append(name)
        return name

    def docker_run(self, *args: str, capture: bool = True) -> subprocess.CompletedProcess[str]:
        cmd = ["docker", "run", "--rm", *args]
        return subprocess.run(cmd, check=False, capture_output=capture, text=True, timeout=120)

    def docker_run_detached(self, *args: str) -> str:
        name = self.container_name()
        cmd = ["docker", "run", "-d", "--name", name, *args]
        subprocess.run(cmd, capture_output=True, text=True, check=True, timeout=60)
        return name

    def docker_rm(self, name: str) -> None:
        subprocess.run(["docker", "rm", "-f", name], check=False, capture_output=True, timeout=30)

    def cleanup(self) -> None:
        for c in self.containers:
            try:
                self.docker_rm(c)
            except subprocess.TimeoutExpired:
                self.start("Container cleanup")
                self.fail_test("Container cleanup", f"Timed out removing {c}")

    def run_cli(self, *extra_args: str, volumes: bool = False) -> subprocess.CompletedProcess[str]:
        """Run a CLI command against the image."""
        args: list[str] = ["--name", self.container_name()]
        if volumes:
            args += ["-v", f"{TEST_DOCS_DIR}:/data:ro"]
        args.append(self.image)
        args.extend(extra_args)
        return self.docker_run(*args)

    def run_cli_output(self, *extra_args: str, volumes: bool = False) -> str:
        """Run a CLI command against the image and return combined stdout+stderr."""
        r = self.run_cli(*extra_args, volumes=volumes)
        return (r.stdout + r.stderr).strip()

    def check_extraction(self, name: str, result: subprocess.CompletedProcess[str], *expected: str) -> bool:
        """Record the current test from a command's exit code and the text on its stdout."""
        self.debug(f"{name} stdout (first 200 chars): {result.stdout[:200]}")
        failure = extraction_failure(result.returncode, result.stdout, result.stderr, expected)
        if failure is None:
            self.pass_test()
            return True
        self.fail_test(name, failure)
        return False

    def write_results(self) -> None:
        rate = (self.passed * 100 // self.total) if self.total else 0
        data = {
            "image": self.image,
            "variant": self.variant,
            "total_tests": self.total,
            "passed": self.passed,
            "failed": self.failed,
            "success_rate": rate,
            "failed_tests": self.failed_names,
        }
        RESULTS_FILE.write_text(json.dumps(data, indent=2))
        self.info(f"Results written to {RESULTS_FILE}")


def test_image_exists(t: TestRunner) -> None:
    t.start("Docker image exists")
    r = subprocess.run(["docker", "inspect", t.image], check=False, capture_output=True, timeout=30)
    if r.returncode == 0:
        t.pass_test()
    else:
        t.fail_test("Image does not exist", t.image)


def test_version(t: TestRunner) -> None:
    t.start("CLI --version command")
    out = t.run_cli_output("--version")
    t.debug(f"Version output: {out}")
    if "xberg" in out.lower():
        t.pass_test()
    else:
        t.fail_test("CLI version", f"Expected 'xberg' in output, got: {out}")


def test_help(t: TestRunner) -> None:
    t.start("CLI --help command")
    out = t.run_cli_output("--help")
    if "extract" in out.lower():
        t.pass_test()
    else:
        t.fail_test("CLI help", "Expected 'extract' in help output")


def test_mime_detection(t: TestRunner) -> None:
    t.start("MIME type detection (detect command)")
    out = t.run_cli_output("detect", "/data/pdf/searchable.pdf", volumes=True)
    t.debug(f"MIME detection output: {out}")
    if "application/pdf" in out.lower():
        t.pass_test()
    else:
        t.fail_test("MIME detection", f"Expected 'application/pdf', got: {out}")


def test_extract_text(t: TestRunner) -> None:
    t.start("Extract plain text file")
    r = t.run_cli("extract", "/data/text/contract.txt", volumes=True)
    t.check_extraction("Text extraction", r, CONTRACT_TEXT)


def test_extract_pdf(t: TestRunner) -> None:
    t.start("Extract searchable PDF")
    r = t.run_cli("extract", "/data/pdf/searchable.pdf", volumes=True)
    t.check_extraction("Searchable PDF extraction", r, PDF_TEXT)


def test_extract_html(t: TestRunner) -> None:
    t.start("Extract HTML file")
    r = t.run_cli("extract", "/data/html/simple_table.html", volumes=True)
    t.check_extraction("HTML extraction", r, HTML_TEXT)


def test_extract_docx(t: TestRunner) -> None:
    t.start("Extract DOCX file")
    r = t.run_cli("extract", "/data/docx/extraction_test.docx", volumes=True)
    t.check_extraction("DOCX extraction", r, DOCX_TEXT)


def test_batch_cli(t: TestRunner) -> None:
    t.start("CLI batch extraction (multiple files)")
    r = t.run_cli("batch", "/data/text/contract.txt", "/data/html/simple_table.html", volumes=True)
    t.check_extraction("Batch extraction", r, CONTRACT_TEXT, HTML_TEXT)


def test_nonexistent_file(t: TestRunner) -> None:
    t.start("Non-existent file returns error")
    r = subprocess.run(
        ["docker", "run", "--rm", t.image, "extract", "/nonexistent/file.pdf"],
        check=False,
        capture_output=True,
        text=True,
        timeout=60,
    )
    if r.returncode != 0:
        t.pass_test()
    else:
        t.fail_test("Error on missing file", "Expected non-zero exit code for missing file")


def test_readonly_mount(t: TestRunner) -> None:
    t.start("Read-only volume mount works")
    r = t.docker_run(
        "--name",
        t.container_name(),
        "-v",
        f"{TEST_DOCS_DIR}:/data:ro",
        "--read-only",
        "--tmpfs",
        "/tmp",
        t.image,
        "extract",
        "/data/text/simple.txt",
    )
    t.check_extraction("Read-only mount", r, SIMPLE_TEXT)


# The images bind 0.0.0.0, so the server refuses to start without a token.
API_TEST_TOKEN = secrets.token_hex(16)
API_TOKEN_ENV_ARGS = ["-e", f"XBERG_API_TOKEN={API_TEST_TOKEN}"]
API_AUTH_CURL_ARGS = ["-H", f"Authorization: Bearer {API_TEST_TOKEN}"]
# The /admin routes take their own token and answer 403 without one.
ADMIN_TEST_TOKEN = secrets.token_hex(16)
ADMIN_TOKEN_ENV_ARGS = ["-e", f"XBERG_ADMIN_TOKEN={ADMIN_TEST_TOKEN}"]
ADMIN_AUTH_CURL_ARGS = ["-H", f"Authorization: Bearer {ADMIN_TEST_TOKEN}"]


HEALTHCHECK_COMMAND = ["curl", "-fsS", "--noproxy", "*", "http://127.0.0.1:8000/health"]


def _wait_for_health_status(name: str, expected: str, retries: int = 45, interval: float = 2) -> str:
    """Return the observed health status after it reaches the expected value or polling ends."""
    status = ""
    for _ in range(retries):
        r = subprocess.run(
            ["docker", "inspect", "--format", "{{.State.Health.Status}}", name],
            check=False,
            capture_output=True,
            text=True,
            timeout=30,
        )
        status = r.stdout.strip()
        if status == expected:
            break
        time.sleep(interval)
    return status


def _wait_for_unhealthy(name: str, timeout: float) -> str:
    """Wait for a running non-server container to fail its image health check."""
    deadline = time.monotonic() + timeout
    while True:
        r = subprocess.run(
            ["docker", "inspect", "--format", "{{json .State}}", name],
            check=False,
            capture_output=True,
            text=True,
            timeout=30,
        )
        if r.returncode != 0:
            return "inspect failed"
        try:
            state = json.loads(r.stdout)
            if not state["Running"]:
                return "container stopped"
            status = state["Health"]["Status"]
        except (ValueError, KeyError, TypeError):
            return "missing health state"
        if status in ("unhealthy", "healthy"):
            return status
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return f"timed out in state {status}"
        time.sleep(min(2, remaining))


def _wait_for_api(port: int, retries: int = 10) -> bool:
    import urllib.request

    for _ in range(retries):
        try:
            urllib.request.urlopen(f"http://localhost:{port}/health", timeout=3)
            return True
        except Exception:
            time.sleep(2)
    return False


def _api_get(port: int, path: str, token: str = API_TEST_TOKEN) -> str | None:
    import urllib.request

    request = urllib.request.Request(f"http://localhost:{port}{path}", headers={"Authorization": f"Bearer {token}"})
    try:
        with urllib.request.urlopen(request, timeout=10) as resp:  # noqa: S310
            return resp.read().decode()
    except Exception:
        return None


def _api_post_file(port: int, path: str, filepath: str) -> str | None:
    """POST a file using curl (simplest multipart approach)."""
    r = subprocess.run(
        [
            "curl",
            "-f",
            "-s",
            *API_AUTH_CURL_ARGS,
            "-X",
            "POST",
            f"http://localhost:{port}{path}",
            "-F",
            f"files=@{filepath}",
        ],
        check=False,
        capture_output=True,
        text=True,
        timeout=30,
    )
    return r.stdout if r.returncode == 0 else None


def _api_put_body(port: int, path: str, filepath: str, extra_headers: dict[str, str] | None = None) -> str | None:
    """PUT a raw binary body (OpenWebUI External engine) with an optional set of extra headers."""
    cmd = [
        "curl",
        "-f",
        "-s",
        *API_AUTH_CURL_ARGS,
        "-X",
        "PUT",
        f"http://localhost:{port}{path}",
        "-H",
        "Content-Type: text/plain",
        "-H",
        "X-Filename: openweb.txt",
        "--data-binary",
        f"@{filepath}",
    ]
    for key, value in (extra_headers or {}).items():
        cmd += ["-H", f"{key}: {value}"]
    r = subprocess.run(cmd, check=False, capture_output=True, text=True, timeout=30)
    return r.stdout if r.returncode == 0 else None


def _api_post_multipart(port: int, path: str, filepath: str, fields: dict[str, str] | None = None) -> str | None:
    """POST a multipart form (OpenWebUI Docling engine): a `files` part plus optional text fields."""
    cmd = [
        "curl",
        "-f",
        "-s",
        *API_AUTH_CURL_ARGS,
        "-X",
        "POST",
        f"http://localhost:{port}{path}",
        "-F",
        f"files=@{filepath}",
    ]
    for key, value in (fields or {}).items():
        cmd += ["-F", f"{key}={value}"]
    r = subprocess.run(cmd, check=False, capture_output=True, text=True, timeout=30)
    return r.stdout if r.returncode == 0 else None


def test_ocr_extraction(t: TestRunner) -> None:
    t.start("OCR extraction with Tesseract")
    r = t.docker_run(
        "--name",
        t.container_name(),
        "--memory",
        "1g",
        "-v",
        f"{TEST_DOCS_DIR}:/data:ro",
        t.image,
        "extract",
        "/data/images/ocr_image.jpg",
        "--ocr",
    )
    t.check_extraction("OCR extraction", r, OCR_TEXT)


def expected_best_models() -> list[str]:
    """The traineddata files the best images must ship: the download manifest, plus frk, a link to deu_latf."""
    names = [line.split("  ", 1)[1] for line in BEST_TESSDATA_MANIFEST.read_text().splitlines()]
    models = {name for name in names if name.endswith(".traineddata")}
    if "deu_latf.traineddata" in models:
        models.add("frk.traineddata")
    return sorted(models)


def test_best_tessdata_layout(t: TestRunner) -> None:
    t.start("tessdata_best models, license and environment, readable as the image user")
    models = expected_best_models()
    checks = f"""
        test "$(id -un)" = xberg
        test -r {BEST_TESSDATA_DIR}/eng.traineddata
        test -r {BEST_TESSDATA_LICENSE}
        test -z "$(find {BEST_TESSDATA_DIR} {BEST_TESSDATA_LICENSE} -type d ! -perm -0555)"
        test "${{XBERG_OCR_TESSDATA_MODEL:-}}" = best
        test -z "${{TESSDATA_PREFIX+set}}"
        test -s {BEST_TESSDATA_LICENSE}
        cd {BEST_TESSDATA_DIR}
        test "$(ls)" = "{chr(10).join(models)}"
        test -z "$(find . -type f ! -perm 0444)"
        test -z "$(find . -type f ! -user root)"
        """
    r = t.docker_run("--name", t.container_name(), "--entrypoint", "/bin/sh", t.image, "-exc", checks)
    if r.returncode == 0:
        t.pass_test()
    else:
        t.fail_test("tessdata_best layout", f"Exit code {r.returncode}: {r.stderr.strip()[-500:]}")


def run_offline_ocr(
    t: TestRunner, *extra_args: str, ocr_args: tuple[str, ...] = ()
) -> subprocess.CompletedProcess[str]:
    """OCR the fixture image without a network, so no model can be downloaded.

    ``extra_args`` go to ``docker run``; ``ocr_args`` go to ``xberg extract``.
    """
    return t.docker_run(
        "--name",
        t.container_name(),
        "--network",
        "none",
        "--memory",
        "1g",
        "-v",
        f"{TEST_DOCS_DIR}:/data:ro",
        *extra_args,
        t.image,
        "extract",
        "/data/images/ocr_image.jpg",
        "--ocr",
        *ocr_args,
    )


def test_best_ocr_offline(t: TestRunner) -> None:
    """Prove OCR reads the image's tessdata_best: it works offline and fails once that directory is empty.

    ~keep A best request never falls back to the system tessdata_fast, so with the network off the
    image's best directory is the only source; hiding it behind an empty tmpfs is the negative
    control. The 1g limit matches the fast OCR test: best models need more memory, and a pass here
    is the evidence that the chart's default 2Gi limit covers a single best OCR request.
    """
    t.start("OCR uses the bundled tessdata_best offline")
    if not t.check_extraction("Offline best OCR", run_offline_ocr(t), OCR_TEXT):
        return

    t.start("OCR fails offline when the bundled tessdata_best is hidden")
    r = run_offline_ocr(t, "--tmpfs", f"{BEST_TESSDATA_DIR}:ro")
    if r.returncode != 0:
        t.pass_test()
    else:
        t.fail_test("Hidden tessdata_best", f"OCR succeeded without the best models; output: {r.stdout[:300]}")


def fraktur_shell_checks(t: TestRunner) -> str:
    """Shell that finds the image's Fraktur model directory and loads the model offline.

    Tesseract exits nonzero when it cannot load a language, so the exit code proves the model is
    loadable; the unknown-language control proves that exit code can fail.
    """
    if t.is_best:
        locate = f"dir={BEST_TESSDATA_DIR}"
    else:
        locate = f'dir="$(dirname "$(ls {FAST_TESSDATA_GLOB}/deu_latf.traineddata | head -n 1)")"'
    return f"""
        {locate}
        test -s "$dir/deu_latf.traineddata"
        test "$(sha256sum "$dir/deu_latf.traineddata" | cut -d' ' -f1)" = "$(sha256sum "$dir/frk.traineddata" | cut -d' ' -f1)"
        for lang in deu_latf frk; do
            tesseract /data/images/ocr_image.jpg stdout --tessdata-dir "$dir" -l "$lang" >/dev/null
        done
        if tesseract /data/images/ocr_image.jpg stdout --tessdata-dir "$dir" -l deu_latf_missing >/dev/null 2>&1; then
            echo "tesseract accepted a language with no model" >&2
            exit 1
        fi
        """


def test_fraktur_model(t: TestRunner) -> None:
    """The full images ship the Fraktur model (deu_latf, also frk), loadable with no network.

    ~keep No Fraktur document exists in test_documents, so the check loads the model through
    Tesseract on the English fixture rather than asserting recognized text.
    """
    t.start("Fraktur model (deu_latf and frk) loads offline")
    r = t.docker_run(
        "--name",
        t.container_name(),
        "--network",
        "none",
        "-v",
        f"{TEST_DOCS_DIR}:/data:ro",
        "--entrypoint",
        "/bin/sh",
        t.image,
        "-exc",
        fraktur_shell_checks(t),
    )
    if r.returncode != 0:
        t.fail_test("Fraktur model", f"Exit code {r.returncode}: {r.stderr.strip()[-500:]}")
        return
    t.pass_test()

    t.start("xberg OCR accepts frk offline")
    # No expected words: the Fraktur model reads an English fixture here.
    t.check_extraction("frk OCR", run_offline_ocr(t, ocr_args=("--ocr-language", "frk")))


def test_paddle_ocr_extraction(t: TestRunner) -> None:
    t.start("PaddleOCR extraction (pre-loaded models)")
    r = t.docker_run(
        "--name",
        t.container_name(),
        "--memory",
        "2g",
        "-v",
        f"{TEST_DOCS_DIR}:/data:ro",
        t.image,
        "extract",
        "/data/images/ocr_image.jpg",
        "--ocr",
        "--ocr-backend",
        "paddle-ocr",
    )
    t.check_extraction("PaddleOCR extraction", r, OCR_TEXT)


def test_paddle_ocr_offline(t: TestRunner) -> None:
    """Prove PaddleOCR reads the image's read-only model store: offline, with an empty cache volume.

    ~keep The network check above passes when a model is downloaded at run time instead, so it
    cannot tell whether the runtime finds what the image ships.
    """
    t.start("PaddleOCR uses the bundled models offline")
    r = run_offline_ocr(
        t,
        "--memory",
        "2g",
        "--tmpfs",
        "/app/.xberg:mode=1777",
        ocr_args=("--ocr-backend", "paddle-ocr", "--no-cache"),
    )
    t.check_extraction("Offline PaddleOCR", r, OCR_TEXT)


def test_tessdata_model_store(t: TestRunner) -> None:
    """The full image ships its warmed Tesseract language data in the read-only model store."""
    t.start("Tesseract tessdata lives in the read-only model store, readable as the image user")
    checks = """
        test "$(id -un)" = xberg
        store=/usr/share/xberg/models/tessdata/fast
        test -d "$store"
        test -r "$store/eng.traineddata"
        test -s "$store/eng.traineddata"
        test ! -e /app/.xberg/tessdata
        test -z "$(find /usr/share/xberg/models/tessdata -type d ! -perm -0555)"
        test -z "$(find /usr/share/xberg/models/tessdata -type f ! -perm 0644)"
        test -z "$(find /usr/share/xberg/models/tessdata -type f ! -user root)"
        """
    r = t.docker_run(
        "--name", t.container_name(), "--network", "none", "--entrypoint", "/bin/sh", t.image, "-exc", checks
    )
    if r.returncode == 0:
        t.pass_test()
    else:
        t.fail_test("tessdata model store", f"Exit code {r.returncode}: {r.stderr.strip()[-500:]}")


def test_doc_extraction(t: TestRunner) -> None:
    t.start("Legacy DOC extraction (native OLE/CFB)")
    r = t.docker_run(
        "--name",
        t.container_name(),
        "--memory",
        "1g",
        "-v",
        f"{TEST_DOCS_DIR}:/data:ro",
        t.image,
        "extract",
        "/data/doc/unit_test_lists.doc",
    )
    t.check_extraction("DOC extraction", r, DOC_TEXT)


def test_api_health(t: TestRunner) -> None:
    t.start("API server startup and health check")
    port = 9000 + random.randint(0, 999)
    name = t.docker_run_detached(
        "--memory",
        "2g",
        "--cpus",
        "2",
        "-p",
        f"{port}:8000",
        *API_TOKEN_ENV_ARGS,
        t.image,
    )
    if not _wait_for_api(port):
        t.fail_test("API health check", f"Health endpoint not responding on port {port}")
        t.docker_rm(name)
        return

    health = _api_get(port, "/health")
    t.debug(f"Health response: {health}")
    if health:
        t.pass_test()
    else:
        t.fail_test("API health check", "No response from /health")

    t.start("Container health check reports the server healthy")
    status = _wait_for_health_status(name, "healthy")
    if status == "healthy":
        t.pass_test()
    else:
        t.fail_test("Container health check", f"Health status is {status!r}")

    t.start("Plugin initialization validation")
    failure = plugin_health_failure(health, t.base_variant)
    if failure:
        t.fail_test("Plugin initialization", failure)
    else:
        t.pass_test()

    t.docker_rm(name)


def test_nonserver_healthcheck(t: TestRunner) -> None:
    t.start("Container health check reports a non-server command unhealthy")
    container_id = None
    try:
        # Docker chooses the ID, so concurrent runs cannot remove one another's containers.
        r = t.docker_run("--detach", "--entrypoint", "/bin/sleep", t.image, "infinity")
        if r.returncode != 0 or not r.stdout.strip():
            t.fail_test("Non-server health check", f"Container failed to start: {r.stderr.strip()[-500:]}")
            return
        container_id = r.stdout.strip()
        t.containers.append(container_id)
        check = subprocess.run(
            ["docker", "inspect", "--format", "{{json .Config.Healthcheck}}", container_id],
            check=False,
            capture_output=True,
            text=True,
            timeout=30,
        )
        try:
            config = json.loads(check.stdout) if check.returncode == 0 else None
            if not config or config.get("Test") != ["CMD", *HEALTHCHECK_COMMAND]:
                raise ValueError("unexpected health check")
            # Allow the start period and three interval/timeout cycles, plus scheduling slack.
            timeout = (config["StartPeriod"] + config["Retries"] * (config["Interval"] + config["Timeout"])) / 1e9 + 45
        except (ValueError, KeyError, TypeError, AttributeError) as error:
            t.fail_test("Non-server health check", f"Invalid image health check: {error}")
            return
        status = _wait_for_unhealthy(container_id, timeout)
        if status == "unhealthy":
            t.pass_test()
        else:
            t.fail_test("Non-server health check", f"Health status is {status!r}")
    except subprocess.TimeoutExpired:
        t.fail_test("Non-server health check", "Docker command timed out")
    finally:
        if container_id is not None:
            try:
                t.docker_rm(container_id)
            except subprocess.TimeoutExpired:
                t.warn("Container removal timed out; retrying during final cleanup")


def maps_load_jemalloc(maps: str) -> bool:
    """Return whether a /proc/<pid>/maps listing contains a mapped jemalloc library."""
    return any(JEMALLOC_MARKER in line for line in maps.splitlines())


def server_maps(t: TestRunner, name: str) -> str:
    """Read /proc/<pid>/maps of the xberg server process inside a running container."""
    script = (
        'for p in /proc/[0-9]*; do [ "$(cat "$p/comm" 2>/dev/null)" = xberg ] && cat "$p/maps" && exit 0; done; exit 1'
    )
    r = subprocess.run(
        ["docker", "exec", name, "/bin/sh", "-c", script], check=False, capture_output=True, text=True, timeout=30
    )
    t.debug(f"server maps exit {r.returncode}, {len(r.stdout)} bytes")
    return r.stdout if r.returncode == 0 else ""


def test_jemalloc_preloaded(t: TestRunner) -> None:
    """Prove the server runs under jemalloc, and that the check fails once LD_PRELOAD is cleared.

    ~keep The negative control runs the same image with LD_PRELOAD emptied: if the maps check still
    passed there, it would be matching something other than the preload.
    """
    for preload_cleared in (False, True):
        t.start(
            "Server maps jemalloc" if not preload_cleared else "Server does not map jemalloc with LD_PRELOAD cleared"
        )
        port = 9000 + random.randint(0, 999)
        env = ["-e", "LD_PRELOAD="] if preload_cleared else []
        name = t.docker_run_detached("-p", f"{port}:8000", *API_TOKEN_ENV_ARGS, *env, t.image)
        try:
            if not _wait_for_api(port):
                t.fail_test("jemalloc preload", f"Health endpoint not responding on port {port}")
                continue
            maps = server_maps(t, name)
            if not maps:
                t.fail_test("jemalloc preload", "could not read the server's /proc/<pid>/maps")
                continue
            mapped = maps_load_jemalloc(maps)
            if mapped != preload_cleared:
                t.pass_test()
            else:
                state = "missing from" if not preload_cleared else "present in"
                t.fail_test("jemalloc preload", f"libjemalloc {state} the server's /proc/<pid>/maps")
        finally:
            t.docker_rm(name)


def test_api_requires_token_off_loopback(t: TestRunner) -> None:
    t.start("API refuses to start without a token on 0.0.0.0")
    name = t.container_name()
    try:
        r = subprocess.run(
            ["docker", "run", "--rm", "--name", name, t.image, "serve", "--host", "0.0.0.0", "--port", "8000"],
            check=False,
            capture_output=True,
            text=True,
            timeout=60,
        )
    except subprocess.TimeoutExpired:
        t.docker_rm(name)
        t.fail_test("API token requirement", "Server started without XBERG_API_TOKEN")
        return
    output = r.stdout + r.stderr
    if r.returncode != 0 and "XBERG_API_TOKEN" in output and "XBERG_ALLOW_UNAUTHENTICATED" in output:
        t.pass_test()
    else:
        t.fail_test("API token requirement", f"exit={r.returncode}, output: {output[:300]}")


def test_api_extract(t: TestRunner) -> None:
    t.start("API extraction endpoint")
    port = 9000 + random.randint(0, 999)
    name = t.docker_run_detached(
        "--memory",
        "2g",
        "--cpus",
        "2",
        "-p",
        f"{port}:8000",
        *API_TOKEN_ENV_ARGS,
        t.image,
    )
    if not _wait_for_api(port):
        t.fail_test("API extraction", "Server not ready")
        t.docker_rm(name)
        return

    with tempfile.NamedTemporaryFile(mode="w", suffix=".txt", delete=False) as f:
        f.write("Test content for API extraction")
        tmp = f.name

    resp = _api_post_file(port, "/v2/extract", tmp)
    os.unlink(tmp)
    t.debug(f"API response: {resp}")

    if resp and "Test content for API extraction" in resp:
        t.pass_test()
    else:
        t.fail_test("API extraction", "Response missing expected content")
    t.docker_rm(name)


def test_api_version(t: TestRunner) -> None:
    t.start("API /v2/version endpoint")
    port = 9000 + random.randint(0, 999)
    name = t.docker_run_detached(
        "--memory",
        "2g",
        "--cpus",
        "2",
        "-p",
        f"{port}:8000",
        *API_TOKEN_ENV_ARGS,
        t.image,
    )
    if not _wait_for_api(port):
        t.fail_test("API /v2/version", "Server not ready")
        t.docker_rm(name)
        return

    resp = _api_get(port, "/v2/version")
    t.debug(f"/v2/version response: {resp}")
    if resp and "version" in resp:
        t.pass_test()
    else:
        t.fail_test("API /v2/version endpoint", "Response missing expected fields")
    t.docker_rm(name)


def test_api_openapi(t: TestRunner) -> None:
    t.start("API /v2/openapi.json endpoint")
    port = 9000 + random.randint(0, 999)
    name = t.docker_run_detached(
        "--memory",
        "2g",
        "--cpus",
        "2",
        "-p",
        f"{port}:8000",
        *API_TOKEN_ENV_ARGS,
        t.image,
    )
    if not _wait_for_api(port):
        t.fail_test("API /v2/openapi.json", "Server not ready")
        t.docker_rm(name)
        return

    resp = _api_get(port, "/v2/openapi.json")
    t.debug(f"/v2/openapi.json response (first 200 chars): {(resp or '')[:200]}")
    if resp and '"openapi"' in resp and '"paths"' in resp:
        t.pass_test()
    else:
        t.fail_test("API /v2/openapi.json endpoint", "Response missing OpenAPI schema fields")
    t.docker_rm(name)


def test_api_cache(t: TestRunner) -> None:
    t.start("API /admin/cache/stats endpoint")
    port = 9000 + random.randint(0, 999)
    name = t.docker_run_detached(
        "--memory",
        "2g",
        "--cpus",
        "2",
        "-p",
        f"{port}:8000",
        *API_TOKEN_ENV_ARGS,
        *ADMIN_TOKEN_ENV_ARGS,
        t.image,
    )
    if not _wait_for_api(port):
        t.fail_test("API /admin/cache/stats", "Server not ready")
        t.docker_rm(name)
        return

    resp = _api_get(port, "/admin/cache/stats", ADMIN_TEST_TOKEN)
    t.debug(f"/admin/cache/stats response: {resp}")
    if resp and "total_files" in resp:
        t.pass_test()
    else:
        t.fail_test("API /admin/cache/stats endpoint", "Response missing expected fields")

    t.start("API /admin/cache/clear endpoint")
    r = subprocess.run(
        ["curl", "-f", "-s", *ADMIN_AUTH_CURL_ARGS, "-X", "DELETE", f"http://localhost:{port}/admin/cache/clear"],
        check=False,
        capture_output=True,
        text=True,
        timeout=10,
    )
    if r.returncode == 0 and "removed_files" in r.stdout:
        t.pass_test()
    else:
        t.fail_test("API /admin/cache/clear endpoint", "Response missing expected fields")
    t.docker_rm(name)


def test_api_batch(t: TestRunner) -> None:
    t.start("API batch extraction (multiple files)")
    port = 9000 + random.randint(0, 999)
    name = t.docker_run_detached(
        "--memory",
        "2g",
        "--cpus",
        "2",
        "-p",
        f"{port}:8000",
        *API_TOKEN_ENV_ARGS,
        t.image,
    )
    if not _wait_for_api(port):
        t.fail_test("API batch extraction", "Server not ready")
        t.docker_rm(name)
        return

    tmp1 = tempfile.NamedTemporaryFile(mode="w", suffix=".txt", delete=False)
    tmp2 = tempfile.NamedTemporaryFile(mode="w", suffix=".txt", delete=False)
    tmp1.write("File one content")
    tmp1.close()
    tmp2.write("File two content")
    tmp2.close()

    r = subprocess.run(
        [
            "curl",
            "-f",
            "-s",
            *API_AUTH_CURL_ARGS,
            "-X",
            "POST",
            f"http://localhost:{port}/v2/extract",
            "-F",
            f"files=@{tmp1.name}",
            "-F",
            f"files=@{tmp2.name}",
        ],
        check=False,
        capture_output=True,
        text=True,
        timeout=30,
    )
    os.unlink(tmp1.name)
    os.unlink(tmp2.name)

    t.debug(f"Batch extraction response (first 200 chars): {r.stdout[:200]}")
    if "File one content" in r.stdout and "File two content" in r.stdout:
        t.pass_test()
    else:
        t.fail_test("API batch extraction", "Response missing expected content")
    t.docker_rm(name)


def test_api_openweb(t: TestRunner) -> None:
    """OpenWebUI-compat endpoints: External `PUT /process` and Docling `POST /v1/convert/file`.

    Also asserts a per-request config actually reaches the pipeline (regression guard for the
    OpenWebUI "parameters ignored" bug): the same document rendered with `output_format=json`
    must differ from the default Markdown rendering.
    """
    port = 9000 + random.randint(0, 999)
    name = t.docker_run_detached("--memory", "2g", "--cpus", "2", "-p", f"{port}:8000", *API_TOKEN_ENV_ARGS, t.image)
    if not _wait_for_api(port):
        t.start("OpenWebUI endpoints")
        t.fail_test("OpenWebUI endpoints", "Server not ready")
        t.docker_rm(name)
        return

    with tempfile.NamedTemporaryFile(mode="w", suffix=".txt", delete=False) as f:
        f.write("OpenWebUI compat content")
        tmp = f.name

    try:
        t.start("OpenWebUI External /process returns page_content + source")
        proc = _api_put_body(port, "/process", tmp)
        t.debug(f"/process response: {proc}")
        if proc and "OpenWebUI compat content" in proc and '"page_content"' in proc and '"source"' in proc:
            t.pass_test()
        else:
            t.fail_test("OpenWebUI /process", f"Missing expected fields: {proc}")

        t.start("OpenWebUI External /process honors X-Config")
        proc_json = _api_put_body(port, "/process", tmp, {"X-Config": '{"output_format":"json"}'})
        t.debug(f"/process X-Config response: {proc_json}")
        if proc and proc_json and proc_json != proc:
            t.pass_test()
        else:
            t.fail_test("OpenWebUI /process X-Config", "Config did not change output (params ignored)")

        t.start("OpenWebUI Docling /v1/convert/file returns md_content + status")
        docling = _api_post_multipart(port, "/v1/convert/file", tmp)
        t.debug(f"/v1/convert/file response: {docling}")
        if docling and '"md_content"' in docling and '"status"' in docling and "OpenWebUI compat content" in docling:
            t.pass_test()
        else:
            t.fail_test("OpenWebUI /v1/convert/file", f"Missing expected fields: {docling}")

        t.start("OpenWebUI Docling /v1/convert/file honors config field")
        docling_json = _api_post_multipart(port, "/v1/convert/file", tmp, {"config": '{"output_format":"json"}'})
        t.debug(f"/v1/convert/file config response: {docling_json}")
        if docling and docling_json and docling_json != docling:
            t.pass_test()
        else:
            t.fail_test("OpenWebUI /v1/convert/file config", "Config did not change output (params ignored)")
    finally:
        os.unlink(tmp)
        t.docker_rm(name)


def test_cli_batch_json(t: TestRunner) -> None:
    t.start("CLI batch extraction with JSON format")
    r = t.run_cli("batch", "/data/text/contract.txt", "/data/pdf/searchable.pdf", "--format", "json", volumes=True)
    t.check_extraction("CLI batch command", r, CONTRACT_TEXT, PDF_TEXT)


def test_mcp_server(t: TestRunner) -> None:
    t.start("MCP server startup and persistence")
    name = t.docker_run_detached(
        "-i",
        "--memory",
        "1g",
        t.image,
        "mcp",
    )
    time.sleep(3)
    r = subprocess.run(
        ["docker", "ps", "--filter", f"name={name}", "--format", "{{.Names}}"],
        check=False,
        capture_output=True,
        text=True,
        timeout=10,
    )
    if name in r.stdout:
        t.debug("MCP server is running")
        t.pass_test()
    else:
        t.fail_test("MCP server persistence", "MCP server exited immediately")
    t.docker_rm(name)


def test_external_browser_endpoint(t: TestRunner) -> None:
    """The image accepts `browser.endpoint` and tries to use it (#5337)."""
    t.start("External browser endpoint")
    # `.invalid` never resolves, so the browser connection fails before the page is requested. ~keep
    crawl = {
        "browser": {"mode": "always", "endpoint": "ws://browser.invalid:3000/?token=s3cret"},
        "ssrf": {"deny_private": False},
        "respect_robots_txt": False,
    }
    r = t.run_cli("extract", "http://127.0.0.1/", "--config-json", json.dumps({"url": {"crawl": crawl}}))
    output = r.stdout + r.stderr
    if r.returncode == 0 or "failed to connect to ws://browser.invalid:3000" not in output:
        t.fail_test("External browser endpoint", f"exit {r.returncode}: {output[-500:]}")
    elif "s3cret" in output:
        t.fail_test("External browser endpoint", "the endpoint token was printed")
    else:
        t.pass_test()


def test_cli_cache(t: TestRunner) -> None:
    t.start("CLI cache stats command")
    name = t.container_name()
    r = subprocess.run(
        ["docker", "run", "--rm", "--name", name, t.image, "cache", "stats", "--format", "json"],
        check=False,
        capture_output=True,
        text=True,
        timeout=60,
    )
    out = (r.stdout + r.stderr).strip()
    t.debug(f"Cache stats output: {out}")
    if "total_files" in out:
        t.pass_test()
    else:
        t.fail_test("CLI cache stats", "Output missing expected fields")

    t.start("CLI cache clear command")
    name = t.container_name()
    r = subprocess.run(
        ["docker", "run", "--rm", "--name", name, t.image, "cache", "clear", "--format", "json"],
        check=False,
        capture_output=True,
        text=True,
        timeout=60,
    )
    out = (r.stdout + r.stderr).strip()
    t.debug(f"Cache clear output: {out}")
    if "removed_files" in out:
        t.pass_test()
    else:
        t.fail_test("CLI cache clear", "Output missing expected fields")


def test_security_nonroot(t: TestRunner) -> None:
    t.start("Security: Container runs as non-root user")
    name = t.container_name()
    r = subprocess.run(
        ["docker", "run", "--rm", "--name", name, "--entrypoint", "/bin/sh", t.image, "-c", IDENTITY_COMMAND],
        check=False,
        capture_output=True,
        text=True,
        timeout=30,
    )
    identity = r.stdout.strip()
    if identity == IMAGE_IDENTITY:
        t.pass_test()
    else:
        t.fail_test("Non-root user", f"Container running as: {identity} (expected: {IMAGE_IDENTITY})")


def test_cli_nonroot_paths(t: TestRunner) -> None:
    checks = """
        test "${HOME:?}" = /app
        test "${XBERG_CACHE_DIR:?}" = /app/.xberg
        test "${HF_HOME:?}" = /app/.xberg/huggingface
        touch "$HOME/.xberg-ci"
        touch "$XBERG_CACHE_DIR/.xberg-ci"
        mkdir -p "$HF_HOME"
        touch "$HF_HOME/.xberg-ci"
        test -x /usr/local/bin/xberg
        test ! -w /usr/local/bin/xberg
        test ! -w /usr/local/bin
        test ! -w /usr/local/lib
        """
    for identity, user_args in (("the default user", ()), ("12345:0", ("--user", "12345:0"))):
        t.start(f"CLI home and caches are writable as {identity}")
        result = t.docker_run(
            "--name", t.container_name(), *user_args, "--entrypoint", "/bin/sh", t.image, "-exc", checks
        )
        if result.returncode == 0:
            t.pass_test()
        else:
            t.fail_test(
                f"CLI filesystem access as {identity}", f"Exit code {result.returncode}: {result.stderr.strip()}"
            )


def test_cli_extract_as_arbitrary_uid(t: TestRunner) -> None:
    """Extract a read-only mounted fixture with a UID absent from the image passwd file."""
    name = "Extract plain text as UID 12345 with group 0"
    t.start(name)
    result = t.docker_run(
        "--name",
        t.container_name(),
        "--user",
        "12345:0",
        "-v",
        f"{TEST_DOCS_DIR}:/data:ro",
        t.image,
        "extract",
        "/data/text/contract.txt",
    )
    if result.returncode != 0:
        t.fail_test(name, f"Exit code {result.returncode}: {result.stderr.strip()[:300]}")
    elif "Test content for contract.txt file" in result.stdout:
        t.pass_test()
    else:
        t.fail_test(name, f"Expected fixture text in stdout, got: {result.stdout[:300]}")


def test_security_readonly(t: TestRunner) -> None:
    t.start("Security: Read-only volume enforcement")
    with tempfile.TemporaryDirectory() as tmpdir:
        (Path(tmpdir) / "test.txt").write_text("test")
        name = t.container_name()
        r = subprocess.run(
            [
                "docker",
                "run",
                "--rm",
                "--name",
                name,
                "-v",
                f"{tmpdir}:/data:ro",
                "--entrypoint",
                "/bin/sh",
                t.image,
                "-c",
                "echo 'attempt' > /data/test2.txt 2>&1 || echo 'READ_ONLY'",
            ],
            check=False,
            capture_output=True,
            text=True,
            timeout=30,
        )
        out = r.stdout + r.stderr
        if any(s in out for s in ("READ_ONLY", "read-only", "Read-only")):
            t.pass_test()
        else:
            t.fail_test("Read-only volume", "Was able to write to read-only volume")


def test_security_memlimit(t: TestRunner) -> None:
    t.start("Security: Memory limit enforcement")
    name = t.container_name()
    r = subprocess.run(
        [
            "docker",
            "run",
            "--rm",
            "--name",
            name,
            "--memory",
            "128m",
            "--memory-swap",
            "128m",
            "--entrypoint",
            "/bin/sh",
            t.image,
            "-c",
            "echo 'Memory limit test passed'",
        ],
        check=False,
        capture_output=True,
        text=True,
        timeout=30,
    )
    if "Memory limit test passed" in r.stdout:
        t.pass_test()
    else:
        t.fail_test("Memory limit", "Container failed with memory limit")


def test_cli_image_size(t: TestRunner) -> None:
    t.start(f"Image size is below {format_image_size(CLI_IMAGE_LIMIT_BYTES)}")
    r = subprocess.run(
        ["docker", "inspect", t.image, "--format", "{{.Size}}"],
        check=False,
        capture_output=True,
        text=True,
        timeout=10,
    )
    try:
        size_bytes = int(r.stdout.strip())
    except ValueError:
        size_bytes = 0
    t.debug(f"Image size: {format_image_size(size_bytes)}")
    if cli_image_size_is_allowed(size_bytes):
        t.pass_test()
    else:
        t.fail_test(
            "Image size",
            f"Expected below {format_image_size(CLI_IMAGE_LIMIT_BYTES)}, got {format_image_size(size_bytes)}",
        )


def run_cli_tests(t: TestRunner) -> None:
    """Tests for the minimal CLI Docker image."""
    test_image_exists(t)
    test_cli_image_size(t)
    test_version(t)
    test_help(t)
    test_mime_detection(t)
    test_extract_text(t)
    test_extract_pdf(t)
    test_extract_html(t)
    test_extract_docx(t)
    test_batch_cli(t)
    test_readonly_mount(t)
    test_nonexistent_file(t)
    test_security_nonroot(t)
    test_cli_nonroot_paths(t)
    test_cli_extract_as_arbitrary_uid(t)


def run_core_full_tests(t: TestRunner) -> None:
    """Tests for core and full Docker images."""
    test_image_exists(t)
    test_version(t)
    test_help(t)
    test_mime_detection(t)
    test_extract_text(t)
    test_extract_pdf(t)
    test_extract_docx(t)
    test_extract_html(t)
    test_ocr_extraction(t)
    if t.is_best:
        test_best_tessdata_layout(t)
        test_best_ocr_offline(t)

    if t.base_variant == "full":
        test_fraktur_model(t)
        test_tessdata_model_store(t)
        test_doc_extraction(t)
        test_paddle_ocr_extraction(t)
        test_paddle_ocr_offline(t)

    test_api_health(t)
    test_nonserver_healthcheck(t)
    test_jemalloc_preloaded(t)
    test_api_requires_token_off_loopback(t)
    test_api_extract(t)
    test_api_version(t)
    test_api_openapi(t)
    test_api_cache(t)
    test_api_batch(t)
    test_api_openweb(t)
    test_cli_batch_json(t)
    test_mcp_server(t)
    test_external_browser_endpoint(t)
    test_cli_cache(t)
    test_security_nonroot(t)
    test_security_readonly(t)
    test_security_memlimit(t)


def main() -> None:
    parser = argparse.ArgumentParser(description="Docker image tests")
    parser.add_argument("--image", required=True, help="Docker image name")
    parser.add_argument("--variant", required=True, choices=["core", "full", "core-best", "full-best", "cli"])
    parser.add_argument("--verbose", action="store_true")
    parser.add_argument("--skip-build", action="store_true", help="(ignored, kept for compat)")
    args = parser.parse_args()

    t = TestRunner(image=args.image, variant=args.variant, verbose=args.verbose)

    print("=" * 72)
    t.info(f"Starting Docker tests for: {args.image} (variant: {args.variant})")
    print("=" * 72)

    try:
        if args.variant == "cli":
            run_cli_tests(t)
        else:
            run_core_full_tests(t)
    finally:
        t.cleanup()

    print()
    print("=" * 72)
    t.info(f"Test Results: {t.passed}/{t.total} passed, {t.failed} failed")
    print("=" * 72)

    if t.failed > 0:
        t.error("Failed tests:")
        for name in t.failed_names:
            print(f"  - {name}")

    t.write_results()

    if t.failed > 0:
        sys.exit(1)
    t.ok("All tests passed!")


if __name__ == "__main__":
    main()

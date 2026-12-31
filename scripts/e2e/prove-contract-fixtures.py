"""Run the selected generated contract cases and require a classifier request receipt."""

import argparse
import json
import os
import re
import select
import shutil
import subprocess
import tempfile
import time
import urllib.parse
import urllib.request
from pathlib import Path
from typing import BinaryIO


CASES = (
    "test_api_classify_chunks_owned",
    "test_api_doctor_forced_ocr_with_ocr_disabled",
    "test_api_find_unmarked_claims_cited_only",
    "test_api_redact_external",
    "test_api_verify_excerpt_missing",
    "test_config_embedding_plugin",
)
CLASSIFIER_FIXTURE = "/fixtures/api_classify_chunks_owned"
ROOT = Path(__file__).resolve().parents[2]


def require_cases(passed: list[str]) -> None:
    if sorted(passed) != sorted(CASES):
        raise SystemExit(f"Incorrect generated test receipts: {passed!r}")


def run_python(env: dict[str, str]) -> None:
    project = ROOT / "e2e/python"
    contract = project / "tests/test_contract.py"
    result = subprocess.run(
        [
            "uv",
            "run",
            "--no-sync",
            "python",
            "-m",
            "pytest",
            "-vv",
            "--color=no",
            "-c",
            str(project / "pyproject.toml"),
            *(f"{contract}::{case}" for case in CASES),
        ],
        cwd=project,
        env=env,
        text=True,
        stdout=subprocess.PIPE,
        check=False,
    )
    print(result.stdout, end="")
    result.check_returncode()
    require_cases(
        re.findall(r"^\S*test_contract\.py::(test_\w+) PASSED(?:[ \t]+\[[^\]\n]+\])?$", result.stdout, re.MULTILINE)
    )


def run_rust(env: dict[str, str]) -> None:
    result = subprocess.run(
        [
            "cargo",
            "test",
            "--locked",
            "--release",
            "--test",
            "contract_test",
            "--",
            "--exact",
            *CASES,
        ],
        cwd=ROOT / "e2e/rust",
        env=env,
        text=True,
        stdout=subprocess.PIPE,
        check=False,
    )
    print(result.stdout, end="")
    result.check_returncode()
    require_cases(re.findall(r"^test (\w+) \.\.\. ok$", result.stdout, re.MULTILINE))


def read_mock_server_url(stdout: BinaryIO) -> str:
    deadline = time.monotonic() + 30
    startup = bytearray()
    while startup.count(b"\n") < 2:
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not select.select([stdout], [], [], remaining)[0]:
            raise SystemExit("Mock server did not announce readiness")
        chunk = os.read(stdout.fileno(), 4096)
        if not chunk or len(startup) + len(chunk) > 65_536:
            raise SystemExit("Mock server did not provide two bounded readiness lines")
        startup.extend(chunk)
    url_line, fixture_line, _ = startup.split(b"\n", 2)
    if not url_line.startswith(b"MOCK_SERVER_URL=http://127.0.0.1:") or not fixture_line.startswith(b"MOCK_SERVERS="):
        raise SystemExit("Mock server did not report its loopback URL and fixture sentinel")
    return url_line.decode("ascii").removeprefix("MOCK_SERVER_URL=")


def run(language: str, binary: Path, fixtures: Path) -> None:
    with subprocess.Popen([binary, fixtures], cwd=ROOT, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as server:
        try:
            if server.stdout is None:
                raise SystemExit("Missing mock server stdout pipe")
            url = read_mock_server_url(server.stdout)
            env = dict(os.environ, MOCK_SERVER_URL=url, CRAWLBERG_ALLOW_PRIVATE_NETWORK="true")
            env["MOCK_SERVER_API_CLASSIFY_CHUNKS_OWNED"] = url + CLASSIFIER_FIXTURE
            if language == "python":
                run_python(env)
            else:
                run_rust(env)
            query = urllib.parse.urlencode({"key": f"POST {CLASSIFIER_FIXTURE}/v1/chat/completions"})
            with urllib.request.urlopen(f"{url}/__alef/requests/one?{query}", timeout=10) as response:
                requests = int(response.read())
            if requests != 1:
                raise SystemExit(f"Expected 1 classifier POST, received {requests}")
            print(json.dumps({"language": language, "passed": CASES, "classifier_posts": requests}, sort_keys=True))
        finally:
            if server.poll() is None:
                server.terminate()
                try:
                    server.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    server.kill()
                    server.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("language", choices=("python", "rust"))
    parser.add_argument("mock_server", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as mock_root:
        fixtures = Path(mock_root) / "fixtures"
        fixtures.mkdir()
        fixture_name = "api_classify_chunks_owned.json"
        shutil.copyfile(ROOT / "fixtures" / "contract" / fixture_name, fixtures / fixture_name)
        run(args.language, args.mock_server, fixtures)

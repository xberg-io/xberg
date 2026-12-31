"""Run each exact Rust test once and require one classifier POST to the mock server."""

import argparse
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

ROOT = Path(__file__).resolve().parents[2]
CLASSIFIER_FIXTURE = "/fixtures/api_classify_chunks_owned"


def require_test(target: str, case: str, env: dict[str, str]) -> None:
    result = subprocess.run(
        [
            "cargo",
            "test",
            "--locked",
            "--release",
            "--test",
            target,
            "--",
            "--exact",
            case,
        ],
        cwd=ROOT / "e2e/rust",
        env=env,
        text=True,
        stdout=subprocess.PIPE,
        check=False,
    )
    print(result.stdout, end="", flush=True)
    result.check_returncode()
    passed = re.findall(r"^test (\w+) \.\.\. ok$", result.stdout, re.MULTILINE)
    counts = re.findall(
        r"^test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored;",
        result.stdout,
        re.MULTILINE,
    )
    if passed != [case] or counts != [("1", "0", "0")]:
        raise SystemExit(f"Incorrect test receipts for {case}: {passed!r}, {counts!r}")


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
    loopback = re.fullmatch(rb"MOCK_SERVER_URL=http://127\.0\.0\.1:[1-9][0-9]{0,4}", url_line)
    if not loopback or fixture_line != b"MOCK_SERVERS={}":
        raise SystemExit("Mock server did not report its loopback URL and fixture sentinel")
    return url_line.decode("ascii").removeprefix("MOCK_SERVER_URL=")


def prove_classification(binary: Path) -> None:
    with tempfile.TemporaryDirectory(prefix="xberg-classifier-fixtures-") as temp_dir:
        fixture = ROOT / "fixtures/contract/api_classify_chunks_owned.json"
        shutil.copyfile(fixture, Path(temp_dir, fixture.name))
        with subprocess.Popen([binary, temp_dir], cwd=ROOT, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as server:
            try:
                if server.stdout is None:
                    raise SystemExit("Missing mock server stdout pipe")
                url = read_mock_server_url(server.stdout)
                env = dict(
                    os.environ,
                    MOCK_SERVER_URL=url,
                    CRAWLBERG_ALLOW_PRIVATE_NETWORK="true",
                )
                env["MOCK_SERVER_API_CLASSIFY_CHUNKS_OWNED"] = url + CLASSIFIER_FIXTURE
                require_test("contract_test", "test_api_classify_chunks_owned", env)
                query = urllib.parse.urlencode({"key": f"POST {CLASSIFIER_FIXTURE}/v1/chat/completions"})
                with urllib.request.urlopen(f"{url}/__alef/requests/one?{query}", timeout=10) as response:
                    requests = int(response.read())
                if requests != 1:
                    raise SystemExit(f"Expected 1 classifier POST, received {requests}")
                print(f"classifier_posts={requests}", flush=True)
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
    parser.add_argument("mock_server", type=Path)
    args = parser.parse_args()
    require_test("format_specific_test", "test_format_ogg", dict(os.environ))
    prove_classification(args.mock_server)

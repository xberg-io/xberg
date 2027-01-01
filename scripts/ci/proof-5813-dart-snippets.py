#!/usr/bin/env python3
"""Replay the four pinned Alef-generated Dart examples against native Xberg."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
from urllib.parse import unquote, urlencode, urlparse
from urllib.request import ProxyHandler, build_opener

BASE = "5d0a209c36a6aab294f4ac1b06b49249ef06be59"
SDK = "3.14.5"
PINS = {
    "packages/dart": "a8c2ce31061a3d83ffca5a44c11edfe2824a924a",
    "e2e/dart/pubspec.yaml": "ac4208c574d899c4a4e426c962ca99e5478db08e",
    "e2e/dart/pubspec.lock": "3603eef9a15a49e053d9f9359d92891c5df430f4",
}
MAP = "api_map_url_sitemap"
DOCTOR = "api_doctor_forced_ocr_with_ocr_disabled"
CLASSIFY = "api_classify_chunks_owned"
REDACT = "api_redact_external"
CASES = {
    MAP: (
        "2e4b7154454a5a1d5b8e737fa732366e42625e10", "0401ab3208129729ab4a11de5e955902bc30a9c5",
        b"XbergBridge.mapUrl(",
        b"    stdout.writeln(result.urls);\n",
        "result.urls.length == 2 && result.urls[0].url == 'https://example.com/alpha'"
        " && result.urls[1].url == 'https://example.com/beta'",
    ),
    DOCTOR: (
        "06c77e9bca5740b69decb0c4e5464282a4ed9a87", "c178791c9db8fe8de881c609fb6134fad2d7f598",
        b"XbergBridge.doctor(",
        b"    stdout.writeln(result.checks[0].name);\n",
        "result.checks.isNotEmpty && result.checks[0].name == 'config.ocr'"
        " && result.checks[0].message == 'ocr_mode forces OCR, but OCR is disabled'"
        " && result.checks[0].status.wireValue == 'fail'",
    ),
    CLASSIFY: (
        "6c66f8e155a9c9944fbde229269c0620011cc8d9", "de575472bd78197676736701b46e8fddcb72211b",
        b"XbergBridge.classifyChunksOwned(",
        b"    stdout.writeln(outcome.chunks[0].content);\n",
        "outcome.chunks.length == 1 && outcome.chunks[0].content == 'Hello there.'"
        " && outcome.chunks[0].metadata.classifications.length == 1"
        " && outcome.chunks[0].metadata.classifications[0].label == 'greeting'",
    ),
    REDACT: (
        "b77979fd339d3105cf8cdcf3344746755b925256", "8d05f6c0b392e73fe4ca45c5f66cfde35351122b",
        b"XbergBridge.redactExternal(",
        b"    stdout.writeln(result.content);\n",
        "result.content == '[REDACTED] signed the form.' && result.mimeType == 'text/plain'",
    ),
}


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def git(repo, *args):
    return subprocess.check_output(["git", "-C", str(repo), *args])


def unique_replace(text, before, after, label):
    require(text.count(before) == 1, f"source anchor not unique: {label}")
    return text.replace(before, after, 1)


def loopback(fixture):
    dedicated = os.environ.get(f"MOCK_SERVER_{fixture.upper()}")
    shared = os.environ.get("MOCK_SERVER_URL", "")
    url = dedicated or f"{shared}/fixtures/{fixture}"
    require(
        re.fullmatch(r"http://127\.0\.0\.1:[1-9][0-9]{0,4}(?:/[A-Za-z0-9_/-]+)?", url),
        f"missing or non-loopback fixture endpoint: {fixture}",
    )
    require(1 <= (urlparse(url).port or 0) <= 65535, f"invalid fixture port: {fixture}")
    return url.encode()


def request_count(base, case):
    server = urlparse(base.decode())
    prefix = server.path.rstrip("/")
    paths = [("POST", f"{prefix}/v1/chat/completions")] if case == CLASSIFY else (
        [("GET", prefix), ("GET", f"{prefix}/")] if prefix else [("GET", "/")]
    )
    opener = build_opener(ProxyHandler({}))
    total = 0
    for method, path in paths:
        query = urlencode({"key": f"{method} {path}"})
        with opener.open(f"http://{server.netloc}/__alef/requests/one?{query}", timeout=5) as response:
            count = response.read(32)
        require(re.fullmatch(rb"[0-9]{1,10}", count), "bad mock request counter")
        total += int(count)
    return total


def inspect_sources(repo):
    for path, pin in PINS.items():
        require(git(repo, "rev-parse", f"{BASE}:{path}").decode().strip() == pin, f"source pin mismatch: {path}")
    snippets = {}
    for case, (blob, fixture, call, anchor, _) in CASES.items():
        path = f"docs-site/src/snippets-generated/dart/contract/{case}.md"
        fixture_path = f"fixtures/contract/{case}.json"
        for name, pin in ((path, blob), (fixture_path, fixture)):
            require(git(repo, "rev-parse", f"{BASE}:{name}").decode().strip() == pin, f"blob mismatch: {case}")
            require(git(repo, "show", f"{BASE}:{name}") == (repo / name).read_bytes(), f"checkout differs: {case}")
        content = (repo / path).read_bytes()
        require(content.count(f"\nid: fixture_dart_{case}\n".encode()) == 1, f"fixture ID mismatch: {case}")
        blocks = re.findall(rb'^\x60\x60\x60dart title="Dart"\n(.*?)^\x60\x60\x60[ \t]*$', content, re.M | re.S)
        require(len(blocks) == 1, f"expected one Dart fence: {case}")
        source = blocks[0]
        for marker in (call, anchor, b"config: config", b"import 'package:xberg/xberg.dart';", b"await RustLib.init();"):
            require(source.count(marker) == 1, f"generated route changed: {case}")
        snippets[case] = source
        print(f"proof5813 case={case} source_blob={blob} fixture_blob={fixture} emitted_sha256={hashlib.sha256(source).hexdigest()}", flush=True)
    require(len(snippets) == 4, "expected four distinct emitted snippets")
    return snippets


def setup_package(repo):
    project = repo / "e2e/dart"
    print("proof5813 stage=dart_version start=1", flush=True)
    version = subprocess.run(["dart", "--version"], cwd=project, stdout=subprocess.PIPE,
                             stderr=subprocess.STDOUT, check=False, timeout=30)
    require(version.returncode == 0 and re.search(rb"Dart SDK version: 3\.14\.5(?:\s|$)", version.stdout),
            "Dart SDK pin not satisfied")
    lock = project / "pubspec.lock"
    original_lock = lock.read_bytes()
    print("proof5813 stage=pub_get start=1", flush=True)
    try:
        restored = subprocess.run(["dart", "pub", "get", "--enforce-lockfile"], cwd=project,
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False, timeout=180)
    except subprocess.TimeoutExpired:
        print("proof5813 stage=pub_get timeout=1 lock_unchanged=unknown", flush=True)
        raise SystemExit("locked Dart dependency restore timed out")
    require(restored.returncode == 0 and lock.read_bytes() == original_lock, "locked Dart dependency restore failed")
    config = project / ".dart_tool/package_config.json"
    packages = json.loads(config.read_bytes())["packages"]
    matches = [package for package in packages if package["name"] == "xberg"]
    require(len(matches) == 1 and matches[0]["packageUri"] == "lib/", "xberg package mapping missing")
    uri = urlparse(matches[0]["rootUri"])
    require(uri.scheme in ("", "file") and not uri.netloc, "xberg did not resolve locally")
    package_root = (config.parent / unquote(uri.path)).resolve()
    require(package_root == (repo / "packages/dart").resolve(), "xberg did not resolve to the pinned checkout")
    print(f"proof5813 sdk={SDK} lock_unchanged=1 local_xberg=1 pub_get_exit=0", flush=True)
    return project, config


def execute(snippets, project, config, native):
    env = dict(os.environ, FRB_DART_LOAD_EXTERNAL_LIBRARY_NATIVE_LIB_DIR=str(native.parent),
               CRAWLBERG_ALLOW_PRIVATE_NETWORK="true", NO_PROXY="127.0.0.1,localhost",
               no_proxy="127.0.0.1,localhost", DART_SUPPRESS_ANALYTICS="true")
    results = []
    negatives = 0
    with tempfile.TemporaryDirectory(prefix="proof5813-") as directory:
        for case, source in snippets.items():
            endpoint = int(case in (MAP, CLASSIFY))
            if endpoint:
                original = b"https://example.com/" if case == MAP else b"https://example.com/v1"
                base = loopback(case)
                replacement = base + (b"/v1" if case == CLASSIFY else b"")
                source = unique_replace(source, original, replacement, case)
            _, _, _, anchor, check = CASES[case]
            for negative in ((False, True) if case == REDACT else (False,)):
                label = f"{case}{'-negative' if negative else ''}"
                print(f"proof5813 stage=case_started case={label}", flush=True)
                predicate = check.replace("[REDACTED]", "[EXPECTED-NOT-THIS]", 1) if negative else check
                require(not negative or predicate != check, "negative predicate did not change")
                receipt = f"proof5813_runtime:{label}"
                guard = (
                    f"    if (!({predicate})) {{\n"
                    f"      stderr.writeln('{receipt}:result_mismatch');\n"
                    "      exitCode = 42;\n"
                    "      return;\n"
                    "    }\n"
                    f"    stdout.writeln('{receipt}:result_match');\n"
                ).encode()
                script = Path(directory) / f"{label}.dart"
                script.write_bytes(unique_replace(source, anchor, guard + anchor, label))
                requests_before = request_count(base, case) if endpoint else 0
                try:
                    output = subprocess.run(
                        ["dart", f"--packages={config}", str(script)], cwd=project,
                        env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False, timeout=150,
                    )
                except subprocess.TimeoutExpired:
                    print(f"proof5813 execution={label} timeout=1 qualified=0", flush=True)
                    if not negative:
                        results.append(False)
                    continue
                good = output.stdout.splitlines().count(f"{receipt}:result_match".encode()) == 1
                bad = output.stderr.splitlines().count(f"{receipt}:result_mismatch".encode()) == 1
                requests = request_count(base, case) - requests_before if endpoint else 0
                mock_checked = requests == 1 if case == CLASSIFY else requests >= 1 if case == MAP else True
                qualified = mock_checked and (output.returncode == 42 and bad and not good if negative
                             else output.returncode == 0 and good and not bad)
                print(f"proof5813 execution={label} exit={output.returncode} endpoint_substitutions={endpoint}"
                      f" mock_requests={requests} result_match={int(good)} result_mismatch={int(bad)} qualified={int(qualified)}", flush=True)
                if negative:
                    negatives += qualified
                else:
                    results.append(qualified)
    print(f"proof5813 positives={sum(results)}/4 negative={negatives}/1", flush=True)
    require(len(results) == 4 and all(results) and negatives == 1, "Dart runtime proof incomplete")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=Path.cwd())
    parser.add_argument("--library", type=Path)
    args = parser.parse_args()
    repo = args.repo.resolve()
    snippets = inspect_sources(repo)
    if args.library is None:
        print("proof5813 stage=source_preflight_complete cases=4 runtime=0", flush=True)
        return
    print("proof5813 stage=runtime_entry library_present=1", flush=True)
    library = args.library.resolve(strict=True)
    require(library.name == "libxberg_dart.so" and library.is_file(), "native library missing")
    with library.open("rb") as stream:
        require(stream.read(4) == b"\x7fELF", "expected Linux native library")
        stream.seek(0)
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    print(f"proof5813 native_sha256={digest}", flush=True)
    project, config = setup_package(repo)
    execute(snippets, project, config, library)


if __name__ == "__main__":
    main()

"""wait_npm_packages.sh gates on the wrapper and every platform package at the exact version."""

from __future__ import annotations

import os
import stat
import subprocess
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "wait_npm_packages.sh"
DEPS = '{"@xberg-io/xberg-cli-linux-x64-gnu":"%(v)s","@xberg-io/xberg-cli-linux-x64-musl":"%(v)s"}'

FAKE_NPM = """#!/usr/bin/env bash
spec="$2"; field="${3:-version}"
published="$FAKE_PUBLISHED"
if [ "$field" = optionalDependencies ]; then printf '%s' "$FAKE_DEPS"; exit 0; fi
case " $published " in *" $spec "*) echo "${spec##*@}" ;; *) exit 1 ;; esac
"""


def run(tmp_path: Path, published: list[str], deps: str, version: str = "2.0.0") -> subprocess.CompletedProcess[str]:
    fake = tmp_path / "npm"
    fake.write_text(FAKE_NPM)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
    env = {
        **os.environ,
        "NPM_BIN": str(fake),
        "NPM_WAIT_ATTEMPTS": "2",
        "NPM_WAIT_SECONDS": "0",
        "FAKE_PUBLISHED": " ".join(published),
        "FAKE_DEPS": deps,
    }
    return subprocess.run(["bash", str(SCRIPT), version], env=env, capture_output=True, text=True, check=False)


ALL = [
    "@xberg-io/xberg-cli@2.0.0",
    "@xberg-io/xberg-cli-linux-x64-gnu@2.0.0",
    "@xberg-io/xberg-cli-linux-x64-musl@2.0.0",
]


def test_passes_when_every_package_resolves(tmp_path: Path) -> None:
    result = run(tmp_path, ALL, DEPS % {"v": "2.0.0"})
    assert result.returncode == 0, result.stderr
    assert "linux-x64-musl@2.0.0 resolves" in result.stdout


def test_fails_when_a_platform_package_is_missing(tmp_path: Path) -> None:
    result = run(tmp_path, ALL[:2], DEPS % {"v": "2.0.0"})
    assert result.returncode != 0
    assert "linux-x64-musl@2.0.0 does not resolve" in result.stderr


def test_fails_when_the_wrapper_is_missing(tmp_path: Path) -> None:
    result = run(tmp_path, ALL[1:], DEPS % {"v": "2.0.0"})
    assert result.returncode != 0


def test_fails_when_the_wrapper_lists_no_platform_packages(tmp_path: Path) -> None:
    result = run(tmp_path, ALL[:1], "{}")
    assert result.returncode != 0
    assert "lists no platform packages" in result.stderr


def test_fails_when_a_dependency_is_pinned_to_another_version(tmp_path: Path) -> None:
    result = run(tmp_path, ALL, DEPS % {"v": "1.9.0"})
    assert result.returncode != 0
    assert "pins" in result.stderr

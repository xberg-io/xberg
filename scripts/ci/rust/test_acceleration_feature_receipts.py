"""Require real Cargo library artifacts and link directives for acceleration qualification."""

from __future__ import annotations

import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("qualify-acceleration-feature.sh")
LEGS = (
    ("candle-accelerate", "xberg_candle_ocr", "accelerate", "accelerate"),
    ("candle-mkl", "xberg_candle_ocr", "mkl", "mkl"),
    ("sceptre-ocr-candle-metal", "sceptre", "candle-metal", "metal"),
    ("sceptre-ocr-candle-cuda", "sceptre", "candle-cuda", "cuda"),
)


def artifact(name: str, kind: str, feature: str) -> dict:
    return {
        "reason": "compiler-artifact",
        "target": {"name": name, "kind": [kind], "crate_types": [kind]},
        "features": [feature],
        "filenames": [f"target/debug/deps/lib{name}.rlib"],
    }


def run_receipt(feature: str, entries: list[dict]) -> subprocess.CompletedProcess[str]:
    with tempfile.TemporaryDirectory() as directory:
        stub = Path(directory) / "cargo"
        stub.write_text('#!/bin/sh\nprintf "%s\\n" "$CARGO_STUB_RECEIPT"\n', encoding="utf-8")
        stub.chmod(0o755)
        return subprocess.run(
            ["bash", str(SCRIPT), feature],
            env={
                **os.environ,
                "PATH": f"{directory}{os.pathsep}{os.environ['PATH']}",
                "CARGO_STUB_RECEIPT": "\n".join(map(json.dumps, entries)),
            },
            capture_output=True,
            text=True,
            check=False,
        )


def receipt(feature: str, backend: str, mode: str, candle_mode: str) -> list[dict]:
    return [
        artifact("xberg", "rlib", feature),
        artifact(backend, "lib", mode),
        artifact("candle_core", "lib", candle_mode),
        {
            "reason": "build-script-executed",
            "package_id": "registry+https://github.com/rust-lang/crates.io-index#intel-mkl-src@0.8.1",
            "linked_libs": ["static=mkl_core", "static=mkl_intel_lp64", "static=mkl_intel_thread", "static=iomp5"],
        },
        {"reason": "build-finished", "success": True},
    ]


class AccelerationFeatureReceiptTests(unittest.TestCase):
    def test_exact_library_artifacts_pass_each_leg(self) -> None:
        for leg in LEGS:
            with self.subTest(feature=leg[0]):
                result = run_receipt(leg[0], receipt(*leg))
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertTrue(json.loads(result.stdout)["xberg_rlib"])

    def test_binary_or_metadata_only_is_not_a_library_receipt(self) -> None:
        leg = LEGS[0]
        for kind, filename in (("bin", "target/debug/xberg"), ("rlib", "target/debug/libxberg.rmeta")):
            with self.subTest(kind=kind):
                entries = receipt(*leg)
                entries[0] = artifact("xberg", kind, leg[0])
                entries[0]["filenames"] = [filename]
                result = run_receipt(leg[0], entries)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(json.loads(result.stdout)["xberg_rlib"])

    def test_cargo_success_does_not_replace_backend_engine_or_mkl_evidence(self) -> None:
        leg = LEGS[1]
        for index, key in (
            (1, "backend_rlib"),
            (2, "candle_core_rlib"),
            (3, "mkl_link_directives"),
            (4, "build_finished"),
        ):
            with self.subTest(evidence=key):
                entries = receipt(*leg)
                entries.pop(index)
                result = run_receipt(leg[0], entries)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(json.loads(result.stdout)[key])


    def test_features_and_mkl_libraries_must_come_from_the_expected_records(self) -> None:
        leg = LEGS[1]
        entries = receipt(*leg)
        entries[2]["features"] = ["metal"]
        result = run_receipt(leg[0], entries)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(json.loads(result.stdout)["candle_core_rlib"])

        entries = receipt(*leg)
        link = entries[3]
        libraries = link["linked_libs"]
        link["linked_libs"] = libraries[:-1]
        entries.insert(4, {**link, "linked_libs": libraries[-1:]})
        result = run_receipt(leg[0], entries)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(json.loads(result.stdout)["mkl_link_directives"])

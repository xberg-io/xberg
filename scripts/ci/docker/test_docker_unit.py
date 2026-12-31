"""Unit tests for Docker CI helpers that do not require a Docker daemon."""

from __future__ import annotations

import json
import subprocess
import unittest
from pathlib import Path
from unittest.mock import patch

from scripts.ci.docker.test_docker import (
    CLI_IMAGE_LIMIT_BYTES,
    HEALTHCHECK_COMMAND,
    cli_image_size_is_allowed,
    extraction_failure,
    format_image_size,
    maps_load_jemalloc,
    plugin_health_failure,
)
from scripts.ci.docker.test_docker import (
    TestRunner as DockerTestRunner,
)
from scripts.ci.docker.test_docker import (
    test_nonserver_healthcheck as run_nonserver_healthcheck,
)


class CliImageSizeTests(unittest.TestCase):
    def test_accepts_last_byte_below_limit(self) -> None:
        assert cli_image_size_is_allowed(CLI_IMAGE_LIMIT_BYTES - 1) is True

    def test_rejects_exact_exclusive_limit(self) -> None:
        assert cli_image_size_is_allowed(CLI_IMAGE_LIMIT_BYTES) is False

    def test_rejects_empty_or_unparseable_size(self) -> None:
        assert cli_image_size_is_allowed(0) is False

    def test_reports_exact_bytes_and_mebibytes(self) -> None:
        assert format_image_size(CLI_IMAGE_LIMIT_BYTES) == "250.000000 MiB (262144000 bytes)"


class ExtractionResultTests(unittest.TestCase):
    def test_accepts_the_expected_text_on_stdout_in_any_case(self) -> None:
        assert extraction_failure(0, "NASDAQ & AMEX\n", "", ("Nasdaq",)) is None

    def test_rejects_a_nonzero_exit_even_with_the_expected_text(self) -> None:
        assert extraction_failure(1, "Nasdaq", "boom", ("Nasdaq",)) == "Exit code 1: boom"

    def test_rejects_expected_text_that_only_appears_on_stderr(self) -> None:
        failure = extraction_failure(0, "other words\n", "contract.txt: Permission denied", ("contract",))

        assert failure == "stdout lacks ['contract']: other words"

    def test_rejects_empty_stdout_when_no_text_is_named(self) -> None:
        assert extraction_failure(0, " \n", "a long warning on stderr", ()) == "Nothing on stdout"


class PluginHealthTests(unittest.TestCase):
    def test_accepts_registered_plugins(self) -> None:
        health = '{"status":"healthy","plugins":{"ocr_backends_count":1,"extractors_count":40}}'

        assert plugin_health_failure(health, "full") is None

    def test_rejects_a_response_without_the_plugins_field(self) -> None:
        failure = plugin_health_failure('{"status":"healthy"}', "core")

        assert failure == """Health response lacks the plugin counts in 'plugins': {"status":"healthy"}"""

    def test_rejects_a_full_image_without_ocr_backends(self) -> None:
        health = '{"plugins":{"ocr_backends_count":0,"extractors_count":40}}'

        assert plugin_health_failure(health, "full") == "Full variant: No OCR backends registered"
        assert plugin_health_failure(health, "core") is None

    def test_rejects_an_image_without_extractors(self) -> None:
        health = '{"plugins":{"ocr_backends_count":1,"extractors_count":0}}'

        assert plugin_health_failure(health, "core") == "No document extractors registered"


class CliDockerfileProfileTests(unittest.TestCase):
    def test_preserves_and_uses_release_musl_profile(self) -> None:
        dockerfile = Path("docker/Dockerfile.cli").read_text(encoding="utf-8")

        assert "profile\\.release\\.package\\.xberg-wasm\\]$/,/^$/d" in dockerfile
        assert "cargo build --profile release-musl --package xberg-cli --features all" in dockerfile
        assert "cp target/release-musl/xberg /build/xberg" in dockerfile


class ExternalBrowserTests(unittest.TestCase):
    def test_server_images_compile_the_browser_feature(self) -> None:
        for name in ("Dockerfile.core", "Dockerfile.full"):
            dockerfile = Path("docker", name).read_text(encoding="utf-8")

            assert "--package xberg-cli --features all,ort-dynamic,url-ingestion-browser " in dockerfile


class HealthcheckTests(unittest.TestCase):
    def test_nonserver_probe_reports_command_timeouts_and_keeps_cleanup_id(self) -> None:
        started = subprocess.CompletedProcess([], 0, stdout="container-id\n", stderr="")
        config = subprocess.CompletedProcess(
            [],
            0,
            stdout=json.dumps(
                {"Test": ["CMD", *HEALTHCHECK_COMMAND], "StartPeriod": 60, "Retries": 3, "Interval": 30, "Timeout": 5}
            ),
            stderr="",
        )
        timeout = subprocess.TimeoutExpired("docker", 30)
        cases = (
            ([timeout], []),
            ([started, timeout], ["container-id"]),
            ([started, config, timeout], ["container-id"]),
        )
        for responses, expected_ids in cases:
            runner = DockerTestRunner(image="image", variant="core")
            with (
                patch("subprocess.run", side_effect=[*responses, *[subprocess.CompletedProcess([], 0)] * 2]),
                patch("builtins.print"),
            ):
                run_nonserver_healthcheck(runner)
            assert runner.failed == 1
            assert runner.containers == expected_ids

    def test_nonserver_cleanup_retries_after_timeout_and_continues_on_final_timeout(self) -> None:
        started = subprocess.CompletedProcess([], 0, stdout="container-id\n", stderr="")
        config = subprocess.CompletedProcess(
            [],
            0,
            stdout=json.dumps(
                {"Test": ["CMD", *HEALTHCHECK_COMMAND], "StartPeriod": 60, "Retries": 3, "Interval": 30, "Timeout": 5}
            ),
            stderr="",
        )
        state = subprocess.CompletedProcess([], 0, stdout='{"Running": true, "Health": {"Status": "unhealthy"}}')
        timeout = subprocess.TimeoutExpired("docker", 30)
        runner = DockerTestRunner(image="image", variant="core")
        with (
            patch(
                "subprocess.run",
                side_effect=[started, config, state, timeout, timeout, subprocess.CompletedProcess([], 0)],
            ) as run,
            patch("builtins.print"),
        ):
            run_nonserver_healthcheck(runner)
            runner.containers.append("other-id")
            runner.cleanup()
        assert runner.passed == 1
        assert runner.failed == 1
        assert [call.args[0][-1] for call in run.call_args_list[-3:]] == ["container-id", "container-id", "other-id"]

    def test_server_images_probe_the_health_route(self) -> None:
        for name in ("Dockerfile.core", "Dockerfile.full"):
            dockerfile = Path("docker", name).read_text(encoding="utf-8")

            assert (
                "HEALTHCHECK --interval=30s --timeout=5s --start-period=60s --retries=3 \\\n"
                f"    CMD {json.dumps(HEALTHCHECK_COMMAND)}\n"
            ) in dockerfile
            assert dockerfile.count("\nHEALTHCHECK ") == 1


class JemallocTests(unittest.TestCase):
    def test_detects_mapped_jemalloc(self) -> None:
        maps = "7f00-7f01 r-xp 0 00:00 0 /usr/lib/aarch64-linux-gnu/libjemalloc.so.2\n"
        assert maps_load_jemalloc(maps) is True

    def test_rejects_maps_without_jemalloc(self) -> None:
        maps = "7f00-7f01 r-xp 0 00:00 0 /usr/lib/aarch64-linux-gnu/libc.so.6\n"
        assert maps_load_jemalloc(maps) is False
        assert maps_load_jemalloc("") is False

    def test_glibc_images_preload_jemalloc_instead_of_capping_arenas(self) -> None:
        for name in ("Dockerfile.core", "Dockerfile.full"):
            dockerfile = Path("docker", name).read_text(encoding="utf-8")

            assert "LD_PRELOAD=/usr/local/lib/libjemalloc.so" in dockerfile
            assert "MALLOC_CONF=background_thread:true,dirty_decay_ms:1000,muzzy_decay_ms:0,narenas:4" in dockerfile
            assert "libjemalloc2" in dockerfile
            assert "    MALLOC_ARENA_MAX=2" not in dockerfile


if __name__ == "__main__":
    unittest.main()

"""Unit tests for Docker CI helpers that do not require a Docker daemon."""

from __future__ import annotations

import unittest
from pathlib import Path

from scripts.ci.docker.test_docker import (
    CLI_IMAGE_LIMIT_BYTES,
    cli_image_size_is_allowed,
    format_image_size,
    maps_load_jemalloc,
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


class CliDockerfileProfileTests(unittest.TestCase):
    def test_preserves_and_uses_release_musl_profile(self) -> None:
        dockerfile = Path("docker/Dockerfile.cli").read_text(encoding="utf-8")

        assert "profile\\.release\\.package\\.xberg-wasm\\]$/,/^$/d" in dockerfile
        assert "cargo build --profile release-musl --package xberg-cli --features all" in dockerfile
        assert "cp target/release-musl/xberg /build/xberg" in dockerfile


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

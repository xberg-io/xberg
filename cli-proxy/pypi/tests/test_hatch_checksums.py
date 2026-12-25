"""The release-time digest file must ship in every distribution the hook builds."""

from __future__ import annotations

from pathlib import Path

from hatch_build import CustomBuildHook


def test_should_force_include_the_checksum_file_without_a_wheel_target(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.delenv("XBERG_CLI_TARGET", raising=False)
    checksums = tmp_path / "xberg_cli" / "cli-checksums.json"
    checksums.parent.mkdir()
    checksums.write_text("{}")
    build_data: dict = {}
    hook = CustomBuildHook(
        str(tmp_path),
        config={},
        build_config={},
        metadata=None,
        directory=str(tmp_path / "dist"),
        target_name="sdist",
    )

    hook.initialize("1.0.0", build_data)

    assert build_data == {"force_include": {str(checksums): "xberg_cli/cli-checksums.json"}}

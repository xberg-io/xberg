import json
import re

import pytest
from packaging.requirements import Requirement

from scripts.sync_integration_versions import LAUNCHER_PIN_RE, helm_metadata_errors, mcp_metadata_errors, transform


def chart_metadata(
    *,
    version: str,
    app_version: str | None = None,
    image_version: str | None = None,
    prerelease: str = "false",
) -> str:
    app_version = app_version or version
    image_version = image_version or version
    return f"""\
apiVersion: v2
name: xberg
version: {version}
appVersion: "{app_version}"
annotations:
  artifacthub.io/prerelease: "{prerelease}"
  artifacthub.io/images: |
    - name: xberg
      image: ghcr.io/xberg-io/xberg:{image_version}
    - name: xberg-best
      image: ghcr.io/xberg-io/xberg:{image_version}-best
"""


def test_helm_metadata_accepts_matching_stable_version() -> None:
    assert helm_metadata_errors(chart_metadata(version="1.1.0"), "1.1.0") == []


def test_helm_metadata_accepts_matching_prerelease_version() -> None:
    chart = chart_metadata(version="1.1.0-rc.2", prerelease="true")

    assert helm_metadata_errors(chart, "1.1.0-rc.2") == []


def test_helm_metadata_treats_build_metadata_as_stable() -> None:
    chart = chart_metadata(version="1.1.0+linux.1")

    assert helm_metadata_errors(chart, "1.1.0+linux.1") == []


def test_helm_metadata_reports_every_mismatched_release_field() -> None:
    chart = chart_metadata(
        version="1.0.14",
        app_version="1.0.13",
        image_version="1.0.0-rc.25",
        prerelease="true",
    )

    assert helm_metadata_errors(chart, "1.0.14") == [
        "chart appVersion is 1.0.13, expected 1.0.14",
        "Artifact Hub image tag is 1.0.0-rc.25, expected 1.0.14",
        "Artifact Hub best image tag is 1.0.0-rc.25-best, expected 1.0.14-best",
        "Artifact Hub prerelease is true, expected false",
    ]


def test_helm_metadata_rejects_missing_required_annotation() -> None:
    chart = chart_metadata(version="1.1.0").replace(
        '  artifacthub.io/prerelease: "false"\n',
        "",
    )

    assert helm_metadata_errors(chart, "1.1.0") == [
        "chart is missing artifacthub.io/prerelease",
    ]


def test_helm_metadata_rejects_a_missing_best_image() -> None:
    chart = chart_metadata(version="1.1.0").replace(
        "    - name: xberg-best\n      image: ghcr.io/xberg-io/xberg:1.1.0-best\n",
        "",
    )

    assert helm_metadata_errors(chart, "1.1.0") == [
        "chart is missing artifacthub.io/images xberg-best image",
    ]


def test_helm_sync_renders_both_artifacthub_images(tmp_path, monkeypatch) -> None:  # noqa: ANN001
    import scripts.sync_integration_versions as sync

    chart = tmp_path / "charts/xberg/Chart.yaml"
    chart.parent.mkdir(parents=True)
    chart.write_text(
        chart_metadata(version="1.0.0").replace(
            "    - name: xberg-best\n      image: ghcr.io/xberg-io/xberg:1.0.0-best\n", ""
        )
    )
    monkeypatch.setattr(sync, "ROOT", tmp_path)

    _, updated = transform(sync.HELM_CHART, True, False, "1.2.0", "1.2.0")

    assert helm_metadata_errors(updated, "1.2.0") == []
    assert updated.count("ghcr.io/xberg-io/xberg:1.2.0") == 2
    assert "image: ghcr.io/xberg-io/xberg:1.2.0-best" in updated


def test_helm_metadata_rejects_invalid_expected_semver() -> None:
    assert helm_metadata_errors(chart_metadata(version="release"), "release") == [
        "release version is not valid SemVer: release",
    ]


def test_helm_metadata_rejects_leading_zero_prerelease_number() -> None:
    version = "1.1.0-rc.02"

    assert helm_metadata_errors(chart_metadata(version=version), version) == [
        f"release version is not valid SemVer: {version}",
    ]


def server_json(
    *, version: str = "1.5.0", package_version: str = "1.5.0", identifier: str = "@xberg-io/xberg-cli"
) -> str:
    return json.dumps(
        {
            "name": "io.github.xberg-io/xberg",
            "version": version,
            "packages": [{"registryType": "npm", "identifier": identifier, "version": package_version}],
        }
    )


def proxy_json(*, mcp_name: str | None = "io.github.xberg-io/xberg") -> str:
    data = {"name": "@xberg-io/xberg-cli", "version": "1.5.0"}
    if mcp_name is not None:
        data["mcpName"] = mcp_name
    return json.dumps(data)


def test_mcp_metadata_accepts_consistent_entry() -> None:
    assert mcp_metadata_errors(server_json(), proxy_json()) == []


def test_mcp_metadata_rejects_package_version_drift() -> None:
    assert mcp_metadata_errors(server_json(package_version="1.4.0"), proxy_json()) == [
        "server.json package version 1.4.0 != 1.5.0"
    ]


def test_mcp_metadata_rejects_missing_or_wrong_mcp_name() -> None:
    expected = ["cli-proxy/npm/package.json mcpName is {}, expected io.github.xberg-io/xberg"]
    assert mcp_metadata_errors(server_json(), proxy_json(mcp_name=None)) == [expected[0].format("None")]
    assert mcp_metadata_errors(server_json(), proxy_json(mcp_name="io.github.other/x")) == [
        expected[0].format("io.github.other/x")
    ]


def test_mcp_metadata_rejects_other_package_identifier() -> None:
    assert mcp_metadata_errors(server_json(identifier="xberg"), proxy_json()) == [
        "server.json must list exactly the npm package @xberg-io/xberg-cli"
    ]


def test_server_json_transform_rewrites_version_and_package_version_only() -> None:
    original, updated = transform("server.json", True, False, "1.6.0-rc.1", "1.6.0rc1")
    assert original != updated
    data = json.loads(updated)
    assert data["version"] == "1.6.0-rc.1"
    assert data["packages"][0]["version"] == "1.6.0-rc.1"
    assert data["$schema"] == json.loads(original)["$schema"]


def test_launcher_pin_rewrites_only_the_pinned_version_line() -> None:
    launcher = 'LAUNCHER="${XBERG_LAUNCHER:-auto}"\nPINNED_VERSION="1.4.2"\n'
    assert LAUNCHER_PIN_RE.sub(r"\g<1>1.5.0\g<3>", launcher, count=1) == (
        'LAUNCHER="${XBERG_LAUNCHER:-auto}"\nPINNED_VERSION="1.5.0"\n'
    )


@pytest.mark.parametrize(
    ("pin", "release", "expected"),
    [
        ("xberg>=1.1.3,<2", "2.0.0", "xberg>=2.0.0,<3"),
        ("xberg>=1.1.3, <2.0", "2.0.0", "xberg>=2.0.0,<3"),
        ("xberg>=2.0.0,<2", "2.0.0", "xberg>=2.0.0,<3"),
        ("xberg>=1.1.3", "2.0.0", "xberg>=2.0.0,<3"),
        ("xberg>=1.1.3,<2", "2.0.0rc1", "xberg>=2.0.0rc1,<3"),
    ],
)
def test_python_dependency_sync_writes_a_satisfiable_range(
    tmp_path,  # noqa: ANN001
    monkeypatch,  # noqa: ANN001
    pin: str,
    release: str,
    expected: str,
) -> None:
    import scripts.sync_integration_versions as sync

    manifest = 'dependencies = ["langchain-xberg>=1.0,<2", "{}", "llama-index-core>=0.14.25,<0.15"]\n'
    (tmp_path / "pyproject.toml").write_text(manifest.format(pin), encoding="utf-8")
    monkeypatch.setattr(sync, "ROOT", tmp_path)

    _, updated = transform("pyproject.toml", False, True, release, release)

    assert updated == manifest.format(expected)
    written = re.search(r'"(xberg>=[^"]+)"', updated)
    assert written is not None
    assert Requirement(written.group(1)).specifier.contains(release)


def test_helm_guide_sync_rewrites_every_chart_version(tmp_path, monkeypatch) -> None:  # noqa: ANN001
    import scripts.sync_integration_versions as sync

    guide = """\
helm install xberg oci://ghcr.io/xberg-io/charts/xberg --version {0}
cosign verify \\
  ghcr.io/xberg-io/charts/xberg:{0} \\
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
cosign verify ghcr.io/xberg-io/xberg@<digest>
  --version {0} \\
Pull `ghcr.io/xberg-io/charts/xberg:{0}` with `--version {0}`.
The tag is ghcr.io/xberg-io/charts/xberg:{0}.
"""
    path = tmp_path / sync.HELM_GUIDE
    path.parent.mkdir(parents=True)
    path.write_text(guide.format("1.2.5"), encoding="utf-8")
    monkeypatch.setattr(sync, "ROOT", tmp_path)

    _, updated = transform(sync.HELM_GUIDE, True, False, "2.0.0-rc.1", "2.0.0rc1")

    assert updated == guide.format("2.0.0-rc.1")
    assert sync.HELM_GUIDE in sync.VERSION_TARGETS


def test_skill_doc_sync_rewrites_every_xberg_pin_and_nothing_else(tmp_path, monkeypatch) -> None:  # noqa: ANN001
    import scripts.sync_integration_versions as sync

    document = """\
covers the Xberg {0} `ExtractionConfig` schema
xberg = {{ version = "{0}", features = ["full"] }}
tokio = {{ version = "1", features = ["full"] }}
    <artifactId>xberg</artifactId>
    <version>{0}</version>
currently `{0}`
{{:xberg, "~> {0}"}}
The crate version is `{0}`.
This reference targets Xberg `{0}`.
Changed in 1.1.6: the plugin returns "1.0.0".
"""
    rel = sync.SKILL_DOC_TARGETS[0]
    path = tmp_path / rel
    path.parent.mkdir(parents=True)
    path.write_text(document.format("1.1.0"), encoding="utf-8")
    monkeypatch.setattr(sync, "ROOT", tmp_path)

    _, updated = transform(rel, True, False, "2.0.0", "2.0.0")

    assert updated == document.format("2.0.0")


def test_every_skill_doc_target_holds_a_pin() -> None:
    import scripts.sync_integration_versions as sync

    for rel in sync.SKILL_DOC_TARGETS:
        text = (sync.ROOT / rel).read_text(encoding="utf-8")
        assert any(pattern.search(text) for pattern in sync.SKILL_PIN_PATTERNS), rel


def test_vendored_crate_pins_move_with_a_prerelease() -> None:
    """Cargo refuses `2.0.0-rc.1` for a pin on `2.0.0`, so every pin of the crate has to name it."""
    import tomllib

    import scripts.sync_integration_versions as sync

    _, updated = transform(sync.CORE_MANIFEST, True, False, "9.8.7-rc.6", "9.8.7rc6")

    targets = tomllib.loads(updated)["target"].values()
    pins = [
        target["dependencies"]["xberg-model2vec"]["version"]
        for target in targets
        if "xberg-model2vec" in target["dependencies"]
    ]
    assert pins == ["9.8.7-rc.6", "9.8.7-rc.6"]
    assert updated.count("9.8.7-rc.6") == 2

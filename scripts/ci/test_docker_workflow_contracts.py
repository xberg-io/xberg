"""Contract tests for the image notice gate in the Docker CI and publish workflows.

A text lint over the Dockerfiles cannot prove that a shipped image holds the
current notices. These tests assert that both workflows open the built image
with `verify_image_notices.py` before it can be tested or pushed, that the
matrix covers the cli image, and that editing a notice source triggers the
checks.
"""

from __future__ import annotations

import fnmatch
import re
from pathlib import Path
from typing import TYPE_CHECKING

import yaml

if TYPE_CHECKING:
    from collections.abc import Callable, Sequence

ROOT = Path(__file__).resolve().parents[2]
CI_DOCKER = ROOT / ".github" / "workflows" / "ci-docker.yaml"
PUBLISH_DOCKER = ROOT / ".github" / "workflows" / "publish-docker.yaml"
CI_LINT = ROOT / ".github" / "workflows" / "ci-lint.yaml"
CORE_DOCKERFILE = ROOT / "docker" / "Dockerfile.core"
FULL_DOCKERFILE = ROOT / "docker" / "Dockerfile.full"
VERIFIER = "scripts/ci/docker/verify_image_notices.py"
NOTICE_SOURCES = ("LICENSE", "THIRD_PARTY_LICENSES.md")
NOTICE_COPY = "COPY LICENSE THIRD_PARTY_LICENSES.md /usr/local/share/licenses/xberg/"


def load_workflow(text: str) -> dict[str, object]:
    """Parse workflow text, keeping the unquoted `on:` trigger key intact."""
    workflow = yaml.safe_load(text)
    if "on" not in workflow and True in workflow:
        workflow["on"] = workflow[True]
    return workflow


def push_paths(text: str) -> list[str]:
    """Return the push path filters, failing when the workflow is not path-filtered."""
    triggers = load_workflow(text)["on"]
    assert isinstance(triggers, dict) and "push" in triggers, "workflow has no push trigger"
    return triggers["push"]["paths"]


def named_step(steps: Sequence[dict[str, object]], name: str) -> dict[str, object]:
    """Return the single step with this name."""
    matches = [step for step in steps if step.get("name") == name]
    assert len(matches) == 1, f"expected one {name!r} step, found {len(matches)}"
    return matches[0]


def step_names(steps: Sequence[dict[str, object]]) -> list[str]:
    """Return the step names in order."""
    return [str(step.get("name")) for step in steps]


def assert_ci_docker_verifies_notices(text: str) -> None:
    """The CI matrix must open every final image, cli included, right after its build."""
    job = load_workflow(text)["jobs"]["docker"]
    assert job["strategy"]["matrix"]["variant"] == ["core", "full", "cli"]
    steps = job["steps"]
    names = step_names(steps)
    verifier = named_step(steps, "Verify image notices")
    assert "if" not in verifier, "the notice gate must not exclude the cli image"
    assert VERIFIER in str(verifier.get("run"))
    assert "xberg:${{ matrix.variant }}" in str(verifier.get("run"))
    assert names.index("Verify image notices") == names.index("Build Docker image") + 1


def assert_ci_docker_tests_core_best(text: str) -> None:
    """CI builds the core image's best target and runs its notice gate and best test variant."""
    steps = load_workflow(text)["jobs"]["docker"]["steps"]
    names = step_names(steps)
    build = named_step(steps, "Build Docker image")["with"]
    best = named_step(steps, "Build best Docker image")
    assert best["with"].get("target") == "best"
    assert best["with"]["build-args"] == build["build-args"]
    assert best["with"]["cache-from"] == build["cache-from"]
    verifier = named_step(steps, "Verify best image notices")
    tests = named_step(steps, "Run best image tests")
    assert (
        names.index("Build best Docker image")
        < names.index("Verify best image notices")
        < names.index("Run best image tests")
    )
    for step in (best, verifier, tests):
        assert step.get("if") == "matrix.variant == 'core'", step["name"]
    assert VERIFIER in str(verifier.get("run"))
    assert "--variant ${{ matrix.variant }}-best" in str(tests.get("run"))
    assert "scripts/ci/tessdata/**" in push_paths(text)


def assert_ci_docker_paths_cover_notices(text: str) -> None:
    """Editing a notice source or the gate itself must trigger the image check."""
    paths = push_paths(text)
    for entry in (*NOTICE_SOURCES, "scripts/ci/docker/**", ".github/workflows/ci-docker.yaml"):
        assert entry in paths, f"ci-docker.yaml path filters omit {entry}"


def assert_publish_docker_verifies_before_push(text: str) -> None:
    """A digest must not be pushable while the test image's notices are stale."""
    job = load_workflow(text)["jobs"]["build-docker"]
    steps = job["steps"]
    names = step_names(steps)
    verifier = named_step(steps, "Verify image notices")
    assert names.index("Verify image notices") > names.index("Run Docker tests")
    assert names.index("Verify image notices") < names.index("Build and push by digest")
    assert verifier.get("if") == "${{ steps.gate.outputs.go == 'true' }}"
    assert VERIFIER in str(verifier.get("run"))
    assert "xberg-publish:${{ matrix.variant }}-test" in str(verifier.get("run"))


def assert_every_published_variant_copies_notices(text: str) -> None:
    """Every variant the workflow can push must carry the canonical notice pair."""
    job = load_workflow(text)["jobs"]["build-docker"]
    includes = job["strategy"]["matrix"]["include"]
    assert {entry["variant"] for entry in includes} == {"core", "cli"}
    built = {entry["dockerfile"] for entry in includes}
    built |= {
        step["with"]["file"] for step in job["steps"] if str(step.get("with", {}).get("file", "")).startswith("docker/")
    }
    assert built == {"docker/Dockerfile.core", "docker/Dockerfile.full", "docker/Dockerfile.cli"}, built
    for dockerfile in built:
        assert NOTICE_COPY in (ROOT / dockerfile).read_text(), f"{dockerfile} does not copy both notices"


FULL_STEPS = (
    (
        "go_full",
        "",
        "Build full test image",
        "Run full Docker tests",
        "Verify full image notices",
        "Build and push full by digest",
    ),
    (
        "go_full_best",
        "-best",
        "Build full best test image",
        "Run full best Docker tests",
        "Verify full best image notices",
        "Build and push full best by digest",
    ),
)


def assert_publish_docker_builds_full_beside_core(text: str) -> None:
    """Full must be built in the core leg, tested and notice-checked before its digest is pushed."""
    job = load_workflow(text)["jobs"]["build-docker"]
    assert job["strategy"]["matrix"]["variant"] == ["core", "cli"], "a separate full leg compiles twice"
    steps = job["steps"]
    names = step_names(steps)
    core_build = named_step(steps, "Build test image")["with"]
    for output, suffix, build_name, test_name, verify_name, push_name in FULL_STEPS:
        wanted = (build_name, test_name, verify_name, push_name)
        assert set(wanted) <= set(names), f"missing full steps: {set(wanted) - set(names)}"
        order = [names.index(name) for name in wanted]
        assert order == sorted(order), f"{push_name} runs before its image is checked"
        for name in (build_name, test_name, verify_name):
            assert named_step(steps, name)["if"] == f"${{{{ steps.gate.outputs.{output} == 'true' }}}}", name
        publish_if = f"${{{{ steps.gate.outputs.{output} == 'true' && needs.prepare.outputs.dry_run != 'true' }}}}"
        label = "full best" if suffix else "full"
        for name in (push_name, f"Export {label} digest", f"Upload {label} digest"):
            step_if = named_step(steps, name)["if"]
            assert step_if == publish_if, (
                f"{name} must publish only with its own gate on, never on a dry run: {step_if}"
            )
        image = f"xberg-publish:full{suffix}-test"
        assert f"--variant full{suffix} " in str(named_step(steps, test_name)["run"])
        assert VERIFIER in str(named_step(steps, verify_name)["run"])
        assert image in str(named_step(steps, verify_name)["run"])
        build = named_step(steps, build_name)["with"]
        push = named_step(steps, push_name)["with"]
        for inputs in (build, push):
            assert inputs["file"] == "docker/Dockerfile.full", build_name
            assert inputs["cache-from"] == core_build["cache-from"], "full must reuse the core build's cache"
            assert reusable_cache_args(inputs["build-args"]) == reusable_cache_args(core_build["build-args"])
            assert inputs.get("target") == ("best" if suffix else None), build_name
        assert build["tags"] == image


def dockerfile_stages(text: str) -> dict[str, list[str]]:
    """Return each named stage's instructions, comments dropped and continuations joined."""
    code = "\n".join(line for line in text.splitlines() if not line.lstrip().startswith("#"))
    instructions = [" ".join(line.split()) for line in code.replace("\\\n", " ").splitlines() if line.strip()]
    stages: dict[str, list[str]] = {}
    name = ""
    for instruction in instructions:
        if instruction.startswith("FROM "):
            name = instruction.rsplit(" AS ", 1)[-1]
            stages[name] = []
        if name:
            stages[name].append(instruction)
    return stages


def assert_full_extends_the_core_layers(core_text: str, full_text: str) -> None:
    """Full's runtime must start with every layer of core's, from the same builder stages.

    BuildKit reuses a layer only when the instruction chain above it matches, so one differing
    line makes every later layer of the two images distinct.
    """
    core = dockerfile_stages(core_text)
    full = dockerfile_stages(full_text)
    for stage in ("builder", "tessdata-best"):
        assert core[stage] == full[stage], f"the {stage} stages differ"
    runtime = [line for line in core["runtime"] if not line.startswith("LABEL ")]
    last_layer = max(i for i, line in enumerate(runtime) if line.startswith(("RUN ", "COPY ")))
    shared = runtime[: last_layer + 1]
    mine = [line for line in full["runtime"] if not line.startswith("LABEL ")]
    for position, line in enumerate(shared):
        assert mine[position : position + 1] == [line], f"full's runtime leaves core's at: {line[:80]}"
    assert any(line.startswith("RUN ") for line in mine[len(shared) :]), "full adds no layer of its own"


def assert_publish_docker_verifies_best_before_push(text: str) -> None:
    """The tessdata_best twin is tested and notice-checked before its digest can be pushed."""
    steps = load_workflow(text)["jobs"]["build-docker"]["steps"]
    names = step_names(steps)
    verifier = named_step(steps, "Verify best image notices")
    assert names.index("Run best Docker tests") < names.index("Verify best image notices")
    assert names.index("Verify best image notices") < names.index("Build and push best by digest")
    assert names.index("Upload digest") < names.index("Build best test image"), (
        "best must not hold back the default image"
    )
    assert verifier.get("if") == "${{ matrix.best && steps.gate.outputs.go_best == 'true' }}"
    assert VERIFIER in str(verifier.get("run"))
    assert "xberg-publish:${{ matrix.variant }}-best-test" in str(verifier.get("run"))
    tests = named_step(steps, "Run best Docker tests")
    assert "--variant ${{ matrix.variant }}-best" in str(tests.get("run"))
    default_build = named_step(steps, "Build test image")["with"]
    default_args = reusable_cache_args(default_build["build-args"])
    assert "XBERG_TESSDATA_FAST_LANGS=" in default_build["build-args"]
    for name in ("Build best test image", "Build and push best by digest"):
        build = named_step(steps, name)["with"]
        assert build.get("target") == "best", name
        assert reusable_cache_args(build["build-args"]) == default_args, f"{name} must reuse the default build's cache"
        assert "XBERG_TESSDATA_LANGS=" in build["build-args"], name
        assert build["cache-from"] == default_build["cache-from"], name


def digest_artifacts(workflow: dict[str, object]) -> list[str]:
    """Expand the digest artifact names build-docker uploads for every matrix leg."""
    job = workflow["jobs"]["build-docker"]
    templates = [
        (step["with"]["name"], "matrix.best" in step["if"])
        for step in job["steps"]
        if str(step.get("uses", "")).startswith("actions/upload-artifact")
    ]
    assert len(templates) == 4, templates
    names = set()
    for entry in job["strategy"]["matrix"]["include"]:
        for platform in job["strategy"]["matrix"]["platform"]:
            for template, best in templates:
                if best and not entry["best"]:
                    continue
                names.add(
                    template.replace("${{ matrix.platform.name }}", platform["name"]).replace(
                        "${{ matrix.variant }}", entry["variant"]
                    )
                )
    return sorted(names)


def assert_merge_patterns_select_one_variant(text: str) -> None:
    """Each published manifest must collect exactly its own two platform digests."""
    workflow = load_workflow(text)
    artifacts = digest_artifacts(workflow)
    merge = workflow["jobs"]["merge-docker"]
    pattern = named_step(merge["steps"], "Download digests")["with"]["pattern"]
    variants = [entry["variant"] for entry in merge["strategy"]["matrix"]["include"]]
    assert sorted(variants) == ["cli", "core", "core-best", "full", "full-best"]
    for variant in variants:
        matched = fnmatch.filter(artifacts, pattern.replace("${{ matrix.variant }}", variant))
        assert len(matched) == 2, (variant, matched)
    assert len(artifacts) == 10, artifacts


def assert_ci_lint_paths_cover_notices(text: str) -> None:
    """The workflow that runs these contracts must run when a notice source changes."""
    paths = push_paths(text)
    for entry in NOTICE_SOURCES:
        assert entry in paths, f"ci-lint.yaml path filters omit {entry}"


def remove_step(text: str, name: str) -> str:
    """Delete a step and its indented body, for the negative controls."""
    pattern = rf"(?m)^      - name: {re.escape(name)}\n(?:        .*\n)*"
    return re.sub(pattern, "", text, count=1)


TESSDATA_LANG_ARG = re.compile(r"^XBERG_TESSDATA_(?:FAST_)?LANGS=", re.MULTILINE)


def reusable_cache_args(build_args: str) -> list[str]:
    """Build args that decide which layers a later build can reuse.

    The tessdata language list is deliberately different between the default target (fast models)
    and the best target (best models), so it cannot be part of the cache-identity comparison.
    """
    return [
        line.strip() for line in build_args.splitlines() if line.strip() and not TESSDATA_LANG_ARG.match(line.strip())
    ]


def assert_rejected(check: Callable[[str], None], workflow: str, reason: str) -> None:
    """Fail unless the contract rejects this workflow text."""
    try:
        check(workflow)
    except AssertionError:
        return
    raise AssertionError(f"contract accepted a workflow with {reason}")


def test_ci_docker_runs_the_byte_level_verifier_for_every_variant() -> None:
    assert_ci_docker_verifies_notices(CI_DOCKER.read_text())


def test_ci_docker_builds_and_tests_the_core_best_image() -> None:
    assert_ci_docker_tests_core_best(CI_DOCKER.read_text())


def test_ci_docker_contract_rejects_a_missing_best_test() -> None:
    broken = remove_step(CI_DOCKER.read_text(), "Run best image tests")

    assert_rejected(assert_ci_docker_tests_core_best, broken, "no best image test")


def test_ci_docker_path_filters_cover_the_notice_sources() -> None:
    assert_ci_docker_paths_cover_notices(CI_DOCKER.read_text())


def test_publish_docker_verifies_notice_bytes_before_pushing_a_digest() -> None:
    assert_publish_docker_verifies_before_push(PUBLISH_DOCKER.read_text())


def test_every_published_variant_keeps_the_canonical_notice_copy() -> None:
    assert_every_published_variant_copies_notices(PUBLISH_DOCKER.read_text())


def test_publish_docker_verifies_the_best_image_before_pushing_its_digest() -> None:
    assert_publish_docker_verifies_best_before_push(PUBLISH_DOCKER.read_text())


def test_publish_docker_builds_full_in_the_core_leg() -> None:
    assert_publish_docker_builds_full_beside_core(PUBLISH_DOCKER.read_text())


def test_publish_contract_rejects_a_full_push_without_its_tests() -> None:
    broken = remove_step(PUBLISH_DOCKER.read_text(), "Run full Docker tests")

    assert_rejected(assert_publish_docker_builds_full_beside_core, broken, "no full image test")


def test_full_image_extends_the_core_image_layers() -> None:
    assert_full_extends_the_core_layers(CORE_DOCKERFILE.read_text(), FULL_DOCKERFILE.read_text())


def test_layer_contract_rejects_a_package_added_to_the_shared_install() -> None:
    broken = FULL_DOCKERFILE.read_text().replace("tesseract-ocr-hin \\\n", "tesseract-ocr-hin fontconfig \\\n")
    assert broken != FULL_DOCKERFILE.read_text(), "negative control did not mutate the full image"

    assert_rejected(
        lambda text: assert_full_extends_the_core_layers(CORE_DOCKERFILE.read_text(), text),
        broken,
        "a different shared install layer",
    )


def test_each_manifest_downloads_only_its_own_digests() -> None:
    assert_merge_patterns_select_one_variant(PUBLISH_DOCKER.read_text())


def test_publish_contract_rejects_a_best_image_without_the_verifier() -> None:
    broken = remove_step(PUBLISH_DOCKER.read_text(), "Verify best image notices")

    assert_rejected(assert_publish_docker_verifies_best_before_push, broken, "no best image notice verifier")


def test_publish_contract_rejects_a_best_build_with_a_different_cache_arg() -> None:
    broken = PUBLISH_DOCKER.read_text().replace(
        "CARGO_PROFILE_RELEASE_LTO=${{ matrix.platform.name == 'arm64' && 'thin' || 'fat' }}\n"
        "            XBERG_TESSDATA_LANGS=${{ github.event.inputs.tessdata_best_langs }}\n"
        "          load: true",
        "CARGO_PROFILE_RELEASE_LTO=fat\n"
        "            XBERG_TESSDATA_LANGS=${{ github.event.inputs.tessdata_best_langs }}\n"
        "          load: true",
        1,
    )
    assert broken != PUBLISH_DOCKER.read_text(), "negative control did not mutate the best build"

    assert_rejected(assert_publish_docker_verifies_best_before_push, broken, "a best build with different cache args")


def test_merge_contract_rejects_a_pattern_that_also_matches_best_digests() -> None:
    broken = PUBLISH_DOCKER.read_text().replace(
        "pattern: digest-*-${{ matrix.variant }}", "pattern: digest-*-${{ matrix.variant }}*"
    )

    assert_rejected(assert_merge_patterns_select_one_variant, broken, "an overlapping digest pattern")


def test_ci_lint_path_filters_cover_the_notice_sources() -> None:
    assert_ci_lint_paths_cover_notices(CI_LINT.read_text())


def test_ci_contract_rejects_a_workflow_without_the_verifier() -> None:
    broken = remove_step(CI_DOCKER.read_text(), "Verify image notices")

    assert_rejected(assert_ci_docker_verifies_notices, broken, "no image notice verifier")


def test_publish_contract_rejects_a_workflow_without_the_verifier() -> None:
    broken = remove_step(PUBLISH_DOCKER.read_text(), "Verify image notices")

    assert_rejected(assert_publish_docker_verifies_before_push, broken, "no image notice verifier")


def test_ci_docker_contract_rejects_omitted_notice_sources() -> None:
    broken = CI_DOCKER.read_text().replace('      - "LICENSE"\n', "")

    assert_rejected(assert_ci_docker_paths_cover_notices, broken, "no LICENSE path filter")


if __name__ == "__main__":
    for name, test in list(globals().items()):
        if name.startswith("test_") and callable(test):
            test()

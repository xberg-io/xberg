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
import subprocess
import tempfile
from pathlib import Path
from typing import TYPE_CHECKING

import yaml

if TYPE_CHECKING:
    from collections.abc import Callable, Sequence

ROOT = Path(__file__).resolve().parents[2]
CI_DOCKER = ROOT / ".github" / "workflows" / "ci-docker.yaml"
PUBLISH_DOCKER = ROOT / ".github" / "workflows" / "publish-docker.yaml"
CI_LINT = ROOT / ".github" / "workflows" / "ci-lint.yaml"
PUBLISH_HELM = ROOT / ".github" / "workflows" / "publish-helm.yaml"
CORE_DOCKERFILE = ROOT / "docker" / "Dockerfile.core"
FULL_DOCKERFILE = ROOT / "docker" / "Dockerfile.full"
CLI_DOCKERFILE = ROOT / "docker" / "Dockerfile.cli"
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


def image_inputs() -> set[str]:
    """Return one path per build-context source the images copy; crates count by their manifest."""
    inputs = set()
    for dockerfile in (CORE_DOCKERFILE, FULL_DOCKERFILE, CLI_DOCKERFILE):
        for lines in dockerfile_stages(dockerfile.read_text()).values():
            for line in lines:
                words = line.split()
                if words[0] != "COPY" or any(word.startswith("--from=") for word in words):
                    continue
                for source in (word for word in words[1:-1] if not word.startswith("--")):
                    if source.startswith("crates/"):
                        inputs.add(f"{source.rstrip('/')}/Cargo.toml")
                    else:
                        inputs.add(f"{source}probe" if source.endswith("/") else source)
    return inputs


def assert_ci_docker_paths_cover_image_inputs(text: str) -> None:
    """Editing a file the images copy from the build context must trigger the image build."""
    paths = push_paths(text)
    inputs = image_inputs()
    assert "Cargo.lock" in inputs, "the COPY scan found no lockfile"
    missed = sorted(path for path in inputs if not any(fnmatch.fnmatch(path, pattern) for pattern in paths))
    assert not missed, f"ci-docker.yaml path filters omit {missed}"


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


def assert_image_runs_as_the_shared_identity(text: str) -> None:
    """Every image creates and runs as UID and GID 10001, matching the Helm chart."""
    stages = dockerfile_stages(text)
    instructions = [line for lines in stages.values() for line in lines]
    created = [line for line in instructions if "useradd " in line or "adduser " in line]
    assert len(created) == 1, f"expected one user creation, found {len(created)}"
    assert re.search(r"(useradd|adduser) [^&]*-u 10001 ", created[0]), created[0]
    assert re.search(r"(groupadd|addgroup) [^&]*-g 10001 ", created[0]), created[0]
    users = [line for line in instructions if line.startswith("USER ") and line != "USER root"]
    assert users, "no non-root USER instruction"
    assert set(users) == {"USER 10001:10001"}, users


def assert_musl_build_uses_the_pinned_alpine_release(text: str) -> None:
    """Packages come from the base image's own Alpine release, never from the rolling edge branch."""
    stages = dockerfile_stages(text)
    instructions = [line for lines in stages.values() for line in lines]
    assert any("apk add" in line and "onnxruntime-dev" in line for line in instructions), "no ONNX Runtime install"
    edge = [line for line in instructions if "alpine/edge" in line or "--repository" in line]
    assert not edge, f"packages are taken from outside the pinned release: {edge[0][:120]}"


def assert_smoke_script_uses_the_image_release(text: str) -> None:
    """A newer runtime in the gate would let an artifact that cannot load on stable Alpine pass."""
    assert "alpine/edge" not in text and "--repository" not in text, "packages are taken from outside the image release"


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


def test_floating_tags_move_only_for_the_highest_stable_release() -> None:
    steps = load_workflow(PUBLISH_DOCKER.read_text())["jobs"]["merge-docker"]["steps"]
    names = [step.get("name") for step in steps]
    check = named_step(steps, "Check whether this version moves the floating tags")
    assert check["run"] == "scripts/publish/check-highest-stable.sh"
    assert names.index(check["name"]) < names.index("Extract Docker metadata")
    tags = named_step(steps, "Extract Docker metadata")["with"]["tags"].splitlines()
    floating = [tag for tag in tags if "matrix.extra_tag" in tag]
    assert len(floating) == 1
    assert f"steps.{check['id']}.outputs.highest == 'true'" in floating[0]


def cosign_release(steps: Sequence[dict[str, object]]) -> str:
    """Return the cosign version the job's installer step pins."""
    return named_step(steps, "Install cosign")["with"]["cosign-release"]


def assert_publish_docker_signs_every_manifest_by_digest(text: str) -> None:
    """Each published manifest family is signed by the digest merge-docker recorded, never by tag."""
    jobs = load_workflow(text)["jobs"]
    assert "sign-docker" in jobs, "no image signing job"
    sign = jobs["sign-docker"]
    merge = jobs["merge-docker"]

    def families(job: dict[str, object]) -> list[tuple[str, str, str]]:
        return sorted((e["variant"], e["image"], e["tag_suffix"]) for e in job["strategy"]["matrix"]["include"])

    assert families(sign) == families(merge)
    assert [variant for variant, _, _ in families(sign)] == ["cli", "core", "core-best", "full", "full-best"]
    assert "merge-docker" in sign["needs"]

    record = named_step(merge["steps"], "Record manifest digest")
    assert "{{.Manifest.Digest}}" in record["run"]
    assert "^sha256:[0-9a-f]{64}$" in record["run"]
    upload = named_step(merge["steps"], "Upload manifest digest")["with"]
    download = named_step(sign["steps"], "Download manifest digest")
    assert upload["name"] == download["with"]["name"] == "manifest-digest-${{ matrix.variant }}"
    assert "continue-on-error" not in download

    step = named_step(sign["steps"], "Sign image (cosign keyless)")
    commands = [line.strip() for line in step["run"].splitlines() if line.strip().startswith("cosign sign")]
    assert commands == ['cosign sign "${IMAGE}@${digest}"'], commands
    assert 'digest="$(cat /tmp/manifest-digest/digest)"' in step["run"]
    assert step["env"]["IMAGE"] == "${{ matrix.image }}"
    assert step["env"]["COSIGN_YES"] == "true"

    helm_steps = load_workflow(PUBLISH_HELM.read_text())["jobs"]
    helm_releases = [
        cosign_release(job["steps"])
        for job in helm_steps.values()
        if "Install cosign" in step_names(job.get("steps", []))
    ]
    assert helm_releases == [cosign_release(sign["steps"])]


def assert_only_signing_jobs_mint_oidc_tokens(text: str) -> None:
    """`id-token: write` is granted to the image signing job and the chart publish call alone."""
    workflow = load_workflow(text)
    assert "id-token" not in workflow["permissions"]
    holders = sorted(
        name for name, job in workflow["jobs"].items() if job.get("permissions", {}).get("id-token") == "write"
    )
    assert holders == ["publish-helm", "sign-docker"], holders


def test_publish_docker_signs_every_manifest_by_digest() -> None:
    assert_publish_docker_signs_every_manifest_by_digest(PUBLISH_DOCKER.read_text())


def test_publish_docker_grants_oidc_to_the_signing_jobs_only() -> None:
    assert_only_signing_jobs_mint_oidc_tokens(PUBLISH_DOCKER.read_text())


def test_signing_contract_rejects_a_removed_sign_step() -> None:
    broken = remove_step(PUBLISH_DOCKER.read_text(), "Sign image (cosign keyless)")
    assert broken != PUBLISH_DOCKER.read_text(), "negative control did not remove the sign step"

    assert_rejected(assert_publish_docker_signs_every_manifest_by_digest, broken, "no sign step")


def test_signing_contract_rejects_a_tag_keyed_signature() -> None:
    broken = PUBLISH_DOCKER.read_text().replace('cosign sign "${IMAGE}@${digest}"', 'cosign sign "${IMAGE}:${TAG}"')
    assert broken != PUBLISH_DOCKER.read_text(), "negative control did not mutate the sign command"

    assert_rejected(assert_publish_docker_signs_every_manifest_by_digest, broken, "a tag-keyed signature")


def test_signing_contract_rejects_a_missing_matrix_entry() -> None:
    entry = '          - { variant: cli, image: ghcr.io/xberg-io/xberg-cli, tag_suffix: "" }\n'
    broken = PUBLISH_DOCKER.read_text().replace(entry, "")
    assert broken != PUBLISH_DOCKER.read_text(), "negative control did not remove the cli entry"

    assert_rejected(assert_publish_docker_signs_every_manifest_by_digest, broken, "no cli signature")


def assert_ci_lint_paths_cover_notices(text: str) -> None:
    """The workflow that runs these contracts must run when a notice source changes."""
    paths = push_paths(text)
    for entry in NOTICE_SOURCES:
        assert entry in paths, f"ci-lint.yaml path filters omit {entry}"


def assert_ci_lint_paths_cover_image_definitions(text: str) -> None:
    """These contracts read the Dockerfiles, so a change to one must run the workflow that runs them."""
    paths = push_paths(text)
    definitions = [".dockerignore", *(path.relative_to(ROOT).as_posix() for path in (ROOT / "docker").iterdir())]
    missed = sorted(path for path in definitions if not any(fnmatch.fnmatch(path, pattern) for pattern in paths))
    assert not missed, f"ci-lint.yaml path filters miss {missed}"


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


def test_ci_docker_path_filters_cover_what_the_images_copy() -> None:
    assert_ci_docker_paths_cover_image_inputs(CI_DOCKER.read_text())


def test_ci_docker_contract_rejects_an_omitted_image_input() -> None:
    broken = CI_DOCKER.read_text().replace('      - "scripts/ci/verify_no_gpl_codecs.py"\n', "")
    assert broken != CI_DOCKER.read_text(), "negative control did not remove the path filter"

    assert_rejected(assert_ci_docker_paths_cover_image_inputs, broken, "no codec verifier path filter")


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


def test_every_image_runs_as_the_shared_identity() -> None:
    for dockerfile in (CORE_DOCKERFILE, FULL_DOCKERFILE, CLI_DOCKERFILE):
        assert_image_runs_as_the_shared_identity(dockerfile.read_text())


def test_identity_contract_rejects_an_unpinned_system_user() -> None:
    broken = CORE_DOCKERFILE.read_text().replace("useradd -u 10001 ", "useradd -r ")
    assert broken != CORE_DOCKERFILE.read_text(), "negative control did not mutate the core image"

    assert_rejected(assert_image_runs_as_the_shared_identity, broken, "an unpinned system user")


MUSL_DOCKERFILES = tuple(
    ROOT / "docker" / f"Dockerfile.musl-{name}" for name in ("build", "ffi", "node", "python", "rustler")
)


def test_musl_builds_use_the_pinned_alpine_release() -> None:
    assert sorted(ROOT.glob("docker/Dockerfile.musl-*")) == sorted(MUSL_DOCKERFILES)
    for dockerfile in MUSL_DOCKERFILES:
        assert_musl_build_uses_the_pinned_alpine_release(dockerfile.read_text())


def test_musl_contract_rejects_a_rolling_repository() -> None:
    original = MUSL_DOCKERFILES[0].read_text()
    broken = original.replace(
        "onnxruntime-dev\n",
        "onnxruntime-dev --repository=https://dl-cdn.alpinelinux.org/alpine/edge/community\n",
    )
    assert broken != original, "negative control did not mutate the musl build"

    assert_rejected(assert_musl_build_uses_the_pinned_alpine_release, broken, "a rolling package repository")


def test_smoke_containers_use_their_own_alpine_release() -> None:
    scripts = [path for path in sorted(ROOT.glob("scripts/ci/smoke*.sh")) if "apk add" in path.read_text()]
    assert {path.name for path in scripts} >= {
        "smoke-test-ffi.sh",
        "smoke-test-musl-elixir-nif.sh",
        "smoke-test-musl-java-ffi.sh",
        "smoke-test-musl-node-binding.sh",
    }
    for script in scripts:
        assert_smoke_script_uses_the_image_release(script.read_text())


def test_smoke_contract_rejects_a_rolling_repository() -> None:
    original = (ROOT / "scripts" / "ci" / "smoke-test-ffi.sh").read_text()
    broken = original.replace(
        "libstdc++ >/dev/null",
        "libstdc++ --repository=https://dl-cdn.alpinelinux.org/alpine/edge/main >/dev/null",
    )
    assert broken != original, "negative control did not mutate the smoke script"

    assert_rejected(assert_smoke_script_uses_the_image_release, broken, "a rolling package repository")


def run_musl_launcher_through_a_symlink(dockerfile: str) -> tuple[str, str]:
    """Render the launcher the musl build writes and run it through a symlink in another directory.

    Returns the binary path the launcher handed to the loader and the one it must hand over.
    """
    match = re.search(r"printf '(#!/bin/sh.*?)' \\\n", dockerfile)
    assert match, "the musl build no longer writes its launcher with printf"
    interpreter = "ld-musl-test.so.1"
    with tempfile.TemporaryDirectory() as tmp:
        stage = Path(tmp).resolve() / "stage"
        links = Path(tmp).resolve() / "links"
        (stage / "lib").mkdir(parents=True)
        links.mkdir()
        rendered = subprocess.run(
            ["/bin/sh", "-c", 'printf "$1" "$2"', "sh", match[1], interpreter],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
        loader = stage / "lib" / interpreter
        loader.write_text('#!/bin/sh\nprintf "%s" "$3"\n')
        launcher = stage / "xberg"
        launcher.write_text(rendered)
        loader.chmod(0o755)
        launcher.chmod(0o755)
        (links / "xberg").symlink_to(launcher)
        result = subprocess.run([str(links / "xberg")], check=False, capture_output=True, text=True)
        assert result.returncode == 0, result.stderr
        return result.stdout, str(stage / "xberg.bin")


def test_musl_launcher_finds_its_bundle_through_a_symlink() -> None:
    actual, expected = run_musl_launcher_through_a_symlink((ROOT / "docker" / "Dockerfile.musl-build").read_text())

    assert actual == expected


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


def test_ci_lint_path_filters_cover_the_image_definitions() -> None:
    assert_ci_lint_paths_cover_image_definitions(CI_LINT.read_text())


def test_ci_lint_contract_rejects_omitted_image_definitions() -> None:
    for entry in ('      - "docker/**"\n', '      - ".dockerignore"\n'):
        broken = CI_LINT.read_text().replace(entry, "")
        assert broken != CI_LINT.read_text(), f"negative control did not remove {entry.strip()}"

        assert_rejected(assert_ci_lint_paths_cover_image_definitions, broken, f"no {entry.strip()} path filter")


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

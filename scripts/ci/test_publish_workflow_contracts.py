import ast
import copy
import importlib.util
import itertools
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import textwrap
import tomllib
import xml.etree.ElementTree as ET
import zipfile
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from pathlib import Path

import yaml
from test_macos_deployment_target import macos_floor
from zigbuild_release_contracts import assert_zigbuild_negative_controls, validate_zigbuild_workflow

WORKFLOW = Path(__file__).parents[2] / ".github" / "workflows" / "publish.yaml"
GO_SETUP = Path(__file__).parents[2] / "packages" / "go" / "cmd" / "setup" / "main.go"
GO_RELEASE_SCRIPT = Path(__file__).parent / "package-go-release.sh"
GO_MUSL_RELEASE_SCRIPT = Path(__file__).parent / "package-go-musl-release.sh"
PREPARE_SWIFT_WORKFLOW = WORKFLOW.parent / "prepare-swift-release.yaml"
DOCKER_WORKFLOW = Path(__file__).parents[2] / ".github" / "workflows" / "publish-docker.yaml"
PUBDEV_WORKFLOW = Path(__file__).parents[2] / ".github" / "workflows" / "publish-pubdev.yaml"
CI_WORKFLOW = Path(__file__).parents[2] / ".github" / "workflows" / "ci-lint.yaml"
RUST_UNIT_SCRIPT = Path(__file__).parent / "rust" / "run-unit-tests.sh"
CRATE_PACKAGES_SCRIPT = Path(__file__).parent / "rust" / "verify-crate-packages.py"
PHP_ABI_SCRIPT = Path(__file__).parent / "verify-php-linux-abi.sh"
PHP_STAGE_SCRIPT = Path(__file__).parent / "stage-php-linux-ort.sh"
PUBLISHER_BOT = "xberg-dev-publisher[bot]"
ANDROID_NOTICE_GATE = "Inject canonical notices into the release AAR"

# The CLI release asset set, in `prepare`'s emission order. Xberg ships eight archives: five
# bundled tarballs (one macOS, gnu/musl per arch), the Windows zip and two static binstall
# tarballs. Intel macOS is not shipped.
CLI_RELEASE_ASSETS = (
    "xberg-cli-aarch64-apple-darwin.tar.gz",
    "xberg-cli-aarch64-unknown-linux-gnu.tar.gz",
    "xberg-cli-x86_64-unknown-linux-gnu.tar.gz",
    "xberg-cli-aarch64-unknown-linux-musl.tar.gz",
    "xberg-cli-x86_64-unknown-linux-musl.tar.gz",
    "xberg-cli-x86_64-pc-windows-msvc.zip",
    "xberg-cli-binstall-aarch64-unknown-linux-musl.tar.gz",
    "xberg-cli-binstall-x86_64-unknown-linux-musl.tar.gz",
)


def job_block(workflow: str, job: str) -> str:
    match = re.search(rf"(?ms)^  {re.escape(job)}:\n(.*?)(?=^  [a-zA-Z0-9_-]+:\n|\Z)", workflow)
    if match is None:
        raise AssertionError(f"publish workflow has no {job!r} job")
    return match.group(1)


def job_if_expression(block: str) -> str:
    lines = block.splitlines()
    for index, line in enumerate(lines):
        if line == "    if: >-":
            expression_lines = []
            for continuation in lines[index + 1 :]:
                if not continuation.startswith("      "):
                    break
                expression_lines.append(continuation.strip())
            expression = " ".join(expression_lines)
            assert expression.startswith("${{") and expression.endswith("}}")
            return expression.removeprefix("${{").removesuffix("}}").strip()
    raise AssertionError("job has no folded if expression")


def attribute_value(node: ast.Attribute, context: dict[str, object]) -> object:
    parts: list[str] = []
    current: ast.expr = node
    while isinstance(current, ast.Attribute):
        parts.append(current.attr)
        current = current.value
    if not isinstance(current, ast.Name):
        raise AssertionError(f"unsupported condition attribute: {ast.dump(node)}")
    parts.append(current.id)

    value: object = context
    for part in reversed(parts):
        assert isinstance(value, dict) and part in value, part
        value = value[part]
    return value


def evaluate_expression(expression: str, context: dict[str, object]) -> object:
    translated = expression.replace("||", "or").replace("&&", "and").replace("startsWith", "starts_with")
    translated = re.sub(r"!(?!=)", "not ", translated).strip()
    translated = re.sub(r"\.[a-zA-Z_][a-zA-Z0-9_-]*", lambda match: match[0].replace("-", "_"), translated)

    def evaluate(node: ast.expr) -> object:
        if isinstance(node, ast.BoolOp):
            result = evaluate(node.values[0])
            for value in node.values[1:]:
                if (isinstance(node.op, ast.Or) and not result) or (isinstance(node.op, ast.And) and result):
                    result = evaluate(value)
            return result
        if isinstance(node, ast.UnaryOp) and isinstance(node.op, ast.Not):
            return not evaluate(node.operand)
        if isinstance(node, ast.Compare) and len(node.ops) == len(node.comparators) == 1:
            left = evaluate(node.left)
            right = evaluate(node.comparators[0])
            if isinstance(node.ops[0], ast.NotEq):
                return left != right
            if isinstance(node.ops[0], ast.Eq):
                return left == right
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id == "starts_with":
            assert len(node.args) == 2 and not node.keywords
            return str(evaluate(node.args[0])).startswith(str(evaluate(node.args[1])))
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id == "cancelled":
            assert not node.args and not node.keywords
            return context["cancelled"]
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id == "always":
            assert not node.args and not node.keywords
            return True
        if isinstance(node, ast.Attribute):
            return attribute_value(node, context)
        if isinstance(node, ast.Constant) and isinstance(node.value, (str, bool)):
            return node.value
        if isinstance(node, ast.Name) and node.id in ("true", "false"):
            return node.id == "true"
        raise AssertionError(f"unsupported condition syntax: {ast.dump(node)}")

    parsed = ast.parse(translated, mode="eval")
    return evaluate(parsed.body)


def evaluate_condition(expression: str, context: dict[str, object]) -> bool:
    return bool(evaluate_expression(expression, context))


def gate_passes(job: str, context: dict[str, object]) -> bool:
    """Evaluate a job's leading require-job-results step the way the action does.

    The step's `succeeded` / `succeeded-or-skipped` entries may be expressions that render a job
    name or ''. A gate that names no job at all is rejected by the action, so it fails here too.
    """
    [step, *_] = yaml.safe_load(WORKFLOW.read_text())["jobs"][job]["steps"]
    assert step.get("uses") == "xberg-io/actions/require-job-results@v1", f"{job} has no leading gate"
    assert step["with"]["needs"] == "${{ toJSON(needs) }}"
    needs = context["needs"]
    assert isinstance(needs, dict)
    named = 0
    for key, accepted in (("succeeded", {"success"}), ("succeeded-or-skipped", {"success", "skipped"})):
        for entry in re.split(r"[\n,]", step["with"].get(key, "")):
            entry = entry.strip()
            if entry.startswith("${{"):
                entry = str(evaluate_expression(entry.removeprefix("${{").removesuffix("}}").strip(), context))
            if not entry:
                continue
            named += 1
            if needs[entry.replace("-", "_")]["result"] not in accepted:
                return False
    return named > 0


def github_context(event_name: str, tag: str, actor: str, triggering_actor: str) -> dict[str, object]:
    return {
        "inputs": {"plugins_only": False},
        "github": {
            "event_name": event_name,
            "actor": actor,
            "triggering_actor": triggering_actor,
            "event": {"release": {"tag_name": tag}},
        },
    }


def step_script(block: str, step: str) -> str:
    marker = f"      - name: {step}\n"
    step_start = block.find(marker)
    if step_start < 0:
        raise AssertionError(f"job has no shell step named {step!r}")
    run_marker = "        run: |\n"
    script_start = block.find(run_marker, step_start)
    if script_start < 0:
        raise AssertionError(f"step {step!r} has no run block")
    script_start += len(run_marker)
    script_end = block.find("        shell: bash", script_start)
    if script_end < 0:
        raise AssertionError(f"step {step!r} has no bash shell declaration")
    script = textwrap.dedent(block[script_start:script_end])
    return re.sub(r"(?m)^(\s*)sleep \$\(\(attempt \* 3\)\)$", r"\1:", script)


def run(command: list[str], cwd: Path, env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(command, cwd=cwd, env=env, text=True, capture_output=True, check=False)


def git(cwd: Path, *args: str) -> subprocess.CompletedProcess[str]:
    result = run(["git", *args], cwd)
    assert result.returncode == 0, result.stderr
    return result


def create_tap_repositories(root: Path) -> tuple[Path, Path, Path]:
    origin = root / "tap.git"
    seed = root / "seed"
    runner = root / "runner"
    competitor = root / "competitor"

    git(root, "init", "--bare", "--initial-branch=main", str(origin))
    git(root, "init", "--initial-branch=main", str(seed))
    (seed / "Formula").mkdir()
    (seed / "Formula" / "xberg.rb").write_text("version 1.0.0\n")
    git(seed, "add", "Formula/xberg.rb")
    git(
        seed,
        "-c",
        "user.name=seed",
        "-c",
        "user.email=seed@example.com",
        "commit",
        "-m",
        "seed",
    )
    git(seed, "remote", "add", "origin", str(origin))
    git(seed, "push", "-u", "origin", "main")
    git(root, "clone", str(origin), str(runner))
    git(root, "clone", str(origin), str(competitor))
    return origin, runner, competitor


def run_homebrew_push_script(
    job: str,
    runner: Path,
    env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[str]:
    step = "Commit and push to tap" if job == "publish-homebrew-formula" else "Commit and push bottle DSL"
    script = step_script(job_block(WORKFLOW.read_text(), job), step)
    env = {**(os.environ if env is None else env), "RELEASE_VERSION": "1.1.0"}
    return run(["bash", "-euo", "pipefail", "-c", script], runner, env)


def test_release_event_guards_cover_initial_actor_and_tag_policy() -> None:
    publish_prepare = job_block(WORKFLOW.read_text(), "prepare")
    publish_expression = job_if_expression(publish_prepare)
    assert publish_expression == (
        "!inputs.plugins-only && (github.event_name != 'release' || (startsWith(github.event.release.tag_name, 'v') "
        "&& github.actor != 'xberg-dev-publisher[bot]'))"
    )

    cases = (
        ("workflow_dispatch", "", PUBLISHER_BOT, PUBLISHER_BOT, True),
        ("repository_dispatch", "", PUBLISHER_BOT, PUBLISHER_BOT, True),
        ("release", "v1.1.0", "Goldziher", "Goldziher", True),
        ("release", "benchmark-run-123", "Goldziher", "Goldziher", False),
        ("release", "v1.1.0", PUBLISHER_BOT, PUBLISHER_BOT, False),
        # A human rerun changes triggering_actor, not the actor that originated the event. ~keep
        ("release", "v1.1.0", PUBLISHER_BOT, "Goldziher", False),
    )
    for event_name, tag, actor, triggering_actor, expected in cases:
        context = github_context(event_name, tag, actor, triggering_actor)
        assert evaluate_condition(publish_expression, context) is expected

    docker_prepare = job_block(DOCKER_WORKFLOW.read_text(), "prepare")
    docker_expression = job_if_expression(docker_prepare)
    assert docker_expression == ("github.event_name != 'release' || startsWith(github.event.release.tag_name, 'v')")
    docker_cases = (
        ("workflow_dispatch", "", True),
        ("repository_dispatch", "", True),
        ("release", "v1.1.0", True),
        ("release", "benchmark-run-123", False),
    )
    for event_name, tag, expected in docker_cases:
        context = github_context(event_name, tag, PUBLISHER_BOT, PUBLISHER_BOT)
        assert evaluate_condition(docker_expression, context) is expected

    dispatch = github_context("workflow_dispatch", "", PUBLISHER_BOT, PUBLISHER_BOT)
    assert not evaluate_condition(publish_expression.replace("||", "&&", 1), dispatch)
    assert not evaluate_condition(docker_expression.replace("||", "&&", 1), dispatch)


def test_plugin_only_dispatch_skips_every_core_release_job() -> None:
    workflow = WORKFLOW.read_text().split("\njobs:\n", 1)[1]
    jobs = re.findall(r"(?m)^  ([a-zA-Z0-9_-]+):$", workflow)
    core_jobs = [job for job in jobs if job not in ("dispatch-plugin-npm", "dispatch-plugin-hermes")]
    assert len(core_jobs) == 84
    for job in core_jobs:
        expression = job_if_expression(job_block(workflow, job))
        assert expression.startswith("!inputs.plugins-only && ("), job
    prepare_expression = job_if_expression(job_block(workflow, "prepare"))
    assert evaluate_condition(prepare_expression, {"inputs": {"plugins_only": True}}) is False


def test_node_sha_dry_run_builds_and_packs_without_publishing() -> None:
    workflow = WORKFLOW.read_text()
    matrices = ("node-bindings", "node-bindings-musl", "node-bindings-manylinux")
    jobs = {name: job_block(workflow, name) for name in (*matrices, "publish-node")}
    outputs = {"dry_run": "true", "is_tag": "false", "release_node": "true", "force_republish": "false"}
    context = {
        "inputs": {"plugins_only": False},
        "cancelled": False,
        "needs": {
            "prepare": {"result": "success", "outputs": outputs},
            "check_npm": {"result": "skipped", "outputs": {"node_exists": ""}},
            "publish_crates": {"result": "skipped"},
            "validate_versions": {"result": "success"},
            **{name.replace("-", "_"): {"result": "success"} for name in matrices},
        },
    }
    for name, block in jobs.items():
        condition = job_if_expression(block)
        assert "cancelled()" in condition and evaluate_condition(condition, context), name
    # A failed build leg must fail the publish job by name rather than skip it silently.
    assert gate_passes("publish-node", context)
    for name in matrices:
        for result in ("failure", "skipped", "cancelled"):
            context["needs"][name.replace("-", "_")]["result"] = result
            assert evaluate_condition(job_if_expression(jobs["publish-node"]), context), (name, result)
            assert not gate_passes("publish-node", context), (name, result)
        context["needs"][name.replace("-", "_")]["result"] = "success"
    publish = jobs["publish-node"]
    steps = re.findall(r"(?m)^      - name: (.+)\n        if: \$\{\{ (.+) \}\}$", publish)
    publish_steps = {name: expression for name, expression in steps if name.startswith("Publish ")}
    assert set(publish_steps) == {"Publish platform sub-packages", "Publish main @xberg-io/xberg package"}
    assert publish.count("uses: xberg-io/actions/publish-npm@v1") == len(publish_steps)
    assert all(not evaluate_condition(expression, context) for expression in publish_steps.values())
    assert evaluate_condition(dict(steps)["Verify and archive local npm packages"], context)
    outputs["dry_run"] = "false"
    assert all(not evaluate_condition(job_if_expression(block), context) for block in jobs.values())
    outputs["is_tag"] = "true"
    context["needs"]["check_npm"]["result"] = "success"
    context["needs"]["publish_crates"]["result"] = "success"
    assert all(evaluate_condition(job_if_expression(block), context) for block in jobs.values())
    # npm consumes nothing from crates.io, so a crates.io failure must not hold it back.
    assert "publish-crates" not in publish[: publish.index("    runs-on:")]
    tools = publish.split("- name: Checkout Node dry-run verification tools", 1)[1].split("- name:", 1)[0]
    assert "ref: ${{ github.sha }}" in tools
    assert "path: .release-tools" in tools
    assert ".github/workflows/publish.yaml" in tools
    assert "python3 .release-tools/scripts/ci/verify-node-dry-run.py" in publish
    context["needs"]["check_npm"]["outputs"]["node_exists"] = "true"
    assert all(not evaluate_condition(job_if_expression(block), context) for block in jobs.values())


def test_npm_integrations_require_an_available_core_version() -> None:
    block = job_block(WORKFLOW.read_text(), "publish-integrations-npm")
    expression = job_if_expression(block)
    for node_result, node_exists, dry_run, expected in (
        ("skipped", "false", "false", False),
        ("skipped", "true", "false", True),
        ("success", "false", "false", True),
        ("failure", "true", "false", False),
        ("cancelled", "true", "false", False),
        ("skipped", "false", "true", True),
    ):
        context = {
            "inputs": {"plugins_only": False},
            "cancelled": False,
            "needs": {
                "prepare": {
                    "result": "success",
                    "outputs": {"dry_run": dry_run, "release_node": "true", "is_tag": "true"},
                },
                "check_npm": {"result": "success", "outputs": {"node_exists": node_exists}},
                "publish_node": {"result": node_result},
                "publish_crates": {"result": "success"},
                "validate_versions": {"result": "success"},
            },
        }
        assert evaluate_condition(expression, context) is expected, (node_result, node_exists, dry_run)

    assert "check-npm" in re.search(r"(?m)^    needs: \[(.+)\]$", block)[1].split(", ")


def test_python_wheels_build_from_sha_in_dry_run_only() -> None:
    workflow = WORKFLOW.read_text()
    for dry_run, tag, registry, exists, force, expected in (
        ("true", "false", "skipped", "", "false", True),
        ("true", "true", "success", "true", "false", True),
        ("false", "false", "skipped", "", "false", False),
        ("false", "true", "skipped", "", "false", False),
        ("false", "true", "failure", "", "false", False),
        ("false", "true", "success", "false", "false", True),
        ("false", "true", "success", "true", "false", False),
        ("false", "true", "success", "true", "true", True),
    ):
        context = {
            "inputs": {"plugins_only": False},
            "cancelled": False,
            "needs": {
                "prepare": {
                    "result": "success",
                    "outputs": {
                        "dry_run": dry_run,
                        "is_tag": tag,
                        "release_python": "true",
                        "force_republish": force,
                    },
                },
                "check_pypi": {"result": registry, "outputs": {"exists": exists}},
                "publish_crates": {"result": "success"},
                "python_wheels": {"result": "success"},
                "python_wheels_musl": {"result": "success"},
                "python_sdist": {"result": "success"},
            },
        }
        for job in ("python-wheels", "python-wheels-musl"):
            expression = job_if_expression(job_block(workflow, job))
            # Actions implicitly requires success of all needs unless a status function appears.
            dependencies_ok = "cancelled()" in expression or registry == "success"
            assert (dependencies_ok and evaluate_condition(expression, context)) is expected, (
                job,
                dry_run,
                tag,
                registry,
            )
        if tag == "false":
            publish = job_if_expression(job_block(workflow, "publish-pypi"))
            assert not evaluate_condition(publish, context)


def test_android_dry_run_and_live_release_gates() -> None:
    workflow = WORKFLOW.read_text()
    native = job_if_expression(job_block(workflow, "kotlin-android-natives"))
    publish = job_if_expression(job_block(workflow, "publish-kotlin-android"))
    check = job_if_expression(job_block(workflow, "check-maven"))
    assert "release_kotlin_android: ${{ steps.meta.outputs.release_kotlin_android }}" in job_block(workflow, "prepare")
    outputs = {"release_kotlin_android": "true", "release_kotlin": "false", "release_java": "false"}
    needs = {
        "prepare": {"result": "success", "outputs": outputs},
        "check_maven": {"result": "skipped", "outputs": {"kotlin_exists": ""}},
        "publish_crates": {"result": "skipped"},
        "validate_versions": {"result": "success"},
        "kotlin_android_natives": {"result": "success"},
    }
    context = {"inputs": {"plugins_only": False}, "cancelled": False, "needs": needs}
    for dry, tag, registry, exists, force, expected in (
        ("true", "false", "skipped", "", "false", True),
        ("true", "true", "success", "true", "false", True),
        ("false", "false", "skipped", "", "false", False),
        ("false", "true", "skipped", "", "true", False),
        ("false", "true", "failure", "", "true", False),
        ("false", "true", "success", "false", "false", True),
        ("false", "true", "success", "true", "false", False),
        ("false", "true", "success", "true", "true", True),
    ):
        outputs.update(dry_run=dry, is_tag=tag, force_republish=force)
        needs["check_maven"] = {"result": registry, "outputs": {"kotlin_exists": exists}}
        assert evaluate_condition(check, context) is (tag == "true" and dry == "false")
        for expression in (native, publish):
            assert evaluate_condition(expression, context) is expected, (dry, tag, registry, exists, force)

    outputs.update(release_kotlin_android="false", release_kotlin="true")
    assert all(evaluate_condition(expr, context) for expr in (check, native, publish))
    outputs.update(release_kotlin_android="true", release_kotlin="false")

    for dependency, results, expressions in (("prepare", ("failure", "skipped", "cancelled"), (native, publish)),):
        original = needs[dependency]["result"]
        for result in results:
            needs[dependency]["result"] = result
            assert all(not evaluate_condition(expr, context) for expr in expressions), (dependency, result)
        needs[dependency]["result"] = original

    # A failed natives build runs the publish job so its gate fails it by name.
    outputs.update(dry_run="false", is_tag="true", force_republish="false")
    needs["check_maven"] = {"result": "success", "outputs": {"kotlin_exists": "false"}}
    assert gate_passes("publish-kotlin-android", context)
    for result in ("failure", "skipped", "cancelled"):
        needs["kotlin_android_natives"]["result"] = result
        assert evaluate_condition(publish, context), result
        assert not gate_passes("publish-kotlin-android", context), result
    needs["kotlin_android_natives"]["result"] = "success"
    assert "publish-crates" not in job_block(workflow, "publish-kotlin-android").split("    runs-on:", 1)[0]

    for disable in ("cancelled", "plugins_only", "release_kotlin"):
        context["cancelled"] = disable == "cancelled"
        context["inputs"]["plugins_only"] = disable == "plugins_only"
        outputs["release_kotlin_android"] = str(disable != "release_kotlin").lower()
        assert not evaluate_condition(native, context), disable
        assert not evaluate_condition(publish, context), disable


def test_android_dry_run_stages_both_abis_and_builds_the_release_aar() -> None:
    workflow = WORKFLOW.read_text()
    native = job_block(workflow, "kotlin-android-natives")
    publish = job_block(workflow, "publish-kotlin-android")
    assert re.findall(r"(?m)^          - \{ abi: (.+) \}$", native) == ["arm64-v8a", "x86_64"]
    assert "          abis: ${{ matrix.abi }}" in native
    assert "          name: kotlin-android-${{ matrix.abi }}" in native
    assert "          if-no-files-found: error" in native

    [source] = re.findall(r"(?m)^      source_sha: (.+)$", job_block(workflow, "prepare"))
    assert source == "${{ steps.release-source.outputs.commit }}"
    assert re.search(
        r"(?m)^        id: release-source\n        uses: actions/checkout@", job_block(workflow, "prepare")
    )
    for block, live_ref in ((native, "checkout_ref"), (publish, "ref")):
        [checkout, *_] = [s for s in re.split(r"(?m)^(?=      - )", block) if "uses: actions/checkout@" in s]
        [ref] = re.findall(r"(?m)^          ref: (.+)$", checkout)
        assert ref == (
            "${{ needs.prepare.outputs.dry_run == 'true' && "
            f"needs.prepare.outputs.source_sha || needs.prepare.outputs.{live_ref}" + " }}"
        )

    steps = re.split(r"(?m)^(?=      - )", publish)
    [download] = [step for step in steps if "uses: actions/download-artifact@" in step]
    assert "          pattern: kotlin-android-*" in download
    assert "          merge-multiple: true" in download
    [stage] = [step for step in steps if "verify-android-jni.py stage" in step]
    [gate] = [step for step in steps if f"name: {ANDROID_NOTICE_GATE}" in step]
    [action] = [step for step in steps if "uses: xberg-io/actions/publish-maven-gradle@v1" in step]
    [guard] = [step for step in steps if "ref: ${{ github.workflow_sha }}" in step]
    assert steps.index(download) < steps.index(guard) < steps.index(stage) < steps.index(gate) < steps.index(action)
    assert (
        "extra-args: -I ../../.release-tools/scripts/ci/verify-android-aar.init.gradle "
        "-I ../../.release-tools/scripts/ci/inject-android-aar-notices.init.gradle "
        "-Palef.skipAndroidJni=true"
    ) in action
    assert "        if:" not in stage
    assert "        if:" not in gate
    assert "          dry-run: ${{ needs.prepare.outputs.dry_run }}" in action
    assert "          expected-version: ${{ needs.prepare.outputs.tag }}" in action
    bindings = re.findall(r"(?m)^          MAVEN_[A-Z_]+: \$\{\{ (.+) \}\}$", action)
    assert len(bindings) == 4
    context = {"needs": {"prepare": {"outputs": {"dry_run": "true"}}}}
    for binding in bindings:
        assert evaluate_expression(binding, context) == ""


def publish_kotlin_android_steps(workflow: str) -> list[str]:
    """Split the Kotlin Android publish job into its steps, in execution order."""
    return re.split(r"(?m)^(?=      - )", job_block(workflow, "publish-kotlin-android"))


def assert_android_aar_notice_injection(workflow: str) -> None:
    """The release AAR must gain the canonical notices after it is built and before publishing."""
    steps = publish_kotlin_android_steps(workflow)
    stages = [index for index, step in enumerate(steps) if "verify-android-jni.py stage" in step]
    gates = [index for index, step in enumerate(steps) if f"name: {ANDROID_NOTICE_GATE}" in step]
    publishes = [index for index, step in enumerate(steps) if "uses: xberg-io/actions/publish-maven-gradle@v1" in step]
    assert len(stages) == len(gates) == len(publishes) == 1, "Android AAR notice injection missing"
    assert stages[0] < gates[0] < publishes[0], (
        "Android AAR notice injection must run after the JNI libraries are staged and before publishing"
    )

    gate = uncommented(steps[gates[0]])
    assert "android-aar-notices.py inject" in gate, (
        "Android AAR notice injection must call android-aar-notices.py inject"
    )
    assert "--canonical-root" in gate, "Android AAR notice injection must use an explicit notice root"
    assert "--expected-count 1" in gate, "Android AAR notice injection must require exactly one archive"
    assert "build/outputs/aar/*-release.aar" in gate, "Android AAR notice injection must target the built release AAR"
    assert "verify-android-jni.py verify-aar" in gate, (
        "Android AAR notice injection must prove the modified archive still parses"
    )

    # Gradle rebuilds the AAR inside the publish invocation, so a step-only injection would be
    # discarded. The publication must re-inject through the same helper in its own task graph. ~keep
    action = steps[publishes[0]]
    assert "inject-android-aar-notices.init.gradle" in action, (
        "the Kotlin Android publication must re-inject notices inside its own Gradle build"
    )
    [guard] = [step for step in steps if "ref: ${{ github.workflow_sha }}" in step]
    for path in (
        "scripts/ci/android-aar-notices.py",
        "scripts/ci/package-notices.py",
        "scripts/ci/inject-android-aar-notices.init.gradle",
    ):
        assert path in guard, f"Android release guards must check out {path}"


def test_android_aar_publish_injects_canonical_notices_before_publication() -> None:
    assert_android_aar_notice_injection(WORKFLOW.read_text())


def test_android_aar_notice_contract_rejects_a_removed_step_and_a_noop() -> None:
    workflow = WORKFLOW.read_text()
    [gate] = [step for step in publish_kotlin_android_steps(workflow) if f"name: {ANDROID_NOTICE_GATE}" in step]
    with rejected_contract("Android AAR notice injection missing"):
        assert_android_aar_notice_injection(workflow.replace(gate, ""))

    noop = gate.replace("android-aar-notices.py inject", "ls")
    assert noop != gate
    with rejected_contract("Android AAR notice injection must call android-aar-notices.py inject"):
        assert_android_aar_notice_injection(workflow.replace(gate, noop))


def test_normal_php_retry_preserves_release_and_cancellation_guards() -> None:
    expression = job_if_expression(job_block(WORKFLOW.read_text(), "php-extension"))
    # PIE is gated on the release assets (check-php-pie), not Packagist, which lists every tag
    # before a single archive exists.
    assert "check-packagist" not in expression
    for plugins_only, cancelled, dry_run, crates_result, available, pie, force, expected in (
        (False, False, "true", "skipped", "true", "", "false", True),
        (False, False, "true", "skipped", "false", "", "false", False),
        (False, False, "false", "skipped", "", "true", "true", True),
        (False, False, "false", "skipped", "", "false", "false", True),
        (False, False, "false", "skipped", "", "true", "false", False),
        (True, False, "false", "skipped", "", "false", "false", False),
        (False, True, "false", "skipped", "", "false", "false", False),
        (False, False, "false", "failure", "", "false", "false", False),
    ):
        context = {
            "inputs": {"plugins_only": plugins_only},
            "cancelled": cancelled,
            "needs": {
                "prepare": {
                    "result": "success",
                    "outputs": {
                        "dry_run": dry_run,
                        "release_php": "true",
                        "force_republish": force,
                        "php_registry_core_available": available,
                    },
                },
                "publish_crates": {"result": crates_result},
                "check_php_pie": {"outputs": {"exists": pie}},
            },
        }
        assert evaluate_condition(expression, context) is expected, (dry_run, available, crates_result, pie, force)


def live_lines(text: str) -> list[str]:
    """Drop whole-line and trailing `#` comments so only text the shell or Docker runs remains."""
    lines = (re.sub(r"(^|\s)#.*$", "", line).rstrip() for line in text.splitlines())
    return [line for line in lines if line.strip()]


def test_python_musl_arm64_builds_with_thin_lto() -> None:
    lines = live_lines(job_block(WORKFLOW.read_text(), "python-wheels-musl"))
    arches = re.findall(r"arch: (\w+), target:", "\n".join(lines))
    assert sorted(arches) == ["aarch64", "x86_64"]
    [start] = [i for i, line in enumerate(lines) if "docker build -f docker/Dockerfile.musl-python" in line]
    command = [lines[start]]
    while command[-1].endswith("\\"):
        command.append(lines[start + len(command)])
    selectors = [
        match[1]
        for line in command[1:]
        if (match := re.fullmatch(r"\s*--build-arg CARGO_PROFILE_RELEASE_LTO=\$\{\{ (.+) \}\}\s*\\?", line))
    ]
    assert len(selectors) == 1, "docker build does not pass the LTO build arg as a live continuation line"
    for arch in arches:
        resolved = evaluate_expression(selectors[0], {"matrix": {"arch": arch}})
        assert resolved == ("thin" if arch == "aarch64" else "fat"), arch

    dockerfile = "\n".join(live_lines((WORKFLOW.parents[2] / "docker" / "Dockerfile.musl-python").read_text()))
    declared = dockerfile.index("ARG CARGO_PROFILE_RELEASE_LTO")
    runs = [
        [step.strip() for step in run.replace("\\\n", " ").split("&&")]
        for run in re.findall(r"(?m)^RUN ((?:.*\\\n)*.*)$", dockerfile)
    ]
    [steps] = [run for run in runs if any(step.startswith("maturin build --release") for step in run)]
    export = re.compile(r'export CARGO_PROFILE_RELEASE_LTO="\$\{CARGO_PROFILE_RELEASE_LTO:\?\}"')
    exported = [i for i, step in enumerate(steps) if export.fullmatch(step)]
    built = [i for i, step in enumerate(steps) if step.startswith("maturin build --release")]
    assert exported, "the maturin RUN does not export CARGO_PROFILE_RELEASE_LTO as a live command"
    assert exported[0] < built[0]
    assert declared < dockerfile.index("RUN", declared)


def test_php_tagged_dry_run_cannot_upload_or_publish() -> None:
    workflow = WORKFLOW.read_text()
    outputs = {"dry_run": "true", "is_tag": "true", "release_php": "true", "force_republish": "true"}
    context = {
        "inputs": {"plugins_only": False},
        "cancelled": False,
        "needs": {
            "prepare": {"outputs": outputs},
            "php_extension": {"result": "success"},
            "upload_php_pie_release": {"result": "success"},
            "publish_crates": {"result": "skipped"},
            "check_packagist": {"outputs": {"exists": "true"}},
        },
    }
    for job in ("upload-php-pie-release", "publish-packagist"):
        expression = job_if_expression(job_block(workflow, job))
        outputs["dry_run"] = "true"
        assert not evaluate_condition(expression, context), job
        outputs["dry_run"] = "false"
        assert evaluate_condition(expression, context), job


def test_partial_release_retries_skip_plugin_distribution_and_announcements() -> None:
    workflow = WORKFLOW.read_text()
    full_release_guard = "needs.prepare.outputs.release_targets == 'all'"
    for job in (
        "announce-discord",
        "publish-plugin-opencode",
        "publish-plugin-hermes",
        "publish-plugin-artifacts",
        "plugin-release-report",
    ):
        block = job_block(workflow, job)
        condition = block[: block.index("    runs-on:")]
        assert full_release_guard in condition, f"{job} runs during partial release retries"

    php = job_block(workflow, "php-extension")
    assert "needs.prepare.outputs.release_php == 'true'" in php
    assert full_release_guard not in php
    finalize = job_block(workflow, "release-finalize")
    assert "go-module-path: ${{ needs.prepare.outputs.release_go == 'true' && 'packages/go' || '' }}" in finalize


def test_php_partial_retry_publishes_packagist_only_after_successful_upload() -> None:
    block = job_block(WORKFLOW.read_text(), "publish-packagist")
    condition = block[: block.index("    runs-on:")]
    assert "!cancelled()" in condition
    assert "needs.prepare.outputs.release_php == 'true'" in condition
    needs = {
        "php_extension": {"result": "success"},
        "upload_php_pie_release": {"result": "success"},
        "check_php_pie": {"outputs": {"exists": "false"}},
        "validate_versions": {"result": "success"},
        "finalize_github_release_after_uploads": {"result": "success"},
    }
    context = {"needs": needs}
    for build, upload, pie, expected in (
        ("success", "success", "false", True),
        ("failure", "success", "false", False),
        ("success", "failure", "false", False),
        # publish-crates failed, so the PHP build never ran: Packagist must not go out.
        ("skipped", "skipped", "false", False),
        # Every archive already released, so the build and upload were skipped on purpose.
        ("skipped", "skipped", "true", True),
        ("failure", "skipped", "true", False),
        ("cancelled", "cancelled", "true", False),
    ):
        needs["php_extension"]["result"] = build
        needs["upload_php_pie_release"]["result"] = upload
        needs["check_php_pie"]["outputs"]["exists"] = pie
        assert gate_passes("publish-packagist", context) is expected, (build, upload, pie)


def uncommented(text: str) -> str:
    """Drop full-line YAML comments so prose about a pattern cannot satisfy a contract."""
    return "\n".join(line for line in text.splitlines() if not line.lstrip().startswith("#"))


def prepare_cli_asset_names() -> list[str]:
    """Read the CLI asset list `prepare` emits, in emission order."""
    block = job_block(WORKFLOW.read_text(), "prepare")
    [step] = [step for step in re.split(r"(?m)^(?=      - )", block) if "id: cli-assets\n" in step]
    match = re.search(r"(?ms)^          names=\(\n(.*?)^          \)\n", step)
    assert match is not None, "prepare must emit the CLI asset list from a `names=(...)` block"
    return [line.strip() for line in match.group(1).splitlines() if line.strip()]


def test_cli_asset_list_is_shared_by_check_upload_and_verify() -> None:
    workflow = WORKFLOW.read_text()
    names = prepare_cli_asset_names()
    assert names == list(CLI_RELEASE_ASSETS)
    assert len(names) == 8

    check_cli = job_block(workflow, "check-cli")
    assert "ASSETS: ${{ needs.prepare.outputs.cli_assets }}" in check_cli
    for job in ("upload-cli-release", "verify-assets"):
        block = job_block(workflow, job)
        assert "expected-assets: ${{ needs.prepare.outputs.cli_assets_multiline }}" in block, job

    # One copy of the set, in prepare. A second inlined list is how `check-cli` came to
    # require seven names while the upload gate required ten. ~keep
    live = uncommented(workflow)
    for name in names:
        assert live.count(name) == 1, name


def test_verify_assets_runs_on_failure_and_checks_exact_cli_names() -> None:
    block = job_block(WORKFLOW.read_text(), "verify-assets")
    condition = job_if_expression(block)
    assert "always()" in condition
    for term in ("contains(", "needs.*.result", "failure"):
        assert term not in condition, term

    steps = re.split(r"(?m)^(?=      - )", block)
    [cli] = [step for step in steps if "name: Verify CLI release assets" in step]
    assert "xberg-io/actions/verify-release-assets@v1" in cli
    assert "expected-assets: ${{ needs.prepare.outputs.cli_assets_multiline }}" in cli
    assert "expected-assets: |" not in cli
    assert "xberg-cli-*" not in uncommented(cli)

    # The dry-run half must not fall back to the glob pair that hid the no-GPL archive.
    assert "xberg-cli-*" not in uncommented(block)


def test_upload_cli_release_verifies_the_live_release_not_dist() -> None:
    block = job_block(WORKFLOW.read_text(), "upload-cli-release")
    assert 'if [ ! -f "dist/cli/' not in block
    assert "expected=${total}" not in block

    upload = block.index("uses: xberg-io/actions/upload-release-assets@v1")
    verify = block.index("uses: xberg-io/actions/verify-release-assets@v1")
    assert upload < verify
    [upload_step] = [step for step in re.split(r"(?m)^(?=      - )", block) if "upload-release-assets@v1" in step]
    assert "assets: ${{ needs.prepare.outputs.cli_assets_multiline }}" in upload_step
    # Neither the upload nor the gate may widen the set with a glob. ~keep
    assert "xberg-cli-*" not in uncommented(block)
    [gate] = [
        step
        for step in re.split(r"(?m)^(?=      - )", block)
        if "uses: xberg-io/actions/verify-release-assets@v1" in step
    ]
    assert "expected-assets: ${{ needs.prepare.outputs.cli_assets_multiline }}" in gate
    assert "tag: ${{ needs.prepare.outputs.tag }}" in gate
    # A dry run may carry a real tag but never creates the release to verify.
    assert "if: ${{ needs.prepare.outputs.dry_run != 'true' }}" in gate


CLI_NOTICE_GATE = "Verify notice bytes in every CLI archive"


def upload_cli_release_steps(workflow: str) -> list[str]:
    return re.split(r"(?m)^(?=      - )", job_block(workflow, "upload-cli-release"))


def assert_cli_archive_notice_gate(workflow: str) -> None:
    """The collected CLI archives must be opened and byte-checked before they are uploaded."""
    steps = upload_cli_release_steps(workflow)
    downloads = [index for index, step in enumerate(steps) if "uses: actions/download-artifact@v8" in step]
    uploads = [index for index, step in enumerate(steps) if "uses: xberg-io/actions/upload-release-assets@v1" in step]
    gates = [index for index, step in enumerate(steps) if f"name: {CLI_NOTICE_GATE}" in step]
    assert len(downloads) == len(uploads) == len(gates) == 1, "CLI notice gate missing"
    assert downloads[0] < gates[0] < uploads[0], "CLI notice gate must run on the collected archives before upload"

    gate = uncommented(steps[gates[0]])
    assert "package-notices.py verify" in gate, "CLI notice gate must call package-notices.py verify"
    # The archives were packed from the release checkout, so its bytes are canonical, while
    # the verifier must come from this workflow revision and still be reachable by retries. ~keep
    assert "--canonical-root" in gate, "CLI notice gate must compare against an explicit notice root"
    assert "CLI_ASSETS: ${{ needs.prepare.outputs.cli_assets_multiline }}" in gate, (
        "CLI notice gate must verify prepare's exact asset list"
    )
    assert 'prefix="${asset%.tar.gz}"' in gate and 'prefix="${asset%.zip}"' in gate, (
        "CLI notice gate must derive each archive's root prefix from its name"
    )
    assert "xberg-cli-*" not in gate, "a glob cannot fail on the archive that is missing"
    # The gate must never pass having verified nothing, which is what an all-skipped set does. ~keep
    assert 'test "$verified" -gt 0' in gate, "CLI notice gate must fail when nothing was verified"

    checkouts = [step for step in steps if "uses: actions/checkout@" in step]
    [verifier] = [step for step in checkouts if "path: .notice-tools" in step]
    [notices] = [step for step in checkouts if "path: .release-notices" in step]
    assert "ref: ${{ github.workflow_sha }}" in verifier
    assert "scripts/ci/package-notices.py" in verifier
    assert "ref: ${{ needs.prepare.outputs.checkout_ref }}" in notices
    for name in ("LICENSE", "THIRD_PARTY_LICENSES.md"):
        assert name in notices, name


def test_upload_cli_release_verifies_notice_bytes_in_every_archive() -> None:
    assert_cli_archive_notice_gate(WORKFLOW.read_text())


def test_cli_notice_gate_contract_rejects_a_removed_step_and_a_glob() -> None:
    workflow = WORKFLOW.read_text()
    [gate] = [step for step in upload_cli_release_steps(workflow) if f"name: {CLI_NOTICE_GATE}" in step]
    with rejected_contract("CLI notice gate missing"):
        assert_cli_archive_notice_gate(workflow.replace(gate, ""))

    globbed = gate.replace("python3 .notice-tools/scripts/ci/package-notices.py verify", "ls")
    assert globbed != gate
    with rejected_contract("CLI notice gate must call package-notices.py verify"):
        assert_cli_archive_notice_gate(workflow.replace(gate, globbed))


def test_release_stays_draft_until_the_asset_gate_passes() -> None:
    workflow = WORKFLOW.read_text()
    prepare = job_block(workflow, "prepare")
    [ensure] = [step for step in re.split(r"(?m)^(?=      - )", prepare) if "publish-github-release@v1" in step]
    assert 'draft: "true"' in ensure
    assert workflow.count('draft: "') == 1

    finalize = job_block(workflow, "finalize-github-release-after-uploads")
    assert "uses: xberg-io/actions/finalize-release@v1" in finalize
    assert "needs.verify-assets.result == 'success'" in job_if_expression(finalize)

    # `created` never fires for a draft, so Docker images must hang off `published`, which
    # is the first moment the release is public. ~keep
    docker = yaml.safe_load(DOCKER_WORKFLOW.read_text())
    triggers = docker.get("on", docker.get(True))
    assert triggers["release"]["types"] == ["published"]

    # binstall downloads the public asset URL, so it runs after the un-draft, as do the
    # channels that publish a pointer to the release: an install-time downloader (npm and the
    # PyPI sdist) or a pinned URL (Homebrew formula, Scoop manifest). Before the release is
    # public those pointers 404, and the registry versions cannot be replaced. ~keep
    channels = (
        "verify-binstall",
        "cli-proxy",
        "publish-cli-proxy",
        "publish-homebrew-formula",
        "publish-scoop-manifest",
    )
    for job in channels:
        header = job_block(workflow, job).split("    steps:", 1)[0]
        needs = re.search(r"(?m)^    needs: (.+)$", header)
        assert needs is not None and "finalize-github-release-after-uploads" in needs.group(1), job


def test_release_finalization_requires_successful_asset_verification() -> None:
    block = job_block(WORKFLOW.read_text(), "finalize-github-release-after-uploads")
    condition = job_if_expression(block)
    assert "needs.verify-assets.result == 'success'" in condition
    assert "needs.verify-assets.result != 'failure'" not in condition
    assert "!cancelled()" in condition
    second = job_block(WORKFLOW.read_text(), "release-finalize")
    second_condition = second[: second.index("    runs-on:")]
    assert "needs.finalize-github-release-after-uploads.result == 'success'" in second_condition
    assert "needs.finalize-github-release-after-uploads.result != 'failure'" not in second_condition


def test_release_cannot_finalize_with_a_selected_channel_unpublished() -> None:
    jobs = release_jobs(WORKFLOW)
    assert "continue-on-error" not in jobs["wasm-bindings"]
    condition = job_if_expression(job_block(WORKFLOW.read_text(), "release-finalize"))
    channels = (
        "publish-crates",
        "publish-node",
        "publish-kotlin-android",
        "publish-wasm",
        "tag-go-module",
        "publish-cli-proxy",
        "cli-proxy",
        "publish-mcp-registry",
    )
    assert set(channels) <= set(needs_of(jobs["release-finalize"]))

    def finalizes(overrides: dict[str, str], **outputs: str) -> bool:
        keys = ("all_exist", "node_exists", "kotlin_exists", "wasm_exists", "npm_exists", "pypi_exists")
        exists = {key: outputs.pop(key, "false") for key in keys}
        prepare = {
            "is_tag": "true",
            "dry_run": "false",
            "force_republish": "false",
            "release_crates": "true",
            "release_node": "true",
            "release_kotlin_android": "true",
            "release_kotlin": "false",
            "release_wasm": "true",
            "release_go": "true",
            "release_cli": "true",
            **outputs,
        }
        needs: dict[str, object] = {
            name.replace("-", "_"): {"result": overrides.get(name, "success"), "outputs": exists}
            for name in needs_of(jobs["release-finalize"])
        }
        needs["prepare"] = {"result": "success", "outputs": prepare}
        context = {"inputs": {"plugins_only": False}, "cancelled": False, "needs": needs}
        return evaluate_condition(condition, context)

    assert finalizes({})
    for channel in channels:
        for result in ("skipped", "failure", "cancelled"):
            assert not finalizes({channel: result}), (channel, result)

    for channel, selection, key in (
        ("publish-crates", "release_crates", "all_exist"),
        ("publish-node", "release_node", "node_exists"),
        ("publish-kotlin-android", "release_kotlin_android", "kotlin_exists"),
    ):
        assert finalizes({channel: "skipped"}, **{selection: "false"}), channel
        assert finalizes({channel: "skipped"}, **{key: "true"}), channel
        assert not finalizes({channel: "skipped"}, **{key: "true", "force_republish": "true"}), channel
    assert not finalizes({"publish-kotlin-android": "skipped"}, release_kotlin_android="false", release_kotlin="true")

    skipped = {"publish-wasm": "skipped"}
    assert finalizes(skipped, release_wasm="false")
    assert finalizes(skipped, wasm_exists="true")
    assert not finalizes(skipped, wasm_exists="true", force_republish="true")
    assert finalizes({"tag-go-module": "skipped"}, release_go="false")
    for channel, key in (("publish-cli-proxy", "pypi_exists"), ("cli-proxy", "npm_exists")):
        assert finalizes({channel: "skipped"}, **{key: "true"}), channel
        assert not finalizes({channel: "skipped"}, **{key: "true", "force_republish": "true"}), channel
    cli = ("publish-cli-proxy", "cli-proxy", "publish-mcp-registry")
    assert finalizes(dict.fromkeys(cli, "skipped"), release_cli="false")


def test_a_release_is_announced_only_after_it_is_finalized() -> None:
    jobs = release_jobs(WORKFLOW)
    condition = job_if_expression(job_block(WORKFLOW.read_text(), "announce-discord"))
    no_failures = " && !contains(needs.*.result, 'failure')"
    assert no_failures in condition
    condition = condition.replace(no_failures, "")
    prepare = {"is_tag": "true", "dry_run": "false", "is_prerelease": "false", "release_targets": "all"}
    needs: dict[str, object] = {
        name.replace("-", "_"): {"result": "success"} for name in needs_of(jobs["announce-discord"])
    }
    needs["prepare"] = {"result": "success", "outputs": prepare}
    context = {"inputs": {"plugins_only": False}, "cancelled": False, "needs": needs}
    assert evaluate_condition(condition, context)
    for result in ("skipped", "failure", "cancelled"):
        needs["release_finalize"] = {"result": result}
        assert not evaluate_condition(condition, context), result


def test_only_the_highest_stable_release_moves_the_stable_package_manifests() -> None:
    jobs = release_jobs(WORKFLOW)
    for job, selection, writer in (
        ("publish-homebrew-formula", "release_homebrew", "Commit and push to tap"),
        ("publish-scoop-manifest", "release_scoop", "xberg-io/actions/publish-scoop-manifests@v1"),
    ):
        condition = job_if_expression(job_block(WORKFLOW.read_text(), job))
        prepare = {
            selection: "true",
            "is_tag": "true",
            "dry_run": "false",
            "is_prerelease": "false",
            "force_republish": "false",
        }
        needs: dict[str, object] = {
            name.replace("-", "_"): {"result": "success", "outputs": {"exists": "false"}}
            for name in needs_of(jobs[job])
        }
        needs["prepare"] = {"result": "success", "outputs": prepare}
        context = {"inputs": {"plugins_only": False}, "cancelled": False, "needs": needs}
        assert evaluate_condition(condition, context), job
        prepare["is_prerelease"] = "true"
        assert not evaluate_condition(condition, context), job

        # Decided in the writing job itself: a re-run of failed jobs reuses the outputs of `prepare`.
        steps = jobs[job]["steps"]
        [check] = [i for i, step in enumerate(steps) if step.get("id") == "channel"]
        assert steps[check]["run"] == ".channel-tools/scripts/publish/check-highest-stable.sh", job
        [write] = [i for i, step in enumerate(steps) if writer in (step.get("name"), step.get("uses"))]
        assert check < write, job
        assert "steps.channel.outputs.highest == 'true'" in steps[write]["if"], job

    condition = job_if_expression(job_block(WORKFLOW.read_text(), "homebrew-bottles"))
    needs = {
        "publish_homebrew_formula": {"result": "success", "outputs": {"highest": "true"}},
        "finalize_github_release_after_uploads": {"result": "success"},
        "prepare": {"result": "success", "outputs": {"release_homebrew": "true", "is_tag": "true"}},
    }
    context = {"inputs": {"plugins_only": False}, "cancelled": False, "needs": needs}
    assert evaluate_condition(condition, context)
    needs["publish_homebrew_formula"] = {"result": "success", "outputs": {"highest": "false"}}
    assert not evaluate_condition(condition, context)


def test_go_module_tags_wait_for_the_published_release() -> None:
    jobs = release_jobs(WORKFLOW)
    condition = job_if_expression(job_block(WORKFLOW.read_text(), "tag-go-module"))
    needs: dict[str, object] = {
        name.replace("-", "_"): {"result": "success", "outputs": {"exists": "false"}}
        for name in needs_of(jobs["tag-go-module"])
    }
    needs["prepare"] = {"result": "success", "outputs": {"is_tag": "true", "dry_run": "false"}}
    context = {"inputs": {"plugins_only": False}, "cancelled": False, "needs": needs}
    assert evaluate_condition(condition, context)
    for result in ("failure", "skipped", "cancelled"):
        needs["finalize_github_release_after_uploads"] = {"result": result}
        assert not evaluate_condition(condition, context), result


def test_a_failed_wasm_build_fails_the_publish_job_by_name() -> None:
    needs = {"wasm_bindings": {"result": "success"}, "validate_versions": {"result": "success"}}
    assert gate_passes("publish-wasm", {"needs": needs})
    for result in ("failure", "skipped", "cancelled"):
        needs["wasm_bindings"]["result"] = result
        assert not gate_passes("publish-wasm", {"needs": needs}), result


def test_channels_that_download_release_assets_wait_for_the_published_release() -> None:
    jobs = release_jobs(WORKFLOW)
    finalize = "finalize-github-release-after-uploads"
    for job in ("trigger-pubdev", "publish-hex", "publish-packagist"):
        assert finalize in needs_of(jobs[job]), job
        needs: dict[str, object] = {name.replace("-", "_"): {"result": "success"} for name in needs_of(jobs[job])}
        needs["check_php_pie"] = {"result": "success", "outputs": {"exists": "false"}}
        context = {"needs": needs}
        assert gate_passes(job, context), job
        for result in ("failure", "skipped", "cancelled"):
            needs["finalize_github_release_after_uploads"] = {"result": result}
            assert not gate_passes(job, context), (job, result)


def test_every_npm_publish_names_its_dist_tag() -> None:
    steps = [
        (name, step)
        for name, job in release_jobs(WORKFLOW).items()
        for step in job.get("steps", [])
        if str(step.get("uses", "")).startswith("xberg-io/actions/publish-npm@")
    ]
    assert "cli-proxy" in {name for name, _ in steps}
    for name, step in steps:
        expected = "steps.package.outputs.tag" if name == "dispatch-plugin-npm" else "needs.prepare.outputs.npm_tag"
        assert step["with"].get("npm-tag") == f"${{{{ {expected} }}}}", name


def test_cli_proxy_npm_package_ships_the_archive_digests() -> None:
    [step] = [
        s for s in release_jobs(WORKFLOW)["cli-proxy"]["steps"] if s.get("name") == "Publish the platform packages"
    ]
    assert "cp cli-npm-packages/root/cli-checksums.json cli-proxy/npm/cli-checksums.json\n" in step["run"]
    manifest = (WORKFLOW.parents[2] / "cli-proxy/npm/package.json").read_text()
    assert "cli-checksums.json" in json.loads(manifest)["files"]


def test_cli_proxy_sdist_digests_come_from_the_published_release() -> None:
    steps = release_jobs(WORKFLOW)["publish-cli-proxy"]["steps"]
    names = [step.get("name") for step in steps]
    record = names.index("Record the release archive digests for the downloader")
    assert record < names.index("Build CLI proxy sdist (fallback with downloader)")
    assert steps[record]["if"] == "${{ needs.prepare.outputs.dry_run != 'true' }}"

    def digest(character: str) -> str:
        return "sha256:" + character * 64

    def generate(tag: str, assets: list[dict[str, object]]) -> tuple[int, str]:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "cli-proxy/pypi/xberg_cli").mkdir(parents=True)
            (root / "bin").mkdir()
            (root / "release.json").write_text(json.dumps({"assets": assets}))
            gh = root / "bin/gh"
            gh.write_text(f"#!/bin/sh\ncat '{root}/release.json'\n")
            gh.chmod(0o755)
            env = {
                **os.environ,
                "PATH": f"{root / 'bin'}{os.pathsep}{os.environ['PATH']}",
                "TAG": tag,
                "GITHUB_REPOSITORY": "owner/repo",
            }
            result = run(["bash", "-c", steps[record]["run"]], root, env)
            written = root / "cli-proxy/pypi/xberg_cli/cli-checksums.json"
            return result.returncode, written.read_text() if written.is_file() else ""

    linux, windows = "xberg-cli-x86_64-unknown-linux-gnu.tar.gz", "xberg-cli-x86_64-pc-windows-msvc.zip"
    code, text = generate(
        "v2.0.0-rc.1",
        [
            {"name": linux, "digest": digest("a")},
            {"name": windows, "digest": digest("b")},
            {"name": "xberg-cli-binstall-x86_64-unknown-linux-musl.tar.gz", "digest": digest("c")},
            {"name": "xberg-ffi-linux-x86_64.tar.gz", "digest": digest("d")},
            {"name": "xberg-cli-aarch64-apple-darwin.tar.gz", "digest": None},
        ],
    )
    assert code == 0
    assert json.loads(text) == {"tag": "v2.0.0-rc.1", "assets": {linux: "a" * 64, windows: "b" * 64}}
    assert generate("v2.0.0", [])[0] != 0
    assert generate("2.0.0", [{"name": linux, "digest": digest("a")}])[0] != 0


def test_pubdev_publish_action_tracks_v1_and_verifies_the_version() -> None:
    workflow = PUBDEV_WORKFLOW.read_text()
    assert "      - uses: xberg-io/actions/publish-pub@v1\n" in workflow
    assert "          expected-version: ${{ github.ref_name }}" in workflow


def test_homebrew_push_rebases_after_concurrent_non_conflicting_push() -> None:
    for job in ("publish-homebrew-formula", "publish-homebrew-bottles"):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            origin, runner, competitor = create_tap_repositories(root)
            (runner / "Formula" / "xberg.rb").write_text("version 1.1.0\n")
            (competitor / "Formula" / "other.rb").write_text("other 2.0.0\n")
            git(competitor, "add", "Formula/other.rb")
            git(
                competitor,
                "-c",
                "user.name=competitor",
                "-c",
                "user.email=competitor@example.com",
                "commit",
                "-m",
                "other release",
            )
            git(competitor, "push", "origin", "main")

            result = run_homebrew_push_script(job, runner)
            assert result.returncode == 0, result.stderr
            verification = root / "verification"
            git(root, "clone", str(origin), str(verification))
            assert (verification / "Formula" / "xberg.rb").read_text() == "version 1.1.0\n"
            assert (verification / "Formula" / "other.rb").read_text() == "other 2.0.0\n"


def test_homebrew_push_stops_after_five_rejections() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        _, runner, _ = create_tap_repositories(root)
        (runner / "Formula" / "xberg.rb").write_text("version 1.1.0\n")

        real_git = shutil.which("git")
        assert real_git is not None
        wrapper_dir = root / "bin"
        wrapper_dir.mkdir()
        counter = root / "push-count"
        wrapper = wrapper_dir / "git"
        wrapper.write_text(
            "#!/bin/sh\n"
            'if [ "$1" = "push" ]; then\n'
            f"  count=$(cat '{counter}' 2>/dev/null || echo 0)\n"
            f"  echo $((count + 1)) > '{counter}'\n"
            "  exit 1\n"
            "fi\n"
            f'exec "{real_git}" "$@"\n'
        )
        wrapper.chmod(0o755)
        env = os.environ.copy()
        env["PATH"] = f"{wrapper_dir}{os.pathsep}{env['PATH']}"

        result = run_homebrew_push_script("publish-homebrew-formula", runner, env)
        assert result.returncode != 0
        assert counter.read_text().strip() == "5"
        assert "could not push to the tap after 5 attempts" in result.stdout


def test_homebrew_push_aborts_rebase_conflict_without_force() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        origin, runner, competitor = create_tap_repositories(root)
        (runner / "Formula" / "xberg.rb").write_text("runner version\n")
        (competitor / "Formula" / "xberg.rb").write_text("competitor version\n")
        git(competitor, "add", "Formula/xberg.rb")
        git(
            competitor,
            "-c",
            "user.name=competitor",
            "-c",
            "user.email=competitor@example.com",
            "commit",
            "-m",
            "conflicting release",
        )
        git(competitor, "push", "origin", "main")

        result = run_homebrew_push_script("publish-homebrew-formula", runner)
        assert result.returncode != 0
        assert "refusing to force the push" in result.stdout
        assert not (runner / ".git" / "rebase-merge").exists()
        assert not (runner / ".git" / "rebase-apply").exists()
        verification = root / "verification"
        git(root, "clone", str(origin), str(verification))
        assert (verification / "Formula" / "xberg.rb").read_text() == "competitor version\n"


def test_no_release_workflow_moves_a_git_ref() -> None:
    forced = re.compile(r"tag -f|push origin -f|push [^\n]*--force")
    assert forced.search("git tag -f v1.0.0"), "the pattern no longer matches a forced tag"
    for workflow in (WORKFLOW, PREPARE_SWIFT_WORKFLOW):
        assert not forced.findall(workflow.read_text()), workflow.name


def test_swift_checksum_is_pinned_before_the_tag_is_created() -> None:
    workflow = yaml.safe_load(PREPARE_SWIFT_WORKFLOW.read_text())
    assert workflow["permissions"] == {"contents": "read"}
    jobs = workflow["jobs"]

    def commands(job: str) -> list[str]:
        steps = jobs[job]["steps"]
        return [s["with"]["command"] for s in steps if "/prepare-swift-release@" in str(s.get("uses"))]

    assert commands("resolve") == ["resolve"]
    resolve = jobs["resolve"]["steps"]
    [validate] = [i for i, s in enumerate(resolve) if "/validate-versions@" in str(s.get("uses"))]
    assert resolve[validate - 1]["id"] == "resolve", resolve
    assert resolve[validate]["with"] == {"version": "${{ steps.resolve.outputs.version }}"}
    assert commands("assemble") == ["pin", "verify", "finalize"]
    assert commands("finalize") == ["verify", "finalize"]
    [plan] = [s for s in jobs["assemble"]["steps"] if (s.get("with") or {}).get("command") == "finalize"]
    assert plan["with"]["dry-run"] == "true"
    assert plan["if"] == "${{ inputs.dry-run }}"
    assert jobs["finalize"]["if"] == "${{ !inputs.dry-run }}"
    assert needs_of(jobs["finalize"]) == ["resolve", "assemble"]
    # A dry run skips `finalize`, and with it everything that needs it. ~keep
    assert "finalize" in needs_of(jobs["release"])
    assert "if" not in jobs["release"]


def test_publish_verifies_the_swift_pin_instead_of_rewriting_it() -> None:
    jobs = release_jobs(WORKFLOW)
    removed = {"check-swift", "swift-target", "swift-artifactbundle", "upload-swift-bundle"}
    assert not (removed | {"update-swift-package-manifest"}) & set(jobs)
    verify = jobs["verify-swift-release"]
    assert verify["permissions"] == {"contents": "read"}
    [publish] = [s for s in verify["steps"] if "/publish-swift-release@" in str(s.get("uses"))]
    app_output = "${{ steps.app-token.outputs.token }}"
    expected_inputs = {"tag": "${{ needs.prepare.outputs.tag }}", "token": app_output}
    assert publish["with"] == expected_inputs, "an upload would replace the pinned bytes"
    [checkout] = [s for s in verify["steps"] if str(s.get("uses")).startswith("actions/checkout@")]
    assert (checkout["with"]["token"], checkout["with"]["persist-credentials"]) == (app_output, True), checkout

    def context(dry_run: str, release_swift: str, results: dict[str, str]) -> dict[str, object]:
        outputs = {"dry_run": dry_run, "release_swift": release_swift, "is_tag": "true"}
        needs: dict[str, object] = {name: {"result": result} for name, result in results.items()}
        needs["prepare"] = {"outputs": outputs}
        return {"inputs": {"plugins_only": False}, "cancelled": False, "needs": needs}

    condition = job_if_expression(job_block(WORKFLOW.read_text(), "verify-swift-release"))
    for dry_run, versions, expected in (
        ("false", "success", True),
        ("true", "success", False),
        ("false", "failure", False),
    ):
        state = context(dry_run, "true", {"validate_versions": versions})
        assert evaluate_condition(condition, state) is expected, (dry_run, versions)

    finalize = jobs["finalize-github-release-after-uploads"]
    condition = job_if_expression(job_block(WORKFLOW.read_text(), "finalize-github-release-after-uploads"))
    for release_swift, verified, expected in (
        ("true", "success", True),
        ("true", "failure", False),
        ("true", "skipped", False),
        ("false", "skipped", True),
    ):
        results = {name.replace("-", "_"): "success" for name in needs_of(finalize) if name != "prepare"}
        results["verify_swift_release"] = verified
        state = context("false", release_swift, results)
        assert evaluate_condition(condition, state) is expected, (release_swift, verified)


def test_glibc_ffi_jobs_build_lzma_statically() -> None:
    jobs_and_actions = {
        "go-ffi-libraries": "mise run go:publish:package",
        "c-ffi-libraries": "xberg-io/actions/build-rust-ffi@v1",
        "java-natives": "xberg-io/actions/build-java-natives@v1",
        "csharp-natives": "xberg-io/actions/build-csharp-natives@v1",
        # elixir-natives is deliberately absent: its linux-gnu legs moved to
        # elixir-natives-manylinux, which builds inside a manylinux_2_28 container where
        # liblzma comes from the base image and vendor-native-closure.sh bundles it. The
        # remaining macos/windows legs are not glibc targets, so there is no
        # LZMA_API_STATIC step for this contract to find.
        "dart-server-natives": "- name: Build Dart server native",
    }
    workflow = WORKFLOW.read_text()
    for job, action in jobs_and_actions.items():
        block = job_block(workflow, job)
        setup = block.index('echo "LZMA_API_STATIC=1" >> "$GITHUB_ENV"')
        build = block.index(action)
        assert setup < build, f"{job} configures static liblzma after its build"
        setup_block = block[block.rfind("\n      - ", 0, setup) : setup]
        assert "contains(matrix.target, '-linux-gnu')" in setup_block, job


def test_windows_c_ffi_release_uses_the_reviewed_vs2022_runner() -> None:
    block = job_block(WORKFLOW.read_text(), "c-ffi-libraries")
    [runner] = re.findall(
        r"(?m)^          - \{ os: ([^,]+), platform: windows-x86_64, target: x86_64-pc-windows-msvc \}$",
        block,
    )
    assert runner == "windows-2022"
    assert "runs-on: ${{ matrix.os }}" in block
    assert 'vendor-windows-native-closure.ps1" -Artifact "$STAGE"' in block
    assert '-NativeGlob "xberg_ffi.dll" -ArtifactKind raw -RequireCrtNotices' in block


def prepare_native_assets(version: str) -> dict[str, list[str]]:
    """Run `prepare`'s Go, C FFI and Dart asset step and read back its outputs."""
    [step] = [s for s in release_jobs(WORKFLOW)["prepare"]["steps"] if s.get("id") == "native-assets"]
    with tempfile.TemporaryDirectory() as directory:
        output = Path(directory) / "output"
        env = {**os.environ, "VERSION": version, "GITHUB_OUTPUT": str(output)}
        result = run(["bash", "-c", step["run"]], Path(directory), env)
        assert result.returncode == 0, result.stderr
        text = output.read_text()
    assets = {key: names.split(",") for key, names in re.findall(r"(?m)^(go|c_ffi|dart)=(.+)$", text)}
    for key, names in assets.items():
        assert f"{key}_multiline<<EOF\n" + "".join(f"{name}\n" for name in names) + "EOF\n" in text, key
    return assets


def test_native_asset_lists_match_the_build_matrices_and_the_dart_loader() -> None:
    jobs = release_jobs(WORKFLOW)
    version = "2.0.0"
    assets = prepare_native_assets(version)

    def matrix(job: str, key: str) -> list[str]:
        return [leg[key] for leg in jobs[job]["strategy"]["matrix"]["include"]]

    def with_sidecars(prefix: str, platforms: list[str]) -> set[str]:
        archives = {f"{prefix}{platform}.tar.gz" for platform in platforms}
        return archives | {f"{archive}.sha256" for archive in archives}

    expected = {
        "go": with_sidecars(f"xberg-go-v{version}-", matrix("go-ffi-libraries", "platform")),
        "c_ffi": {f"xberg-ffi-{platform}.tar.gz" for platform in matrix("c-ffi-libraries", "platform")},
        "dart": with_sidecars(f"xberg-dart-v{version}-", matrix("dart-server-natives", "blob")),
    }
    assert {key: set(names) for key, names in assets.items()} == expected
    assert [len(assets[key]) for key in ("go", "c_ffi", "dart")] == [12, 4, 8]

    loader = (WORKFLOW.parents[2] / "packages/dart/lib/src/native_loader.dart").read_text()
    # The loader composes `<os>-<arch>` and downloads `<prefix>-dart-v<version>-<blob>`. ~keep
    assert "'$nativeAssetPrefix-dart-v$version-${nativeAssetBlob()}'" in loader
    assert "return '$os-$arch';" in loader
    for name in ("'macos'", "'linux'", "'windows'", "'aarch64'", "'x86_64'"):
        assert name in loader, name


def nuget_inventory(template: dict) -> subprocess.CompletedProcess[str]:
    """Run the workflow's NuGet RID inventory over `template` and one package per matrix RID."""
    jobs = release_jobs(WORKFLOW)
    built = [
        leg["rid"]
        for job in ("csharp-natives", "csharp-natives-musl")
        for leg in jobs[job]["strategy"]["matrix"]["include"]
    ]
    step = next(step for job in jobs.values() for step in job.get("steps", []) if step.get("id") == "nuget-notices")
    program = step["run"].split("<<'PY'\n", 1)[1].split("\nPY\n", 1)[0]
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / "dist/nuget").mkdir(parents=True)
        for rid in built:
            (root / f"dist/nuget/XbergIo.Xberg.runtime.{rid}.2.0.0.nupkg").touch()
        (root / "packages/csharp/Xberg").mkdir(parents=True)
        (root / "packages/csharp/Xberg/runtime.json.template").write_text(json.dumps(template))
        return subprocess.run(["python3", "-c", program], cwd=root, capture_output=True, text=True, check=False)


def test_nuget_advertises_exactly_the_built_runtime_packages() -> None:
    root = WORKFLOW.parents[2]
    template = json.loads((root / "packages/csharp/Xberg/runtime.json.template").read_text())
    committed = nuget_inventory(template)
    assert (committed.returncode, committed.stdout) == (0, "7\n"), committed.stderr

    unbuilt = copy.deepcopy(template)
    unbuilt["runtimes"]["win-arm64"] = {"XbergIo.Xberg": {"XbergIo.Xberg.runtime.win-arm64": "{{VERSION}}"}}
    result = nuget_inventory(unbuilt)
    assert result.returncode == 1
    assert "advertises RIDs the matrix does not build: win-arm64" in result.stderr, result.stderr

    glibc_fallback = copy.deepcopy(template)
    glibc_fallback["runtimes"]["linux-musl-x64"] = {"#import": ["linux-x64"]}
    result = nuget_inventory(glibc_fallback)
    assert result.returncode == 1
    assert "built RIDs missing from runtime.json.template: linux-musl-x64" in result.stderr, result.stderr


def test_csharp_project_rids_match_the_published_runtime_packages() -> None:
    root = WORKFLOW.parents[2]
    template = json.loads((root / "packages/csharp/Xberg/runtime.json.template").read_text())
    project = ET.parse(root / "packages/csharp/Xberg/Xberg.csproj")  # noqa: S314 - checked-in project source
    [identifiers] = project.findall("./PropertyGroup/RuntimeIdentifiers")
    assert identifiers.text is not None
    rids = identifiers.text.split(";")
    assert len(rids) == len(set(rids)) == 6
    assert set(rids) == set(template["runtimes"])


def test_the_dart_package_downloads_the_natives_of_its_own_version() -> None:
    # `version:sync` moves the pubspec, but only a regeneration moves the loader. ~keep
    root = WORKFLOW.parents[2]
    package = root / "packages/dart"
    pubspec = yaml.safe_load((package / "pubspec.yaml").read_text())["version"]
    loader = re.findall(
        r"^const String nativeModuleVersion = '([^']+)';", (package / "lib/src/native_loader.dart").read_text(), re.M
    )
    assert loader == [pubspec], (loader, pubspec)


def test_no_asset_gate_before_finalize_accepts_a_glob() -> None:
    steps = release_jobs(WORKFLOW)["verify-assets"]["steps"]
    expected = {
        step["name"]: step["with"]["expected-assets"]
        for step in steps
        if step.get("name", "").startswith(("Verify Go", "Verify C FFI", "Verify Dart"))
    }
    assert expected == {
        "Verify Go FFI release assets": "${{ needs.prepare.outputs.go_assets_multiline }}",
        "Verify C FFI release assets": "${{ needs.prepare.outputs.c_ffi_assets_multiline }}",
        "Verify Dart release assets": "${{ needs.prepare.outputs.dart_assets_multiline }}",
    }
    jobs = release_jobs(WORKFLOW)
    for job in ("verify-assets", "finalize-github-release-after-uploads"):
        assert "upload-dart-release" in needs_of(jobs[job]), job
    condition = str(jobs["finalize-github-release-after-uploads"]["if"])
    for upload in ("upload-dart-release", "upload-php-pie-release"):
        assert f"needs.{upload}.result != 'failure'" in condition, upload


def test_zig_bundle_requires_a_shared_library_for_every_platform() -> None:
    [step] = [
        s
        for s in release_jobs(WORKFLOW)["publish-zig"]["steps"]
        if s.get("name") == "Lay out FFI artifacts for multi-platform Zig bundle"
    ]
    assert "::warning::" not in step["run"]
    platforms = ("linux-x86_64", "linux-aarch64", "macos-arm64", "windows-x86_64")

    def lay_out(present: tuple[str, ...], with_library: tuple[str, ...]) -> subprocess.CompletedProcess[str]:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            release = root / "dist/c-ffi-downloaded/release"
            release.mkdir(parents=True)
            for platform in present:
                stage = root / "stage" / platform
                (stage / "lib").mkdir(parents=True)
                (stage / "include").mkdir()
                (stage / "include/xberg.h").touch()
                if platform in with_library:
                    (stage / "lib/libxberg_ffi.so").touch()
                archive = str(release / f"xberg-ffi-{platform}.tar.gz")
                assert run(["tar", "-czf", archive, "-C", str(root / "stage"), platform], root).returncode == 0
            return run(["bash", "-c", step["run"]], root)

    complete = lay_out(platforms, platforms)
    assert complete.returncode == 0, complete.stdout + complete.stderr
    for missing in platforms:
        others = tuple(p for p in platforms if p != missing)
        assert lay_out(platforms, others).returncode != 0, f"{missing} has no library"
        assert lay_out(others, others).returncode != 0, f"{missing} has no archive"


def test_go_release_matrix_covers_every_generated_setup_platform() -> None:
    block = job_block(WORKFLOW.read_text(), "go-ffi-libraries")
    expected = {
        ("linux-x86_64", "x86_64-unknown-linux-gnu", "false"),
        ("linux-aarch64", "aarch64-unknown-linux-gnu", "false"),
        ("linux-x86_64-musl", "x86_64-unknown-linux-musl", "true"),
        ("linux-aarch64-musl", "aarch64-unknown-linux-musl", "true"),
        ("macos-arm64", "aarch64-apple-darwin", "false"),
        ("windows-x86_64", "x86_64-pc-windows-msvc", "false"),
    }
    actual = set(re.findall(r"platform: ([^, }]+), target: ([^, }]+), musl: (true|false)", block))

    assert actual == expected
    assert "macos-26-intel" not in block
    setup = GO_SETUP.read_text()
    assert 'fmt.Sprintf("%s-go-v%s-%s.tar.gz", assetPrefix, version, platform)' in setup
    assert 'return base + "-musl", nil' in setup


def test_go_preflight_requires_every_archive_and_checksum() -> None:
    workflow = WORKFLOW.read_text()
    check = job_block(workflow, "check-go")
    build = job_block(workflow, "go-ffi-libraries")
    assert "asset-prefix:" not in check, "Go preflight must use exact asset names"
    assert "ASSETS: ${{ needs.prepare.outputs.go_assets }}" in check
    version = "1.4.0"
    required = prepare_native_assets(version)["go"]
    platforms = re.findall(r"platform: ([^, }]+), target:", build)
    assert len(platforms) == 6 and len(required) == 12
    archives = {f"xberg-go-v{version}-{platform}.tar.gz" for platform in platforms}
    expected = archives | {f"{archive}.sha256" for archive in archives}
    assert set(required) == expected

    outputs = {"release_go": "true", "is_tag": "true", "dry_run": "false", "force_republish": "false"}
    registry = {"exists": "true"}
    context = {
        "inputs": {"plugins_only": False},
        "needs": {"prepare": {"outputs": outputs}, "check_go": {"outputs": registry}},
    }
    check_if = job_if_expression(check)
    build_if = job_if_expression(build)
    [lookup_if] = re.findall(r"(?m)^        if: (.+)$", check)
    assert evaluate_condition(check_if, context)
    assert evaluate_condition(lookup_if, context)
    assert not evaluate_condition(build_if, context)
    for missing in required:
        available = (expected - {missing}) | {f"{missing}.bak"}
        registry["exists"] = str(set(required) <= available).lower()
        assert evaluate_condition(build_if, context), missing

    registry["exists"] = "true"
    outputs["force_republish"] = "true"
    assert evaluate_condition(build_if, context)
    outputs["force_republish"] = "false"
    outputs["dry_run"] = "true"
    outputs["is_tag"] = "false"
    assert evaluate_condition(check_if, context)
    assert not evaluate_condition(lookup_if, context)
    assert evaluate_condition(build_if, context)
    outputs["release_go"] = "false"
    assert not evaluate_condition(check_if, context)
    assert not evaluate_condition(build_if, context)


def test_go_release_packaging_matches_static_and_musl_setup_contracts() -> None:
    block = job_block(WORKFLOW.read_text(), "go-ffi-libraries")
    assert 'mise run go:publish:package "${{ matrix.target }}"' in block
    assert 'mise run go:publish:package:musl "${{ matrix.target }}"' in block
    assert "archive-name: xberg-go-${{ matrix.platform }}.tar.gz" not in block

    release_script = GO_RELEASE_SCRIPT.read_text()
    assert "xberg-go-v$VERSION-$PLATFORM.tar.gz" in release_script
    assert 'cargo zigbuild --locked -p xberg-ffi --release --target "$TARGET.$GLIBC_FLOOR"' in release_script
    assert "alef publish build --lang go --target" in release_script
    assert "native-static-libs.txt" in release_script
    assert 'grep -q "/lib/$STATIC_NAME$"' in release_script

    musl_script = GO_MUSL_RELEASE_SCRIPT.read_text()
    assert "xberg-go-v$VERSION-$PLATFORM.tar.gz" in musl_script
    assert 'grep -q "/lib/libxberg_ffi.so$"' in musl_script


@contextmanager
def rejected_contract(message: str) -> Iterator[None]:
    try:
        yield
    except AssertionError as error:
        # pytest's assertion rewriting appends the failed expression after the message; the plain runner does not.
        if str(error).split("\n", 1)[0] != message:
            raise
    else:
        raise AssertionError(f"expected rejection: {message}")


def runs_on(prefix: str) -> Callable[[dict], bool]:
    return lambda leg: str(leg.get("os") or leg["platform"]["os"]).startswith(prefix)


def every_leg(_leg: dict) -> bool:
    return True


# job -> (smoke step, its `if`, the smoke program it runs, the legs it covers) ~keep
NATIVE_SMOKES = {
    "python-wheels": [
        ("Smoke-test wheel (real extraction, not just import)", None, "smoke_test_python_wheel.py", every_leg),
    ],
    "python-wheels-musl": [
        (
            "Smoke-test musl wheel (real extraction, not just import)",
            None,
            "smoke-test-musl-python-wheel.sh",
            every_leg,
        ),
    ],
    "node-bindings": [
        ("Extract a document through the packaged Node binding", None, "smoke-test-musl-node-binding.sh", every_leg),
    ],
    "node-bindings-musl": [
        (
            "Smoke-test musl Node binding (real extraction, not just require)",
            None,
            "smoke-test-musl-node-binding.sh",
            every_leg,
        ),
    ],
    "node-bindings-manylinux": [
        ("Extract a document through the packaged Node binding", None, "smoke-test-musl-node-binding.sh", every_leg),
    ],
    "ruby-gem": [
        ("Extract a document through the built Ruby gem", None, "smoke-test-ruby-gem.sh", every_leg),
    ],
    "php-extension": [
        (
            "Load PHP extension on Debian 12",
            "contains(matrix.platform.target, '-linux-gnu')",
            "smoke-test-php-debian12.sh",
            runs_on("ubuntu"),
        ),
        (
            "Load the macOS extension and decode HEIC and AVIF",
            "runner.os == 'macOS'",
            "smoke-php-macos-extension.sh",
            runs_on("macos"),
        ),
        (
            "Extract a document through the Windows PHP extension",
            "runner.os == 'Windows'",
            "smoke-test-php-windows.sh",
            runs_on("windows"),
        ),
    ],
    "cli-binaries": [("Package CLI artifact", None, "smoke-cli-heic.sh", every_leg)],
    "cli-binaries-musl": [
        ("Smoke test packaged Linux CLI in a clean container", None, "smoke-test-cli-installer.sh", every_leg),
    ],
    "cli-binaries-binstall": [
        ("Extract a document through the binstall CLI", None, "smoke-test-cli-binary.sh", every_leg),
    ],
    "go-ffi-libraries": [("Extract a document through the Go FFI archive", None, "smoke-test-ffi.sh", every_leg)],
    "c-ffi-libraries": [("Extract a document through the C FFI archive", None, "smoke-test-ffi.sh", every_leg)],
    "java-natives": [("Extract a document through the Java binding", None, "smoke-test-musl-java-ffi.sh", every_leg)],
    "java-natives-musl": [
        (
            "Smoke-test musl Java native (real extraction, not just symbol presence)",
            None,
            "smoke-test-musl-java-ffi.sh",
            every_leg,
        ),
    ],
    "csharp-natives": [("Extract a document through the C# binding", None, "smoke-test-musl-csharp-ffi.sh", every_leg)],
    "csharp-natives-musl": [
        (
            "Smoke-test musl C# native (real extraction, not just P/Invoke resolution)",
            None,
            "smoke-test-musl-csharp-ffi.sh",
            every_leg,
        ),
    ],
    "elixir-natives": [
        (
            "Stage notices and smoke-test the macOS Elixir NIF archive",
            "runner.os == 'macOS' && needs.prepare.outputs.dry_run != 'true'",
            "smoke_macos_elixir_archive.exs",
            runs_on("macos"),
        ),
        (
            "Extract a document through the Windows Elixir NIF",
            "runner.os == 'Windows' && needs.prepare.outputs.dry_run != 'true'",
            "smoke-test-musl-elixir-nif.sh",
            runs_on("windows"),
        ),
    ],
    "elixir-natives-musl": [
        (
            "Smoke-test the staged musl Elixir NIF archive",
            None,
            "smoke-test-musl-elixir-nif.sh",
            every_leg,
        ),
    ],
    "elixir-natives-manylinux": [
        (
            "Extract a document through the glibc Elixir NIF",
            "needs.prepare.outputs.dry_run != 'true'",
            "smoke-test-musl-elixir-nif.sh",
            every_leg,
        ),
    ],
    "dart-server-natives": [
        ("Extract a document through the Dart binding", None, "smoke-test-dart-native.sh", every_leg)
    ],
    "cli-proxy-wheels": [
        (
            "Smoke-test wheel payload",
            None,
            '"$STAGE/xberg" --version',
            lambda leg: leg["target"] in {"x86_64-unknown-linux-gnu", "x86_64-unknown-linux-musl"},
        ),
    ],
}

# job -> (why its remaining legs run no smoke, the legs that reason excuses) ~keep
UNSMOKED_LEGS = {
    "cli-proxy-wheels": (
        "the x86_64 Linux runner cannot execute these targets; the payload is the smoked CLI archive",
        lambda leg: not leg["target"].startswith("x86_64-unknown-linux"),
    ),
    "kotlin-android-natives": ("Android libraries cannot execute on the runner", every_leg),
    "homebrew-bottles": ("bottles are built from the published formula after the release", every_leg),
    "publish-integrations-npm": ("publishes JavaScript packages and builds no native artifact", every_leg),
}


def matrix_legs(matrix: dict) -> list[dict]:
    axes = {key: values for key, values in matrix.items() if key not in {"include", "exclude"}}
    include = matrix.get("include", [])
    if not axes:
        return include
    legs = [dict(zip(axes, values, strict=True)) for values in itertools.product(*axes.values())]
    for entry in include:
        matched = [leg for leg in legs if all(leg[key] == entry[key] for key in axes if key in entry)]
        for leg in matched:
            leg.update(entry)
        if not matched:
            legs.append(entry)
    return legs


def unsmoked_native_legs(jobs: dict) -> list[str]:
    missing = []
    for name, job in jobs.items():
        matrix = job.get("strategy", {}).get("matrix")
        if matrix is None:
            continue
        steps = {step.get("name"): step for step in job["steps"]}
        covered = []
        for step_name, condition, program, covers in NATIVE_SMOKES.get(name, []):
            step = steps.get(step_name)
            if step is not None and step.get("if") == condition and program in step.get("run", ""):
                covered.append(covers)
        _, excused = UNSMOKED_LEGS.get(name, ("", lambda _leg: False))
        for leg in matrix_legs(matrix):
            if not excused(leg) and not any(covers(leg) for covers in covered):
                missing.append(f"{name}: {leg}")
    return missing


def test_every_native_build_leg_runs_an_extraction_smoke() -> None:
    jobs = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]
    assert unsmoked_native_legs(jobs) == []

    ffi = jobs["c-ffi-libraries"]
    smoke = "Extract a document through the C FFI archive"
    without = {**ffi, "steps": [step for step in ffi["steps"] if step.get("name") != smoke]}
    assert len(unsmoked_native_legs({"c-ffi-libraries": without})) == 4
    assert unsmoked_native_legs({"new-natives": {"strategy": {"matrix": {"os": ["macos-26"]}}, "steps": []}}) == [
        "new-natives: {'os': 'macos-26'}"
    ]


def test_extraction_smokes_run_from_the_workflow_revision_before_the_upload() -> None:
    jobs = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]
    checked = 0
    for name, job in jobs.items():
        steps = job.get("steps", [])
        smokes = [index for index, step in enumerate(steps) if ".smoke-tools/" in step.get("run", "")]
        if not smokes:
            continue
        [checkout] = [index for index, step in enumerate(steps) if step.get("with", {}).get("path") == ".smoke-tools"]
        assert steps[checkout]["with"]["ref"] == "${{ github.workflow_sha }}", name
        sparse_paths = steps[checkout]["with"]["sparse-checkout"].splitlines()
        expected_paths = ["scripts/ci/"]
        if name == "wasm-bindings":
            expected_paths.append("fixtures/images/test_hello_world.png")
        assert sparse_paths == expected_paths, name
        uploads = [index for index, step in enumerate(steps) if "actions/upload-artifact@" in step.get("uses", "")]
        assert checkout < smokes[0] < uploads[0], name
        checked += 1
    assert checked == 12


def test_wasm_release_smoke_requires_ocr_for_compressed_tessdata() -> None:
    jobs = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]
    steps = jobs["wasm-bindings"]["steps"]
    [smoke] = [step for step in steps if "smoke_test_wasm.mjs" in step.get("run", "")]
    model_source = Path("crates/xberg-tesseract/src/lib.rs")
    marker = '"/eng.traineddata.zlib"'
    source = (WORKFLOW.parents[2] / model_source).read_text(encoding="utf-8")
    assert f'include_bytes!(concat!(env!("OUT_DIR"), {marker}))' in source

    # A missing marker (git grep status 1) leaves only the bundle argument.
    assert [line.strip() for line in smoke["run"].splitlines() if not line.lstrip().startswith("#")] == [
        "smoke_args=(crates/xberg-wasm/pkg/web)",
        f"if git grep -q -F '{marker}' HEAD -- {model_source.as_posix()}; then",
        "smoke_args+=(.smoke-tools/fixtures/images/test_hello_world.png)",
        "else",
        "grep_status=$?",
        'if [[ "$grep_status" -ne 1 ]]; then',
        'exit "$grep_status"',
        "fi",
        "fi",
        'node .smoke-tools/scripts/ci/smoke_test_wasm.mjs "${smoke_args[@]}"',
    ]


def test_php_smoke_checkout_carries_the_probe_and_fixture() -> None:
    block = job_block(WORKFLOW.read_text(), "php-extension")
    tools = block.split("      - name: Checkout release verification tools", 1)[1].split("      - name:", 1)[0]
    for path in (
        "scripts/ci/smoke-test-php-debian12.sh",
        "scripts/ci/smoke-test-php-windows.sh",
        "scripts/ci/smoke_test_php_extension.php",
        "scripts/ci/fixtures/musl-python-smoke.pdf",
    ):
        assert f"\n            {path}\n" in tools, path


def test_node_musl_smoke_uses_workflow_launcher_with_release_checkout() -> None:
    block = job_block(WORKFLOW.read_text(), "node-bindings-musl")
    assert "ref: ${{ needs.prepare.outputs.checkout_ref }}" in block
    launcher = block.split("      - name: Check out Node smoke launcher", 1)[1].split("      - name:", 1)[0]
    assert "ref: ${{ github.workflow_sha }}" in launcher
    assert "path: .release-tools" in launcher
    assert "sparse-checkout: scripts/ci/smoke-test-musl-node-binding.sh" in launcher
    assert (
        'bash .release-tools/scripts/ci/smoke-test-musl-node-binding.sh "staging/npm/${platform}" "$GITHUB_WORKSPACE"'
        in block
    )


def test_node_musl_launcher_loads_packed_release_entry_points() -> None:
    launcher = Path(__file__).with_name("smoke-test-musl-node-binding.sh")
    mount = '  -v "$PACKAGE_DIR:/package:ro" \\' + "\n"
    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        release = root / "release"
        staged = root / "staged"
        staged.mkdir()
        (staged / "xberg.node").touch()
        for name in (
            "crates/xberg-node/index.js",
            "crates/xberg-node/binding.cjs",
            "scripts/ci/fixtures/musl-python-smoke.pdf",
            "scripts/ci/smoke_test_node_binding.js",
        ):
            path = release / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.touch()

        docker = root / "docker"
        docker.write_text('#!/bin/sh\nprintf "%s\\n" "$@"\n')
        docker.chmod(0o755)
        env = {**os.environ, "PATH": f"{root}{os.pathsep}{os.environ['PATH']}"}
        command = ["bash", str(launcher), str(staged), str(release)]
        expected = f"{release.resolve()}/crates/xberg-node"

        result = run(command, root, env)
        assert result.returncode == 0, result.stderr

        def assert_mounts(output: str) -> None:
            assert f"{expected}:/package:ro" in output.splitlines(), "missing release package mount"
            assert "npm pack /package --ignore-scripts" in output
            assert "npm pack /native --ignore-scripts" in output
            assert '"./$archive" "./$platform_archive"' in output
            assert r"import { extract } from \"@xberg-io/xberg\"" in output
            assert r"require.resolve(\"@xberg-io/xberg\")" in output
            assert 'node /smoke/smoke_test_node_binding.js "$entry"' in output

        assert_mounts(result.stdout)

        source = launcher.read_text()
        assert source.count(mount) == 1
        broken = root / launcher.name
        broken.write_text(source.replace(mount, "", 1))
        result = run(["bash", str(broken), str(staged), str(release)], root, env)
        assert result.returncode == 0, result.stderr
        with rejected_contract("missing release package mount"):
            assert_mounts(result.stdout)


def assert_go_zig_install_is_gnu_only(block: str) -> None:
    setup = block.split("      - name: Set up mise and install Zig", 1)[1].split("      - ", 1)[0]
    assert "uses: xberg-io/actions/setup-mise@v1" in setup
    assert "install-args: zig" in setup
    assert "\n        if:" not in setup, "musl still needs mise to run its packaging task"
    expected = "install: ${{ contains(matrix.target, '-linux-gnu') && 'true' || 'false' }}"
    assert expected in setup, "Zig installation must be restricted to GNU targets"


def test_go_zig_install_keeps_mise_on_the_musl_legs() -> None:
    block = job_block(WORKFLOW.read_text(), "go-ffi-libraries")
    assert_go_zig_install_is_gnu_only(block)
    mutated = re.sub(r"(?m)^          install: .*\n", "", block, count=1)
    assert mutated != block
    with rejected_contract("Zig installation must be restricted to GNU targets"):
        assert_go_zig_install_is_gnu_only(mutated)


def test_glibc_native_closures_are_strictly_verified() -> None:
    workflow = WORKFLOW.read_text()
    for job in ("csharp-natives", "dart-server-natives"):
        block = job_block(workflow, job)
        vendor = block.index("scripts/ci/vendor-native-closure.sh")
        verify = block.index("scripts/ci/verify-glibc-floor.sh")
        assert vendor < verify, f"{job} verifies before vendoring its closure"


def test_gnu_cli_glibc_floor_matches_the_wheel_tags_and_is_gated() -> None:
    workflow = WORKFLOW.read_text()
    root = WORKFLOW.parents[2]
    floor = re.search(r'(?m)^  CLI_GNU_GLIBC_FLOOR: "(\d+)\.(\d+)"$', workflow)
    assert floor is not None
    tags = re.findall(r'"manylinux_(\d+)_(\d+)_\w+"', (root / "cli-proxy/pypi/hatch_build.py").read_text())
    assert tags == [floor.groups()] * 2
    downloader = (root / "cli-proxy/pypi/xberg_cli/downloader.py").read_text()
    assert f"_MIN_GNU_GLIBC = ({floor[1]}, {floor[2]})" in downloader

    block = job_block(workflow, "cli-binaries")
    gate = (
        'run: bash .release-tools/scripts/ci/verify-glibc-floor.sh "xberg-cli-${TARGET}.tar.gz" "$CLI_GNU_GLIBC_FLOOR"'
    )
    assert block.count(gate) == 1
    assert block.index("      - name: Package CLI artifact\n") < block.index(gate)
    assert "            scripts/ci/verify-glibc-floor.sh\n" in block


def test_cli_release_enables_metal_only_for_macos_arm64() -> None:
    block = job_block(WORKFLOW.read_text(), "cli-binaries")
    macos_arm64 = re.search(
        r"os: macos-26,\s+target: aarch64-apple-darwin,\s+"
        r'extra_cargo_args: "([^"]+)"',
        block,
    )
    assert macos_arm64 is not None
    assert "candle-metal" in macos_arm64.group(1).split(",")
    assert block.count("candle-metal") == 1


def test_cli_archives_have_no_suffixed_variant() -> None:
    # The no-GPL Windows ZIP is gone: heifer leaves no codec to compile out. ~keep
    block = workflow_job(WORKFLOW, "cli-binaries")
    assert not [entry for entry in matrix_entries(block) if entry.get("archive_suffix") or entry.get("cargo_features")]
    assert "archive_suffix" not in WORKFLOW.read_text()


def test_python_manylinux_arm64_requires_thin_lto_in_container() -> None:
    block = job_block(WORKFLOW.read_text(), "python-wheels")
    [matrix] = re.findall(r"(?m)^        os: \[([^\]]+)\]$", block)
    runners = matrix.split(", ")
    assert "ubuntu-24.04-arm" in runners
    [environment] = re.findall(r"(?m)^          cibw-environment: >-\n((?: {12}[^\n]+\n)+)", block)
    [selector] = re.findall(r"\$\{\{ (.+) \}\}", environment)
    [guard] = re.findall(r"(?ms)^          cibw-before-build-linux: \|\n(.*?)^            pip install", block)
    lto_key = "CARGO_PROFILE_RELEASE_LTO"
    for runner in runners:
        resolved = evaluate_expression(selector, {"matrix": {"os": runner}})
        rendered = environment.replace("${{ " + selector + " }}", str(resolved))
        lto_flags = [flag for flag in shlex.split(rendered) if flag.startswith(lto_key + "=")]
        assert lto_flags == ([lto_key + "=thin"] if runner == "ubuntu-24.04-arm" else []), runner

    for arch, lto, expected in [
        ("aarch64", "thin", 0),
        ("aarch64", "", 1),
        ("aarch64", "fat", 1),
        ("x86_64", "", 0),
    ]:
        script = 'uname() { printf "%s\\n" "$TEST_ARCH"; }\n'
        result = run(
            ["bash", "-c", script + textwrap.dedent(guard)],
            WORKFLOW.parent,
            env={"TEST_ARCH": arch, lto_key: lto},
        )
        assert result.returncode == expected, (arch, lto, result.stderr)
        if expected:
            assert "ARM64 manylinux build requires CARGO_PROFILE_RELEASE_LTO=thin" in result.stderr


ORT_TOOLS = ".ort-tools"
ORT_ACTION = ".github/actions/setup-onnx-runtime"
ORT_SCRIPTS = "scripts/ci/actions/setup-onnx-runtime"


def assert_ort_tools_checkout(steps: list[dict], job: str) -> None:
    checkouts = [index for index, step in enumerate(steps) if step.get("uses") == "actions/checkout@v7"]
    tools = [index for index in checkouts if (steps[index].get("with") or {}).get("path") == ORT_TOOLS]
    assert len(tools) == 1, (job, "one workflow-revision ONNX Runtime checkout before the setup")
    step = steps[tools[0]]
    assert "if" not in step, job
    assert step["with"]["ref"] == "${{ github.workflow_sha }}", job
    assert step["with"]["persist-credentials"] is False, job
    assert step["with"]["sparse-checkout-cone-mode"] is False, job
    assert step["with"]["sparse-checkout"].split() == [f"{ORT_ACTION}/", f"{ORT_SCRIPTS}/"], job
    sources = [index for index in checkouts if "path" not in (steps[index].get("with") or {})]
    assert sources and max(sources) < tools[0], (job, "a later source checkout would clean the tools away")


def test_publish_runs_onnx_runtime_setup_from_the_workflow_revision() -> None:
    # A retried older tag checks out source whose action, stager and pins can predate the
    # runtime version this workflow selects. ~keep
    text = WORKFLOW.read_text()
    assert f"uses: ./{ORT_ACTION}" not in text
    sites = {}
    for name, job in yaml.safe_load(text)["jobs"].items():
        steps = job.get("steps", [])
        calls = [index for index, step in enumerate(steps) if ORT_ACTION in str(step.get("uses", ""))]
        if not calls:
            continue
        for index in calls:
            assert steps[index]["uses"] == f"./{ORT_TOOLS}/{ORT_ACTION}", (name, steps[index].get("name"))
        assert_ort_tools_checkout(steps[: calls[0]], name)
        sites[name] = len(calls)
    assert sites == {
        "python-wheels": 1,
        "node-bindings": 1,
        "php-extension": 2,
        "cli-binaries": 2,
        "go-ffi-libraries": 1,
        "c-ffi-libraries": 1,
        "java-natives": 1,
        "csharp-natives": 1,
        "elixir-natives": 1,
        "dart-server-natives": 1,
    }, sites


def test_onnx_runtime_action_resolves_scripts_beside_itself() -> None:
    root = WORKFLOW.parents[2]
    action = yaml.safe_load((root / ORT_ACTION / "action.yml").read_text())
    runs = {step["name"]: step for step in action["runs"]["steps"] if "run" in step}
    beside = f"/../../../{ORT_SCRIPTS}/"
    assert runs["Prepare ONNX Runtime (Linux)"]["run"].startswith(f'"$GITHUB_ACTION_PATH{beside}linux.sh" ')
    assert runs["Prepare ONNX Runtime (macOS)"]["run"].startswith(f'"$GITHUB_ACTION_PATH{beside}macos.sh" ')
    assert runs["Prepare ONNX Runtime (Windows)"]["run"].startswith(f'& "$env:GITHUB_ACTION_PATH{beside}windows.ps1" ')
    assert (
        f'"${{ORT_CHECKSUMS_FILE:-$GITHUB_ACTION_PATH{beside}checksums.sha256}}"'
        in runs["Digest ONNX Runtime pins"]["run"]
    )
    assert len(runs) == 4, sorted(runs)
    with tempfile.TemporaryDirectory() as directory:
        tools = Path(directory) / "tools"
        shutil.copytree(root / ORT_ACTION, tools / ORT_ACTION)
        shutil.copytree(root / ORT_SCRIPTS, tools / ORT_SCRIPTS)
        workspace = Path(directory) / "workspace"
        (workspace / "runner").mkdir(parents=True)
        script = runs["Prepare ONNX Runtime (Linux)"]["run"]
        for key, value in {"ort-version": "1.32.0", "dest-dir": "out", "arch-id": "riscv64"}.items():
            script = script.replace("${{ inputs." + key + " }}", value)
        script = re.sub(r"\$\{\{ inputs\.[a-z-]+ \}\}", "", script)
        env = {
            **os.environ,
            "GITHUB_ACTION_PATH": str(tools / ORT_ACTION),
            "GITHUB_WORKSPACE": str(workspace),
            "GITHUB_ENV": str(workspace / "env"),
            "RUNNER_TEMP": str(workspace / "runner"),
        }
        result = run(["bash", "-c", script], workspace, env)
        assert result.returncode == 1, (result.returncode, result.stderr)
        assert "Unsupported Linux arch-id: riscv64" in result.stderr, result.stderr


def test_publish_docker_builds_each_dockerfile_with_its_own_onnx_runtime_pin() -> None:
    text = DOCKER_WORKFLOW.read_text()
    code = re.sub(r"(?m)^\s*#.*$", "", text)
    assert "ONNXRUNTIME_VERSION" not in code and not re.search(r"(?m)^ +ORT_VERSION:", code)
    root = WORKFLOW.parents[2]
    action = (root / ORT_ACTION / "action.yml").read_text()
    [default] = re.findall(r'(?m)^  ort-version:\n(?:    [^\n]*\n)*?    default: "([^"]+)"$', action)
    dockerfiles = sorted(set(re.findall(r"(?:dockerfile|file): (docker/Dockerfile[.\w-]+)", text)))
    pinned = {
        name: re.findall(r"(?m)^ARG ONNXRUNTIME_VERSION=(\S+)$", (root / name).read_text()) for name in dockerfiles
    }
    assert {name: pins for name, pins in pinned.items() if pins} == {
        "docker/Dockerfile.core": [default],
        "docker/Dockerfile.full": [default],
    }, pinned


def test_python_manylinux_verifies_onnx_runtime_before_extraction() -> None:
    with tempfile.TemporaryDirectory() as directory:
        _check_python_manylinux_onnx_runtime_verification(Path(directory))


def _check_python_manylinux_onnx_runtime_verification(tmp_path: Path) -> None:
    repo_root = WORKFLOW.parents[2]
    source_path = Path("scripts/ci/actions/setup-onnx-runtime")
    # A retried older tag lacks the stager, so publish loads it from the workflow revision. ~keep
    release_tools_path = Path(".ort-tools") / source_path
    project = tmp_path / "staged project"
    assert (repo_root / source_path / "stage-runtime.sh").is_file()
    for integrity_path in (source_path, release_tools_path):
        (project / integrity_path).mkdir(parents=True)
        (project / integrity_path / "stage-runtime.sh").write_text(
            '#!/usr/bin/env bash\nprintf "stage %s\\n" "$*"\nprintf "runner_temp %s\\n" "${RUNNER_TEMP##*/}"\n'
            'exit "${TEST_STAGE_STATUS:-0}"\n'
        )
    action = (repo_root / ".github/actions/setup-onnx-runtime/action.yml").read_text()
    [default] = re.findall(r'(?m)^  ort-version:\n(?:    [^\n]*\n)*?    default: "([^"]+)"$', action)
    stub = r"""
        uname() { printf '%s\n' "$TEST_ARCH"; }
        mktemp() {
          [[ "$*" == -d ]]
          command mkdir "$TMPDIR/ort-download"
          printf '%s\n' "$TMPDIR/ort-download"
        }
        curl() { echo "unexpected curl $*" >&2; return 99; }
        tar() { echo "unexpected tar $*" >&2; return 99; }
    """
    original_entries = set(tmp_path.iterdir())
    for filename, job_name, integrity_path in (
        ("publish.yaml", "python-wheels", release_tools_path),
        ("ci-python-wheel-smoke.yaml", "python-wheel-smoke", source_path),
    ):
        integrity = project / integrity_path
        workflow = workflow_job(WORKFLOW.with_name(filename), job_name)
        steps = workflow["steps"]
        [step] = [step for step in steps if step.get("uses") == "xberg-io/actions/build-python-wheels@v1"]
        if integrity_path == release_tools_path:
            assert_ort_tools_checkout(steps[: steps.index(step)], job_name)
        hook = step["with"]["cibw-before-build-linux"]
        assert hook.startswith("set -euo pipefail\n"), filename
        prefix, boundary, stage = hook.partition("\nort_version=")
        assert boundary and "curl " not in prefix and "tar " not in prefix, filename
        assert stage.count("stage-runtime.sh") == 1 and "curl " not in stage and "tar " not in stage, filename
        assert stage.startswith(f"{default}\n"), (filename, "inline ONNX Runtime must match the action default")
        assert f'ort_integrity="{{project}}/{integrity_path}"' in stage, filename
        script = textwrap.dedent(stub) + boundary + stage.replace("{project}", str(project))
        for uname, rid in (("x86_64", "linux-x64"), ("aarch64", "linux-arm64")):
            env = {**os.environ, "TEST_ARCH": uname, "TMPDIR": str(tmp_path)}
            expected = [f"stage {default} {rid} /opt/msort {integrity}/checksums.sha256", "runner_temp ort-download"]

            staged = run(["bash", "-euo", "pipefail", "-c", script], tmp_path, env)
            assert staged.returncode == 0, (filename, uname, staged.stderr)
            assert staged.stdout.splitlines() == expected, (filename, uname, staged)
            assert set(tmp_path.iterdir()) == original_entries, (filename, uname)

            rejected = run(["bash", "-euo", "pipefail", "-c", script], tmp_path, {**env, "TEST_STAGE_STATUS": "7"})
            assert rejected.returncode == 7 and rejected.stdout.splitlines() == expected, (filename, uname, rejected)
            assert set(tmp_path.iterdir()) == original_entries, (filename, uname)


def test_docker_preflight_checks_out_the_resolved_candidate() -> None:
    block = job_block(DOCKER_WORKFLOW.read_text(), "check-docker")
    assert "ref: ${{ needs.prepare.outputs.checkout_ref }}" in block
    assert "ref: ${{ needs.prepare.outputs.tag }}" not in block


def test_xberg_unit_artifacts_are_reclaimed_before_workspace_tests() -> None:
    script = RUST_UNIT_SCRIPT.read_text()
    xberg = script.index('cargo test --locked --no-fail-fast -p xberg --features "$xberg_test_features"')
    workspace = script.index('echo "=== cargo test --workspace (all features, excluding xberg) ==="', xberg)
    between = script[xberg:workspace]
    assert re.search(r"(?m)^ +cargo clean -p xberg \|\| exit$", between) is not None


def test_rust_unit_shards_cover_every_phase_and_integration_slice_once_per_os() -> None:
    workflow_text = (WORKFLOW.parent / "ci-rust-execution.yaml").read_text()
    jobs = yaml.safe_load(workflow_text)["jobs"]
    legs = jobs["rust-tests"]["strategy"]["matrix"]["include"]
    assert legs, "the rust-tests matrix lists no legs"
    counts = set()
    for os_name in sorted({leg["os"] for leg in legs}):
        own = [leg for leg in legs if leg["os"] == os_name]
        phases = [phase for leg in own for phase in leg["phases"].split(",")]
        assert sorted(phases.count(p) for p in ("lib", "workspace")) == [1, 1], (os_name, phases)
        assert set(phases) == {"lib", "integration", "workspace"}, (os_name, phases)
        assert len({leg["leg"] for leg in own}) == len(own), f"{os_name} repeats a leg name"
        assert sum(1 for leg in own if leg["doctests"]) == 1, f"{os_name} must run doctests in exactly one leg"
        specs = [leg["shard"] for leg in own if "integration" in leg["phases"].split(",")]
        parsed = [tuple(map(int, spec.split("/"))) for spec in specs]
        count = parsed[0][1]
        assert {c for _, c in parsed} == {count}, (os_name, specs)
        assert sorted(i for i, _ in parsed) == list(range(count)), f"{os_name} integration shards {specs}"
        counts.add(count)
    checked = re.search(r"check-test-shards\.sh ([0-9 ]+)$", jobs["rust-test-shard-coverage"]["steps"][-1]["run"])
    assert checked is not None
    assert counts == set(map(int, checked[1].split())), "the coverage job must check every shard count in the matrix"
    step = [s for s in jobs["rust-tests"]["steps"] if s.get("name", "").startswith("Run tests")]
    assert len(step) == 1
    assert step[0]["env"]["XBERG_TEST_PHASES"] == "${{ matrix.phases }}"
    assert step[0]["env"]["XBERG_TEST_SHARD"] == "${{ matrix.shard }}"
    assert not any(s.get("name") in ("Run tests", "Run doctests") for s in jobs["rust"]["steps"]), (
        "the lint job must not repeat the unit suite or the doctests"
    )


def test_rust_ci_enables_bundled_oem_regressions_on_every_platform() -> None:
    root = WORKFLOW.parents[2]
    regression = (root / "crates/xberg/tests/tesseract_engine_mode.rs").read_text()
    assert '#![cfg(all(feature = "ocr", feature = "bundle-tessdata-eng"))]' in regression
    assert len(re.findall(r"#\[tokio::test\]", regression)) == 4
    sources = (
        (RUST_UNIT_SCRIPT.read_text(), "xberg_test_features"),
        ((WORKFLOW.parent / "ci-rust-execution.yaml").read_text(), "features"),
    )
    checked = 0
    for system, machine in (("Linux", "x86_64"), ("Linux", "aarch64"), ("Darwin", "arm64")):
        selected = []
        for source, variable in sources:
            selection = re.search(
                rf"(?m)^ +{variable}=full,[^\n]+\n +if .*?\n.*?^ +fi$",
                source,
                re.DOTALL,
            )
            assert selection is not None, variable
            shell = (
                ('uname() { if [ "$1" = "-s" ]; then printf "%s\\n" "$2"; else printf "%s\\n" "$3"; fi; }\n')
                .replace('"$2"', f'"{system}"')
                .replace('"$3"', f'"{machine}"')
            )
            result = run(
                ["bash", "-euo", "pipefail", "-c", shell + selection[0] + f'\nprintf "%s\\n" "${{{variable}}}"'],
                root,
            )
            assert result.returncode == 0, result.stderr
            features = set(result.stdout.splitlines()[-1].split(","))
            base = {"full-no-candle"} if (system, machine) == ("Linux", "aarch64") else {"full"}
            required = {"api-compat", "formula-recognition", "classification-onnx", "bundle-tessdata-eng"}
            assert features == base | required, (
                system,
                machine,
                variable,
                features,
            )
            selected.append(features)
            checked += 1
        assert selected[0] == selected[1], (system, machine, selected)
    assert checked == 6


def prepare_step(name: str) -> str:
    prepare = job_block(WORKFLOW.read_text(), "prepare")
    step = re.search(rf"(?ms)^      - name: {re.escape(name)}\n(.*?)(?=^      - |\Z)", prepare)
    assert step is not None, name
    return step[1]


def test_initial_release_checkout_pins_omitted_ref_dry_runs() -> None:
    checkout = prepare_step("Checkout")
    ref = re.search(r"(?m)^          ref: \$\{\{ (.+) \}\}$", checkout)
    assert ref is not None
    expression = ref[1]
    mismatches = []
    checked = 0
    for dry, payload_dry in itertools.product((False, True, "false", "true", None), repeat=2):
        for (republish, explicit_ref, tag), from_payload in itertools.product(
            ((False, "", ""), (False, "chosen", ""), (False, "", "v1"), (True, "", ""), (True, "chosen", "v1")),
            (False, True),
        ):
            typed = {"republish": republish, "ref": explicit_ref, "tag": tag}
            absent = {"republish": None, "ref": "", "tag": ""}
            context = {
                "inputs": {**(absent if from_payload else typed), "dry_run": dry},
                "github": {
                    "event": {
                        "repository": {"default_branch": "main"},
                        "client_payload": {**(typed if from_payload else absent), "dry_run": payload_dry},
                    },
                    "sha": "frozen-dispatch-sha",
                    "ref": "refs/heads/main",
                },
            }
            expected = (
                (explicit_ref or "main")
                if republish and any(value is True or value == "true" for value in (dry, payload_dry))
                else explicit_ref
                or tag
                or (
                    "frozen-dispatch-sha"
                    if any(value is True or value == "true" for value in (dry, payload_dry))
                    else "refs/heads/main"
                )
            )
            actual = evaluate_expression(expression, context)
            if actual != expected:
                mismatches.append((dry, payload_dry, republish, explicit_ref, tag, actual, expected))
            checked += 1
    assert checked == 250
    assert not mismatches, mismatches


EXPECTED_SOURCE_CHECKOUTS = 51
# These publish from the tag itself: one tags the Go modules at it, the other verifies the manifest
# it pins. Neither runs on a dry run.
TAG_CHECKOUT_JOBS = ("tag-go-module", "verify-swift-release")
# Jobs of the plugins-only dispatch, which skips `prepare` and every build.
PLUGINS_ONLY_JOBS = ("dispatch-plugin-npm", "dispatch-plugin-hermes")


def checkouts_off_the_recorded_commit(workflow: dict) -> tuple[int, list[tuple[str, str]]]:
    """Resolve every source checkout of a dry run and of a release through `prepare`'s outputs.

    Returns how many source checkouts were examined and those that name anything but the commit
    `prepare` records. Helper scripts in dot directories and other repositories are not sources.
    """
    jobs = workflow["jobs"]
    recorded = "recorded-commit"
    steps_context = {
        "release_source": {"outputs": {"commit": recorded}},
        "meta": {"outputs": {"ref": "dispatch-head", "checkout_ref": "dispatch-head", "tag": "v1"}},
        "php_source": {"outputs": {"sha": "php-source-commit"}},
    }
    # The PHP step resolves whatever it is given, so its output is its input.
    [php] = [s for s in jobs["prepare"]["steps"] if s.get("id") == "php-source"]
    php_input = php["env"]["PHP_CHECKOUT_REF"].removeprefix("${{").removesuffix("}}").strip()
    steps_context["php_source"]["outputs"]["sha"] = evaluate_expression(php_input, {"steps": steps_context})

    def resolve(value: str, context: dict) -> str:
        return re.sub(r"\$\{\{ (.+?) \}\}", lambda match: str(evaluate_expression(match[1], context)), str(value))

    outputs = {
        name: value
        for name, value in jobs["prepare"]["outputs"].items()
        if name in ("ref", "checkout_ref", "source_sha", "php_checkout_sha", "tag")
    }
    prepared = {key: resolve(value, {"steps": steps_context}) for key, value in outputs.items()}
    examined = 0
    offenders = []
    for name, job in jobs.items():
        if name == "prepare" or name in PLUGINS_ONLY_JOBS:
            continue
        for step in job.get("steps", []):
            if not str(step.get("uses", "")).startswith("actions/checkout@"):
                continue
            inputs = step.get("with") or {}
            ref = str(inputs.get("ref", ""))
            if "repository" in inputs:
                continue
            tools = str(inputs.get("path", "")).startswith(".") and ref in (
                "${{ github.workflow_sha }}",
                "${{ github.sha }}",
            )
            if tools:
                continue
            # A retry of an older release publishes its artifacts with this revision's helpers.
            if name == "publish-pypi" and ref == "${{ github.workflow_sha }}":
                continue
            if name in TAG_CHECKOUT_JOBS and ref == "refs/tags/${{ needs.prepare.outputs.tag }}":
                continue
            examined += 1
            resolved = {
                resolve(
                    ref,
                    {
                        "github": {"sha": "dispatch-head", "workflow_sha": "dispatch-head"},
                        "needs": {"prepare": {"outputs": prepared | {"dry_run": dry_run}}},
                    },
                )
                for dry_run in ("true", "false")
            }
            if resolved != {recorded}:
                offenders.append((name, ref))
    return examined, offenders


def test_every_source_checkout_builds_the_commit_the_dry_run_records() -> None:
    workflow = yaml.safe_load(WORKFLOW.read_text())
    examined, offenders = checkouts_off_the_recorded_commit(workflow)
    assert not offenders, offenders
    assert examined == EXPECTED_SOURCE_CHECKOUTS, examined

    for ref in ("${{ github.sha }}", "${{ needs.prepare.outputs.tag }}", None):
        mutated = copy.deepcopy(workflow)
        [step] = [s for s in mutated["jobs"]["python-sdist"]["steps"] if "/checkout@" in str(s.get("uses"))]
        step["with"].pop("ref") if ref is None else step["with"].update(ref=ref)
        assert checkouts_off_the_recorded_commit(mutated)[1] == [("python-sdist", ref or "")], ref

    mutated = copy.deepcopy(workflow)
    mutated["jobs"]["prepare"]["outputs"]["checkout_ref"] = "${{ steps.meta.outputs.checkout_ref }}"
    assert checkouts_off_the_recorded_commit(mutated)[1]


def test_releases_are_serialised_per_tag_on_every_trigger() -> None:
    concurrency = yaml.safe_load(WORKFLOW.read_text())["concurrency"]
    assert concurrency == {
        "group": "publish-${{ inputs.tag || github.event.release.tag_name || github.event.client_payload.tag "
        "|| inputs.ref || github.ref_name }}",
        "cancel-in-progress": False,
    }


def test_real_publication_requires_the_exact_verified_annotated_tag() -> None:
    name = "Require the signed release tag"
    prepare = release_jobs(WORKFLOW)["prepare"]["steps"]
    pubdev = release_jobs(PUBDEV_WORKFLOW)["publish-pub"]["steps"]
    main = next(step for step in prepare if step.get("name") == name)
    direct = next(step for step in pubdev if step.get("name") == name)
    assert job_if_expression_of(main) == "steps.meta.outputs.dry_run != 'true'"
    assert "if" not in direct
    assert main["shell"] == direct["shell"] == "bash"
    assert main["run"] == direct["run"]
    assert main["env"] == {
        "GH_TOKEN": "${{ github.token }}",
        "COMMIT": "${{ steps.release-source.outputs.commit }}",
        "TAG": "${{ steps.meta.outputs.tag }}",
    }
    assert direct["env"] == {**main["env"], "TAG": "${{ github.ref_name }}"}
    assert not any("retag-for-republish@" in step.get("uses", "") for step in prepare)

    tag, commit, tag_object, other = "v2.0.0-rc.1", "a" * 40, "b" * 40, "c" * 40
    ref = {"ref": f"refs/tags/{tag}", "object": {"type": "tag", "sha": tag_object}}
    obj = {
        "sha": tag_object,
        "tag": tag,
        "object": {"type": "commit", "sha": commit},
        "verification": {"verified": True, "reason": "valid"},
    }
    cases = (
        ("verified", ref, obj, 0),
        ("lightweight", {**ref, "object": {"type": "commit", "sha": commit}}, obj, 1),
        ("other ref", {**ref, "ref": "refs/tags/v2.0.0-rc.2"}, obj, 1),
        ("unknown object", {**ref, "object": {"type": "tag", "sha": other}}, obj, 1),
        ("different object", ref, {**obj, "sha": other}, 1),
        ("different tag name", ref, {**obj, "tag": "v2.0.0-rc.2"}, 1),
        ("different commit", ref, {**obj, "object": {"type": "commit", "sha": other}}, 1),
        ("noncommit target", ref, {**obj, "object": {"type": "tag", "sha": commit}}, 1),
        ("unsigned", ref, {**obj, "verification": {"verified": False, "reason": "unsigned"}}, 1),
        ("unverified", ref, {**obj, "verification": {"verified": False, "reason": "unknown_key"}}, 1),
    )
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        gh = root / "gh"
        gh.write_text(
            "#!/bin/sh\n"
            'case "$2" in\n'
            f"  repos/owner/repo/git/ref/tags/{tag}) cat ref.json ;;\n"
            f"  repos/owner/repo/git/tags/{tag_object}) cat tag.json ;;\n"
            "  *) exit 3 ;;\n"
            "esac\n"
        )
        gh.chmod(0o755)
        env = {
            **os.environ,
            "PATH": f"{root}{os.pathsep}{os.environ['PATH']}",
            "GITHUB_REPOSITORY": "owner/repo",
            "COMMIT": commit,
            "TAG": tag,
        }
        for name, ref_result, object_result, expected in cases:
            (root / "ref.json").write_text(json.dumps(ref_result))
            (root / "tag.json").write_text(json.dumps(object_result))
            result = run(["bash", "-c", main["run"]], root, env)
            assert result.returncode == expected, (name, result.stdout, result.stderr)


def run_dry_run_gate(
    artifacts: list[dict], runs: dict[int, dict], *, tagged_checkout: bool = False
) -> subprocess.CompletedProcess[str]:
    [step] = [
        s
        for s in release_jobs(WORKFLOW)["prepare"]["steps"]
        if s.get("name") == "Require a green dry run of this commit"
    ]
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / "artifacts.json").write_text(json.dumps({"artifacts": artifacts}))
        for run_id, body in runs.items():
            (root / f"run-{run_id}.json").write_text(json.dumps(body))
        gh = root / "gh"
        gh.write_text(
            "#!/bin/sh\n"
            'case "$2" in\n'
            f"  'repos/owner/repo/actions/artifacts?name=publish-dry-run-abc123&per_page=100') cat '{root}/artifacts.json' ;;\n"
            f"""  repos/owner/repo/actions/runs/*) cat "{root}/run-${{2##*/}}.json" ;;\n"""
            '  *) echo "unexpected: $2" >&2; exit 3 ;;\n'
            "esac\n"
        )
        gh.chmod(0o755)
        if tagged_checkout:
            git_executable = root / "git"
            git_executable.write_text(
                '#!/bin/sh\n[ "$*" = "rev-parse --quiet --verify refs/tags/v2.0.0^{commit}" ] || exit 3\necho abc123\n'
            )
            git_executable.chmod(0o755)
        env = {
            **os.environ,
            "PATH": f"{root}{os.pathsep}{os.environ['PATH']}",
            "GITHUB_REPOSITORY": "owner/repo",
            "COMMIT": "abc123",
            "TAG": "v2.0.0",
        }
        return run(["bash", "-c", step["run"]], root, env)


def test_a_real_release_requires_a_green_dry_run_of_the_same_commit() -> None:
    green = {"conclusion": "success", "path": ".github/workflows/publish.yaml@main", "event": "workflow_dispatch"}
    found = [{"expired": False, "workflow_run": {"id": 7}}]
    passed = run_dry_run_gate(found, {7: green})
    assert passed.returncode == 0, passed.stdout + passed.stderr

    command = (
        "gh workflow run publish.yaml --ref <a branch or tag at abc123> -f tag=v2.0.0 -f ref=abc123 -f dry_run=true"
    )
    rejected = {
        "no dry run": ([], {}),
        "expired": ([{"expired": True, "workflow_run": {"id": 7}}], {7: green}),
        "failed": (found, {7: {**green, "conclusion": "failure"}}),
        "still running": (found, {7: {**green, "conclusion": None}}),
        "other workflow": (found, {7: {**green, "path": ".github/workflows/ci-lint.yaml"}}),
        "pull request": (found, {7: {**green, "event": "pull_request"}}),
    }
    for case, (artifacts, runs) in rejected.items():
        result = run_dry_run_gate(artifacts, runs)
        assert result.returncode == 1, (case, result.stdout, result.stderr)
        assert command in result.stdout, case

    tagged = run_dry_run_gate([], {}, tagged_checkout=True)
    assert tagged.returncode == 1, tagged.stdout + tagged.stderr
    assert "gh workflow run publish.yaml --ref v2.0.0 -f tag=v2.0.0 -f ref=abc123 -f dry_run=true" in tagged.stdout
    assert "<v2.0.0>" not in tagged.stdout


def test_the_dry_run_gate_precedes_every_tag_and_release_mutation() -> None:
    prepare = release_jobs(WORKFLOW)["prepare"]
    assert prepare["permissions"] == {"contents": "read", "actions": "read"}
    names = [step.get("name") for step in prepare["steps"]]
    gate = names.index("Require a green dry run of this commit")
    signed = names.index("Require the signed release tag")
    assert names.index("Checkout") < gate < names.index("Resolve release metadata") < signed
    assert signed < names.index("Ensure GitHub Release exists for tag")
    assert prepare["steps"][names.index("Ensure GitHub Release exists for tag")]["with"]["target"] == (
        "${{ steps.release-source.outputs.commit }}"
    )
    [upload] = [s for s in prepare["steps"] if "/upload-artifact@" in str(s.get("uses"))]
    assert upload["with"]["name"] == "publish-dry-run-${{ steps.meta.outputs.target_sha }}"

    condition = job_if_expression_of(prepare["steps"][gate])
    for dry_input, dry_payload, expected in (
        (False, None, True),
        (None, None, True),
        (True, None, False),
        ("true", None, False),
        (None, True, False),
        (None, "true", False),
    ):
        context = {"inputs": {"dry_run": dry_input}, "github": {"event": {"client_payload": {"dry_run": dry_payload}}}}
        assert evaluate_condition(condition, context) is expected, (dry_input, dry_payload)

    recorded = job_if_expression_of(upload)
    for dry_run, targets, expected in (
        ("true", "", True),
        ("true", "all", True),
        ("true", "python", False),
        ("false", "all", False),
    ):
        context = {
            "steps": {"meta": {"outputs": {"dry_run": dry_run}}},
            "inputs": {"targets": targets},
            "github": {"event": {"client_payload": {"targets": ""}}},
        }
        assert evaluate_condition(recorded, context) is expected, (dry_run, targets)


def test_direct_pubdev_requires_same_dry_run_proof_before_publishing() -> None:
    workflow = yaml.safe_load(PUBDEV_WORKFLOW.read_text())
    assert workflow["permissions"]["actions"] == "read"
    steps = workflow["jobs"]["publish-pub"]["steps"]
    checkout = next(step for step in steps if step.get("id") == "release-source")
    signed = next(step for step in steps if step.get("name") == "Require the signed release tag")
    gate = next(step for step in steps if step.get("name") == "Require a green dry run of this commit")
    dart = next(step for step in steps if step.get("uses") == "dart-lang/setup-dart@v1")
    publisher = next(step for step in steps if step.get("uses") == "xberg-io/actions/publish-pub@v1")
    assert steps.index(checkout) < steps.index(signed) < steps.index(gate) < steps.index(dart) < steps.index(publisher)
    assert checkout["uses"] == "actions/checkout@v7"
    assert checkout["with"]["ref"] == "${{ inputs.ref || github.ref }}"
    assert "if" not in gate
    assert gate["env"] == {
        "GH_TOKEN": "${{ github.token }}",
        "COMMIT": "${{ steps.release-source.outputs.commit }}",
        "TAG": "${{ github.ref_name }}",
    }

    [parent_gate] = [step for step in release_jobs(WORKFLOW)["prepare"]["steps"] if step.get("name") == gate["name"]]
    # The stubbed parent tests exercise this exact inline Bash body in both workflows.
    assert gate["shell"] == parent_gate["shell"]
    assert gate["run"] == parent_gate["run"]


def test_a_dry_run_fails_unless_it_builds_the_commit_it_names() -> None:
    steps = release_jobs(WORKFLOW)["prepare"]["steps"]
    names = [step.get("name") for step in steps]
    guard = steps[names.index("Require a dry run to build the requested commit")]
    record = names.index("Record the commit this dry run builds")
    assert names.index("Resolve release metadata") < steps.index(guard) < record
    assert guard["if"] == "steps.meta.outputs.dry_run == 'true'"
    assert guard["env"] == {
        "COMMIT": "${{ steps.release-source.outputs.commit }}",
        "BUILT": "${{ steps.meta.outputs.target_sha }}",
    }
    assert steps[record]["env"] == {"COMMIT": "${{ steps.meta.outputs.target_sha }}"}

    for commit, built, expected in (("abc123", "abc123", 0), ("abc123", "def456", 1), ("abc123", "", 1)):
        env = {**os.environ, "COMMIT": commit, "BUILT": built}
        result = run(["bash", "-c", guard["run"]], WORKFLOW.parents[2], env)
        assert result.returncode == expected, (commit, built, result.stdout, result.stderr)


def job_if_expression_of(step: dict) -> str:
    return " ".join(str(step["if"]).split()).removeprefix("${{").removesuffix("}}").strip()


def test_every_release_zigbuild_consumer_uses_the_verified_tool() -> None:
    validate_zigbuild_workflow(WORKFLOW.read_text() + PREPARE_SWIFT_WORKFLOW.read_text())


def test_zigbuild_wiring_gate_rejects_missing_wrong_and_early_installers() -> None:
    assert_zigbuild_negative_controls(WORKFLOW.read_text() + PREPARE_SWIFT_WORKFLOW.read_text())


def test_helm_publish_reads_dry_run_from_every_trigger() -> None:
    workflow = (WORKFLOW.parent / "publish-helm.yaml").read_text()
    [expression] = re.findall(r'(?m)^ +DRY_RUN="\$\{\{ (.+) \}\}"$', workflow)
    for dry_input, dry_payload, expected in (
        (True, None, "true"),
        ("true", None, "true"),
        (None, True, "true"),
        (None, "true", "true"),
        (False, None, "false"),
        (None, None, "false"),
    ):
        context = {"inputs": {"dry_run": dry_input}, "github": {"event": {"client_payload": {"dry_run": dry_payload}}}}
        rendered = str(evaluate_expression(expression, context)).lower()
        assert rendered == expected, (dry_input, dry_payload)


def test_the_chart_validator_is_installed_only_from_a_pinned_archive() -> None:
    workflow = yaml.safe_load((WORKFLOW.parent / "publish-helm.yaml").read_text())
    [step] = [s for s in workflow["jobs"]["publish-helm"]["steps"] if s.get("name") == "Install kubeconform"]
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / "curl").write_text('#!/bin/sh\nwhile [ "$1" != -o ]; do shift; done\necho other-bytes > "$2"\n')
        (root / "sudo").write_text(f"#!/bin/sh\ntouch '{root}/installed'\n")
        for name in ("curl", "sudo"):
            (root / name).chmod(0o755)
        env = {**os.environ, "PATH": f"{root}{os.pathsep}{os.environ['PATH']}", "RUNNER_TEMP": directory}
        result = run(["bash", "-e", "-c", step["run"]], root, env)
        assert result.returncode != 0, result.stdout + result.stderr
        assert "FAILED" in result.stdout, result.stdout + result.stderr
        assert not (root / "installed").exists()


def test_helm_publish_does_not_depend_on_the_cli_image_manifest() -> None:
    # The chart only references xberg:<version>, xberg:<version>-core and their -best twins
    # (ocr.tesseractModelSet=best). merge-docker is one
    # matrix job, so a cli leg that fails (cli/amd64 timing out leaves a single-arch digest,
    # which "Verify digests present" rejects) turns its aggregate result into `failure` and
    # skipped the chart for v1.3.6-v1.3.8. ~keep
    workflow = DOCKER_WORKFLOW.read_text()
    helm = job_block(workflow, "publish-helm")
    assert "merge-docker.result" not in helm
    assert re.search(r"(?m)^      - chart-images$", helm) is not None
    assert "needs.chart-images.result == 'success'" in helm
    images = job_block(workflow, "chart-images")
    assert "xberg-cli" not in images
    assert "ghcr.io/xberg-io/xberg:${{ needs.prepare.outputs.version }}" in images
    assert "ghcr.io/xberg-io/xberg:${{ needs.prepare.outputs.version }}-core" in images
    assert "ghcr.io/xberg-io/xberg:${{ needs.prepare.outputs.version }}-best" in images
    assert "ghcr.io/xberg-io/xberg:${{ needs.prepare.outputs.version }}-core-best" in images


def test_publish_contracts_run_in_ci() -> None:
    assert "mise run release:test:contracts" in CI_WORKFLOW.read_text()


def test_system_dependency_changes_trigger_rust_and_e2e_ci() -> None:
    workflows = ("ci-rust.yaml", "ci-e2e.yaml")
    required_paths = {"scripts/ci/install-system-deps/**", ".github/actions/install-system-deps/**"}
    checked = 0
    for name in workflows:
        workflow = (WORKFLOW.parent / name).read_text()
        push = re.search(r"(?ms)^on:\n  push:\n(.*?)(?=^  \S|^\S|\Z)", workflow)
        assert push is not None, f"{name} has no on.push block"
        paths = re.search(r"(?ms)^    paths:\n(.*?)(?=^    \S|\Z)", push.group(1))
        assert paths is not None, f"{name} has no on.push.paths block"
        patterns = set(re.findall(r'^      - "([^"\n]+)"$', paths.group(1), re.MULTILINE))
        assert required_paths <= patterns, f"{name} does not trigger for {sorted(required_paths - patterns)}"
        checked += 1
    assert checked == 2


def test_swift_static_library_builds_disable_host_extension_symbol_lookup() -> None:
    workflow = PREPARE_SWIFT_WORKFLOW.read_text()
    swift = job_block(workflow, "swift-target")
    setup = re.search(r"(?ms)^      - uses: xberg-io/actions/setup-rust@[^\n]+\n(.*?)(?=^      - |\Z)", swift)
    assert setup is not None
    assert 'macos-dynamic-lookup: "false"' in setup[1]
    assert "aarch64-apple-ios-sim" in swift
    assert "targets: ${{ matrix.target }}" in swift


def assert_swift_package_disables_host_extension_symbol_lookup(workflow: str) -> None:
    swift = job_block(workflow, "swift-package")
    setups = re.findall(r"(?ms)^      - uses: xberg-io/actions/setup-rust@[^\n]+\n(.*?)(?=^      - |\Z)", swift)
    assert len(setups) == 1, "one Swift package Rust setup step must be examined"
    settings = re.findall(r'^          macos-dynamic-lookup: "false"$', setups[0], re.MULTILINE)
    # Raised explicitly: pytest's assertion rewriting appends its own diff to an `assert` message,
    # and the callers compare the message exactly.
    if settings != ['          macos-dynamic-lookup: "false"']:
        raise AssertionError("Swift package must disable host extension lookup")


def test_swift_package_build_preserves_selective_callback_symbol_lookup() -> None:
    workflow = WORKFLOW.read_text()
    assert_swift_package_disables_host_extension_symbol_lookup(workflow)
    swift = job_block(workflow, "swift-package")
    setting = '          macos-dynamic-lookup: "false"'
    assert swift.count(setting) == 1
    for replacement in ["", '          macos-dynamic-lookup: "true"']:
        broken_swift = swift.replace(setting, replacement, 1)
        broken = workflow.replace(swift, broken_swift, 1)
        assert broken != workflow
        error_message = None
        try:
            assert_swift_package_disables_host_extension_symbol_lookup(broken)
        except AssertionError as error:
            error_message = str(error)
        assert error_message == "Swift package must disable host extension lookup"
    misplaced_swift = swift.replace(setting, "", 1).replace(
        "          package-dir: packages/swift", f"{setting}\n          package-dir: packages/swift", 1
    )
    assert misplaced_swift != swift
    error_message = None
    try:
        assert_swift_package_disables_host_extension_symbol_lookup(workflow.replace(swift, misplaced_swift, 1))
    except AssertionError as error:
        error_message = str(error)
    assert error_message == "Swift package must disable host extension lookup"


def test_memory_heavy_e2e_native_builds_use_thin_lto() -> None:
    workflow = (WORKFLOW.parent / "ci-e2e-execution.yaml").read_text()
    job = job_block(workflow, "e2e-tests")
    environment = re.search(r"(?ms)^    env:\n(.*?)(?=^    \S)", job)
    assert environment is not None, "e2e job does not configure the nested JNI Cargo build"
    setting = re.search(r"CARGO_PROFILE_RELEASE_LTO: \$\{\{ (.*?) \}\}", environment[1])
    assert setting is not None, "nested JNI build inherits memory-intensive fat LTO"
    for language, expected in (("kotlin-android", "thin"), ("swift", "thin"), ("dart", "thin"), ("java", "fat")):
        assert evaluate_expression(setting[1], {"matrix": {"lang": language}}) == expected


def test_swift_ios_builds_pin_the_deployment_target_to_the_manifest_floor() -> None:
    manifest = (Path(__file__).parents[2] / "Package.swift").read_text()
    floor = re.search(r"\.iOS\(\.v(\d+)\)", manifest)
    assert floor is not None, "Package.swift declares no iOS floor"
    swift = job_block(PREPARE_SWIFT_WORKFLOW.read_text(), "swift-target")
    build = re.search(
        r"(?ms)^      - uses: xberg-io/actions/build-swift-artifactbundle@[^\n]+\n(.*?)(?=^      - |\Z)", swift
    )
    assert build is not None
    pinned = re.search(r'(?m)^          IPHONEOS_DEPLOYMENT_TARGET: "([0-9.]+)"$', build[1])
    assert pinned is not None, "swift-target build step does not set IPHONEOS_DEPLOYMENT_TARGET"
    assert pinned[1] == f"{floor[1]}.0"


def test_swift_macos_builds_pin_the_deployment_target_to_the_manifest_floor() -> None:
    floor = macos_floor()
    # The floor follows Apple's supported releases, and the bundled ONNX Runtime prebuilt
    # requires macOS 13.4, so the floor must never fall below it. ~keep
    assert (floor, 0) >= (13, 4), f"macOS floor {floor} is below the bundled ONNX Runtime's 13.4"
    swift = job_block(PREPARE_SWIFT_WORKFLOW.read_text(), "swift-target")
    build = re.search(
        r"(?ms)^      - uses: xberg-io/actions/build-swift-artifactbundle@[^\n]+\n(.*?)(?=^      - |\Z)", swift
    )
    assert build is not None
    pinned = re.search(r'(?m)^          MACOSX_DEPLOYMENT_TARGET: "([0-9.]+)"$', build[1])
    assert pinned is not None, "swift-target build step inherits the workflow-wide MACOSX_DEPLOYMENT_TARGET"
    assert pinned[1] == f"{floor}.0"


def test_lint_go_inputs_override_incompatible_reusable_defaults() -> None:
    root = Path(__file__).parents[2]
    tools = tomllib.loads((root / "mise.toml").read_text())["tools"]
    lint = job_block(CI_WORKFLOW.read_text(), "validate")
    go_version = re.findall(r'(?m)^      go-version: "([0-9.]+)"$', lint)
    assert go_version == [tools["go"]], "lint must use the repository's locked Go version"
    linter = re.findall(r'(?m)^      golangci-lint-version: "v(\d+)\.(\d+)\.(\d+)"$', lint)
    assert len(linter) == 1, "lint must override the incompatible reusable linter default"
    # Go 1.27 support first shipped in golangci-lint 2.13. ~keep
    assert tuple(map(int, linter[0])) >= (2, 13, 0), "Go 1.27 needs golangci-lint 2.13 or later"


def test_macos_onnx_action_forwards_rpath_option_only_to_macos() -> None:
    action = (WORKFLOW.parents[1] / "actions/setup-onnx-runtime/action.yml").read_text()
    option = re.findall(r"(?m)^  add-macos-rpath:\n((?:^    [^\n]*\n)+)", action)
    assert len(option) == 1, "one actual action input must exist"
    assert re.findall(r'(?m)^    default: "true"$', option[0]) == ['    default: "true"']
    macos = re.findall(
        r"(?m)^    - name: Prepare ONNX Runtime \(macOS\)\n"
        r"      if: runner.os == \'macOS\'\n"
        r"      shell: bash\n"
        r"      run: ([^\n]+)$",
        action,
    )
    assert len(macos) == 1, "one actual macOS action run step must be examined"
    arguments = re.findall(r'"(\$\{\{ inputs\.[a-z-]+ \}\})"', macos[0])
    script = '"$GITHUB_ACTION_PATH/../../../scripts/ci/actions/setup-onnx-runtime/macos.sh"'
    assert macos[0].startswith(f"'{script} ")
    expected_arguments = [
        "${{ inputs.ort-version }}",
        "${{ inputs.dest-dir }}",
        "${{ inputs.arch-id }}",
        "${{ inputs.strategy }}",
        "${{ inputs.add-macos-rpath }}",
    ]
    assert arguments == expected_arguments
    assert macos[0] == "'" + " ".join([script, *(f'"{argument}"' for argument in expected_arguments)]) + "'"
    assert len(re.findall(r"(?m)^      run: .*inputs\.add-macos-rpath", action)) == 1


def test_csharp_native_build_leaves_rpath_to_generated_ffi_package() -> None:
    csharp = job_block(WORKFLOW.read_text(), "csharp-natives")
    setup = re.findall(
        r"(?m)^      - name: Setup ONNX Runtime\n"
        r"        uses: \./\.ort-tools/\.github/actions/setup-onnx-runtime\n"
        r"        with:\n((?:^          [^\n]*\n)+)",
        csharp,
    )
    assert len(setup) == 1, "one actual C# setup action step must be examined"
    assert re.findall(r'(?m)^          add-macos-rpath: "false"$', setup[0]) == [
        '          add-macos-rpath: "false"',
    ]
    assert re.findall(r'(?m)^          ort-version: "1\.32\.0"$', setup[0]) == [
        '          ort-version: "1.32.0"',
    ]


def assert_dart_e2e_formatter_bootstrap(workflow: str) -> None:
    freshness = job_block(workflow, "e2e-freshness")
    dart_setup = freshness.index("uses: dart-lang/setup-dart@")
    verification = freshness.index("run: mise run e2e:verify")
    for directory, command in [
        ("packages/dart", "dart pub get"),
        ("e2e/dart", "dart pub get --enforce-lockfile"),
    ]:
        pattern = rf"(?m)^        working-directory: {re.escape(directory)}\n        run: {re.escape(command)}$"
        bootstraps = list(re.finditer(pattern, freshness))
        if len(bootstraps) != 1:
            raise AssertionError(f"one dependency bootstrap must establish {directory}'s language version")
        assert dart_setup < bootstraps[0].start() < verification


def test_dart_e2e_freshness_resolves_package_language_version() -> None:
    workflow = CI_WORKFLOW.read_text()
    assert_dart_e2e_formatter_bootstrap(workflow)
    for directory in ["packages/dart", "e2e/dart"]:
        missing = workflow.replace(f"working-directory: {directory}\n", "working-directory: wrong/path\n", 1)
        assert missing != workflow
        error_message = None
        try:
            assert_dart_e2e_formatter_bootstrap(missing)
        except AssertionError as error:
            error_message = str(error)
        assert error_message == f"one dependency bootstrap must establish {directory}'s language version"


def test_tract_parity_step_requires_the_saved_graph_bit_identity_test_by_name() -> None:
    workflow = (WORKFLOW.parent / "ci-rust-execution.yaml").read_text()
    step = workflow.split("- name: Run tract/ORT parity tests", 1)[1].split("\n      - ", 1)[0]
    test = "saved_layout_graphs_reproduce_online_outputs_bit_for_bit"
    source = Path(__file__).parents[2] / "crates/xberg/src/inference/ort/optimized/tests.rs"
    assert f"fn {test}()" in source.read_text(), "the required test must exist under this name"
    assert "inference::ort::optimized" in step, "the step must select the saved-graph tests"
    required = f"grep -qxF 'test inference::ort::optimized::tests::{test} ... ok'"
    assert required in step, "a passing count alone cannot show the bit-identity test ran"


def test_rust_ci_step_names_show_the_features_the_step_runs() -> None:
    workflow = (WORKFLOW.parent / "ci-rust-execution.yaml").read_text()
    feature = r'--features "?(\$\{\{ matrix\.(\w+) \}\}|[^"\s]+)'
    checked = 0
    for job in re.split(r"(?m)^(?=  [\w-]+:$)", workflow):
        legs = [
            {"name": name, "features": features}
            for name, features in re.findall(r"(?m)^ +- name: (\S+)\n +features: (\S+)$", job)
        ]
        for step in re.split(r"(?m)^(?=      - )", job):
            name = re.match(r"      - name: ([^\n]*)", step)
            if name is None or "--features" not in name[1]:
                continue
            shown = re.search(feature, name[1])
            used = re.search(feature, step[step.index("        run:") :])
            assert shown is not None and used is not None, name[1]
            for leg in legs or [{}]:
                assert leg.get(shown[2], shown[1]) == leg.get(used[2], used[1]), f"{name[1]!r} for {leg}"
                checked += 1
    assert checked > 0


def test_caption_ci_selects_its_locked_python_without_changing_the_baseline() -> None:
    root = WORKFLOW.parents[2]
    job = job_block((WORKFLOW.parent / "ci-scripts.yaml").read_text(), "caption-export")
    assert "mise install python uv" in job
    assert "--python python" in job
    assert "uv python install" not in job
    repository = tomllib.loads((root / "mise.toml").read_text())
    baseline = repository["tools"]["python"]
    selected = re.search(r'(?m)^      MISE_PYTHON_VERSION: "([0-9.]+)"$', job)
    version = selected[1] if selected else baseline
    project = root / "tools/benchmark-harness/caption_export"
    requires = tomllib.loads((project / "pyproject.toml").read_text())["project"]["requires-python"]
    bounds = re.fullmatch(r">=(\d+)\.(\d+),<(\d+)\.(\d+)", requires)
    assert bounds is not None, requires
    actual = tuple(map(int, version.split(".")[:2]))
    assert tuple(map(int, bounds.group(1, 2))) <= actual < tuple(map(int, bounds.group(3, 4))), (
        f"Caption CI selects Python {version}, incompatible with project {requires}"
    )
    locked = tomllib.loads((project / "uv.lock").read_text())["requires-python"]
    assert locked == f"=={actual[0]}.{actual[1]}.*", locked
    assert selected is not None and version != baseline, "Caption needs an isolated CI version leg"
    assert re.search(r"(?m)^      MISE_ENV: ci$", job), "Caption must load the CI version lock"
    declared = tomllib.loads((root / "mise.ci.toml").read_text())["tools"]["python"]
    assert version in declared, f"Caption Python {version} is absent from locked CI declarations"
    locks = tomllib.loads((root / "mise.ci.lock").read_text())["tools"]["python"]
    entries = [entry for entry in locks if entry["version"] == version]
    assert len(entries) == 1, f"Caption Python {version} needs exactly one lock entry"
    platforms = repository["settings"]["lockfile_platforms"]
    assert platforms, "Repository lockfile platforms must not be empty"
    for platform in platforms:
        key = f"platforms.{platform}"
        assert key in entries[0], f"Caption Python {version} has no lock for {platform}"
        assert f"cpython-{version}+" in entries[0][key]["url"], platform
        assert re.fullmatch(r"sha256:[0-9a-f]{64}", entries[0][key]["checksum"]), platform


def test_standalone_sceptre_ort_ci_checks_its_independent_feature_closure() -> None:
    workflow = (WORKFLOW.parent / "ci-rust-execution.yaml").read_text()
    job = job_block(workflow, "narrow-feature-legs")
    # scripts/ci/rust/test_feature_matrix.py checks the legs themselves, the Sceptre ORT one included. ~keep
    assert "      matrix: ${{ fromJSON(needs.feature-matrix.outputs.matrix) }}\n" in job
    steps = re.split(r"(?m)^(?=      - )", job)
    checks = [step for step in steps if "        if: matrix.mode == 'all'\n" in step]
    assert len(checks) == 1, "the standalone leg must use the actual narrow feature check"
    commands = re.findall(r"(?m)^        run: ([^\n]+)$", checks[0])
    assert commands == [
        'cargo clippy --locked -p xberg --no-default-features --features "${{ matrix.features }}" --all-targets -- -D warnings'
    ], "standalone Sceptre ORT check must retain its locked independent command"
    setup = [step for step in steps if "        uses: ./.github/actions/setup-onnx-runtime\n" in step]
    assert len(setup) == 1, "standalone Sceptre ORT needs one runtime setup step"
    assert re.findall(r"(?m)^        if: ([^\n]+)$", setup[0]) == ["matrix.ort"], (
        "runtime setup must select the legs the matrix marks as needing ONNX Runtime"
    )
    assert not re.search(r"(?m)^          ort-version:", setup[0]), "use the shared action version default"
    assert not re.search(r"(?m)^ +ORT_VERSION:", workflow), "do not duplicate the shared runtime version"
    action = (WORKFLOW.parents[1] / "actions/setup-onnx-runtime/action.yml").read_text()
    version = re.findall(r"(?m)^  ort-version:\n((?:^    [^\n]*\n)+)", action)
    assert len(version) == 1, "one actual runtime version input must exist"
    assert re.findall(r"(?m)^    required: ([^\n]+)$", version[0]) == ["false"]
    assert re.findall(r'(?m)^    default: "([^"\n]+)"$', version[0]) == ["1.32.0"], (
        "standalone Sceptre ORT must use the supported shared runtime version"
    )
    assert re.findall(r"(?m)^          dest-dir: ([^\n]+)$", setup[0]) == ["crates/xberg-ffi"]


def test_live_release_assets_verify_only_selected_groups() -> None:
    job = job_block(WORKFLOW.read_text(), "verify-assets")
    steps = re.split(r"(?m)^(?=      - )", job)
    verifiers = [step for step in steps if step.startswith("      - uses: xberg-io/actions/verify-release-assets@")]
    elixir = "\n".join(f"elixir-nif-{index}.tar.gz" for index in range(6))
    php = {
        f"php_xberg-*_php{version}-{platform}.tgz"
        for version in ("8.3", "8.4", "8.5")
        for platform in ("x86_64-linux-glibc-nts", "arm64-linux-glibc-nts", "arm64-darwin-bsdlibc-nts")
    } | {f"php_xberg-*-{version}-nts-vs17-x86_64.zip" for version in ("8.3", "8.4", "8.5")}
    groups = {
        "release_cli": set(CLI_RELEASE_ASSETS),
        "release_go": set(prepare_native_assets("2.0.0")["go"]),
        "release_c_ffi": set(prepare_native_assets("2.0.0")["c_ffi"]),
        "release_dart": set(prepare_native_assets("2.0.0")["dart"]),
        "release_php": php,
        "release_elixir": set(elixir.splitlines()),
    }
    for selected, dry_run in (
        ({"release_elixir"}, "false"),
        (set(groups), "false"),
        (set(groups), "true"),
    ):
        outputs = {group: str(group in selected).lower() for group in groups}
        outputs.update(
            dry_run=dry_run,
            elixir_assets_multiline=elixir,
            cli_assets_multiline="\n".join(CLI_RELEASE_ASSETS),
            **{f"{key}_assets_multiline": "\n".join(names) for key, names in prepare_native_assets("2.0.0").items()},
        )
        context = {"needs": {"prepare": {"outputs": outputs}}}
        required = []
        for step in verifiers:
            [condition] = re.findall(r"(?m)^        if: \$\{\{ (.+) \}\}$", step)
            if evaluate_condition(condition, context):
                if "expected-assets: |" in step:
                    required.extend(re.findall(r"(?m)^            ([^#\s]\S*)$", step))
                else:
                    [expression] = re.findall(r"(?m)^          expected-assets: \$\{\{ (.+) \}\}$", step)
                    required.extend(str(evaluate_expression(expression, context)).splitlines())
        expected = set().union(*(groups[group] for group in selected)) if dry_run == "false" else set()
        assert sorted(required) == sorted(expected), (selected, dry_run, required)


def test_dry_release_assets_verify_only_selected_groups() -> None:
    job = job_block(WORKFLOW.read_text(), "verify-assets")
    steps = re.split(r"(?m)^(?=      - )", job)
    [verify] = [step for step in steps if step.startswith("      - name: Verify locally built release assets\n")]
    header, script = verify.split("        run: |\n", 1)
    bindings = re.findall(r"(?m)^          ([A-Z_]+): \$\{\{ (.+) \}\}$", header)
    native = prepare_native_assets("2.0.0")
    archives = {key: tuple(n for n in names if not n.endswith(".sha256")) for key, names in native.items()}
    dart_blobs = ("linux-x86_64", "linux-aarch64", "macos-aarch64", "windows-x86_64")
    assets = {
        "cli": ("release_cli", CLI_RELEASE_ASSETS),
        "go-ffi": ("release_go", archives["go"]),
        "c-ffi": ("release_c_ffi", archives["c_ffi"]),
        "dart": ("release_dart", tuple(f"dart-server-{blob}/libxberg_dart" for blob in dart_blobs)),
    }
    assert [len(names) for _, names in assets.values()] == [8, 6, 4, 4]
    with tempfile.TemporaryDirectory() as temp:
        for selected in itertools.product((False, True), repeat=len(assets)):
            arm = Path(temp) / "".join(str(int(value)) for value in selected)
            arm.mkdir()
            outputs = {
                "dry_run": "true",
                "release_swift": "true",
                "version": "2.0.0",
                "cli_assets_multiline": "\n".join(CLI_RELEASE_ASSETS),
                **{f"{key}_assets_multiline": "\n".join(names) for key, names in native.items()},
            }
            expected = []
            for (group, (output, names)), enabled in zip(assets.items(), selected, strict=True):
                outputs[output] = str(enabled).lower()
                if enabled:
                    expected.extend(arm / "dist" / "verify-assets" / group / name for name in names)
            for path in expected:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.touch()
            context = {"needs": {"prepare": {"outputs": outputs}, "upload_dart_release": {"result": "success"}}}
            env = os.environ | {
                name: str(value).lower()
                if isinstance(value := evaluate_expression(expr, context), bool)
                else str(value)
                for name, expr in bindings
            }
            result = run(["bash", "-e", "-o", "pipefail", "-c", textwrap.dedent(script)], arm, env)
            assert result.returncode == 0, (outputs, result.stdout, result.stderr)
            assert result.stdout.count("OK: ") == len(expected), (outputs, result.stdout)
            for path in sorted(expected):
                path.unlink()
                result = run(["bash", "-e", "-o", "pipefail", "-c", textwrap.dedent(script)], arm, env)
                assert result.returncode == 1, (outputs, path, result.stdout, result.stderr)
                assert "no local asset matched dist/verify-assets/" in result.stderr
                path.touch()
            for group, (output, _) in assets.items():
                [download] = [step for step in steps if f"path: dist/verify-assets/{group}\n" in step]
                [condition] = re.findall(r"(?ms)^        if: (?:>-\n\s+)?\$\{\{ (.+?) \}\}$", download)
                condition = " ".join(condition.split())
                assert evaluate_condition(condition, context) == (outputs[output] == "true")
                outputs["dry_run"] = "false"
                assert not evaluate_condition(condition, context)
                outputs["dry_run"] = "true"


def test_linux_cli_archives_pass_clean_installer_smoke_before_upload() -> None:
    workflow = WORKFLOW.read_text()
    for job, libc, image in (
        ("cli-binaries", "gnu", "ubuntu:24.04"),
        ("cli-binaries-musl", "musl", "debian:12-slim"),
    ):
        block = job_block(workflow, job)
        for arch in ("x86_64", "aarch64"):
            assert f"target: {arch}-unknown-linux-{libc}" in block
        package = block.index('tar -czf "${STAGE}.tar.gz" "$STAGE"')
        smoke = block.index("- name: Smoke test packaged Linux CLI in a clean container")
        upload = block.index("uses: actions/upload-artifact@", package)
        checkout = block.index("- name: Checkout Linux CLI installer verification tools")
        assert package < checkout < smoke < upload
        tools = block[checkout:smoke]
        assert "ref: ${{ github.workflow_sha }}" in tools
        assert "scripts/install.sh" in tools
        assert "scripts/ci/smoke-test-cli-installer.sh" in tools
        gate = block[smoke:upload]
        assert "docker run --rm --network none" in gate
        assert f" {image} " in gate
        assert "/src/.cli-release-tools/scripts/ci/smoke-test-cli-installer.sh" in gate
        assert f'"$VERSION" {libc}' in gate
        assert "continue-on-error" not in gate
        if libc == "gnu":
            assert "if: endsWith(matrix.target, '-unknown-linux-gnu')" in gate
            assert "SMOKE_REQUIRE_MIMALLOC" not in gate
        else:
            assert "if:" not in gate
            assert '-e "SMOKE_REQUIRE_MIMALLOC=$mimalloc_required"' in gate


def test_musl_smoke_uses_the_packaged_source_allocator_policy() -> None:
    steps = yaml.safe_load(WORKFLOW.read_text())["jobs"]["cli-binaries-musl"]["steps"]
    [smoke] = [
        step["run"] for step in steps if step.get("name") == "Smoke test packaged Linux CLI in a clean container"
    ]
    source = (DOCKER_DIR / "Dockerfile.musl-build").read_text()
    marker = "# xberg-release-smoke: mimalloc-required ~keep"

    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / "docker").mkdir()
        (root / "Cargo.toml").write_text('[workspace.package]\nversion = "1.4.1"\n')
        docker = root / "docker-stub"
        docker.mkdir()
        command = docker / "docker"
        command.write_text('#!/bin/sh\n[ "$1" = run ] || exit 0\nprintf "%s\\n" "$@"\n')
        command.chmod(0o755)
        env = {**os.environ, "PATH": f"{docker}:{os.environ['PATH']}", "TARGET": "aarch64-unknown-linux-musl"}
        for checkout_policy, expected in [(source.replace(f"{marker}\n", ""), 0), (source, 1)]:
            (root / "docker/Dockerfile.musl-build").write_text(checkout_policy)
            result = run(["bash", "-c", smoke], root, env)
            assert result.returncode == 0, result.stderr
            [observed] = [line for line in result.stdout.splitlines() if line.startswith("SMOKE_REQUIRE_MIMALLOC=")]
            assert observed == f"SMOKE_REQUIRE_MIMALLOC={expected}"


DOCKER_DIR = Path(__file__).parents[2] / "docker"
LTO_ENV = "CARGO_PROFILE_RELEASE_LTO"


def workflow_job(workflow: Path, job: str) -> dict:
    return yaml.safe_load(workflow.read_text())["jobs"][job]


def matrix_entries(job: dict) -> list[dict]:
    matrix = job["strategy"]["matrix"]
    entries = matrix.get("include", [])
    if "platform" in matrix:
        entries = [{**entry, "platform": platform} for entry in entries for platform in matrix["platform"]]
    return entries


def lto_selector(text: str) -> str:
    """Return the one `${{ ... }}` expression that fills CARGO_PROFILE_RELEASE_LTO in live text."""
    selectors = re.findall(rf"{LTO_ENV}=\$\{{\{{ (.+?) \}}\}}", "\n".join(live_lines(text)))
    assert len(selectors) == 1, f"expected one live {LTO_ENV} selector, found {selectors}"
    return selectors[0]


def assert_thin_only_on_arm64(selector: str, contexts: list[tuple[dict, bool]]) -> None:
    for context, arm64 in contexts:
        resolved = evaluate_expression(selector, context)
        assert resolved == ("thin" if arm64 else "fat"), context


def assert_dockerfile_exports_lto_before(dockerfile: str, build_command: str) -> None:
    text = "\n".join(live_lines((DOCKER_DIR / dockerfile).read_text()))
    assert re.search(rf"(?m)^ARG {LTO_ENV}=fat$", text), f"{dockerfile} does not declare ARG {LTO_ENV}=fat"
    runs = [
        [step.strip() for step in run.replace("\\\n", " ").split("&&")]
        for run in re.findall(r"(?m)^RUN ((?:.*\\\n)*.*)$", text)
    ]
    [steps] = [run for run in runs if any(build_command in step for step in run)]
    export = f'export {LTO_ENV}="${{{LTO_ENV}:?}}"'
    exported = [i for i, step in enumerate(steps) if step == export]
    built = [i for i, step in enumerate(steps) if build_command in step]
    assert exported, f"{dockerfile} does not export {LTO_ENV} in the RUN that builds"
    assert exported[0] < built[0]


def docker_build_command(run: str, dockerfile: str) -> str:
    joined = "\n".join(live_lines(run.replace("\\\n", " ")))
    [command] = [line for line in joined.splitlines() if f"docker build -f {dockerfile}" in line]
    return command


def test_node_arm64_builds_with_thin_lto() -> None:
    legs = [
        ("node-bindings-musl", "Dockerfile.musl-node", "Build Node NAPI binding via Alpine Docker"),
        ("node-bindings-manylinux", "Dockerfile.manylinux-node", "Build Node NAPI binding via manylinux Docker"),
    ]
    for job, dockerfile, step in legs:
        block = workflow_job(WORKFLOW, job)
        entries = matrix_entries(block)
        assert sorted(entry["arch"] for entry in entries) == ["aarch64", "x86_64"], job
        [run] = [s["run"] for s in block["steps"] if s.get("name") == step]
        selector = lto_selector(docker_build_command(run, f"docker/{dockerfile}"))
        assert_thin_only_on_arm64(selector, [({"matrix": entry}, entry["arch"] == "aarch64") for entry in entries])
        assert_dockerfile_exports_lto_before(dockerfile, "napi build --platform --release")


def test_cli_arm64_gnu_builds_with_thin_lto() -> None:
    block = workflow_job(WORKFLOW, "cli-binaries")
    [build] = [s for s in block["steps"] if str(s.get("uses", "")).startswith("xberg-io/actions/build-rust-cli@")]
    assert LTO_ENV in build.get("env", {}), f"the CLI build step does not set {LTO_ENV} in its env"
    selector = lto_selector(f"{LTO_ENV}={build['env'][LTO_ENV]}")
    entries = matrix_entries(block)
    arm = "aarch64-unknown-linux-gnu"
    assert any(entry["target"] == arm for entry in entries)
    assert_thin_only_on_arm64(selector, [({"matrix": entry}, entry["target"] == arm) for entry in entries])


def test_unix_cli_loads_a_shipped_onnx_runtime_instead_of_linking_it() -> None:
    block = workflow_job(WORKFLOW, "cli-binaries")
    entries = matrix_entries(block)
    unix = [entry for entry in entries if "windows" not in entry["target"]]
    assert {entry["target"] for entry in unix} == {
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "aarch64-apple-darwin",
    }
    assert "x86_64-apple-darwin" not in {entry["target"] for entry in entries}
    for entry in entries:
        features = entry.get("cargo_features") or entry.get("extra_cargo_args", "").removeprefix("--features ")
        dynamic = "ort-dynamic" in features.split(",")
        assert dynamic == (entry in unix), f"{entry['target']}: ort-dynamic={dynamic}"

    steps = block["steps"]
    names = [step.get("name") for step in steps]
    [setup] = [step for step in steps if step.get("name") == "Setup ONNX Runtime (ort-dynamic CLI)"]
    assert setup["uses"] == "./.ort-tools/.github/actions/setup-onnx-runtime"
    assert setup["if"] == "runner.os != 'Windows'"
    assert setup["with"]["verify-linux-archive"] == "true", "the shipped runtime must be digest-verified on Linux"
    build = next(
        index
        for index, step in enumerate(steps)
        if str(step.get("uses", "")).startswith("xberg-io/actions/build-rust-cli@")
    )
    assert build < names.index(setup["name"]), "staging the runtime must not change the ort-dynamic compile"

    [package] = [step for step in steps if step.get("name") == "Package CLI artifact"]
    run = package["run"]
    for shipped in ('"$STAGE/libonnxruntime.dylib"', '"$STAGE/libonnxruntime.so"'):
        assert f'cp -L "${{ORT_VENDOR_LIB:?}}" {shipped}' in run, f"the archive must ship {shipped}"
    assert 'grep -qi onnxruntime <<<"$linked"' in run, "the archive must prove xberg does not link ONNX Runtime"
    assert names.index("Select ONNX Runtime library to ship") < names.index("Package CLI artifact")
    smoke = run.index('bash scripts/ci/smoke-cli-ort.sh "$STAGE"')
    heic_smoke = run.index('bash scripts/ci/smoke-cli-heic.sh "$STAGE"')
    windows_heic_smoke = run.index('PATH="$CLEAN_PATH" bash scripts/ci/smoke-cli-heic.sh "$STAGE"')
    for shipped in ('"$STAGE/libonnxruntime.dylib"', '"$STAGE/libonnxruntime.so"'):
        assert run.index(f'cp -L "${{ORT_VENDOR_LIB:?}}" {shipped}') < smoke, "the smoke must run on the staged runtime"
    assert windows_heic_smoke < run.index('7z a "${STAGE}.zip" "$STAGE"'), (
        "the HEIC/AVIF smoke must run on the Windows stage before zipping"
    )
    assert heic_smoke < run.index('tar -czf "${STAGE}.tar.gz" "$STAGE"'), (
        "the HEIC/AVIF smoke must run before the archive"
    )
    assert smoke < run.index('tar -czf "${STAGE}.tar.gz" "$STAGE"'), (
        "the ONNX Runtime smoke must run before the archive"
    )
    build_step_args = str(steps[build].get("with", {}).get("extra-cargo-args", ""))
    default_args_match = re.search(r"\|\|\s*'([^']+)'", build_step_args)
    default_args = default_args_match.group(1) if default_args_match else build_step_args
    for entry in entries:
        args = entry.get("extra_cargo_args") or default_args
        features = entry.get("cargo_features") or args.removeprefix("--features ")
        assert "heic" in features.split(","), f"{entry['target']}: CLI release must compile heic"


def test_ort_smoke_builds_a_session_without_any_loader_override_and_proves_the_shipped_library() -> None:
    script = (Path(__file__).parent / "smoke-cli-ort.sh").read_text(encoding="utf-8")
    for variable in ("ORT_DYLIB_PATH", "LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH", "DYLD_FALLBACK_LIBRARY_PATH"):
        assert f"-u {variable}" in script, f"the smoke must unset {variable}"
    assert "embed --text" in script, "the smoke must build and run a real ONNX Runtime session"
    assert 'grep -qF "$real_stage/libonnxruntime."' in script, "the session must load the staged library"
    assert 'rm -f "$without"/libonnxruntime.*' in script, "the negative control must remove only the runtime"
    assert "grep -q 'ONNX Runtime library not found'" in script, "the negative control must fail in the resolver"


BENCHMARKS_WORKFLOW = Path(__file__).parents[2] / ".github" / "workflows" / "benchmarks.yaml"
ORDER_FILE_GENERATE = "Generate the linker order file"
ORDER_FILE_VERIFY = "Verify the linker applied the order file"


def test_cli_order_file_is_trained_on_the_release_build_inputs_and_verified() -> None:
    block = workflow_job(WORKFLOW, "cli-binaries")
    entries = matrix_entries(block)
    ordered = [entry for entry in entries if entry.get("order_file")]
    assert not ordered, "the order-file training build is unbounded and sank the v1.5.5 CLI legs (#4094)"
    assert block["timeout-minutes"] <= 240, "an unbounded leg held a runner for the 6-hour job limit (#4094)"
    for entry in ordered:
        assert entry["target"] in {"x86_64-unknown-linux-gnu", "aarch64-apple-darwin"}, "needs fat LTO"
    for entry in ordered:
        assert "cargo_features" not in entry, f"{entry['target']}: the generator reads extra_cargo_args only"
        assert entry["extra_cargo_args"].startswith("--features ")

    steps = block["steps"]
    names = [step.get("name") for step in steps]
    [generate] = [step for step in steps if step.get("name") == ORDER_FILE_GENERATE]
    [verify] = [step for step in steps if step.get("name") == ORDER_FILE_VERIFY]
    [build] = [step for step in steps if str(step.get("uses", "")).startswith("xberg-io/actions/build-rust-cli@")]
    build_index = steps.index(build)
    assert names.index(ORDER_FILE_GENERATE) < build_index < names.index(ORDER_FILE_VERIFY)
    assert generate["if"] == verify["if"] == "matrix.order_file"

    # Every input of cargo's -C metadata must equal the release build's, or no name matches. ~keep
    assert generate["env"][LTO_ENV] == build["env"][LTO_ENV]
    assert generate["env"]["TARGET"] == build["with"]["target"] == "${{ matrix.target }}"
    assert generate["env"]["EXTRA_CARGO_ARGS"] == "${{ matrix.extra_cargo_args }}"
    assert "matrix.extra_cargo_args" in build["with"]["extra-cargo-args"]
    run = generate["run"]
    assert "scripts/ci/rust/order_file.py generate" in run
    assert '--target "$TARGET"' in run
    assert '-- "${cargo_args[@]}"' in run
    assert 'echo "XBERG_ORDER_FILE=$RUNNER_TEMP/xberg.order"' in run
    assert 'echo "XBERG_LINK_MAP=$RUNNER_TEMP/xberg.map"' in run
    assert "order_file.py verify-map" in verify["run"]
    assert '"${XBERG_ORDER_FILE:?}"' in verify["run"] and '"${XBERG_LINK_MAP:?}"' in verify["run"]


def test_benchmark_cli_matches_the_release_layout_on_aarch64() -> None:
    # Every benchmark job runs on ubuntu-24.04-arm, where publish.yaml ships the CLI without an
    # order file: the thin-LTO aarch64 link renames promoted locals per module, so a trained order
    # file would not name what the release links. A generated one also failed the instrumented
    # fat-LTO link outright (R_AARCH64_CALL26 against __llvm_profile_*), which skipped every cell.
    # The benchmark must measure the layout the release ships. ~keep
    block = workflow_job(BENCHMARKS_WORKFLOW, "setup")
    assert "arm" in block["runs-on"], "the order-file contract below is written for the aarch64 jobs"
    steps = block["steps"]
    names = [step.get("name") for step in steps]
    assert ORDER_FILE_GENERATE not in names
    assert ORDER_FILE_VERIFY not in names
    [build] = [step for step in steps if str(step.get("name", "")).startswith("Build xberg-cli (release")]
    assert "XBERG_ORDER_FILE" not in build.get("env", {})
    assert "XBERG_LINK_MAP" not in build.get("env", {})
    entries = matrix_entries(workflow_job(WORKFLOW, "cli-binaries"))
    [aarch64] = [entry for entry in entries if entry["target"] == "aarch64-unknown-linux-gnu"]
    assert not aarch64.get("order_file"), "the release leg the benchmark matches carries no order file"


def test_the_declared_rust_version_is_the_one_the_toolchain_builds_with() -> None:
    root = WORKFLOW.parents[2]
    channel = tomllib.loads((root / "rust-toolchain.toml").read_text(encoding="utf-8"))["toolchain"]["channel"]
    manifest = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    declared = manifest["workspace"]["package"]["rust-version"]
    assert declared == channel, (declared, channel)


def test_the_benchmarks_workflow_keeps_its_guardrails_validation_step() -> None:
    job = workflow_job(BENCHMARKS_WORKFLOW, "validate-harness")
    [step] = [step for step in job["steps"] if step.get("name") == "Enforce quality guardrails"]
    assert "if" not in step and "continue-on-error" not in step, "the guardrails step must run and must fail the job"
    command = shlex.split(step["run"])
    assert command[: command.index("--")] == ["cargo", "run", "--locked", "--release", "-p", "benchmark-harness"]
    arguments = command[command.index("--") + 1 :]
    assert arguments[0] == "compare" and "--guardrails" in arguments
    guardrails = arguments[arguments.index("--guardrails-file") + 1]
    assert guardrails == "tools/benchmark-harness/guardrails.json"
    assert (WORKFLOW.parents[2] / guardrails).is_file()


def test_docker_arm64_core_and_full_build_with_thin_lto() -> None:
    block = workflow_job(DOCKER_WORKFLOW, "build-docker")
    entries = matrix_entries(block)
    assert {entry["platform"]["name"] for entry in entries} == {"amd64", "arm64"}
    contexts = [({"matrix": entry}, entry["platform"]["name"] == "arm64") for entry in entries]
    # #3301 builds each image once through build-push-action, so the LTO argument moved from the
    # retired `run` step into the action's build-args. ~keep
    builds = [s for s in block["steps"] if str(s.get("uses", "")).startswith("docker/build-push-action")]
    assert len(builds) == 8, [s.get("name") for s in builds]
    for build in builds:
        assert_thin_only_on_arm64(lto_selector(build["with"]["build-args"]), contexts)
    for dockerfile in ("Dockerfile.core", "Dockerfile.full"):
        assert_dockerfile_exports_lto_before(dockerfile, "cargo build --release --package xberg-cli")


def test_ruby_source_gem_name_is_derived_from_the_gemspec() -> None:
    block = job_block(WORKFLOW.read_text(), "publish-rubygems")
    script = step_script(block, "Assert the expected gem inventory")
    assert 'Gem::Specification.load("packages/ruby/xberg.gemspec").file_name' in script
    assert "needs.prepare.outputs.version" not in script, "the raw release version does not match a prerelease gem"

    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        version = "1.5.0.pre.rc.1"
        source = f"xberg-{version}.gem"
        artifacts = {
            "rubygems-linux-x86_64": (source, f"xberg-{version}-x86_64-linux.gem"),
            "rubygems-linux-aarch64": (f"xberg-{version}-aarch64-linux.gem",),
            "rubygems-macos-arm64": (f"xberg-{version}-arm64-darwin.gem",),
            "rubygems-windows-x86_64": (f"xberg-{version}-x64-mingw-ucrt.gem",),
        }
        for artifact, names in artifacts.items():
            path = root / "dist" / artifact
            path.mkdir(parents=True)
            for name in names:
                (path / name).write_bytes(b"")
        bin_dir = root / "bin"
        bin_dir.mkdir()
        ruby = bin_dir / "ruby"
        ruby.write_text(f"#!/usr/bin/env bash\nprintf '%s' '{source}'\n")
        ruby.chmod(0o755)
        environment = {**os.environ, "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}"}
        result = run(["bash", "-euo", "pipefail", "-c", script], root, environment)
        assert result.returncode == 0, result.stderr
        assert "Gem inventory (5)" in result.stdout, result.stdout

        (root / "dist" / "rubygems-linux-x86_64" / source).unlink()
        result = run(["bash", "-euo", "pipefail", "-c", script], root, environment)
        assert result.returncode == 1
        output = result.stdout + result.stderr
        assert f"expected the retained source gem to be {source}" in output, output

    ruby_binary = shutil.which("ruby")
    if ruby_binary is not None:
        with tempfile.TemporaryDirectory() as directory:
            spec = Path(directory) / "xberg.gemspec"
            text = (WORKFLOW.parents[2] / "packages/ruby/xberg.gemspec").read_text()
            spec.write_text(re.sub(r'(?m)^  spec\.version\s*=\s*"[^"]+"$', '  spec.version = "1.5.0-rc.1"', text))
            result = run(
                [ruby_binary, "-rrubygems", "-e", 'print Gem::Specification.load("xberg.gemspec").file_name'],
                spec.parent,
            )
            assert result.returncode == 0, result.stderr
            assert result.stdout == "xberg-1.5.0.pre.rc.1.gem", result.stdout


def test_windows_ruby_build_selects_wrapper_features_from_release_source() -> None:
    jobs = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]
    job = jobs["ruby-gem"]
    [windows] = [leg for leg in job["strategy"]["matrix"]["include"] if leg["gem_platform"] == "x64-mingw-ucrt"]
    steps = job["steps"]
    [checkout] = [
        index
        for index, step in enumerate(steps)
        if "actions/checkout@" in step.get("uses", "")
        and step["with"].get("ref") == "${{ needs.prepare.outputs.checkout_ref }}"
    ]
    [select] = [
        index for index, step in enumerate(steps) if step.get("name") == "Select Windows GNU Ruby wrapper features"
    ]
    [build] = [index for index, step in enumerate(steps) if "xberg-io/actions/build-ruby-gem@" in step.get("uses", "")]
    [tools] = [index for index, step in enumerate(steps) if step.get("name") == "Checkout Ruby release tools"]
    helper = "scripts/ci/select-ruby-windows-features.py"
    assert checkout < tools < select < build
    assert steps[tools]["with"]["ref"] == "${{ github.workflow_sha }}"
    assert steps[tools]["with"]["path"] == ".release-tools"
    assert steps[tools]["with"]["sparse-checkout"].splitlines() == ["scripts/ci/package-ruby-native-gem.rb", helper]
    assert steps[select]["if"] == "runner.os == 'Windows'"
    assert steps[select]["shell"] == "bash"
    assert steps[select]["env"]["REQUIRED_RUBY_FEATURES"] == "${{ matrix.ruby_required_features }}"
    assert steps[select]["run"].splitlines()[0] == f"python .release-tools/{helper} " + "\\"
    assert steps[select]["run"].splitlines()[1].strip() == (
        'packages/ruby/ext/xberg_rb/native/Cargo.toml "$REQUIRED_RUBY_FEATURES" --github-env'
    )

    relative_manifest = Path("packages/ruby/ext/xberg_rb/native/Cargo.toml")
    current = (WORKFLOW.parents[2] / relative_manifest).read_text(encoding="utf-8")
    with tempfile.TemporaryDirectory() as directory:
        tmp_path = Path(directory)
        manifest = tmp_path / relative_manifest
        manifest.parent.mkdir(parents=True)
        env_file = tmp_path / "github_env"
        required = windows["ruby_required_features"].split(",")
        legacy = [
            "office",
            "paddle-ocr-types",
            "presets",
            "quality",
            "reranker-presets",
            "sparse-embedding-presets",
            "transcription-types",
            "tree-sitter",
            "xml",
        ]
        declared = tomllib.loads(current)["features"]
        historical_names = (declared.keys() - {"static-embeddings"}) | set(legacy)
        historical = "[features]\n" + "".join(f"{name} = []\n" for name in sorted(historical_names))
        cases = (
            (current, required + ["static-embeddings"]),
            (historical, required + legacy),
            ("[features]\n", None),
        )
        for source, expected in cases:
            manifest.write_text(source, encoding="utf-8")
            env_file.write_text("", encoding="utf-8")
            result = subprocess.run(
                [sys.executable, str(WORKFLOW.parents[2] / helper), str(manifest), ",".join(required), "--github-env"],
                env={**os.environ, "GITHUB_ENV": str(env_file)},
                capture_output=True,
                text=True,
                check=False,
            )
            output = env_file.read_text(encoding="utf-8")
            if expected is None:
                assert result.returncode != 0
                assert "Required Windows Ruby wrapper features missing:" in result.stderr
                assert not output
            else:
                assert result.returncode == 0, result.stderr
                assert output == "RB_SYS_EXTRA_CARGO_ARGS=--no-default-features --features " + ",".join(expected) + "\n"


def test_ruby_gems_ship_every_supported_ruby_abi_in_one_gem_per_platform() -> None:
    text = WORKFLOW.read_text()
    build = job_block(text, "ruby-gem")
    legs = re.findall(
        r"(?m)^          - \{ os: [^}]*label: ([a-z0-9_-]+)[^}]*ruby: \"([0-9.]+)\", layout: (\w+) \}$", build
    )
    for label in ("linux-x86_64", "linux-aarch64", "macos-arm64"):
        assert sorted((ruby, layout) for name, ruby, layout in legs if name == label) == [
            ("3.3", "fat"),
            ("3.4", "extension"),
            ("4.0", "extension"),
        ], label
    assert "ruby=${{ matrix.ruby }}" in build
    assert "name: rubyext-${{ matrix.label }}-ruby${{ matrix.ruby }}" in build
    assert '"$GEM_LAYOUT"' in build

    publish = job_block(text, "publish-rubygems")
    assert "pattern: rubyext-*" in publish
    merge = publish.index("name: Merge the per-Ruby extensions into the platform gems")
    inventory = publish.index("name: Assert the expected gem inventory")
    verify = publish.index("name: Verify Ruby gem package contents")
    assert inventory < merge < verify
    assert "merge-ruby-native-gems.rb dist 3.3.0,3.4.0,4.0.0" in publish
    for pair in ("linux-x86_64:x86_64-linux", "linux-aarch64:aarch64-linux", "macos-arm64:arm64-darwin"):
        assert pair in publish, pair


def test_mcp_registry_publish_follows_the_npm_proxy_and_never_runs_on_dry_runs() -> None:
    block = job_block(WORKFLOW.read_text(), "publish-mcp-registry")
    header = block.split("    steps:", 1)[0]
    needs = re.search(r"(?m)^    needs: \[(.+)\]$", header)
    assert needs is not None and "cli-proxy" in needs.group(1)
    condition = job_if_expression(block)
    assert "needs.prepare.outputs.dry_run != 'true'" in condition
    assert "!cancelled()" in condition
    assert "needs.cli-proxy.result == 'success'" in condition
    # A re-run finds the npm proxy already published, so cli-proxy is skipped; that must
    # still publish the registry entry. ~keep
    assert "needs.cli-proxy.result == 'skipped' && needs.check-cli.outputs.npm_exists == 'true'" in condition
    assert "id-token: write" in header
    assert "./mcp-publisher login github-oidc" in block
    assert "./mcp-publisher validate server.json" in block
    assert "releases/latest" not in block
    # The registry skips versions it already holds; every publishing step must honor that. ~keep
    for step in ("Install cosign", "Validate server.json", "Authenticate to the MCP Registry"):
        assert re.search(rf"name: {step}\n\s+if: \$\{{\{{ steps.registry.outputs.exists != 'true' \}}\}}", block), step
    assert "mcp-publisher publish server.json" in block
    # The entry advances only once the wrapper and its platform packages resolve at this version. ~keep
    wait = block.index("bash scripts/release/wait_npm_packages.sh")
    assert wait < block.index("name: Check the registry for this version")
    assert wait < block.index("./mcp-publisher publish server.json")
    wait_step = next(
        step
        for step in workflow_job(WORKFLOW, "publish-mcp-registry")["steps"]
        if "wait_npm_packages.sh" in step.get("run", "")
    )
    assert "if" not in wait_step, "a condition could skip the wait"
    assert "continue-on-error" not in wait_step
    assert "||" not in wait_step["run"], "the wait must not be suppressed"


def test_macos_elixir_nif_archive_stages_notices_and_runs_load_smoke() -> None:
    block = workflow_job(WORKFLOW, "elixir-natives")
    steps = block["steps"]
    checkout_index = next(
        index for index, step in enumerate(steps) if step.get("name") == "Checkout macOS Elixir smoke tools"
    )
    checkout = steps[checkout_index]
    assert checkout["if"] == "runner.os == 'macOS'"
    assert checkout["uses"] == "actions/checkout@v7"
    assert checkout["with"]["path"] == ".release-tools"
    sparse = checkout["with"]["sparse-checkout"]
    assert "scripts/ci/smoke_macos_elixir_archive.exs" in sparse
    assert "scripts/ci/package-notices.py" in sparse

    smoke_index = next(
        index
        for index, step in enumerate(steps)
        if step.get("name") == "Stage notices and smoke-test the macOS Elixir NIF archive"
    )
    smoke = steps[smoke_index]
    assert smoke["if"] == "runner.os == 'macOS' && needs.prepare.outputs.dry_run != 'true'"
    run = smoke["run"]
    assert 'package-notices.py" verify --canonical-root "$GITHUB_WORKSPACE"' in run
    assert 'smoke_macos_elixir_archive.exs"' in run

    build_index = next(
        index
        for index, step in enumerate(steps)
        if str(step.get("uses", "")).startswith("xberg-io/actions/build-elixir-natives@")
    )
    upload_index = next(
        index for index, step in enumerate(steps) if str(step.get("uses", "")).startswith("actions/upload-artifact@")
    )
    assert build_index < checkout_index < smoke_index < upload_index

    script = (Path(__file__).parent / "smoke_macos_elixir_archive.exs").read_text(encoding="utf-8")
    assert '@project_notices ["LICENSE", "THIRD_PARTY_LICENSES.md"]' in script
    assert "Enum.filter(mapped, &Regex.match?(@codec, Path.basename(&1)))" in script
    assert '"output_format":{"type":"heif","quality":80}' in script
    assert "independent.heic" in script and "independent.avif" in script


def test_no_release_job_builds_or_ships_libheif() -> None:
    # heifer replaced libheif: no job may build, link, stage or verify a native HEIF codec.
    workflow = WORKFLOW.read_text().lower()
    for needle in ("libheif", "libde265", "heic-dynamic", "build-macos-heif-deps", "xberg-libheif"):
        assert needle not in workflow, needle


JAVA_NATIVES_STAGE = "xberg-io/actions/stage-java-natives@v1"
JAVA_JAR_BUILD = "Build jar before deploy"
JAVA_PUBLISH = "xberg-io/actions/publish-maven@v1"
JAVA_LINUX_CLASSIFIERS = ("linux-x86_64", "linux-aarch64", "linux-musl-x86_64", "linux-musl-aarch64")
JAVA_JAR = '"packages/java/target/xberg-${RELEASE_VERSION}.jar"'
# Gate step name -> the command it must run and where it sits. A `before` gate runs after the stage action and
# before the jar build, with the stage action's resources-dir in place of {resources}. An `after` gate runs
# after the jar build and before the publish action, which rebuilds the same jar and uploads it.
JAVA_NATIVES_GATES = {
    "Verify each native library in the jar has the libraries it needs": {
        "run": f"bash scripts/ci/verify-java-natives-closure.sh {JAVA_JAR} {' '.join(JAVA_LINUX_CLASSIFIERS)}",
        "phase": "after",
        "script": "scripts/ci/verify-java-natives-closure.sh",
        "wrong_path": ('.jar"', '-nowhere.jar"'),
    },
    "Verify each staged native library has a licence row": {
        "run": "python3 scripts/ci/package-notices.py libraries {resources}",
        "phase": "before",
        "script": "scripts/ci/package-notices.py",
        "wrong_path": ("/natives", "/natives-nowhere"),
    },
}


def assert_java_natives_gates(workflow: str) -> None:
    """Each Java natives gate is one plain step, exactly as expected, in its place around the jar build.

    The expected record has no `if`, no `continue-on-error`, no `env` and no extra command, and its path is
    the one the stage action fills or the jar the job builds, so a gate that runs on another path or never
    fails the job is rejected. A gate whose name is in the file but whose step is commented out or has a
    different name is missing.
    """
    job = yaml.safe_load(workflow)["jobs"]["publish-maven"]
    steps = job["steps"]
    assert "continue-on-error" not in job, "the Maven publish job must not continue on error"
    stages = [index for index, step in enumerate(steps) if step.get("uses") == JAVA_NATIVES_STAGE]
    builds = [index for index, step in enumerate(steps) if step.get("name") == JAVA_JAR_BUILD]
    publishes = [index for index, step in enumerate(steps) if step.get("uses") == JAVA_PUBLISH]
    assert len(stages) == len(builds) == len(publishes) == 1, (
        "the Java natives stage action, the jar build step or the publish action is missing"
    )
    stage = steps[stages[0]]
    assert set(stage) == {"uses", "with"}, "the Java natives stage action must have no condition"
    assert set(JAVA_LINUX_CLASSIFIERS) <= set(stage["with"]["required-classifiers"].split()), (
        "the Java natives stage action must require every Linux classifier"
    )
    resources = stage["with"]["resources-dir"]
    for name, gate in JAVA_NATIVES_GATES.items():
        found = [index for index, step in enumerate(steps) if step.get("name") == name]
        assert len(found) == 1, f"exactly one Java natives gate step named {name!r} is required"
        if gate["phase"] == "before":
            place = f"{name!r} must run after the stage action and before the jar build"
            assert stages[0] < found[0] < builds[0], place
        else:
            assert builds[0] < found[0] < publishes[0], f"{name!r} must run after the jar build and before the publish"
        command = gate["run"].replace("{resources}", resources)
        expected = {"name": name, "shell": "bash", "run": command}
        assert steps[found[0]] == expected, f"{name!r} must be exactly the plain step {command!r}"
        runners = [step for step in steps if gate["script"] in str(step.get("run", ""))]
        assert runners == [expected], f"only the {name!r} step may run {gate['script']}"


def test_publish_maven_runs_each_java_natives_gate_as_a_plain_step() -> None:
    assert_java_natives_gates(WORKFLOW.read_text())


def java_natives_gate_block(workflow: str, name: str) -> str:
    """The text of one gate step, from its name line to the blank line that ends the step."""
    start = workflow.index(f"      - name: {name}\n")
    return workflow[start : workflow.index("\n\n", start)]


def java_natives_gate_mutations(workflow: str, name: str) -> dict[str, str]:
    """The ways a gate step is weakened without changing its name: each must leave the job able to pass."""
    gate = JAVA_NATIVES_GATES[name]
    block = java_natives_gate_block(workflow, name)
    head = block.split("\n", 1)[0] + "\n"
    old, new = gate["wrong_path"]
    commented = "\n".join(f"      # {line.strip()}" for line in block.splitlines())
    mutations = {
        "or-true": block + " || true",
        "if-false": block.replace(head, head + "        if: ${{ false }}\n", 1),
        "continue-on-error": block.replace(head, head + "        continue-on-error: true\n", 1),
        "wrong-path": block.replace(old, new),
        "echo-only": re.sub(r"\b(bash|python3) (scripts/ci/)", r"echo \2", block),
        "commented-out": commented,
        "removed": "",
        "duplicated": block + "\n\n" + block,
    }
    if name.startswith("Verify each native library in the jar"):
        mutations["one-classifier-dropped"] = block.replace(" linux-musl-aarch64", "")
    return {arm: workflow.replace(block, text) for arm, text in mutations.items()}


def java_natives_gate_error(workflow: str) -> str | None:
    """Return the message of the failed contract, or None when the workflow passes it."""
    try:
        assert_java_natives_gates(workflow)
    except AssertionError as error:
        return str(error)
    return None


def test_java_natives_gate_contract_rejects_every_weakened_step() -> None:
    workflow = WORKFLOW.read_text()
    for name, gate in JAVA_NATIVES_GATES.items():
        run = gate["run"].replace("{resources}", "packages/java/src/main/resources/natives")
        expected = f"must be exactly the plain step {run!r}"
        arms = java_natives_gate_mutations(workflow, name)
        assert {"or-true", "if-false", "continue-on-error", "echo-only", "commented-out", "removed"} <= set(arms)
        for arm, mutated in arms.items():
            assert mutated != workflow, f"{arm} changed nothing for {name!r}"
            message = java_natives_gate_error(mutated)
            assert message is not None, f"the {arm} arm was accepted for {name!r}"
            if arm in {"removed", "duplicated", "commented-out"}:
                assert f"exactly one Java natives gate step named {name!r}" in message, (arm, message)
            else:
                assert expected in message, (arm, name, message)


def test_java_natives_gates_must_keep_their_place_around_the_jar_build() -> None:
    workflow = WORKFLOW.read_text()
    jar_gate, licence_gate = JAVA_NATIVES_GATES
    jar_block = java_natives_gate_block(workflow, jar_gate) + "\n\n"
    licence_block = java_natives_gate_block(workflow, licence_gate) + "\n\n"
    # The jar gate moved ahead of the jar build, and the licence gate moved behind it.
    build_step = "      - name: Build jar before deploy\n"
    notice_step = "      - name: Verify jar notice bytes\n"
    for moved, message in (
        (
            workflow.replace(jar_block, "").replace(build_step, jar_block + build_step),
            f"{jar_gate!r} must run after the jar build and before the publish",
        ),
        (
            workflow.replace(licence_block, "").replace(notice_step, licence_block + notice_step),
            f"{licence_gate!r} must run after the stage action and before the jar build",
        ),
    ):
        assert moved != workflow
        with rejected_contract(message):
            assert_java_natives_gates(moved)


def test_the_maven_jar_carries_the_microsoft_runtime_notice() -> None:
    steps = release_jobs(WORKFLOW)["publish-maven"]["steps"]
    names = [step.get("name") or step.get("uses") for step in steps]
    stage = names.index("Stage the Microsoft runtime notice into the Maven resources")
    check = names.index("Verify the jar carries the Microsoft runtime notice")
    assert names.index(JAVA_NATIVES_STAGE) < stage < names.index(JAVA_JAR_BUILD) < check < names.index(JAVA_PUBLISH)
    assert not {"if", "continue-on-error"} & (set(steps[stage]) | set(steps[check]))

    notice = b'{"files": []}\n'
    member = "natives/windows-x86_64/MICROSOFT_VC_RUNTIME.json"
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        source = root / "artifacts/java-natives/native/windows-x86_64/MICROSOFT_VC_RUNTIME.json"
        resources = root / "packages/java/src/main/resources"
        jar = root / "packages/java/target/xberg-1.2.3.jar"
        for parent in (source.parent, resources / "natives/windows-x86_64", jar.parent):
            parent.mkdir(parents=True)
        env = {**os.environ, "RELEASE_VERSION": "1.2.3"}
        assert run(["bash", "-c", steps[stage]["run"]], root, env=env).returncode != 0, "a missing notice must fail"
        source.write_bytes(notice)
        assert run(["bash", "-c", steps[stage]["run"]], root, env=env).returncode == 0
        assert (resources / member).read_bytes() == notice
        for content, expected in ((None, False), (b"{}", False), (notice, True)):
            with zipfile.ZipFile(jar, "w") as archive:
                archive.writestr("META-INF/LICENSE", b"")
                if content is not None:
                    archive.writestr(member, content)
            assert (run(["bash", "-c", steps[check]["run"]], root, env=env).returncode == 0) is expected, content


def release_jobs(workflow: Path) -> dict[str, dict]:
    return yaml.safe_load(workflow.read_text())["jobs"]


def needs_of(job: dict) -> list[str]:
    needs = job.get("needs", [])
    return [needs] if isinstance(needs, str) else list(needs)


def render(value: str, context: dict[str, object]) -> object:
    if not value.startswith("${{"):
        return value
    return evaluate_expression(value.removeprefix("${{").removesuffix("}}").strip(), context)


def test_release_builds_restore_no_shared_caches() -> None:
    # A real release compiles from the released source only; dry runs may keep caches. ~keep
    seen = {"setup-rust@v1": 0, "install-system-deps": 0, "setup-onnx-runtime": 0}
    for name, job in release_jobs(WORKFLOW).items():
        for step in job.get("steps", []):
            uses = step.get("uses", "")
            assert not uses.startswith("actions/cache"), (name, uses)
            kind = uses.rsplit("/", 1)[-1]
            if kind not in seen:
                continue
            seen[kind] += 1
            assert "prepare" in needs_of(job), name
            inputs = step.get("with") or {}
            for dry_run, runner in itertools.product(("true", "false"), ("Linux", "Windows")):
                context = {"needs": {"prepare": {"outputs": {"dry_run": dry_run}}}, "runner": {"os": runner}}
                label = (name, uses, dry_run, runner)
                if kind != "setup-rust@v1":
                    assert render(inputs["use-cache"], context) == dry_run, label
                    continue
                if dry_run == "false":
                    assert render(inputs["disable-cache"], context) == "true", label
                    assert render(inputs["use-sccache"], context) == "false", label
                else:
                    sccache = "false" if name == "ruby-gem" and runner == "Windows" else "true"
                    assert render(inputs["use-sccache"], context) == sccache, label
    assert seen == {"setup-rust@v1": 23, "install-system-deps": 17, "setup-onnx-runtime": 12}, seen
    # This input only configures Gradle's caches; the action installs no Gradle. ~keep
    gradle = [
        step.get("with") or {}
        for job in release_jobs(WORKFLOW).values()
        for step in job.get("steps", [])
        if "/publish-maven-gradle@" in str(step.get("uses"))
    ]
    assert len(gradle) == 1, gradle
    for dry_run in ("true", "false"):
        context = {"needs": {"prepare": {"outputs": {"dry_run": dry_run}}}}
        assert render(gradle[0]["setup-gradle"], context) == dry_run, dry_run
    # Preparing the Swift bundle has no dry-run output to key on, so its build caches are always off.
    # The alef binary cache inside install-alef is not covered. ~keep
    prepared = [
        (step["uses"].rsplit("/", 1)[-1], step.get("with") or {})
        for job in release_jobs(PREPARE_SWIFT_WORKFLOW).values()
        for step in job["steps"]
        if step.get("uses", "").rsplit("/", 1)[-1] in seen
    ]
    assert [kind for kind, _ in prepared] == ["setup-rust@v1", "install-system-deps", "setup-rust@v1"], prepared
    for kind, inputs in prepared:
        if kind == "setup-rust@v1":
            assert (inputs["disable-cache"], inputs["use-sccache"]) == ("true", "false"), inputs
        else:
            assert inputs["use-cache"] == "false", inputs


def test_release_composite_actions_can_skip_every_cache() -> None:
    for action, expected in (("install-system-deps", 6), ("setup-onnx-runtime", 1)):
        definition = yaml.safe_load((WORKFLOW.parents[1] / "actions" / action / "action.yml").read_text())
        caches = [step for step in definition["runs"]["steps"] if step.get("uses", "").startswith("actions/cache@")]
        assert len(caches) == expected, (action, len(caches))
        for step in caches:
            assert step["if"].split(" && ")[-1] == "inputs.use-cache == 'true'", (action, step["name"])


BUILD_REQUIREMENTS = WORKFLOW.parents[2] / "scripts" / "publish" / "python" / "build-requirements.txt"
BUILD_TOOLS = {"build", "cibuildwheel", "hatchling", "maturin", "uv"}


def unlocked_build_tool_installs(text: str) -> list[str]:
    installs = re.findall(r"pip3? install [^\n&\"']*", text.replace("\\\n", " "))
    return [
        install
        for install in installs
        if BUILD_TOOLS & {re.split(r"[\[<>=!~]", word)[0] for word in install.split()[2:]}
    ]


def test_release_dockerfiles_install_only_locked_build_tools() -> None:
    root = WORKFLOW.parents[2]
    built = sorted(set(re.findall(r"docker build -f (docker/Dockerfile[\w.-]*)", WORKFLOW.read_text())))
    assert "docker/Dockerfile.musl-python" in built, built
    for path in built:
        unlocked = unlocked_build_tool_installs("\n".join(live_lines((root / path).read_text())))
        assert not unlocked, (path, unlocked)

    musl = live_lines((root / "docker" / "Dockerfile.musl-python").read_text())
    assert "COPY scripts/publish/python/build-requirements.txt /tmp/build-requirements.txt" in musl
    assert "    /venv/bin/pip install --no-cache-dir --require-hashes -r /tmp/build-requirements.txt && \\" in musl
    assert "!scripts/publish/python/build-requirements.txt" in (root / ".dockerignore").read_text().splitlines()


def test_release_python_build_tools_install_only_locked_hashes() -> None:
    text = WORKFLOW.read_text()
    unlocked = unlocked_build_tool_installs(text)
    assert not unlocked, unlocked
    locked = re.findall(
        r"pip install --require-hashes -r (?:\{project\}/|\.\./\.\./)?"
        r"\.build-tools/scripts/publish/python/build-requirements\.txt",
        text,
    )
    assert len(locked) == 5, locked
    # An isolated build would fetch the backend again, outside the lock. ~keep
    builds = re.findall(r"python -m build [^\n]*", text)
    assert len(builds) == 2 and all("--no-isolation" in build for build in builds), builds

    jobs = release_jobs(WORKFLOW)
    for name in ("python-wheels", "cli-proxy-wheels", "publish-cli-proxy"):
        steps = jobs[name]["steps"]
        [checkout] = [i for i, step in enumerate(steps) if (step.get("with") or {}).get("path") == ".build-tools"]
        assert steps[checkout]["with"]["ref"] == "${{ github.workflow_sha }}", name
        users = [i for i, step in enumerate(steps) if "build-requirements.txt" in str(step)]
        assert users and min(users) > checkout, (name, checkout, users)

    [wheels] = [s for s in jobs["python-wheels"]["steps"] if "build-python-wheels@" in str(s.get("uses"))]
    # cibuildwheel compiles the wheels, so its frontend must use the preinstalled backend. ~keep
    frontends = {f"CIBW_BUILD_FRONTEND_{os}": "build; args: --no-isolation" for os in ("LINUX", "MACOS", "WINDOWS")}
    assert wheels["env"] == frontends, wheels["env"]
    for platform in ("linux", "macos", "windows"):
        assert "build-requirements.txt" in wheels["with"][f"cibw-before-build-{platform}"], platform
    # Without isolation a missing cargo is an unmet build requirement instead of a bootstrap download. ~keep
    assert wheels["with"]["cibw-environment"].startswith("PATH=$HOME/.cargo/bin:$PATH ")
    for arch in ("x86_64", "aarch64"):
        image = wheels["with"][f"manylinux-{arch}-image"]
        assert re.fullmatch(rf"quay\.io/pypa/manylinux_2_28_{arch}:[0-9.-]+@sha256:[0-9a-f]{{64}}", image), image


def test_release_python_build_requirements_are_hash_locked() -> None:
    declared = BUILD_REQUIREMENTS.with_suffix(".in").read_text().split()
    assert {re.split(r"[<>=]", line)[0] for line in declared} == BUILD_TOOLS, declared
    locked = BUILD_REQUIREMENTS.read_text()
    entries = re.findall(r"(?m)^([A-Za-z0-9._-]+)==[^\n]*(?:\n[ \t]+[^\n]*)*", locked)
    assert set(entries) >= BUILD_TOOLS, sorted(BUILD_TOOLS - set(entries))
    blocks = re.split(r"(?m)^(?=[A-Za-z0-9._-]+==)", locked)[1:]
    assert len(blocks) == len(entries) and all("--hash=sha256:" in block for block in blocks)
    # The wheels build without isolation, so the locked backend must satisfy the package's requirement. ~keep
    project = tomllib.loads((WORKFLOW.parents[2] / "packages" / "python" / "pyproject.toml").read_text())
    assert project["build-system"]["requires"] == ["maturin>=1.15,<2"]
    [maturin] = re.findall(r"(?m)^maturin==(\d+)\.(\d+)\.", locked)
    assert maturin[0] == "1" and int(maturin[1]) >= 15, maturin


def test_python_archive_checks_the_pypi_spelling_of_the_version() -> None:
    # The archive compares its expected version with the dist metadata verbatim. ~keep
    steps = release_jobs(WORKFLOW)["publish-pypi"]["steps"]
    [archive] = [step for step in steps if "/archive-python@" in str(step.get("uses"))]
    assert archive["with"]["expected-version"] == "${{ needs.prepare.outputs.pypi_version }}"
    versions = [step["env"]["RELEASE_VERSION"] for step in steps if "RELEASE_VERSION" in step.get("env", {})]
    assert versions == ["${{ needs.prepare.outputs.pypi_version }}"] * 2, versions


def test_crates_io_check_covers_every_published_crate() -> None:
    workflow = yaml.safe_load(WORKFLOW.read_text())
    crates = workflow["env"]["PUBLISH_CRATES"].split()
    assert crates == [
        "xberg-tesseract",
        "xberg-model2vec",
        "xberg-paddle-ocr",
        "xberg-candle-ocr",
        "xberg-gliner",
        "xberg-libwpd",
        "xberg-native-pdf",
        "xberg",
        "xberg-cli",
    ], crates

    [publish] = [s for s in workflow["jobs"]["publish-crates"]["steps"] if "publish-crates@" in str(s.get("uses"))]
    assert publish["with"]["crates"] == "${{ env.PUBLISH_CRATES }}"

    steps = {step["id"]: step for step in workflow["jobs"]["check-cratesio"]["steps"]}
    assert steps["check"]["with"]["package"] == "xberg"
    assert steps["check"]["with"]["extra-packages"] == "${{ steps.crates.outputs.extra }}"
    with tempfile.TemporaryDirectory() as directory:
        output = Path(directory) / "output"
        env = {**os.environ, "PUBLISH_CRATES": " ".join(crates), "GITHUB_OUTPUT": str(output)}
        result = run(["bash", "-c", steps["crates"]["run"]], Path(directory), env)
        assert result.returncode == 0, result.stderr
        assert output.read_text().splitlines() == [
            "extra<<EOF",
            "tesseract_exists=xberg-tesseract",
            "model2vec_exists=xberg-model2vec",
            "paddle_ocr_exists=xberg-paddle-ocr",
            "candle_ocr_exists=xberg-candle-ocr",
            "gliner_exists=xberg-gliner",
            "libwpd_exists=xberg-libwpd",
            "native_pdf_exists=xberg-native-pdf",
            "cli_exists=xberg-cli",
            "EOF",
        ]
    spec = importlib.util.spec_from_file_location("verify_crate_packages", CRATE_PACKAGES_SCRIPT)
    assert spec is not None and spec.loader is not None
    verifier = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(verifier)
    assert verifier.publish_crates() == crates


def test_release_installs_only_the_committed_lockfile() -> None:
    text = WORKFLOW.read_text()
    assert "no-frozen-lockfile" not in text
    assert text.count("run: pnpm install --frozen-lockfile\n") == 7
    steps = release_jobs(WORKFLOW)["publish-wasm"]["steps"]
    [install] = [i for i, step in enumerate(steps) if "pnpm install" in str(step.get("run", ""))]
    [bundle] = [i for i, step in enumerate(steps) if (step.get("with") or {}).get("name") == "wasm-bundle"]
    assert install < bundle, "the bundle replaces a workspace manifest the frozen install checks"


def test_release_values_reach_shell_scripts_only_through_the_environment() -> None:
    scripts = [
        (name, step.get("name"), step["run"])
        for name, job in release_jobs(WORKFLOW).items()
        for step in job.get("steps", [])
        if "run" in step
    ]
    assert len(scripts) > 150, len(scripts)
    expanded = re.compile(r"\$\{\{[^}]*needs\.prepare\.outputs\.(?:tag|version|checkout_ref)\b")
    offenders = [(name, step) for name, step, script in scripts if expanded.search(script)]
    assert not offenders, offenders


# These take `version`, or publish no registry package whose artifact carries one.
NO_EXPECTED_VERSION_INPUT = {
    "publish-crates",
    "publish-github-release",
    "publish-packagist",
    "publish-scoop-manifests",
    "publish-swift-release",
    "publish-zig",
}


def test_every_publish_action_checks_the_artifact_version() -> None:
    checked = 0
    missing = []
    for name, job in release_jobs(WORKFLOW).items():
        for step in job.get("steps", []):
            action = str(step.get("uses", "")).removeprefix("xberg-io/actions/").removesuffix("@v1")
            if not action.startswith("publish-") or action in NO_EXPECTED_VERSION_INPUT:
                continue
            checked += 1
            if not (step.get("with") or {}).get("expected-version"):
                missing.append((name, action))
    assert not missing, missing
    assert checked == 18, checked


def test_prerelease_versions_are_spelled_as_artifact_names_carry_them() -> None:
    [step] = [s for s in release_jobs(WORKFLOW)["prepare"]["steps"] if s.get("id") == "package-versions"]
    cases = {
        "2.0.0": ("2.0.0", "2.0.0"),
        "v2.0.0-rc.1": ("2.0.0rc1", "2.0.0.pre.rc.1"),
        "2.0.0-beta.2": ("2.0.0b2", "2.0.0.pre.beta.2"),
        "2.0.0-alpha.3": ("2.0.0a3", "2.0.0.pre.alpha.3"),
        "2.0.0-dryrun-0a1b2c3": ("2.0.0", "2.0.0"),
    }
    with tempfile.TemporaryDirectory() as directory:
        for index, (version, (pypi, gem)) in enumerate(cases.items()):
            output = Path(directory) / f"output-{index}"
            env = {**os.environ, "VERSION": version, "GITHUB_OUTPUT": str(output)}
            result = run(["bash", "-c", step["run"]], Path(directory), env)
            assert result.returncode == 0, result.stderr
            assert output.read_text().splitlines() == [f"pypi={pypi}", f"gem={gem}"], version


class DefaultOutputs(dict):
    """Job outputs for a full release of an unpublished version: every target selected, nothing exists yet."""

    def __contains__(self, key: object) -> bool:
        """Report every output as present."""
        return True

    def __missing__(self, key: str) -> str:
        """Select every release target and leave every other output empty."""
        return "true" if key.startswith("release_") else ""


def release_publisher_results(overrides: dict[str, str]) -> dict[str, str]:
    """Run every publishing job and what it needs through a real tag release; `overrides` fixes results."""
    jobs = release_jobs(WORKFLOW)
    prepare = DefaultOutputs(
        release_targets="all",
        is_tag="true",
        dry_run="false",
        force_republish="false",
        tag="v2.0.0",
    )
    results: dict[str, str] = {}

    def resolve(name: str) -> str:
        if name in overrides:
            return overrides[name]
        if name in results:
            return results[name]
        job = jobs[name]
        needs = {need: resolve(need) for need in needs_of(job)}
        context = {
            "inputs": DefaultOutputs(plugins_only=False),
            "github": DefaultOutputs(event_name="workflow_dispatch"),
            "cancelled": False,
            "needs": {
                need.replace("-", "_"): {
                    "result": result,
                    "outputs": prepare
                    if need == "prepare"
                    else DefaultOutputs(highest="true")
                    if need == "publish-homebrew-formula"
                    else DefaultOutputs(),
                }
                for need, result in needs.items()
            },
        }
        condition = " ".join(str(job.get("if", "true")).split())
        condition = condition.removeprefix("${{").removesuffix("}}").strip()
        status_checked = "cancelled()" in condition or "always()" in condition
        blocked = not status_checked and any(result != "success" for result in needs.values())
        if blocked or not evaluate_condition(condition, context):
            results[name] = "skipped"
        elif "require-job-results@" in str(job["steps"][0].get("uses")) and not gate_passes(name, context):
            results[name] = "failure"
        else:
            results[name] = "success"
        return results[name]

    publishers = [
        name for name in jobs if name.startswith(("publish-", "trigger-")) or name in {"cli-proxy", "tag-go-module"}
    ]
    return {name: resolve(name) for name in publishers}


def test_no_channel_publishes_when_version_validation_did_not_succeed() -> None:
    # The positive control: without it, a condition that is false for another reason proves nothing. ~keep
    allowed = release_publisher_results({"prepare": "success", "validate-versions": "success"})
    assert len(allowed) >= 24, sorted(allowed)
    assert set(allowed.values()) == {"success"}, {k: v for k, v in allowed.items() if v != "success"}
    for result in ("failure", "cancelled", "skipped"):
        blocked = release_publisher_results({"prepare": "success", "validate-versions": result})
        published = [name for name, outcome in blocked.items() if outcome == "success"]
        assert not published, (result, published)


# (job, step id) -> the only permissions that App token may carry ~keep
APP_TOKEN_PERMISSIONS = {
    ("prepare", "app-token"): {"contents": "write", "workflows": "write"},
    ("upload-dart-release", "app-token"): {"contents": "write"},
    ("upload-cli-release", "app-token"): {"contents": "write"},
    ("upload-go-release", "app-token"): {"contents": "write"},
    ("tag-go-module", "app-token"): {"contents": "write", "workflows": "write"},
    ("upload-c-ffi-release", "app-token"): {"contents": "write"},
    ("upload-elixir-release", "app-token"): {"contents": "write"},
    ("upload-php-pie-release", "app-token"): {"contents": "write"},
    ("verify-swift-release", "app-token"): {"contents": "write", "workflows": "write"},
    ("verify-assets", "app-token"): {"contents": "write"},
    ("finalize-github-release-after-uploads", "app-token"): {"contents": "write"},
    ("trigger-pubdev", "app-token"): {"actions": "write"},
    ("publish-zig", "app-token"): {"contents": "write"},
    ("publish-homebrew-formula", "app-token"): {"contents": "write"},
    ("publish-homebrew-formula", "tap-token"): {"contents": "write"},
    ("publish-scoop-manifest", "bucket-token"): {"contents": "write"},
    ("publish-scoop-manifest", "source-token"): {"contents": "read"},
    ("homebrew-bottles", "app-token"): {"contents": "write"},
    ("publish-homebrew-bottles", "tap-token"): {"contents": "write"},
    ("release-finalize", "app-token"): {"contents": "write"},
    ("announce-discord", "app-token"): {"contents": "read"},
    ("publish-pypi", "archive-token"): {"contents": "write"},
}
PYPI_PUBLISHERS = {
    "publish-pypi",
    "publish-cli-proxy",
    "publish-integrations-pypi",
    "publish-plugin-hermes",
    "dispatch-plugin-hermes",
}
# Maven Central and Hex authenticate with secrets, so their jobs are not here. ~keep
OIDC_PUBLISHERS = PYPI_PUBLISHERS | {
    "publish-crates",
    "publish-node",
    "publish-wasm",
    "cli-proxy",
    "publish-integrations-npm",
    "publish-plugin-opencode",
    "dispatch-plugin-npm",
    "publish-nuget",
    "publish-rubygems",
    "publish-mcp-registry",
}


def test_only_publishing_jobs_can_mint_an_oidc_token() -> None:
    workflow = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
    assert workflow["permissions"] == {"contents": "read"}
    minting = {
        name for name, job in workflow["jobs"].items() if (job.get("permissions") or {}).get("id-token") == "write"
    }
    assert minting == OIDC_PUBLISHERS


def test_only_the_pypi_jobs_name_an_environment() -> None:
    """The trusted publishers of the other registries are configured without one."""
    jobs = release_jobs(WORKFLOW)
    environments = {name: job["environment"] for name, job in jobs.items() if "environment" in job}
    assert environments == dict.fromkeys(PYPI_PUBLISHERS, "pypi")


def test_the_node_binding_build_uses_only_the_frozen_workspace_install() -> None:
    builds = [
        (job, index, step)
        for job in release_jobs(WORKFLOW).values()
        for index, step in enumerate(job.get("steps", []))
        if "actions/build-node-napi@" in str(step.get("uses"))
    ]
    assert len(builds) == 1
    job, index, step = builds[0]
    assert "pnpm install --frozen-lockfile" in [before.get("run", "").strip() for before in job["steps"][:index]]
    inputs = step["with"]
    assert inputs.get("install-deps") == "false" or inputs.get("frozen-lockfile") == "true"


def test_every_app_token_is_limited_to_named_repositories_and_permissions() -> None:
    found = {}
    for name, job in release_jobs(WORKFLOW).items():
        for step in job.get("steps", []):
            if "create-github-app-token@" not in str(step.get("uses")):
                continue
            inputs = step["with"]
            assert inputs.get("repositories"), (name, step["id"])
            found[(name, step["id"])] = {
                key.removeprefix("permission-"): value for key, value in inputs.items() if key.startswith("permission-")
            }
    assert found == APP_TOKEN_PERMISSIONS

    swift = [
        step["with"]
        for job in release_jobs(WORKFLOW.with_name("prepare-swift-release.yaml")).values()
        for step in job["steps"]
        if "create-github-app-token@" in str(step.get("uses"))
    ]
    assert len(swift) == 2
    for inputs in swift:
        assert inputs["repositories"] == "${{ github.event.repository.name }}"
        assert {key for key in inputs if key.startswith("permission-")} == {"permission-contents"}


def test_every_job_uploading_a_release_asset_from_a_script_can_write_contents() -> None:
    root = WORKFLOW.parents[2]
    uploaders = set()
    for name, job in release_jobs(WORKFLOW).items():
        for step in job.get("steps", []):
            run = str(step.get("run", ""))
            scripts = [root / path for path in re.findall(r"(?<![\w./-])scripts/[\w./-]+\.sh", run)]
            if not any("gh release upload" in text for text in [run, *(s.read_text() for s in scripts if s.is_file())]):
                continue
            uploaders.add(name)
            token = (step.get("env") or {}).get("GH_TOKEN", "")
            minted = re.fullmatch(r"\$\{\{ steps\.([\w-]+)\.outputs\.token \}\}", token)
            assert minted, (name, token)
            permissions = APP_TOKEN_PERMISSIONS[(name, minted[1])]
            assert permissions.get("contents") == "write", (name, permissions)
    assert uploaders == {"homebrew-bottles", "publish-homebrew-formula"}, uploaders


def test_a_finalized_release_dispatches_the_registry_smoke() -> None:
    jobs = release_jobs(WORKFLOW)
    dispatch = jobs["registry-smoke"]
    assert needs_of(dispatch) == ["prepare", "release-finalize"]
    assert "needs.release-finalize.result == 'success'" in dispatch["if"]
    assert dispatch["permissions"] == {"actions": "write"}
    [step] = dispatch["steps"]
    assert "gh workflow run ci-registry-smoke.yaml" in step["run"]
    assert "--ref main -f version=" in step["run"]
    assert [name for name, job in jobs.items() if "registry-smoke" in needs_of(job)] == []


def test_the_registry_smoke_covers_every_language_the_task_knows() -> None:
    root = WORKFLOW.parents[2]
    listed = subprocess.run(
        ["bash", str(root / "mise-tasks/release/smoke/registry.sh"), "--list"],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.split()
    workflow = yaml.safe_load(WORKFLOW.with_name("ci-registry-smoke.yaml").read_text(encoding="utf-8"))
    legs = [leg["language"] for leg in workflow["jobs"]["smoke"]["strategy"]["matrix"]["include"]]
    assert legs == listed
    assert listed == [
        "python",
        "node",
        "wasm",
        "ruby",
        "rust",
        "cli",
        "java",
        "csharp",
        "go",
        "elixir",
        "php",
        "dart",
        "c",
        "zig",
        "swift",
    ]
    assert workflow["permissions"] == {"contents": "read"}
    assert all("permissions" not in job for name, job in workflow["jobs"].items() if name != "report")
    report = workflow["jobs"]["report"]
    assert report["permissions"] == {"actions": "read", "issues": "write"}
    assert needs_of(report) == ["smoke"]


def test_every_release_target_has_a_registry_smoke_leg_or_a_stated_exclusion() -> None:
    script = WORKFLOW.parents[2] / "mise-tasks/release/smoke/registry.sh"

    def output(flag: str) -> list[str]:
        result = subprocess.run(["bash", str(script), flag], capture_output=True, text=True, check=True)
        return result.stdout.splitlines()

    targets = set(release_jobs(WORKFLOW)["prepare"]["outputs"])
    targets = {name.removeprefix("release_") for name in targets if name.startswith("release_")}
    targets -= {"any", "targets"}
    excluded = dict(line.split(": ", 1) for line in output("--excluded"))
    assert set(excluded) == {"homebrew", "scoop", "kotlin", "kotlin_android"}
    assert all(reason.strip() for reason in excluded.values())
    assert "bionic" in excluded["kotlin_android"]
    legs = {"crates": "rust", "c_ffi": "c"}
    assert {legs.get(target, target) for target in targets - set(excluded)} == set(output("--list"))


def test_the_registry_smoke_probes_the_module_path_of_the_major_version() -> None:
    script = (WORKFLOW.parents[2] / "mise-tasks/release/smoke/registry.sh").read_text(encoding="utf-8")
    selection = re.search(r'(?ms)^  module="github\.com.*?^  fi\n', script)
    assert selection, "smoke_go no longer selects the module path"
    for version, module in (
        ("1.5.4", "github.com/xberg-io/xberg/packages/go"),
        ("2.0.0", "github.com/xberg-io/xberg/packages/go/v2"),
        ("10.1.0-rc.1", "github.com/xberg-io/xberg/packages/go/v10"),
    ):
        command = f'version="{version}"\n{selection[0]}printf %s "$module"'
        result = subprocess.run(["bash", "-euc", command], capture_output=True, text=True, check=True)
        assert result.stdout == module, version
    body = script[script.index("smoke_go() {") : script.index("smoke_elixir() {")]
    assert "packages/go/v2" not in body
    assert 'xberg "$module"' in body
    assert 'go get "$module@v$version"' in body
    assert 'go run "$module/cmd/setup"' in body


def test_the_registry_smoke_rejects_a_version_that_is_not_a_release() -> None:
    script = WORKFLOW.parents[2] / "mise-tasks/release/smoke/registry.sh"
    for arguments, message in (
        (["python", '1.0.0"; true'], "not a release version"),
        (["cobol", "1.0.0"], "unknown language: cobol"),
    ):
        result = subprocess.run(["bash", str(script), *arguments], capture_output=True, text=True, check=False)
        assert result.returncode == 1
        assert message in result.stderr, result.stderr


def test_every_job_reading_the_draft_release_can_see_it() -> None:
    # Before `finalize` the release is a draft, invisible to a token without push access. ~keep
    jobs = release_jobs(WORKFLOW)

    def after_finalize(name: str) -> bool:
        return any(
            need == "finalize-github-release-after-uploads" or after_finalize(need) for need in needs_of(jobs[name])
        )

    reads = re.compile(r"gh release download|drop-existing-release-assets\.sh|registry: github-release")
    readers = [name for name, job in jobs.items() if reads.search(yaml.safe_dump(job)) and not after_finalize(name)]
    expected = {"check-php-pie", "check-zig", "check-cli", "check-go", "check-c-ffi", "check-elixir-release"}
    assert expected | {"publish-zig"} <= set(readers), readers
    for name in readers:
        writes = (jobs[name].get("permissions") or {}).get("contents") == "write"
        app = any("create-github-app-token@" in str(step.get("uses")) for step in jobs[name]["steps"])
        github_token = "github.token" in yaml.safe_dump(jobs[name])
        assert writes or (app and not github_token), name
    # The by-tag endpoint the registry action reads never returns a draft. ~keep
    assert "registry: github-release" not in WORKFLOW.read_text()


def test_no_release_upload_replaces_a_published_asset() -> None:
    uploads = 0
    for name, job in release_jobs(WORKFLOW).items():
        steps = job.get("steps", [])
        for index, step in enumerate(steps):
            if "/upload-release-assets@" not in str(step.get("uses")):
                continue
            uploads += 1
            inputs = step["with"]
            assert inputs["clobber"] == "false", name
            assert inputs["fail-if-empty"] == "${{ steps.drop.outputs.all_dropped != 'true' && 'true' || 'false' }}"
            drop = steps[index - 1]
            assert drop.get("id") == "drop", name
            assert drop["run"] == ".release-tools/scripts/ci/drop-existing-release-assets.sh", name
            env = drop["env"]
            assert env["ASSETS"] == inputs["assets"], name
            assert env["TAG"] == inputs["tag"], name
            assert env.get("ASSET_DIR") == inputs.get("working-directory"), name
            assert env["GH_TOKEN"] == inputs.get("token", "${{ github.token }}"), name
    assert uploads == 7, uploads
    [zig] = [s for s in release_jobs(WORKFLOW)["publish-zig"]["steps"] if "/publish-zig@" in str(s.get("uses"))]
    assert zig["with"]["update-existing"] == "false"


if __name__ == "__main__":
    for name, test in list(globals().items()):
        if name.startswith("test_") and callable(test):
            test()

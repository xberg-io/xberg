import ast
import itertools
import os
import re
import shlex
import shutil
import subprocess
import tempfile
import textwrap
import tomllib
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path

import yaml
from test_macos_deployment_target import macos_floor
from zigbuild_release_contracts import assert_zigbuild_negative_controls, validate_zigbuild_workflow

WORKFLOW = Path(__file__).parents[2] / ".github" / "workflows" / "publish.yaml"
GO_SETUP = Path(__file__).parents[2] / "packages" / "go" / "cmd" / "setup" / "main.go"
GO_RELEASE_SCRIPT = Path(__file__).parent / "package-go-release.sh"
GO_MUSL_RELEASE_SCRIPT = Path(__file__).parent / "package-go-musl-release.sh"
DOCKER_WORKFLOW = Path(__file__).parents[2] / ".github" / "workflows" / "publish-docker.yaml"
PUBDEV_WORKFLOW = Path(__file__).parents[2] / ".github" / "workflows" / "publish-pubdev.yaml"
CI_WORKFLOW = Path(__file__).parents[2] / ".github" / "workflows" / "ci-lint.yaml"
RUST_UNIT_SCRIPT = Path(__file__).parent / "rust" / "run-unit-tests.sh"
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
    script = script.replace("${{ needs.prepare.outputs.version }}", "1.1.0")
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
    assert len(core_jobs) == 87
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
    assert "assets: ${{ needs.prepare.outputs.cli_assets }}" in check_cli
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


def test_swift_dry_run_checks_run_artifact_without_release_mutation() -> None:
    block = job_block(WORKFLOW.read_text(), "update-swift-package-manifest")
    assert "name: swift-artifactbundle" in block
    assert "needs.prepare.outputs.dry_run == 'true'" in block
    assert 'if [ "$DRY_RUN" != "true" ]; then' in block
    assert "gh release download" in block

    for step in (
        "Update Package.swift with version and checksum",
        "Commit and push Package.swift",
    ):
        mutation = block.index(f"- name: {step}")
        next_step = block.find("\n      - ", mutation + 1)
        step_block = block[mutation : next_step if next_step >= 0 else None]
        assert "needs.prepare.outputs.dry_run != 'true'" in step_block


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
    [assets] = re.findall(r"(?m)^            (xberg-go-.+)$", check)
    version = "1.4.0"
    required = assets.replace("${{ needs.prepare.outputs.version }}", version).split(",")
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
    workflow_text = (WORKFLOW.parent / "ci-rust.yaml").read_text()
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
        ((WORKFLOW.parent / "ci-rust.yaml").read_text(), "features"),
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
            assert features == base | {"formula-recognition", "classification-onnx", "bundle-tessdata-eng"}, (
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
        for republish, explicit_ref, tag in (
            (False, "", ""),
            (False, "chosen", ""),
            (False, "", "v1"),
            (True, "", ""),
            (True, "chosen", "v1"),
        ):
            context = {
                "inputs": {"republish": republish, "ref": explicit_ref, "tag": tag, "dry_run": dry},
                "github": {
                    "event": {"repository": {"default_branch": "main"}, "client_payload": {"dry_run": payload_dry}},
                    "sha": "frozen-dispatch-sha",
                    "ref": "refs/heads/main",
                },
            }
            expected = (
                (explicit_ref or "main")
                if republish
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
    assert checked == 125
    assert not mismatches, mismatches


def test_release_retag_skips_boolean_and_string_dry_runs_in_both_channels() -> None:
    step = prepare_step("Retag for republish")
    raw = step.partition("        if:")[2].partition("        uses:")[0].strip().removeprefix(">-").strip()
    expression = " ".join(raw.removeprefix("${{").removesuffix("}}").split())
    mismatches = []
    checked = 0
    for republish in ((False, False), (True, False), (False, True), (True, True), ("true", False), (False, "true")):
        for dry_input in (False, True, "false", "true", None):
            for dry_payload in (False, True, "false", "true", None):
                context = {
                    "inputs": {"republish": republish[0], "dry_run": dry_input},
                    "github": {"event": {"client_payload": {"republish": republish[1], "dry_run": dry_payload}}},
                }
                expected = any(value is True for value in republish) and not any(
                    value is True or value == "true" for value in (dry_input, dry_payload)
                )
                actual = evaluate_condition(expression, context)
                if actual != expected:
                    mismatches.append((republish, dry_input, dry_payload, actual, expected))
                checked += 1
    assert checked == 150
    assert not mismatches, mismatches


def test_every_release_zigbuild_consumer_uses_the_verified_tool() -> None:
    validate_zigbuild_workflow(WORKFLOW.read_text())


def test_zigbuild_wiring_gate_rejects_missing_wrong_and_early_installers() -> None:
    assert_zigbuild_negative_controls(WORKFLOW.read_text())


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
    workflow = WORKFLOW.read_text()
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
    workflow = (WORKFLOW.parent / "ci-e2e.yaml").read_text()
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
    swift = job_block(WORKFLOW.read_text(), "swift-target")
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
    swift = job_block(WORKFLOW.read_text(), "swift-target")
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
    workflow = (WORKFLOW.parent / "ci-rust.yaml").read_text()
    step = workflow.split("- name: Run tract/ORT parity tests", 1)[1].split("\n      - ", 1)[0]
    test = "saved_layout_graphs_reproduce_online_outputs_bit_for_bit"
    source = Path(__file__).parents[2] / "crates/xberg/src/inference/ort_optimized/tests.rs"
    assert f"fn {test}()" in source.read_text(), "the required test must exist under this name"
    assert "inference::ort_optimized" in step, "the step must select the saved-graph tests"
    required = f"grep -qxF 'test inference::ort_optimized::tests::{test} ... ok'"
    assert required in step, "a passing count alone cannot show the bit-identity test ran"


def test_rust_ci_step_names_show_the_features_the_step_runs() -> None:
    workflow = (WORKFLOW.parent / "ci-rust.yaml").read_text()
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
    workflow = (WORKFLOW.parent / "ci-rust.yaml").read_text()
    job = job_block(workflow, "narrow-feature-legs")
    legs = re.findall(r"(?m)^          - name: (\S+)\n            features: (\S+)$", job)
    selected = [leg for leg in legs if leg[0] == "sceptre-ocr-ort"]
    assert len(selected) == 1, "standalone Sceptre ORT matrix leg must exist exactly once"
    assert selected[0][1] == "sceptre-ocr-ort", "Sceptre ORT leg must compile only its standalone closure"
    assert [name for name, _ in legs] == [
        "pdf",
        "pdf-ocr-pipeline",
        "pdf-ocr-pipeline-tokio",
        "sceptre-ocr-ort",
        "no-ort-target",
        "formats-no-heic",
        "email",
        "xml",
        "hwpx",
    ], "retain every existing feature leg alongside Sceptre ORT"
    steps = re.split(r"(?m)^(?=      - )", job)
    checks = [step for step in steps if step.startswith("      - name: cargo clippy -p xberg --no-default-features")]
    assert len(checks) == 1, "the standalone leg must use the actual narrow feature check"
    commands = re.findall(r"(?m)^        run: ([^\n]+)$", checks[0])
    assert commands == [
        'cargo clippy --locked -p xberg --no-default-features --features "${{ matrix.features }}" --all-targets -- -D warnings'
    ], "standalone Sceptre ORT check must retain its locked independent command"
    conditions = re.findall(r"(?m)^        if: ([^\n]+)$", checks[0])
    assert conditions == ["matrix.name != 'email' && matrix.name != 'xml' && matrix.name != 'hwpx'"], (
        "the real feature check must not skip the Sceptre ORT leg"
    )
    setup = [step for step in steps if "        uses: ./.github/actions/setup-onnx-runtime\n" in step]
    assert len(setup) == 1, "standalone Sceptre ORT needs one runtime setup step"
    assert re.findall(r"(?m)^        if: ([^\n]+)$", setup[0]) == ["matrix.name == 'sceptre-ocr-ort'"], (
        "runtime setup must select exactly the standalone Sceptre ORT leg"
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
        "release_go": {"xberg-go-*.tar.gz"},
        "release_c_ffi": {"xberg-ffi-*.tar.gz"},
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
            dry_run=dry_run, elixir_assets_multiline=elixir, cli_assets_multiline="\n".join(CLI_RELEASE_ASSETS)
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
    assets = {
        "cli": ("release_cli", CLI_RELEASE_ASSETS),
        "go-ffi": ("release_go", ("xberg-go-linux.tar.gz",)),
        "c-ffi": ("release_c_ffi", ("xberg-ffi-linux.tar.gz",)),
    }
    with tempfile.TemporaryDirectory() as temp:
        for selected in itertools.product((False, True), repeat=len(assets)):
            arm = Path(temp) / "".join(str(int(value)) for value in selected)
            arm.mkdir()
            outputs = {
                "dry_run": "true",
                "release_swift": "true",
                "cli_assets_multiline": "\n".join(CLI_RELEASE_ASSETS),
            }
            expected = []
            for (group, (output, names)), enabled in zip(assets.items(), selected, strict=True):
                outputs[output] = str(enabled).lower()
                if enabled:
                    expected.extend(arm / "dist" / "verify-assets" / group / name for name in names)
            for path in expected:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.touch()
            context = {"needs": {"prepare": {"outputs": outputs}}}
            env = os.environ | {name: str(evaluate_expression(expr, context)) for name, expr in bindings}
            result = run(["bash", "-e", "-o", "pipefail", "-c", textwrap.dedent(script)], arm, env)
            assert result.returncode == 0, (outputs, result.stdout, result.stderr)
            assert result.stdout.count("OK: ") == len(expected), (outputs, result.stdout)
            for path in sorted(expected):
                path.unlink()
                result = run(["bash", "-e", "-o", "pipefail", "-c", textwrap.dedent(script)], arm, env)
                assert result.returncode == 1, (outputs, path, result.stdout, result.stderr)
                assert f"no local asset matched {path.parent.relative_to(arm)}/" in result.stderr
                path.touch()
            for group, (output, _) in assets.items():
                [download] = [step for step in steps if f"path: dist/verify-assets/{group}\n" in step]
                [condition] = re.findall(r"(?m)^        if: \$\{\{ (.+) \}\}$", download)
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
JAVA_JAR = '"packages/java/target/xberg-${{ needs.prepare.outputs.version }}.jar"'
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


if __name__ == "__main__":
    for name, test in list(globals().items()):
        if name.startswith("test_") and callable(test):
            test()

"""Reject CI jobs that can run outside main, including manual dispatches."""

from __future__ import annotations

import ast
import json
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path
from typing import TYPE_CHECKING

import yaml

if TYPE_CHECKING:
    from collections.abc import Callable

WORKFLOWS = Path(__file__).parents[2] / ".github" / "workflows"
MAIN_GUARD = ast.dump(ast.parse("github.ref == 'refs/heads/main'", mode="eval").body)
EXPECTED_WORKFLOWS = 23
EXPECTED_JOBS = 104
EXPECTED_CHECKOUTS = 100
# Focused regression tests on main pushes and main dispatches; tested separately for its dispatch modes.
FOCUSED_PR_WORKFLOW = "ci-focused-pr.yaml"
ACTIONS_BUMP_WORKFLOW = "maintenance-actions-bump.yaml"
# Benchmark runs take 6-9 hours, so a newer dispatch on the same ref queues behind the running one. A manual run of
# the corpus word check queues behind the nightly run, which publishes the reference the next run compares with.
QUEUED_WORKFLOWS = {"benchmarks", "ci-corpus-baseline"}
# A push to main must not cancel the run of the previous push, or no run finishes on a busy day; only a manual run
# replaces the running one. The focused workflow follows the same rule. ~keep
PUSH_QUEUED_WORKFLOWS = {"ci-e2e", "ci-integrations", "ci-lint", "ci-rust"}
CANCEL_ON_DISPATCH = "${{ github.event_name == 'workflow_dispatch' }}"
NIGHTLY_EXECUTIONS = {
    "ci-rust": "ci-rust-execution.yaml",
    "ci-e2e": "ci-e2e-execution.yaml",
}
NIGHTLY_CRONS = {"ci-e2e.yaml": "13 2 * * *", "ci-rust.yaml": "43 1 * * *"}
PYTHON_CALLBACK_SMOKE = "python-callback-smoke"
PYTHON_CALLBACK_SMOKE_GUARD = (
    "github.ref == 'refs/heads/main' && github.repository == 'xberg-io/xberg' && "
    "github.event_name == 'workflow_dispatch' && inputs.python_callback_smoke"
)
FOCUSED_PR_GUARDS = ("github.repository == 'xberg-io/xberg'",)
# The word check of the changed formats downloads the artifact of a nightly run, so it alone holds actions: read.
CORPUS_WORDS_JOB = "corpus-words"
# The report job of each corpus workflow files issues; it is the only job of either workflow that holds issues: write.
CORPUS_REPORT_JOB = "corpus-report"
NIGHTLY_REPORT_JOB = "report"
# The variable that `gh` reads, and a value from outside the workflow that a mutation puts in its place.
GITHUB_ENV_NAME = "GH_TOKEN"
PERSONAL_ACCESS = "${{ secrets.REPORT_TOKEN }}"
REPORT_PERMISSIONS = {"actions": "read", "contents": "read", "issues": "write"}
# Two reports queue behind one another and never cancel: a cancelled report leaves the issues out of step. With the
# default queue of one, a third report replaces the one that waits; `queue: max` keeps up to 100 waiting. ~keep
REPORT_CONCURRENCY = {"group": "corpus-regression-report", "cancel-in-progress": False, "queue": "max"}
# The shard upload that the report downloads: the folder of one shard, and no error when a shard wrote none.
REPORT_TIMEOUT = 15
REPORT_PARTS = "parts"  # the download folder; without `merge-multiple` each shard keeps a subfolder in it ~keep
# The findings of a shard go with its word lists, which the report grades an issue against after a rebaseline. ~keep
FINDINGS_UPLOAD = {"path": "${{ runner.temp }}/words", "retention-days": 1, "if-no-files-found": "ignore"}
FINDINGS_ONLY = "${{ runner.temp }}/words/findings.json"  # an upload without the word lists ~keep
NIGHTLY_UPLOAD = "corpus-findings-part-${{ strategy.job-index }}"
# The nightly shard also sends the file that records how its read step ended: a shard that died before that step has
# no findings, and the report names it from this file, which the folder of the shard holds. A shard that failed early
# has uploaded that file, so a re-run of it must replace the artifact of its first try. ~keep
RECORD_FILE = "${{ runner.temp }}/words/read-outcome.txt"
NIGHTLY_FINDINGS_UPLOAD = {**FINDINGS_UPLOAD, "overwrite": True}
RECORD_STEP_ENV = {"SHARD": "${{ matrix.shard }}", "READ_STEP_OUTCOME": "${{ steps.read.outcome }}"}
RECORD_STEP_RUN = (
    'mkdir -p "$RUNNER_TEMP/words"\necho "$SHARD $READ_STEP_OUTCOME" > "$RUNNER_TEMP/words/read-outcome.txt"\n'
)
MISE_CORPUS_TASKS = Path(__file__).parents[2] / "mise-tasks" / "corpus.toml"
# The test files of the report: the nightly test job and the mise task both run them. ~keep
REPORT_TEST_FILES = {
    "scripts/ci/test_corpus_report.py",
    "scripts/ci/test_corpus_report_flow.py",
    "scripts/ci/test_corpus_grading.py",
    "scripts/ci/test_corpus_grading_inputs.py",
}
# The outcome variables of the report step and the flag that passes each one to the script. The nightly report reads
# the result of two jobs; the push report reads two outputs of the word check job. ~keep
OUTCOME_FLAGS = {"BUILD_OUTCOME": "--build-outcome", "READ_OUTCOME": "--read-outcome", "TEST_OUTCOME": "--test-outcome"}
NIGHTLY_OUTCOMES = {
    "BUILD_OUTCOME": "${{ needs.build-cli.result }}",
    "TEST_OUTCOME": "${{ needs.test.result }}",
}
PUSH_OUTCOMES = {
    "BUILD_OUTCOME": "${{ needs.corpus-words.outputs.build }}",
    "READ_OUTCOME": "${{ needs.corpus-words.outputs.read }}",
}
# The job results that run a report: the last group of its condition, `(needs.a.result == 'x' || ...)`. ~keep
RESULT_GROUP = re.compile(r"\(((?:needs\.[\w-]+\.result == '\w+'(?: \|\| )?)+)\) \}\}$")
STEP_REFERENCE = re.compile(r"\bsteps\.([\w-]+)\.(?:outcome|conclusion|outputs\.[\w-]+)")
NEEDS_REFERENCE = re.compile(r"\bneeds\.([\w-]+)\.(?:result|outputs\.([\w-]+))")


def texts(node: object) -> list[str]:
    """Every string value in a parsed workflow node."""
    if isinstance(node, str):
        return [node]
    children = node.values() if isinstance(node, dict) else node if isinstance(node, list) else []
    return [text for child in children for text in texts(child)]


def outcome_reference_violations(workflow: dict) -> list[str]:
    """Every `steps.<id>` of a job names a step of that job, and every `needs.<job>` names a job that it needs.

    An `outputs.<name>` of a needed job must be one that the job declares. A reference to a step with no `id`, or to
    an output that no job declares, is empty in a real run and passes every test of a value in a string.
    """
    violations = []
    jobs = workflow["jobs"]
    for name, job in jobs.items():
        ids = {step["id"] for step in job.get("steps", []) if "id" in step}
        needed = job.get("needs", [])
        needed = [needed] if isinstance(needed, str) else needed
        for text in texts(job):
            for step in STEP_REFERENCE.findall(text):
                if step not in ids:
                    violations.append(f"{name}: steps.{step} names a step with no id")
            for other, output in NEEDS_REFERENCE.findall(text):
                if other not in needed:
                    violations.append(f"{name}: needs.{other} names a job that is not in needs")
                elif output and output not in jobs.get(other, {}).get("outputs", {}):
                    violations.append(f"{name}: needs.{other}.outputs.{output} is not declared")
    return violations


def findings_upload_violations(
    name: str, job: dict | None, artifact: str, settings: dict = FINDINGS_UPLOAD
) -> list[str]:
    """Keep the one upload of the findings of a shard to the name, the files and the missing-file setting."""
    if job is None:
        return [f"{name}: the job is missing"]
    uploads = [s for s in job["steps"] if str(s.get("uses", "")).startswith("actions/upload-artifact@")]
    uploads = [s for s in uploads if str(s["with"]["name"]).startswith("corpus-findings")]
    if len(uploads) != 1 or uploads[0]["with"] != {"name": artifact, **settings}:
        return [f"{name}: one upload sends the findings of the shard as {artifact} with {settings}"]
    return []


def read_outcome_record_violations(job: dict | None) -> list[str]:
    """Keep the step that records how the read step of a shard ended: its text, its source and its place.

    It runs after the read step, whatever the read step did, and before the upload that sends the file. The outcome
    comes from the read step itself, since the result of the matrix job is one value for every shard. ~keep
    """
    if job is None:
        return ["check: the job is missing"]
    steps = job["steps"]
    reads = [i for i, s in enumerate(steps) if "corpus-baseline.py run" in s.get("run", "")]
    records = [i for i, s in enumerate(steps) if "read-outcome.txt" in s.get("run", "")]
    uploads = [i for i, s in enumerate(steps) if str(s.get("with", {}).get("name", "")).startswith("corpus-findings")]
    if len(reads) != 1 or steps[reads[0]].get("id") != "read":
        return ["check: the step that reads the documents has the id read"]
    if len(records) != 1 or len(uploads) != 1 or not reads[0] < records[0] < uploads[0]:
        return ["check: one step records the outcome of the read step, after it and before the upload"]
    step = steps[records[0]]
    condition = step.get("if", "")
    violations = []
    if "always()" not in condition or "github.event_name == 'schedule'" not in condition:
        violations.append("check: the outcome of the read step is recorded after a failed read, for a nightly run")
    if COMPLETE_MANUAL_RUN not in condition:
        violations.append("check: the outcome of the read step is recorded for a manual run that does not rebaseline")
    if step.get("env") != RECORD_STEP_ENV:
        violations.append(f"check: the record step reads {RECORD_STEP_ENV}")
    if step.get("run") != RECORD_STEP_RUN:
        violations.append("check: the record step writes the shard and the outcome to read-outcome.txt")
    return violations


def report_job_violations(
    name: str,
    job: dict | None,
    *,
    needs: str,
    event: str,
    shards: int,
    outcomes: dict[str, str],
    gate: str | None = None,
    manual: str | None = None,
    extra_needs: tuple[str, ...] = (),
) -> list[str]:
    """Keep the report job to its permissions, its one trigger on main, its queue and the token of the workflow.

    `manual` is the condition of a manual run that counts as a complete run. Without it the report never runs for a
    manual run. `extra_needs` are the jobs, besides `needs`, that leave the check unrun when they fail: the report runs
    after each of them. `outcomes` maps each outcome variable of the report step to the expression that it reads.
    """
    if job is None:
        return [f"{name}: the report job is missing"]
    violations = []
    condition = str(job.get("if", ""))
    if job.get("permissions") != REPORT_PERMISSIONS:
        violations.append(f"{name}: permissions must stay actions: read, contents: read and issues: write")
    if job.get("concurrency") != REPORT_CONCURRENCY:
        violations.append(f"{name}: two reports must queue in one group, never cancel")
    if f"github.event_name == '{event}'" not in condition or ("workflow_dispatch" in condition and not manual):
        violations.append(f"{name}: the report runs for {event} alone, never for a manual run")
    if manual and manual not in condition:
        violations.append(f"{name}: the report runs for a manual run only when it does not rebaseline")
    if "!cancelled()" not in condition or f"needs.{needs}.result == 'failure'" not in condition:
        violations.append(f"{name}: the report must run after a failed check, which is the run it reports")
    wanted = {f"needs.{needs}.result == '{result}'" for result in ("success", "failure")}
    wanted |= {f"needs.{other}.result == 'failure'" for other in extra_needs}
    group = RESULT_GROUP.search(condition.strip())
    if group is None or set(group[1].split(" || ")) != wanted:
        violations.append(f"{name}: the report runs after exactly these job results: {sorted(wanted)}")
    if job.get("needs") != [*extra_needs, needs]:
        violations.append(f"{name}: the report waits for {[*extra_needs, needs]}")
    runs = [s for s in job["steps"] if "corpus-baseline.py report" in s.get("run", "")]
    if len(runs) != 1 or runs[0].get("env", {}).get("GH_TOKEN") != "${{ github.token }}":
        violations.append(f"{name}: one step runs the report with the token of the workflow")
    elif re.findall(r"--checkpoint-issue (\d+) ", runs[0]["run"]) != ["5099"]:
        violations.append(f"{name}: the report files standalone issues using the shared ordering checkpoint")
    elif re.findall(r"--expect (\d+) ", runs[0]["run"]) != [str(shards)]:
        violations.append(f"{name}: the report expects the {shards} shard(s) that upload findings")
    elif not all(arg in runs[0]["run"] for arg in ('--repo "$GITHUB_REPOSITORY"', '--commit "$GITHUB_SHA"')) or (
        not runs[0]["run"].rstrip().endswith(f" {REPORT_PARTS}/*")
    ):
        violations.append(f"{name}: the report names its repository, its commit and the shard folders")
    else:
        for key, source in outcomes.items():
            if runs[0].get("env", {}).get(key) != source:
                violations.append(f"{name}: {key} must read {source}")
            if f'{OUTCOME_FLAGS[key]} "${key}"' not in runs[0]["run"]:
                violations.append(f"{name}: the report passes {key} as {OUTCOME_FLAGS[key]}")
        for key, flag in OUTCOME_FLAGS.items():
            if key not in outcomes and (key in runs[0].get("env", {}) or flag in runs[0]["run"]):
                violations.append(f"{name}: the report takes no {flag}")
    if gate and gate not in condition:
        violations.append(f"{name}: the report runs only when the word check selected documents")
    downloads = [s for s in job["steps"] if str(s.get("uses", "")).startswith("actions/download-artifact@")]
    if len(downloads) != 1 or downloads[0].get("with") != {"pattern": "corpus-findings-part-*", "path": REPORT_PARTS}:
        violations.append(f"{name}: the report downloads the findings of each shard into the folder {REPORT_PARTS}")
    if "secrets." in yaml.safe_dump(job):
        violations.append(f"{name}: the report uses no secret")
    checkouts = [s for s in job["steps"] if str(s.get("uses", "")).startswith("actions/checkout@")]
    if any(s.get("with", {}).get("persist-credentials") is not False for s in checkouts):
        violations.append(f"{name}: the checkout of the report must not keep the credentials")
    if job.get("timeout-minutes") != REPORT_TIMEOUT:
        violations.append(f"{name}: a stuck report stops after {REPORT_TIMEOUT} minutes")
    return violations


def requires_main(expression: str) -> bool:
    """Require a main-ref equality as an unconditional conjunct of the job condition."""
    expression = expression.removeprefix("${{").removesuffix("}}").strip()
    expression = expression.replace("&&", " and ").replace("||", " or ")
    expression = re.sub(r"!(?!=)", "not ", expression).strip()
    parsed = ast.parse(f"({expression})", mode="eval").body
    conjuncts = parsed.values if isinstance(parsed, ast.BoolOp) and isinstance(parsed.op, ast.And) else [parsed]
    return any(ast.dump(term) == MAIN_GUARD for term in conjuncts)


def ci_workflows() -> list[Path]:
    """Exclude publishing, including tagged plugin assets and Swift preparation, and separately tested workflows."""
    return sorted(
        path
        for path in WORKFLOWS.iterdir()
        if not path.name.startswith("publish")
        and path.name
        not in {
            "guard-comments.yaml",
            "plugin-artifacts.yaml",
            "prepare-swift-release.yaml",
            FOCUSED_PR_WORKFLOW,
            ACTIONS_BUMP_WORKFLOW,
            *NIGHTLY_EXECUTIONS.values(),
        }
    )


def ci_job_workflows() -> list[Path]:
    """Include the called nightly graphs when checking jobs and checkout steps."""
    return sorted([*ci_workflows(), *(WORKFLOWS / name for name in NIGHTLY_EXECUTIONS.values())])


def nightly_execution_violations(workflow: dict, stem: str, execution: dict) -> list[str]:
    """Require a single serialized call to the complete, main-only nightly graph."""
    violations = []
    jobs = workflow.get("jobs", {})
    if set(jobs) != {"execute"}:
        return ["entry must contain exactly one execution call"]
    job = jobs["execute"]
    expected = {
        "group": f"{stem}-execution-${{{{ github.ref }}}}",
        "cancel-in-progress": False,
        "queue": "max",
    }
    if job.get("concurrency") != expected:
        violations.append("execution must hold the shared non-cancelling queue")
    if job.get("uses") != f"./.github/workflows/{NIGHTLY_EXECUTIONS[stem]}":
        violations.append("execution must call the matching local workflow")
    if job.get("if") != (
        "${{ github.ref == 'refs/heads/main' && github.repository == 'xberg-io/xberg' "
        "&& github.actor != 'dependabot[bot]' }}"
    ):
        violations.append("execution must require the upstream main ref")
    if workflow.get("permissions") != {"contents": "read"} or execution.get("permissions") != {"contents": "read"}:
        violations.append("entry and execution permissions must remain contents: read")
    triggers = execution.get("on", execution.get(True))
    if triggers != {"workflow_call": None} or not execution.get("jobs"):
        violations.append("execution must be callable only and contain the original jobs")
    if "secrets" in job:
        violations.append("execution must not inherit secrets")
    return violations


def checks_out_main_source(step: dict[str, object]) -> bool:
    """Reject alternate source refs while retaining pinned sibling dependency checkouts."""
    if not str(step.get("uses", "")).startswith("actions/checkout@"):
        return True
    inputs = step.get("with", {})
    repository = inputs.get("repository", "")
    if repository and repository not in {"xberg-io/xberg", "${{ github.repository }}"}:
        return "${{" not in repository
    return inputs.get("ref", "") in {"", "${{ github.sha }}"}


def expected_cancellation(workflow: str) -> bool | str:
    """The `cancel-in-progress` value of a workflow: never, only for a manual run, or always."""
    if workflow in PUSH_QUEUED_WORKFLOWS:
        return CANCEL_ON_DISPATCH
    return workflow not in QUEUED_WORKFLOWS


def cancels_as_expected(value: object, workflow: str) -> bool:
    """Compare the type too: `1` and `"true"` are not the boolean that GitHub reads."""
    expected = expected_cancellation(workflow)
    return type(value) is type(expected) and value == expected


def expected_ci_group(workflow: str) -> str:
    """Separate scheduled runs from the coalescing change lane for the two nightly graphs."""
    group = f"{workflow}-${{{{ github.ref }}}}"
    if workflow in NIGHTLY_EXECUTIONS:
        group += "-${{ github.event_name == 'schedule' && 'schedule' || 'change' }}"
    return group


def keeps_latest_ci_run(concurrency: object, workflow: str) -> bool:
    """Keep one workflow's stable ref group and the cancellation rule of that workflow."""
    return (
        isinstance(concurrency, dict)
        and cancels_as_expected(concurrency.get("cancel-in-progress"), workflow)
        and concurrency.get("group") == expected_ci_group(workflow)
        and (workflow not in NIGHTLY_EXECUTIONS or "queue" not in concurrency)
    )


def focused_pr_violations(workflow: dict) -> list[str]:
    """Keep the focused workflow on main: no pull-request triggers, no secrets, no superseded runs."""
    triggers = workflow.get("on", workflow.get(True))
    violations = []
    if set(triggers) != {"push", "workflow_dispatch"}:
        violations.append(f"triggers: {sorted(triggers)}")
    push = triggers.get("push") or {}
    if push.get("branches") != ["main"]:
        violations.append("push must target main only")
    required_inputs = {
        "crates/**",
        "packages/**",
        "deny.exceptions.toml",
        ".github/workflows/ci-rust.yaml",
        ".github/workflows/ci-rust-execution.yaml",
        ".github/actions/setup-onnx-runtime/**",
        "scripts/ci/actions/setup-onnx-runtime/**",
        "mise-tasks/nli/**",
        "tools/benchmark-harness/nli_qualification/**",
        "vendored/**",
        "test_documents",
    }
    push_paths = push.get("paths", [])
    violations.extend(f"negated push path: {path}" for path in push_paths if path.startswith("!"))
    missing_inputs = required_inputs - set(push_paths)
    if missing_inputs:
        violations.append(f"missing push inputs: {sorted(missing_inputs)}")
    if workflow.get("permissions") != {"contents": "read"}:
        violations.append("permissions must stay contents: read")
    concurrency = workflow.get("concurrency", {})
    inputs = (triggers.get("workflow_dispatch") or {}).get("inputs", {})
    if inputs.get("python_callback_smoke", {}).get("type") != "boolean":
        violations.append("Python callback smoke must be a boolean dispatch input")
    expected_group = "ci-focused-pr-${{ github.ref }}-${{ inputs.python_callback_smoke && 'python' || 'regressions' }}"
    if concurrency.get("cancel-in-progress") != CANCEL_ON_DISPATCH or concurrency.get("group") != expected_group:
        violations.append("only a manual run may cancel, within its ref and dispatch mode")
    for name, job in workflow["jobs"].items():
        condition = job.get("if", "")
        if name == PYTHON_CALLBACK_SMOKE:
            if condition != PYTHON_CALLBACK_SMOKE_GUARD:
                violations.append(f"{name}: require an explicit dispatch in the upstream repository")
        else:
            violations.extend(f"{name}: missing {guard}" for guard in FOCUSED_PR_GUARDS if guard not in condition)
            if not requires_main(condition):
                violations.append(f"{name}: main ref is not required")
        for step in job["steps"]:
            is_checkout = str(step.get("uses", "")).startswith("actions/checkout@")
            if is_checkout and step.get("with", {}).get("persist-credentials") is not False:
                violations.append(f"{name}: checkout must not persist credentials")
            if not checks_out_main_source(step):
                violations.append(f"{name}: checkout must use the commit that started the run")
    violations.extend(corpus_words_violations(workflow["jobs"].get(CORPUS_WORDS_JOB)))
    report = workflow["jobs"].get(CORPUS_REPORT_JOB)
    gate = f"needs.{CORPUS_WORDS_JOB}.outputs.run == 'true'"
    violations.extend(
        report_job_violations(
            CORPUS_REPORT_JOB,
            report,
            needs=CORPUS_WORDS_JOB,
            event="push",
            shards=1,
            outcomes=PUSH_OUTCOMES,
            gate=gate,
        )
    )
    words = workflow["jobs"].get(CORPUS_WORDS_JOB)
    violations.extend(findings_upload_violations(CORPUS_WORDS_JOB, words, "corpus-findings-part-0"))
    handed = {
        "run": "${{ steps.select.outputs.run }}",
        "build": "${{ steps.build.outcome }}",
        "read": "${{ steps.read.outcome }}",
    }
    if words is not None and words.get("outputs") != handed:
        what = "the verdict and the outcomes of the build and read steps"
        violations.append(f"{CORPUS_WORDS_JOB}: the job hands {what} to the report")
    violations.extend(
        f"{name}: only the report job holds issues: write"
        for name, job in workflow["jobs"].items()
        if name != CORPUS_REPORT_JOB and "issues" in job.get("permissions", {})
    )
    violations.extend(outcome_reference_violations(workflow))
    return violations


def corpus_words_violations(job: dict | None) -> list[str]:
    """Keep the word check of the changed formats read-only, skipped on the smoke dispatch, and on the selection."""
    if job is None:
        return [f"{CORPUS_WORDS_JOB}: the job is missing"]
    violations = []
    if job.get("permissions") != {"actions": "read", "contents": "read"}:
        violations.append(f"{CORPUS_WORDS_JOB}: permissions must stay actions: read and contents: read")
    if "!inputs.python_callback_smoke" not in job.get("if", ""):
        violations.append(f"{CORPUS_WORDS_JOB}: a dispatch for the Python callback smoke must not run it")
    uploads = [step for step in job["steps"] if str(step.get("uses", "")).startswith("actions/upload-artifact@")]
    if any(not str(step["with"]["name"]).startswith("corpus-findings") for step in uploads):
        violations.append(f"{CORPUS_WORDS_JOB}: the job must not upload word lists, only the nightly run does")
    if len(uploads) != 1 or "always()" not in str(uploads[0].get("if", "")):
        violations.append(f"{CORPUS_WORDS_JOB}: one step uploads the findings, also after a failed check")
    runs = [step.get("run", "") for step in job["steps"] if "corpus-baseline.py run" in step.get("run", "")]
    if len(runs) != 1:
        violations.append(f"{CORPUS_WORDS_JOB}: exactly one step must run the word check")
    elif "--reference reference" not in runs[0] or "--only selected.txt" not in runs[0]:
        violations.append(f"{CORPUS_WORDS_JOB}: the run must compare with the reference and read the selection only")
    return violations


def grant_job_write(workflow: dict) -> None:
    workflow["jobs"]["corpus-words"]["permissions"]["actions"] = "write"


def drop_job_permissions(workflow: dict) -> None:
    del workflow["jobs"]["corpus-words"]["permissions"]


def run_on_smoke_dispatch(workflow: dict) -> None:
    job = workflow["jobs"]["corpus-words"]
    job["if"] = job["if"].replace("!inputs.python_callback_smoke", "true")


def upload_word_lists(workflow: dict) -> None:
    workflow["jobs"]["corpus-words"]["steps"].append(
        {"uses": "actions/upload-artifact@v4", "with": {"name": "corpus-words", "path": "words"}}
    )


def read_every_document(workflow: dict) -> None:
    step = next(s for s in workflow["jobs"]["corpus-words"]["steps"] if "--only" in s.get("run", ""))
    step["run"] = step["run"].replace("--only selected.txt", "")


def drop_reference(workflow: dict) -> None:
    step = next(s for s in workflow["jobs"]["corpus-words"]["steps"] if "--only" in s.get("run", ""))
    step["run"] = step["run"].replace("--reference reference", "")


def add_full_run(workflow: dict) -> None:
    workflow["jobs"]["corpus-words"]["steps"].append(
        {"run": "python3 scripts/ci/corpus-baseline.py run --exe cli/xberg --reference reference --only a"}
    )


def remove_job(workflow: dict) -> None:
    del workflow["jobs"]["corpus-words"]


def widen_report_permissions(workflow: dict) -> None:
    workflow["jobs"]["corpus-report"]["permissions"]["actions"] = "write"


def grant_issues_write_to_the_word_check(workflow: dict) -> None:
    workflow["jobs"]["corpus-words"]["permissions"]["issues"] = "write"


def report_after_a_dispatch(workflow: dict) -> None:
    job = workflow["jobs"]["corpus-report"]
    job["if"] = job["if"].replace("github.event_name == 'push'", "github.event_name == 'workflow_dispatch'")


def report_only_after_a_green_check(workflow: dict) -> None:
    job = workflow["jobs"]["corpus-report"]
    job["if"] = job["if"].replace("!cancelled() && ", "").replace(" || needs.corpus-words.result == 'failure'", "")


def cancel_a_running_report(workflow: dict) -> None:
    workflow["jobs"]["corpus-report"]["concurrency"]["cancel-in-progress"] = True


def report_with_a_personal_token(workflow: dict) -> None:
    step = next(s for s in workflow["jobs"]["corpus-report"]["steps"] if "env" in s)
    step["env"][GITHUB_ENV_NAME] = PERSONAL_ACCESS


def drop_the_report_job(workflow: dict) -> None:
    del workflow["jobs"]["corpus-report"]


def edit_step(job: str, match: str, edit: Callable[[dict], None]) -> Callable[[dict], None]:
    """A change of the workflow that edits the one step of `job` whose text holds `match`."""

    def change(workflow: dict) -> None:
        edit(next(s for s in workflow["jobs"][job]["steps"] if match in str(s)))

    return change


def drop_the_record_step(workflow: dict) -> None:
    steps = workflow["jobs"]["check"]["steps"]
    steps.remove(next(s for s in steps if "read-outcome.txt" in s.get("run", "")))


def record_after_the_upload(workflow: dict) -> None:
    steps = workflow["jobs"]["check"]["steps"]
    record = next(s for s in steps if "read-outcome.txt" in s.get("run", ""))
    steps.remove(record)
    steps.append(record)


def drop_the_word_check_outputs(workflow: dict) -> None:
    del workflow["jobs"]["corpus-words"]["outputs"]


def drop_the_build_outcome_output(workflow: dict) -> None:
    del workflow["jobs"]["corpus-words"]["outputs"]["build"]


def drop_the_outcome_flags(job: str) -> Callable[[dict], None]:
    """A change of the workflow that makes the report step of `job` ignore how the build and read steps ended."""

    def strip(step: dict) -> None:
        for flag in ('--build-outcome "$BUILD_OUTCOME" ', '--read-outcome "$READ_OUTCOME" '):
            step["run"] = step["run"].replace(flag, "")

    return edit_step(job, "--expect", strip)


def read_outcome_from_the_matrix_job(workflow: dict) -> None:
    def pass_it(step: dict) -> None:
        step["env"]["READ_OUTCOME"] = "${{ needs.check.result }}"
        step["run"] = step["run"].replace("--expect", '--read-outcome "$READ_OUTCOME" --expect')

    edit_step("report", "--expect", pass_it)(workflow)


def report_without_the_build_result(workflow: dict) -> None:
    job = workflow["jobs"][NIGHTLY_REPORT_JOB]
    job["if"] = job["if"].replace(" || needs.build-cli.result == 'failure'", "")


def take_the_outcome_from(job: str, key: str, source: str) -> Callable[[dict], None]:
    """A change of the workflow that makes the report step of `job` read the outcome `key` from `source`."""
    return edit_step(job, "--expect", lambda step: step["env"].update({key: source}))


def report_without_the_test_outcome(workflow: dict) -> None:
    job = workflow["jobs"][NIGHTLY_REPORT_JOB]
    job["if"] = job["if"].replace("needs.test.result == 'failure' ||", "")
    job["needs"].remove("test")


def drop_the_test_outcome_flag(workflow: dict) -> None:
    def strip(step: dict) -> None:
        step["run"] = step["run"].replace(' --test-outcome "$TEST_OUTCOME"', "")

    edit_step("report", "--expect", strip)(workflow)


def report_without_the_selection_gate(workflow: dict) -> None:
    job = workflow["jobs"]["corpus-report"]
    job["if"] = job["if"].replace(" && needs.corpus-words.outputs.run == 'true'", "")


def upload_findings_only_after_a_green_check(workflow: dict) -> None:
    step = next(s for s in workflow["jobs"]["corpus-words"]["steps"] if "upload-artifact" in s.get("uses", ""))
    step["if"] = "${{ steps.select.outputs.run == 'true' }}"


CORPUS_WORDS_MUTATIONS = (
    widen_report_permissions,
    grant_issues_write_to_the_word_check,
    report_after_a_dispatch,
    report_only_after_a_green_check,
    cancel_a_running_report,
    report_with_a_personal_token,
    drop_the_report_job,
    upload_findings_only_after_a_green_check,
    drop_the_word_check_outputs,
    drop_the_build_outcome_output,
    drop_the_outcome_flags("corpus-report"),
    edit_step("corpus-words", "cargo build --locked", lambda step: step.pop("id")),
    edit_step("corpus-words", "Read the documents and compare", lambda step: step.pop("id")),
    take_the_outcome_from("corpus-report", "BUILD_OUTCOME", "${{ needs.corpus-words.outputs.read }}"),
    take_the_outcome_from("corpus-report", "READ_OUTCOME", "${{ needs.corpus-words.outputs.build }}"),
    take_the_outcome_from("corpus-report", "BUILD_OUTCOME", "success"),
    take_the_outcome_from("corpus-report", "READ_OUTCOME", "success"),
    report_without_the_selection_gate,
    edit_step(
        "corpus-report", "--checkpoint-issue", lambda s: s.update(run=s["run"].replace("--checkpoint-issue 5099 ", ""))
    ),
    edit_step("corpus-report", "--expect", lambda s: s.update(run=s["run"].replace("--expect 1 ", "--expect 2 "))),
    lambda workflow: workflow["jobs"]["corpus-report"]["concurrency"].pop("queue"),
    edit_step("corpus-words", "upload-artifact", lambda s: s["with"].update(name="corpus-findings-0")),
    edit_step("corpus-words", "upload-artifact", lambda s: s["with"].update(path=FINDINGS_ONLY)),
    edit_step("corpus-words", "upload-artifact", lambda s: s["with"].update({"if-no-files-found": "error"})),
    grant_job_write,
    drop_job_permissions,
    run_on_smoke_dispatch,
    upload_word_lists,
    read_every_document,
    drop_reference,
    add_full_run,
    remove_job,
)

CORPUS_BASELINE_WORKFLOW = "ci-corpus-baseline.yaml"
# The nightly run and a manual run that asks to rebaseline write the reference; no other run does.
PUBLISHING_RUN = "github.event_name == 'schedule' || inputs.rebaseline"
# A manual run without rebaseline is a complete run that compares with the reference, so it reports like the nightly run.
COMPLETE_MANUAL_RUN = "github.event_name == 'workflow_dispatch' && !inputs.rebaseline"
# This job writes an old reference again, unchanged, with the lists of a red nightly run beside it for the newer rules.
COMPLETE_JOB = "complete"
COMPLETE_CONDITION = (
    "${{ !cancelled() && github.ref == 'refs/heads/main' && github.repository == 'xberg-io/xberg' && "
    "github.event_name == 'schedule' && needs.check.result == 'failure' }}"
)


REQUIRE_REFERENCE = "--require-reference"
# The shortest prefix that argparse resolves to the flag: "--re" also fits --reference and --root.
REQUIRE_REFERENCE_SHORTEST = "--req"
BASELINE_SCRIPT = Path(__file__).parent / "corpus-baseline.py"


def corpus_baseline_violations(workflow: dict) -> list[str]:
    """Keep the word check on its two triggers, read-only, and the reference written by the nightly run alone."""
    violations = []
    if set(workflow.get("on", workflow.get(True))) != {"schedule", "workflow_dispatch"}:
        violations.append("triggers must be schedule and workflow_dispatch")
    rebaseline = (workflow.get("on", workflow.get(True)).get("workflow_dispatch") or {}).get("inputs", {})
    if set(rebaseline) != {"rebaseline"} or rebaseline["rebaseline"].get("type") != "boolean":
        violations.append("the manual run takes one boolean input, rebaseline")
    elif rebaseline["rebaseline"].get("default") is not False:
        violations.append("a manual run must not rebaseline unless it is asked to")
    if workflow.get("permissions") != {"actions": "read", "contents": "read"}:
        violations.append("permissions must stay actions: read and contents: read")
    if workflow.get("concurrency", {}).get("cancel-in-progress") is not False:
        violations.append("a manual run must queue behind the nightly run, never cancel it before it publishes")
    # with the default queue of one, a later run cancels the nightly run that waits ~keep
    if workflow.get("concurrency", {}).get("queue") != "max":
        violations.append("a later manual run must not cancel a waiting nightly run: the queue must be max")
    report = workflow["jobs"].get(NIGHTLY_REPORT_JOB)
    check = workflow["jobs"].get("check") or {}
    shards = len(check.get("strategy", {}).get("matrix", {}).get("shard", []))
    violations.extend(
        report_job_violations(
            NIGHTLY_REPORT_JOB,
            report,
            needs="check",
            event="schedule",
            shards=shards,
            manual=COMPLETE_MANUAL_RUN,
            extra_needs=("test", "build-cli"),
            outcomes=NIGHTLY_OUTCOMES,
        )
    )
    violations.extend(outcome_reference_violations(workflow))
    violations.extend(findings_upload_violations("check", check or None, NIGHTLY_UPLOAD, NIGHTLY_FINDINGS_UPLOAD))
    violations.extend(read_outcome_record_violations(check or None))
    for name, job in workflow["jobs"].items():
        if "permissions" in job and name != NIGHTLY_REPORT_JOB:
            violations.append(f"{name}: a job must not widen the permissions")
        installed = False
        for step in job["steps"]:
            run_text = step.get("run", "")
            installed |= step.get("uses") == "./.github/actions/install-system-deps"
            # the flag, or any prefix argparse resolves to it, anywhere in a run text, comments included
            if REQUIRE_REFERENCE_SHORTEST in run_text:
                violations.append(f"{name}: the nightly run must not require a reference, the first run has none")
            if "ldd " in run_text and not installed:
                violations.append(f"{name}: the library check must run after the system libraries are installed")
            publishes = str(step.get("uses", "")).startswith("actions/upload-artifact@")
            keeps_to_publishing_run = PUBLISHING_RUN in (job.get("if", "") + step.get("if", ""))
            if name == COMPLETE_JOB:
                keeps_to_publishing_run = job.get("if") == COMPLETE_CONDITION and job.get("needs") == ["check"]
            if publishes and step["with"]["name"].startswith("corpus-words") and not keeps_to_publishing_run:
                violations.append(f"{name}: only the nightly run and a rebaseline run may upload word lists")
            findings = publishes and step["with"]["name"].startswith("corpus-findings")
            reports = (
                "always()" in step.get("if", "")
                and "github.event_name == 'schedule'" in step["if"]
                and COMPLETE_MANUAL_RUN in step["if"]
            )
            if findings and not reports:
                violations.append(
                    f"{name}: the findings upload is for the nightly run and a manual run that does not rebaseline, "
                    "also after a failed check"
                )
    return violations


def pdftotext_violations(workflow: dict, jobs: tuple[str, ...]) -> list[str]:
    """Each job installs pdftotext (poppler-utils) before the first step that runs the script or its tests."""
    violations = []
    for job in jobs:
        runs = [s.get("run", "") for s in workflow["jobs"][job]["steps"]]
        installs = [i for i, text in enumerate(runs) if "apt-get install" in text and "poppler-utils" in text]
        stale = [i for i in installs if "apt-get update" not in runs[i].split("apt-get install")[0]]
        if stale:  # a runner image lists packages that the mirror no longer serves, so the install updates first
            violations.append(f"the {job} job runs apt-get update before it installs pdftotext")
        detectors = [i for i, text in enumerate(runs) if "pip install" in text and DETECTOR_REQUIREMENTS in text]
        uses = [
            i for i, text in enumerate(runs) if "test_corpus_baseline.py" in text or "corpus-baseline.py run" in text
        ]
        if not installs or not uses or installs[0] > uses[0]:
            violations.append(f"the {job} job installs pdftotext before it runs the script")
        if not detectors or not uses or detectors[0] > uses[0]:
            violations.append(f"the {job} job installs the encoding detector before it runs the script")
    return violations


DETECTOR_REQUIREMENTS = "scripts/ci/corpus-baseline/python-requirements.txt"


def detector_pin_violations(requirements: str) -> list[str]:
    """The requirements file pins charset-normalizer to one version and holds nothing else."""
    if not re.fullmatch(r"charset-normalizer==\d+(\.\d+)+\s*", requirements):
        return ["the requirements file pins charset-normalizer to one version"]
    return []


def nightly_test_violations(workflow: dict, mise_tasks: str) -> list[str]:
    """Keep the test job of the nightly workflow on the files that the mise task runs, the report tests included."""
    steps = [s["run"] for s in workflow["jobs"]["test"]["steps"] if "unittest" in s.get("run", "")]
    task = tomllib.loads(mise_tasks)["corpus:baseline:test"]["run"]
    files = [set(re.findall(r"scripts/ci/test_corpus_\w+\.py", text)) for text in (*steps, task)]
    if len(steps) != 1 or files[0] != files[1] or not files[1] >= REPORT_TEST_FILES:
        return ["the test job and the mise task run the same files, the tests of the report included"]
    return []


# The fake `gh` answers the artifact list from payload.json and page-2.json as the real one does: the first page alone
# without --paginate, the pages in one array with --slurp, and a `--jq` text on each page by itself. The jq is the real
# one, so the expression that picks the reference is on the tested path. A download takes exactly one run.
FAKE_GH = (
    "#!/bin/sh\n"
    'echo "$*" >> calls\n'
    'case "$1" in\n'
    '  run) test -z "$FAKE_DOWNLOAD_FAILS" || exit 1\n'
    '    case "$3" in "" | *[!0-9]*) exit 9 ;; esac\n'
    '    mkdir -p "$7"; echo "d.txt" > "$7/manifest.tsv"; echo "run-$3" > "$7/commit.txt" ;;\n'
    '  api) test -z "$FAKE_API_FAILS" || exit 1\n'
    "    expr=. pages=payload.json slurp=\n"
    '    while [ $# -gt 0 ]; do case "$1" in --jq) expr="$2" ;; --slurp) slurp=-s ;;\n'
    '      --paginate) test ! -e page-2.json || pages="payload.json page-2.json" ;;\n'
    "      */compare/*) pages=compare.json ;; esac; shift; done\n"
    '    jq -r $slurp "$expr" $pages ;;\n'
    "esac\n"
)
# Every step that reads the reference: (workflow, job, step).
REFERENCE_READERS = (
    (CORPUS_BASELINE_WORKFLOW, "check", "Download the reference lists"),
    (CORPUS_BASELINE_WORKFLOW, COMPLETE_JOB, "Add the lists of this run to a reference that lacks them"),
    (FOCUSED_PR_WORKFLOW, CORPUS_WORDS_JOB, "Download the reference lists"),
)


def artifact(
    run: int,
    created: str,
    expired: bool = False,
    branch: str = "main",
    repository: int | None = 1,
    head_repository: int | None = 1,
) -> dict:
    """An entry of the artifact list, by default from main of the repository 1."""
    origin = {"repository_id": repository, "head_repository_id": head_repository}
    return {
        "name": "corpus-words",
        "expired": expired,
        "created_at": created,
        "workflow_run": {"id": run, "head_branch": branch, "head_sha": f"sha-{run}", **origin},
    }


class CorpusBaselineWorkflowTests(unittest.TestCase):
    def test_the_test_job_runs_the_tests_of_the_report_like_the_mise_task(self) -> None:
        text = (WORKFLOWS / CORPUS_BASELINE_WORKFLOW).read_text()
        tasks = MISE_CORPUS_TASKS.read_text()
        assert nightly_test_violations(yaml.safe_load(text), tasks) == []
        workflow = yaml.safe_load(text)
        step = next(s for s in workflow["jobs"]["test"]["steps"] if "unittest" in s.get("run", ""))
        step["run"] = step["run"].replace(" scripts/ci/test_corpus_report_flow.py", "")
        assert nightly_test_violations(workflow, tasks)
        fewer = tasks.replace(" scripts/ci/test_corpus_report.py", "")
        assert fewer != tasks
        assert nightly_test_violations(yaml.safe_load(text), fewer)

    def test_the_test_job_and_the_check_job_install_pdftotext_before_they_run_the_script(self) -> None:
        text = (WORKFLOWS / CORPUS_BASELINE_WORKFLOW).read_text()
        assert pdftotext_violations(yaml.safe_load(text), ("test", "check")) == []
        pinned = (Path(__file__).parent / "corpus-baseline" / "python-requirements.txt").read_text()
        assert detector_pin_violations(pinned) == []
        assert detector_pin_violations("charset-normalizer>=3\n"), "a range is no pin"
        without = yaml.safe_load(text)
        for job in ("test", "check"):
            steps = without["jobs"][job]["steps"]
            steps[:] = [s for s in steps if "poppler-utils" not in s.get("run", "")]
        assert len(pdftotext_violations(without, ("test", "check"))) == 4
        no_detector = yaml.safe_load(text)
        for job in ("test", "check"):
            for step in no_detector["jobs"][job]["steps"]:
                step["run"] = step.get("run", "").replace(DETECTOR_REQUIREMENTS, "other.txt")
        assert pdftotext_violations(no_detector, ("test", "check")) == [
            f"the {job} job installs the encoding detector before it runs the script" for job in ("test", "check")
        ]

    def test_the_word_check_of_the_push_workflow_installs_pdftotext_before_it_reads_documents(self) -> None:
        workflow = yaml.safe_load((WORKFLOWS / FOCUSED_PR_WORKFLOW).read_text())
        assert pdftotext_violations({"jobs": {"check": workflow["jobs"]["corpus-words"]}}, ("check",)) == []

    def test_corpus_baseline_workflow_stays_nightly_read_only_and_the_sole_writer_of_the_reference(self) -> None:
        workflow = yaml.safe_load((WORKFLOWS / CORPUS_BASELINE_WORKFLOW).read_text())
        assert corpus_baseline_violations(workflow) == []

    def test_corpus_baseline_reading_stops_with_a_margin_before_the_job_limit(self) -> None:
        job = yaml.safe_load((WORKFLOWS / CORPUS_BASELINE_WORKFLOW).read_text())["jobs"]["check"]
        step = next(s for s in job["steps"] if "corpus-baseline.py run" in s.get("run", ""))
        given = re.search(r"--time-limit\s+(\d+)\b", step["run"])
        assert given is not None, "the corpus command passes --time-limit, so the retries cannot pass the job limit"
        # the checkout, the corpus fetch, the artifact downloads and the upload run outside the reading ~keep
        margin = 30 * 60
        assert int(given[1]) + margin <= job["timeout-minutes"] * 60

    def test_the_scans_and_the_last_page_of_them_fit_in_the_job_after_the_reading(self) -> None:
        job = yaml.safe_load((WORKFLOWS / CORPUS_BASELINE_WORKFLOW).read_text())["jobs"]["check"]
        step = next(s for s in job["steps"] if "corpus-baseline.py run" in s.get("run", ""))
        reading, scans = (re.search(rf"{flag}\s+(\d+)\b", step["run"]) for flag in ("--time-limit", "--scan-limit"))
        assert reading is not None and scans is not None, "the corpus command passes both limits"
        # a page is made and read with 300 s each, after 30 s to count the pages; 9 minutes stay for the other steps ~keep
        last_page = 2 * 300 + 30
        assert int(reading[1]) + int(scans[1]) + last_page + 9 * 60 <= job["timeout-minutes"] * 60

    def test_a_run_goes_on_with_the_newest_readings_of_each_shard_of_main(self) -> None:
        text = self.check_step("Download the readings of the scans")["run"]
        # the fake answers for the shard that the call names, and a download writes the run and the name ~keep
        fake = (
            "#!/bin/sh\n"
            'case "$1" in\n'
            '  run) mkdir -p "$7"; echo "$3" > "$7/$5.json"; echo "$3" > "$7/both.json"\n'
            '    test "$5" != "$FAKE_DOWNLOAD_FAILS" || exit 1 ;;\n'
            '  api) case "$*" in *"${FAKE_LIST_FAILS:-no list}"*) exit 1 ;; esac\n'
            '    case "$*" in *corpus-readings-0*) cat 0.json ;; *corpus-readings-1*) cat 1.json ;; *) exit 9 ;; esac ;;\n'
            "esac\n"
        )

        def readings(first: list[dict], second: list[dict], **env: str) -> tuple[int, dict[str, str]]:
            files = {"bin/gh": fake, "output.txt": ""}
            for part, listed in enumerate((first, second)):
                named = [{**a, "name": f"corpus-readings-{part}"} for a in listed]
                files[f"{part}.json"] = json.dumps([{"artifacts": named}])
            done, root = self.run_script(text, files, {"GITHUB_OUTPUT": "output.txt", **env})
            self.addCleanup(shutil.rmtree, root)
            assert (b"::warning::" in done.stdout) == bool(env), done.stdout
            assert (root / "output.txt").read_text() == f"whole={'false' if env else 'true'}\n"
            return done.returncode, {f.name: f.read_text().strip() for f in sorted((root / "readings").glob("*"))}

        old, late = artifact(7, "2026-12-09T03:20:00Z"), artifact(8, "2026-12-10T10:00:00Z")
        names = ("corpus-readings-0.json", "corpus-readings-1.json")
        assert readings([], []) == (0, {})
        assert readings([old, late], [late, old]) == (0, {"both.json": "8", names[0]: "8", names[1]: "8"})
        # a document that moved to the other shard is in both, and the newer file stays
        assert readings([late], [old]) == (0, {"both.json": "8", names[0]: "8", names[1]: "7"})
        assert readings([old], [late]) == (0, {"both.json": "8", names[0]: "7", names[1]: "8"})
        for other in (
            artifact(9, "2026-12-11T10:00:00Z", expired=True),
            artifact(9, "2026-12-11T10:00:00Z", branch="feature"),
            artifact(9, "2026-12-11T10:00:00Z", head_repository=2),
            artifact(9, "2026-12-11T10:00:00Z", repository=None, head_repository=None),
        ):
            assert readings([other], [other, old]) == (0, {"both.json": "7", names[1]: "7"})
        # the readings are optional: the run goes on without those that cannot be had, and takes no half folder
        for fault in ("FAKE_LIST_FAILS", "FAKE_DOWNLOAD_FAILS"):
            kept = {"both.json": "7", names[1]: "7"}
            assert readings([late], [old], **{fault: "corpus-readings-0"}) == (0, kept)

    def test_a_reading_of_an_older_set_is_kept_when_a_newer_set_lacks_it(self) -> None:
        text = self.check_step("Download the readings of the scans")["run"]
        fake = (
            "#!/bin/sh\n"
            'case "$1" in\n'
            '  run) mkdir -p "$7"; case "$3:$5" in\n'
            '    7:corpus-readings-0) echo 7 > "$7/moved.json"; echo 7 > "$7/a.json" ;;\n'
            '    8:corpus-readings-0) echo 8 > "$7/a.json" ;;\n'
            '    8:corpus-readings-1) echo 8 > "$7/b.json" ;;\n'
            "    *) exit 9 ;; esac ;;\n"
            '  api) case "$*" in *corpus-readings-0*) cat 0.json ;; *corpus-readings-1*) cat 1.json ;; *) exit 9 ;; esac ;;\n'
            "esac\n"
        )
        old, new = artifact(7, "2026-12-09T03:20:00Z"), artifact(8, "2026-12-10T10:00:00Z")
        files = {
            "bin/gh": fake,
            "output.txt": "",
            "0.json": json.dumps(
                [{"artifacts": [{**old, "name": "corpus-readings-0"}, {**new, "name": "corpus-readings-0"}]}]
            ),
            "1.json": json.dumps([{"artifacts": [{**new, "name": "corpus-readings-1"}]}]),
        }
        done, root = self.run_script(text, files, {"GITHUB_OUTPUT": "output.txt"})
        self.addCleanup(shutil.rmtree, root)
        assert done.returncode == 0, done.stdout + done.stderr
        assert (root / "output.txt").read_text() == "whole=true\n"
        readings = {f.name: f.read_text().strip() for f in sorted((root / "readings").glob("*.json"))}
        assert readings == {"a.json": "8", "b.json": "8", "moved.json": "7"}

    def test_a_red_run_keeps_the_readings_that_the_next_run_starts_from(self) -> None:
        steps = yaml.safe_load((WORKFLOWS / CORPUS_BASELINE_WORKFLOW).read_text())["jobs"]["check"]["steps"]
        names = [s.get("name", "") for s in steps]
        read = next(i for i, s in enumerate(steps) if "corpus-baseline.py run" in s.get("run", ""))
        assert names.index("Download the readings of the scans") < read
        assert "--readings readings" in steps[read]["run"]
        upload = steps[names.index("Upload the readings of the scans of this shard")]
        # a run that did not get every earlier reading keeps none, so they stay the newest ~keep
        assert steps[names.index("Download the readings of the scans")]["id"] == "readings"
        assert steps.index(upload) > read
        assert upload["if"] == "${{ always() && steps.readings.outputs.whole == 'true' }}"
        kept = upload["with"]
        assert kept["name"] == "corpus-readings-${{ strategy.job-index }}"
        assert '--out "$RUNNER_TEMP/words"' in steps[read]["run"]
        assert (kept["path"], kept["retention-days"]) == ("${{ runner.temp }}/words/readings", 90)
        assert (kept["overwrite"], kept["if-no-files-found"]) == (True, "ignore")

    def test_corpus_baseline_check_stops_before_the_run_when_the_documents_on_disk_are_gone_or_few(self) -> None:
        workflow = yaml.safe_load((WORKFLOWS / CORPUS_BASELINE_WORKFLOW).read_text())
        step = next(s for s in workflow["jobs"]["check"]["steps"] if "corpus-baseline.py run" in s.get("run", ""))
        text = step["run"].replace("${{ matrix.shard }}", "0/2")

        def run_step(on_disk: int, listed: int | None, cells: int = 6) -> tuple[int, bool]:
            """The step with `on_disk` files, a reference of `listed` rows (none: no reference) and a fake python3."""
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                (root / "bin").mkdir()
                fake = root / "bin" / "python3"
                fake.write_text(f'#!/bin/sh\necho "$@" >> "{root / "calls"}"\n')
                fake.chmod(0o700)
                (root / "test_documents" / ".git").mkdir(parents=True)
                (root / "test_documents" / ".git" / "config").write_text("not a document\n")
                for n in range(on_disk):
                    (root / "test_documents" / f"d{n}.txt").write_text("x\n")
                if listed is not None:
                    (root / "reference").mkdir()
                    tail = "\ttext/plain" if cells == 7 else ""
                    rows = "".join(f"d{n}.txt\tok\t1\t0\t0\t1{tail}\n" for n in range(listed))
                    (root / "reference" / "manifest.tsv").write_text("# test_documents pin\n" + rows)
                script = root / "step.sh"
                script.write_text(text)
                env = {"PATH": f"{root / 'bin'}:/usr/bin:/bin", "RUNNER_TEMP": str(root)}
                done = subprocess.run(
                    ["bash", "-e", "-o", "pipefail", str(script)], cwd=root, env=env, capture_output=True, check=False
                )
                return done.returncode, (root / "calls").exists()

        assert run_step(10, None) == (0, True)  # no reference: any document count passes
        assert run_step(0, None) == (1, False)  # no document on disk
        assert run_step(90, 100) == (0, True)  # 90% of the reference is the floor
        assert run_step(89, 100) == (1, False)
        assert run_step(0, 0) == (1, False)  # an empty reference does not excuse an empty folder
        # a reference of seven cells (with the mime cell) counts as much as one of six
        assert run_step(90, 100, cells=7) == (0, True)
        assert run_step(89, 100, cells=7) == (1, False)

    @staticmethod
    def check_step(name: str) -> dict:
        workflow = yaml.safe_load((WORKFLOWS / CORPUS_BASELINE_WORKFLOW).read_text())
        return next(s for s in workflow["jobs"]["check"]["steps"] if s.get("name", "").startswith(name))

    @staticmethod
    def run_script(text: str, files: dict[str, str], env: dict[str, str]) -> tuple[subprocess.CompletedProcess, Path]:
        """Run a step's text as GitHub does, in a folder that holds `files`; the folder is returned for the checks."""
        root = Path(tempfile.mkdtemp(prefix="corpus-step-"))
        for rel, body in files.items():
            (root / rel).parent.mkdir(parents=True, exist_ok=True)
            (root / rel).write_text(body)
            (root / rel).chmod(0o700)
        (root / "step.sh").write_text(text)
        env = {"PATH": f"{root / 'bin'}:/usr/bin:/bin", "RUNNER_TEMP": str(root), "GH_REPO": "o/r", **env}
        done = subprocess.run(
            ["bash", "-e", "-o", "pipefail", str(root / "step.sh")], cwd=root, env=env, capture_output=True, check=False
        )
        return done, root

    def test_corpus_baseline_check_fails_on_a_missing_library_even_when_a_command_follows(self) -> None:
        text = self.check_step("Check the libraries")["run"] + "\necho a later command\n"

        def run_ldd(listing: str) -> int:
            fake = f"#!/bin/sh\nprintf '%s\\n' '{listing}'\n"
            done, root = self.run_script(text, {"bin/ldd": fake, "cli/xberg": ""}, {})
            self.addCleanup(shutil.rmtree, root)
            return done.returncode

        assert run_ldd("\tlibc.so.6 => /lib/libc.so.6") == 0
        assert run_ldd("\tlibonnxruntime.so => not found") == 1

    def test_corpus_baseline_check_takes_the_newest_live_artifact_of_main_as_the_reference(self) -> None:
        text = self.check_step("Download the reference lists")["run"]

        def run_download(artifacts: list[dict], **env: str) -> tuple[int, str, str | None]:
            files = {"bin/gh": FAKE_GH, "payload.json": json.dumps({"artifacts": artifacts})}
            done, root = self.run_script(text, files, env)
            self.addCleanup(shutil.rmtree, root)
            calls = (root / "calls").read_text() if (root / "calls").exists() else ""
            reference = root / "reference" / "commit.txt"
            return done.returncode, calls, reference.read_text().strip() if reference.exists() else None

        scheduled = artifact(7, "2026-12-09T03:20:00Z")
        # a rebaseline run (9) published after the nightly run (7): its artifact is the reference, in either order
        rebaseline = artifact(9, "2026-12-10T10:00:00Z")
        for listing in ([rebaseline, scheduled], [scheduled, rebaseline]):
            assert run_download(listing)[::2] == (0, "run-9")
        # a manual check run (10) published nothing, so it holds no artifact and the nightly run stays the reference
        code, calls, reference = run_download([scheduled])
        assert (code, reference) == (0, "run-7")
        listing = "repos/o/r/actions/artifacts?name=corpus-words&per_page=100"
        download = "run download 7 --name corpus-words --dir reference"
        assert calls.splitlines() == [f"api --paginate --slurp {listing}", download]

        def no_reference(artifacts: list[dict]) -> bool:
            code, calls, reference = run_download(artifacts)
            return (code, "run download" in calls, reference) == (0, False, None)

        # the newest artifact expired: the live one is the reference, and an expired one is never downloaded
        expired = artifact(9, "2026-12-10T10:00:00Z", expired=True)
        assert run_download([expired, scheduled])[::2] == (0, "run-7")
        assert no_reference([expired])
        # only artifacts from main count
        other = artifact(11, "2026-12-11T10:00:00Z", branch="feature")
        assert run_download([other, scheduled])[::2] == (0, "run-7")
        assert run_download([other])[0] == 1
        assert no_reference([])
        # a rebaseline run asks nothing of GitHub, and the input reaches the step
        assert self.check_step("Download the reference lists")["env"]["REBASELINE"] == "${{ inputs.rebaseline }}"
        assert run_download([scheduled], REBASELINE="true") == (0, "", None)
        assert run_download([scheduled], REBASELINE="false")[::2] == (0, "run-7")
        # a failed download of a live artifact, or a failed lookup, is no silent pass
        assert run_download([scheduled], FAKE_DOWNLOAD_FAILS="1")[0] != 0
        assert run_download([scheduled], FAKE_API_FAILS="1")[0] != 0

    def test_every_job_that_reads_the_reference_takes_the_newest_live_one_of_main_of_this_repository(self) -> None:
        own = artifact(7, "2026-12-09T03:20:00Z")
        later = "2026-12-10T10:00:00Z"
        refused = {
            "expired": artifact(9, later, expired=True),
            "another branch": artifact(9, later, branch="feature"),
            "another repository": artifact(9, later, head_repository=2),
            "a repository that is gone": artifact(9, later, head_repository=None),
            "no repository named": artifact(9, later, repository=None, head_repository=None),
        }
        for workflow, job, name in REFERENCE_READERS:
            steps = yaml.safe_load((WORKFLOWS / workflow).read_text())["jobs"][job]["steps"]
            text = next(s["run"] for s in steps if s.get("name") == name)

            def downloaded(*pages: list[dict], text: str = text) -> list[str] | None:
                """The runs that the step downloads when the list has these pages; none when the step fails."""
                files = {"bin/gh": FAKE_GH, "bin/python3": "#!/bin/sh\n", "parts/0/findings.json": "{}"}
                for file, page in zip(("payload.json", "page-2.json"), pages, strict=False):
                    files[file] = json.dumps({"artifacts": page})
                done, root = self.run_script(text, files, {})
                self.addCleanup(shutil.rmtree, root)
                calls = (root / "calls").read_text().splitlines()
                runs = [line.split()[2] for line in calls if line.startswith("run download ")]
                assert done.returncode == 0 or (done.returncode, runs) == (1, []), done.stderr
                return runs if done.returncode == 0 else None

            with self.subTest(job=job, newest="its own"):
                assert downloaded([own, artifact(8, later)]) == ["8"]
            for case, other in refused.items():
                with self.subTest(job=job, newest=case):
                    assert downloaded([other, own]) == ["7"]
                    # an expired list is no reference, as if none was published; a live one that does not count is an error
                    assert downloaded([other]) == ([] if case == "expired" else None)
            with self.subTest(job=job, newest="nothing"):
                assert downloaded([]) == []
            with self.subTest(job=job, newest="a full page of others"):
                others = [artifact(100 + n, later, head_repository=2) for n in range(100)]
                assert downloaded(others, [own]) == ["7"]
                assert downloaded(others, [refused["expired"]]) is None
            with self.subTest(job=job, newest="one of its own on each page"):
                assert downloaded([artifact(8, later)], [own]) == ["8"]
                assert downloaded([own], [artifact(8, later)]) == ["8"]

    def test_publish_keeps_a_reference_of_a_newer_commit(self) -> None:
        steps = yaml.safe_load((WORKFLOWS / CORPUS_BASELINE_WORKFLOW).read_text())["jobs"]["publish"]["steps"]
        upload = next(s for s in steps if str(s.get("uses", "")).startswith("actions/upload-artifact@"))
        assert upload.get("if") == "${{ steps.newer.outputs.newer == 'false' }}"
        step = next(s for s in steps if s.get("id") == "newer")
        assert steps.index(step) < steps.index(upload)

        def newer(status: str, *pages: list[dict], **env: str) -> tuple[int, str, list[str]]:
            """The exit code, the output and the comparisons, when the newest reference is `status` of this commit."""
            files = {"bin/gh": FAKE_GH, "compare.json": json.dumps({"status": status})}
            for file, page in zip(("payload.json", "page-2.json"), pages, strict=False):
                files[file] = json.dumps({"artifacts": page})
            done, root = self.run_script(step["run"], files, {"GITHUB_SHA": "own", "GITHUB_OUTPUT": "out", **env})
            self.addCleanup(shutil.rmtree, root)
            out = (root / "out").read_text().strip() if (root / "out").exists() else ""
            calls = (root / "calls").read_text().splitlines()
            return done.returncode, out, [c.split("/compare/")[1].split()[0] for c in calls if "/compare/" in c]

        old, late = artifact(7, "2026-12-09T03:20:00Z"), artifact(8, "2026-12-10T10:00:00Z")
        # a re-run of an older run must not replace the reference of a later commit
        assert newer("ahead", [old, late]) == (0, "newer=true", ["own...sha-8"])
        assert newer("ahead", [old], [late]) == (0, "newer=true", ["own...sha-8"])
        for status in ("identical", "behind", "diverged"):
            assert newer(status, [late, old]) == (0, "newer=false", ["own...sha-8"]), status
        # an artifact that is no reference stops nothing, so a rebaseline can always replace a lost reference
        assert newer("ahead", []) == (0, "newer=false", [])
        for other in (
            artifact(9, "2026-12-11T10:00:00Z", expired=True),
            artifact(9, "2026-12-11T10:00:00Z", branch="feature"),
            artifact(9, "2026-12-11T10:00:00Z", head_repository=2),
            artifact(9, "2026-12-11T10:00:00Z", repository=None, head_repository=None),
        ):
            assert newer("ahead", [other]) == (0, "newer=false", [])
        # a failed lookup publishes nothing
        code, out, _ = newer("ahead", [late], FAKE_API_FAILS="1")
        assert (code != 0, out) == (True, "")

    def test_no_other_step_reads_the_reference(self) -> None:
        readers = [
            (path.name, name, step.get("name"))
            for path in sorted(WORKFLOWS.glob("*.y*ml"))
            for name, job in (yaml.safe_load(path.read_text()).get("jobs") or {}).items()
            for step in job.get("steps", [])
            if "corpus-words" in step.get("run", "") and "gh run download" in step["run"]
        ]
        assert readers == list(REFERENCE_READERS)

    def test_corpus_baseline_every_run_reads_each_document_twice_by_the_script_default(self) -> None:
        step = self.check_step("Read the documents")
        assert "env" not in step
        text = step["run"].replace("${{ matrix.shard }}", "0/2")
        fake = '#!/bin/sh\necho "$@" > calls\n'
        files = {"bin/python3": fake, "test_documents/d.txt": "x\n"}
        done, root = self.run_script(text, files, {})
        self.addCleanup(shutil.rmtree, root)
        assert done.returncode == 0, done.stderr
        assert "--noise-passes" not in (root / "calls").read_text()

    def test_corpus_baseline_check_forbids_the_flag_and_every_prefix_in_every_run_text(self) -> None:
        command = "python3 scripts/ci/corpus-baseline.py run --exe cli/xberg --root td"
        flag = REQUIRE_REFERENCE
        shell_forms = {
            "on the command": f"{command} {flag}\n",
            "before a semicolon": f"{command} {flag}; echo done\n",
            "before then": f"if {command} {flag}; then echo ok; fi\n",
            "before a pipe": f"{command} {flag}|tee log\n",
            "before a redirect": f"{command} {flag}>log\n",
            "before &&": f"{command} {flag}&& echo done\n",
            "in a comment line": f"# Never add {flag} here.\n{command}\n",
            "in a comment after the command": f"{command} # {flag} is not wanted\n",
            "inside a here-document": f"cat <<EOF\n{flag}\nEOF\n{command}\n",
        }
        lengths = range(len(REQUIRE_REFERENCE_SHORTEST), len(flag))
        prefixes = {f"the prefix {flag[:n]}": f"{command} {flag[:n]}\n" for n in lengths}
        clean = {"no flag": f"{command}\n", "the flag --reference": f"{command} --reference reference\n"}
        for label, text in {**shell_forms, **prefixes, **clean}.items():
            workflow = yaml.safe_load((WORKFLOWS / CORPUS_BASELINE_WORKFLOW).read_text())
            step = next(s for s in workflow["jobs"]["check"]["steps"] if "corpus-baseline.py run" in s.get("run", ""))
            step["run"] = text
            with self.subTest(label=label):
                assert bool(corpus_baseline_violations(workflow)) == (label not in clean)

    def test_corpus_baseline_script_resolves_the_shortest_prefix_to_the_flag(self) -> None:
        def run(option: str) -> subprocess.CompletedProcess[str]:
            argv = [sys.executable, str(BASELINE_SCRIPT), "run", "--exe", "x", "--root", "x", "--out", "x"]
            argv += ["--reference", "/no/such/folder", option]
            return subprocess.run(argv, capture_output=True, text=True, check=False, timeout=60)

        assert "no reference lists" in run(REQUIRE_REFERENCE_SHORTEST).stderr
        assert "ambiguous option" in run(REQUIRE_REFERENCE_SHORTEST[:-1]).stderr

    def test_corpus_baseline_check_rejects_each_widening(self) -> None:
        def mutated(change: Callable[[dict], None]) -> dict:
            workflow = yaml.safe_load((WORKFLOWS / CORPUS_BASELINE_WORKFLOW).read_text())
            change(workflow)
            return workflow

        def add_push_trigger(workflow: dict) -> None:
            workflow[True]["push"] = {"branches": ["main"]}

        def grant_write(workflow: dict) -> None:
            workflow["permissions"]["contents"] = "write"

        def grant_write_to_a_job(workflow: dict) -> None:
            workflow["jobs"]["publish"]["permissions"] = {"actions": "write"}

        def publish_from_a_manual_run(workflow: dict) -> None:
            job = workflow["jobs"]["publish"]
            job["if"] = job["if"].replace(f" && ({PUBLISHING_RUN})", "")

        def publish_from_every_manual_run(workflow: dict) -> None:
            job = workflow["jobs"]["publish"]
            job["if"] = job["if"].replace("inputs.rebaseline", "github.event_name == 'workflow_dispatch'")

        def complete_from_a_manual_run(workflow: dict) -> None:
            job = workflow["jobs"][COMPLETE_JOB]
            job["if"] = job["if"].replace("github.event_name == 'schedule'", "github.event_name != 'push'")

        def complete_after_a_green_check(workflow: dict) -> None:
            job = workflow["jobs"][COMPLETE_JOB]
            job["if"] = job["if"].replace(" && needs.check.result == 'failure'", "")

        def rebaseline_by_default(workflow: dict) -> None:
            workflow[True]["workflow_dispatch"]["inputs"]["rebaseline"]["default"] = True

        def take_a_second_manual_input(workflow: dict) -> None:
            workflow[True]["workflow_dispatch"]["inputs"]["ref"] = {"type": "string"}

        def drop_the_rebaseline_input(workflow: dict) -> None:
            del workflow[True]["workflow_dispatch"]["inputs"]["rebaseline"]

        def upload_the_parts_from_a_manual_run(workflow: dict) -> None:
            step = next(s for s in workflow["jobs"]["check"]["steps"] if "if" in s)
            del step["if"]

        def cancel_the_nightly_run(workflow: dict) -> None:
            workflow["concurrency"]["cancel-in-progress"] = True

        def drop_the_cancellation_setting(workflow: dict) -> None:
            del workflow["concurrency"]["cancel-in-progress"]

        def cancel_a_waiting_nightly_run(workflow: dict) -> None:
            workflow["concurrency"]["queue"] = "single"

        def drop_the_queue_setting(workflow: dict) -> None:
            del workflow["concurrency"]["queue"]

        def check_the_libraries_without_installing_them(workflow: dict) -> None:
            steps = workflow["jobs"]["check"]["steps"]
            steps[:] = [s for s in steps if s.get("uses") != "./.github/actions/install-system-deps"]

        def widen_the_report(workflow: dict) -> None:
            workflow["jobs"]["report"]["permissions"]["actions"] = "write"

        def report_after_a_manual_run(workflow: dict) -> None:
            job = workflow["jobs"]["report"]
            job["if"] = job["if"].replace("github.event_name == 'schedule'", "github.event_name != 'push'")

        def report_after_a_rebaseline_run(workflow: dict) -> None:
            job = workflow["jobs"]["report"]
            assert COMPLETE_MANUAL_RUN in job["if"]
            job["if"] = job["if"].replace(" && !inputs.rebaseline", "")

        def upload_findings_after_a_rebaseline_run(workflow: dict) -> None:
            step = next(s for s in workflow["jobs"]["check"]["steps"] if "corpus-findings" in str(s.get("with")))
            step["if"] = step["if"].replace(" && !inputs.rebaseline", "")

        def report_only_after_a_green_check(workflow: dict) -> None:
            job = workflow["jobs"]["report"]
            job["if"] = job["if"].replace(" || needs.check.result == 'failure'", "")

        def cancel_a_running_report(workflow: dict) -> None:
            del workflow["jobs"]["report"]["concurrency"]

        def report_with_a_secret(workflow: dict) -> None:
            step = next(s for s in workflow["jobs"]["report"]["steps"] if "env" in s)
            step["env"][GITHUB_ENV_NAME] = PERSONAL_ACCESS

        def upload_findings_from_a_manual_run(workflow: dict) -> None:
            step = next(s for s in workflow["jobs"]["check"]["steps"] if "corpus-findings" in str(s.get("with")))
            step["if"] = "${{ always() && github.event_name != 'pull_request' }}"

        def require_a_reference(workflow: dict) -> None:
            step = next(s for s in workflow["jobs"]["check"]["steps"] if "corpus-baseline.py run" in s.get("run", ""))
            step["run"] = step["run"].rstrip("\n") + f" {REQUIRE_REFERENCE}\n"
            own_line = any(ln.strip().startswith(REQUIRE_REFERENCE) for ln in step["run"].splitlines())
            assert not own_line, "the flag sits on the corpus command"

        for change in [
            add_push_trigger,
            grant_write,
            grant_write_to_a_job,
            publish_from_a_manual_run,
            publish_from_every_manual_run,
            complete_from_a_manual_run,
            complete_after_a_green_check,
            rebaseline_by_default,
            take_a_second_manual_input,
            drop_the_rebaseline_input,
            upload_the_parts_from_a_manual_run,
            cancel_the_nightly_run,
            drop_the_cancellation_setting,
            cancel_a_waiting_nightly_run,
            drop_the_queue_setting,
            check_the_libraries_without_installing_them,
            widen_the_report,
            report_after_a_manual_run,
            report_after_a_rebaseline_run,
            upload_findings_after_a_rebaseline_run,
            report_only_after_a_green_check,
            cancel_a_running_report,
            lambda workflow: workflow["jobs"]["report"]["concurrency"].pop("queue"),
            edit_step(
                "report", "--checkpoint-issue", lambda s: s.update(run=s["run"].replace("--checkpoint-issue 5099 ", ""))
            ),
            edit_step("report", "--expect", lambda s: s.update(run=s["run"].replace("--expect 2 ", "--expect 1 "))),
            lambda workflow: workflow["jobs"]["check"]["strategy"]["matrix"]["shard"].append("2/3"),
            edit_step("check", "corpus-findings", lambda s: s["with"].update(name=NIGHTLY_UPLOAD.replace("-part", ""))),
            edit_step("check", "corpus-findings", lambda s: s["with"].update(path=FINDINGS_ONLY)),
            edit_step("check", "corpus-findings", lambda s: s["with"].update({"if-no-files-found": "error"})),
            edit_step("check", "corpus-findings", lambda s: s["with"].update(path=f"{FINDINGS_ONLY}\n{RECORD_FILE}\n")),
            edit_step("check", "corpus-findings", lambda s: s["with"].pop("overwrite")),
            edit_step("check", "corpus-findings", lambda s: s["with"].update(overwrite=False)),
            edit_step("check", "corpus-baseline.py run", lambda s: s.pop("id")),
            edit_step("check", "read-outcome.txt", lambda s: s["env"].update(READ_STEP_OUTCOME="success")),
            edit_step("check", "read-outcome.txt", lambda s: s["env"].update(SHARD="0/2")),
            edit_step("check", "read-outcome.txt", lambda s: s.update({"if": s["if"].replace("always() && ", "")})),
            edit_step(
                "check", "read-outcome.txt", lambda s: s.update({"if": s["if"].replace(COMPLETE_MANUAL_RUN, "")})
            ),
            edit_step("check", "read-outcome.txt", lambda s: s.update(run=s["run"].replace("read-outcome", "outcome"))),
            edit_step("check", "read-outcome.txt", lambda s: s.update(run=s["run"].replace("$SHARD ", ""))),
            drop_the_record_step,
            record_after_the_upload,
            report_with_a_secret,
            upload_findings_from_a_manual_run,
            require_a_reference,
            report_without_the_build_result,
            lambda workflow: workflow["jobs"]["report"]["needs"].remove("build-cli"),
            take_the_outcome_from("report", "BUILD_OUTCOME", "success"),
            read_outcome_from_the_matrix_job,
            take_the_outcome_from("report", "TEST_OUTCOME", "success"),
            take_the_outcome_from("report", "BUILD_OUTCOME", "${{ needs.check.result }}"),
            take_the_outcome_from("report", "BUILD_OUTCOME", "${{ needs.build-cli.outputs.build }}"),
            drop_the_outcome_flags("report"),
            report_without_the_test_outcome,
            drop_the_test_outcome_flag,
        ]:
            with self.subTest(change=change.__name__):
                assert corpus_baseline_violations(mutated(change))


class OutcomeReferenceTests(unittest.TestCase):
    def load(self, name: str) -> dict:
        return yaml.safe_load((WORKFLOWS / name).read_text())

    def test_every_outcome_that_a_corpus_workflow_reads_names_a_step_or_a_job_that_exists(self) -> None:
        for name in (CORPUS_BASELINE_WORKFLOW, FOCUSED_PR_WORKFLOW):
            with self.subTest(name):
                assert outcome_reference_violations(self.load(name)) == []

    def test_a_reference_to_a_step_with_no_id_or_a_job_that_is_not_needed_is_rejected(self) -> None:
        def drop_id(job: str, match: str) -> Callable[[dict], None]:
            return edit_step(job, match, lambda step: step.pop("id"))

        def without_output(job: str, output: str) -> Callable[[dict], None]:
            return lambda workflow: workflow["jobs"][job]["outputs"].pop(output)

        def without_need(job: str, need: str) -> Callable[[dict], None]:
            return lambda workflow: workflow["jobs"][job]["needs"].remove(need)

        changes = {
            FOCUSED_PR_WORKFLOW: {
                "the build step has no id": drop_id("corpus-words", "cargo build --locked"),
                "the read step has no id": drop_id("corpus-words", "Read the documents and compare"),
                "the select step has no id": drop_id("corpus-words", "'id': 'select'"),
                "the build output is gone": without_output("corpus-words", "build"),
                "the read output is gone": without_output("corpus-words", "read"),
                "the report does not need the word check": without_need("corpus-report", "corpus-words"),
                "the report reads a job that does not exist": take_the_outcome_from(
                    "corpus-report", "BUILD_OUTCOME", "${{ needs.nothing.result }}"
                ),
            },
            CORPUS_BASELINE_WORKFLOW: {
                "the report does not need the build job": without_need("report", "build-cli"),
                "the report does not need the test job": without_need("report", "test"),
                "the report reads an output that the build job does not declare": take_the_outcome_from(
                    "report", "BUILD_OUTCOME", "${{ needs.build-cli.outputs.build }}"
                ),
            },
        }
        for name, workflow_changes in changes.items():
            for label, change in workflow_changes.items():
                with self.subTest(f"{name}: {label}"):
                    workflow = self.load(name)
                    change(workflow)
                    assert outcome_reference_violations(workflow)


class MainOnlyCiTests(unittest.TestCase):
    def test_actions_bump_is_scheduled_maintenance_on_main(self) -> None:
        workflow = yaml.safe_load((WORKFLOWS / ACTIONS_BUMP_WORKFLOW).read_text())
        assert set(workflow[True]) == {"schedule", "workflow_dispatch"}
        assert workflow["concurrency"]["cancel-in-progress"] is False
        bump = workflow["jobs"]["bump"]
        assert requires_main(bump["if"])
        assert "github.repository == 'xberg-io/xberg'" in bump["if"]
        assert workflow["permissions"] == {"contents": "read"}
        assert bump["permissions"] == {"contents": "write", "pull-requests": "write"}
        assert bump["uses"] == "xberg-io/actions/.github/workflows/reusable-actions-bump.yml@v1"
        assert bump["with"]["mode"] == "pr"

    def test_focused_pr_workflow_stays_read_only_and_same_repository(self) -> None:
        workflow = yaml.safe_load((WORKFLOWS / FOCUSED_PR_WORKFLOW).read_text())
        assert focused_pr_violations(workflow) == []

    def test_focused_pr_checkout_of_the_word_check_uses_the_commit_that_started_the_run(self) -> None:
        def checked_out_at(ref: str) -> list[str]:
            workflow = yaml.safe_load((WORKFLOWS / FOCUSED_PR_WORKFLOW).read_text())
            steps = workflow["jobs"][CORPUS_WORDS_JOB]["steps"]
            next(s for s in steps if str(s.get("uses", "")).startswith("actions/checkout@"))["with"]["ref"] = ref
            return focused_pr_violations(workflow)

        assert checked_out_at("main") == [f"{CORPUS_WORDS_JOB}: checkout must use the commit that started the run"]
        assert checked_out_at("${{ github.sha }}") == []

    def test_focused_pr_license_job_uses_pinned_cargo_deny_and_the_repo_task(self) -> None:
        workflow = yaml.safe_load((WORKFLOWS / FOCUSED_PR_WORKFLOW).read_text())
        job = workflow["jobs"]["licenses"]
        setup_mise = [step for step in job["steps"] if step.get("uses") == "xberg-io/actions/setup-mise@v1"]
        assert len(setup_mise) == 1
        assert setup_mise[0]["with"]["install-args"] == "cargo-deny"
        assert any(step.get("uses") == "xberg-io/actions/setup-rust@v1" for step in job["steps"])
        assert [step["run"] for step in job["steps"] if "run" in step] == [
            "mise run rust:check:licenses",
            "mise run notices:check",
        ]
        triggers = workflow.get("on", workflow.get(True))
        assert "packages/**" in triggers["push"]["paths"]
        assert "deny.exceptions.toml" in triggers["push"]["paths"]

    def test_python_callback_smoke_rejects_automatic_runs(self) -> None:
        workflow = yaml.safe_load((WORKFLOWS / FOCUSED_PR_WORKFLOW).read_text())
        workflow["jobs"][PYTHON_CALLBACK_SMOKE]["if"] = "github.repository == 'xberg-io/xberg'"
        assert focused_pr_violations(workflow) == [
            f"{PYTHON_CALLBACK_SMOKE}: require an explicit dispatch in the upstream repository"
        ]

    def test_focused_pr_check_rejects_negated_push_path(self) -> None:
        workflow = yaml.safe_load((WORKFLOWS / FOCUSED_PR_WORKFLOW).read_text())
        workflow[True]["push"]["paths"].append("!mise-tasks/nli/**")
        assert focused_pr_violations(workflow) == ["negated push path: !mise-tasks/nli/**"]

    def test_focused_pr_check_rejects_each_widening(self) -> None:
        def mutated(change: Callable[[dict], None]) -> dict:
            workflow = yaml.safe_load((WORKFLOWS / FOCUSED_PR_WORKFLOW).read_text())
            change(workflow)
            return workflow

        def add_target_trigger(workflow: dict) -> None:
            workflow[True]["pull_request_target"] = None

        def add_pr_trigger(workflow: dict) -> None:
            workflow[True]["pull_request"] = {"branches": ["main"]}

        def admit_non_main_dispatch(workflow: dict) -> None:
            workflow["jobs"]["regressions"]["if"] = workflow["jobs"]["regressions"]["if"].replace(
                "github.ref == 'refs/heads/main' && ", ""
            )

        def admit_non_main_push(workflow: dict) -> None:
            workflow[True]["push"]["branches"].append("develop")

        def omit_nli_input(workflow: dict) -> None:
            workflow[True]["push"]["paths"].remove("mise-tasks/nli/**")

        def grant_write(workflow: dict) -> None:
            workflow["permissions"] = {"contents": "write"}

        def stop_cancelling(workflow: dict) -> None:
            workflow["concurrency"]["cancel-in-progress"] = False

        def cancel_pushes(workflow: dict) -> None:
            workflow["concurrency"]["cancel-in-progress"] = True

        def admit_forks(workflow: dict) -> None:
            workflow["jobs"]["regressions"]["if"] = "${{ github.repository == 'xberg-io/xberg' }}"

        def persist_credentials(workflow: dict) -> None:
            next(
                step
                for step in workflow["jobs"]["regressions"]["steps"]
                if str(step.get("uses", "")).startswith("actions/checkout@")
            )["with"]["persist-credentials"] = True

        for change in [
            *CORPUS_WORDS_MUTATIONS,
            add_target_trigger,
            add_pr_trigger,
            admit_non_main_dispatch,
            admit_non_main_push,
            omit_nli_input,
            grant_write,
            stop_cancelling,
            cancel_pushes,
            admit_forks,
            persist_credentials,
        ]:
            with self.subTest(change=change.__name__):
                assert focused_pr_violations(mutated(change))

    def test_every_ci_workflow_keeps_only_its_latest_main_run(self) -> None:
        paths = ci_workflows()
        assert len(paths) == EXPECTED_WORKFLOWS, "CI workflow inventory changed"
        assert len({path.stem for path in paths}) == EXPECTED_WORKFLOWS, "CI workflow group prefixes collide"
        job_count = 0
        for stem, execution_name in NIGHTLY_EXECUTIONS.items():
            entry = yaml.safe_load((WORKFLOWS / f"{stem}.yaml").read_text())
            execution = yaml.safe_load((WORKFLOWS / execution_name).read_text())
            assert not nightly_execution_violations(entry, stem, execution), stem
        for path in ci_job_workflows():
            workflow = yaml.safe_load(path.read_text())
            if path.name not in NIGHTLY_EXECUTIONS.values():
                with self.subTest(workflow=path.name):
                    assert keeps_latest_ci_run(workflow.get("concurrency"), path.stem), (
                        f"{path}: require a stable workflow-ref group with the expected cancellation"
                    )
            for name, job in workflow["jobs"].items():
                with self.subTest(workflow=path.name, job=name):
                    if path.stem in NIGHTLY_EXECUTIONS and name == "execute":
                        job_count += 1
                        continue  # The matching reusable call is checked above.
                    if job.get("concurrency") == REPORT_CONCURRENCY and name == NIGHTLY_REPORT_JOB:
                        job_count += 1  # the report queues and never cancels, so it replaces no other job
                        continue
                    assert "concurrency" not in job, "job concurrency can replace other jobs within one workflow run"
                job_count += 1
        assert job_count == EXPECTED_JOBS, "CI job inventory changed"
        print(f"Checked latest-only groups for {len(paths)} CI workflows and {job_count} jobs")

    def test_accepts_stable_workflow_ref_group_with_cancellation(self) -> None:
        paths = ci_workflows()
        assert len(paths) == EXPECTED_WORKFLOWS, "CI workflow inventory changed"
        for path in paths:
            with self.subTest(workflow=path.name):
                group = expected_ci_group(path.stem)
                cancels = expected_cancellation(path.stem)
                assert keeps_latest_ci_run({"group": group, "cancel-in-progress": cancels}, path.stem)
                for other in {True, False, CANCEL_ON_DISPATCH} - {cancels}:
                    assert not keeps_latest_ci_run({"group": group, "cancel-in-progress": other}, path.stem)

    def test_no_ci_workflow_queues_superseded_runs(self) -> None:
        paths = ci_workflows()
        assert len(paths) == EXPECTED_WORKFLOWS, "CI workflow inventory changed"
        for path in paths:
            with self.subTest(workflow=path.name):
                workflow = yaml.safe_load(path.read_text())
                assert cancels_as_expected(workflow["concurrency"]["cancel-in-progress"], path.stem), (
                    f"{path}: cancel-in-progress must be {expected_cancellation(path.stem)!r}"
                )

    def test_push_queued_workflows_reject_cancelling_every_superseded_run(self) -> None:
        for workflow in sorted(PUSH_QUEUED_WORKFLOWS):
            with self.subTest(workflow=workflow):
                group = f"{workflow}-${{{{ github.ref }}}}"
                assert not keeps_latest_ci_run({"group": group, "cancel-in-progress": True}, workflow)

    def test_nightly_execution_rejects_unserialized_or_misdirected_calls(self) -> None:
        for stem, name in NIGHTLY_EXECUTIONS.items():
            with self.subTest(workflow=stem):
                entry = yaml.safe_load((WORKFLOWS / f"{stem}.yaml").read_text())
                execution = yaml.safe_load((WORKFLOWS / name).read_text())
                assert not nightly_execution_violations(entry, stem, execution)
                for key, value in (
                    ("concurrency", {}),
                    ("concurrency", {"group": f"{stem}-execution-${{{{ github.run_id }}}}", "queue": "max"}),
                    ("uses", "./.github/workflows/other.yaml"),
                    ("if", "always()"),
                    ("secrets", "inherit"),
                ):
                    broken = {**entry, "jobs": {"execute": {**entry["jobs"]["execute"], key: value}}}
                    assert nightly_execution_violations(broken, stem, execution)
                assert nightly_execution_violations(entry, stem, {**execution, "permissions": {"contents": "write"}})

    def test_the_nightly_run_is_scheduled(self) -> None:
        for name, cron in NIGHTLY_CRONS.items():
            with self.subTest(workflow=name):
                workflow = yaml.safe_load((WORKFLOWS / name).read_text())
                assert workflow[True]["schedule"] == [{"cron": cron}]

    def test_rejects_missing_concurrency_and_disabled_cancellation(self) -> None:
        assert not keeps_latest_ci_run(None, "ci-rust")
        for cancellation in [True, False, "true", None]:
            with self.subTest(cancellation=cancellation):
                assert not keeps_latest_ci_run(
                    {"group": "ci-rust-${{ github.ref }}", "cancel-in-progress": cancellation}, "ci-rust"
                )

    def test_rejects_run_specific_or_input_dependent_groups(self) -> None:
        for expression in [
            "github.sha",
            "github.run_id",
            "github.run_attempt",
            "inputs.group",
            "github.event.timestamp",
        ]:
            with self.subTest(expression=expression):
                group = f"ci-rust-${{{{ github.ref }}}}-${{{{ {expression} }}}}"
                assert not keeps_latest_ci_run({"group": group, "cancel-in-progress": CANCEL_ON_DISPATCH}, "ci-rust")

    def test_rejects_groups_shared_with_another_workflow(self) -> None:
        for group in ["ci-docs-${{ github.ref }}", "ci-${{ github.ref }}", "${{ github.ref }}"]:
            with self.subTest(group=group):
                assert not keeps_latest_ci_run({"group": group, "cancel-in-progress": CANCEL_ON_DISPATCH}, "ci-rust")

    def test_every_ci_job_requires_main_and_no_workflow_has_pr_triggers(self) -> None:
        paths = ci_job_workflows()
        assert paths, "no CI workflows discovered"
        assert WORKFLOWS / "ci-rust.yaml" in paths
        job_count = 0
        for path in paths:
            workflow = yaml.safe_load(path.read_text())
            triggers = workflow.get("on", workflow.get(True))
            assert not {"pull_request", "pull_request_target"}.intersection(triggers or {}), path
            jobs = workflow["jobs"]
            assert jobs, f"{path}: no jobs discovered"
            for name, job in jobs.items():
                with self.subTest(workflow=path.name, job=name):
                    condition = job.get("if", "")
                    assert condition and requires_main(condition), f"{path}:{name}: main ref is not required"
                job_count += 1
        assert job_count >= len(paths), "workflow job inventory was incomplete"
        print(f"Checked {job_count} jobs across {len(paths)} CI workflows")

    def test_ci_checkouts_cannot_override_the_dispatched_main_revision(self) -> None:
        checkout_count = 0
        for path in ci_job_workflows():
            workflow = yaml.safe_load(path.read_text())
            for name, job in workflow["jobs"].items():
                for step in job.get("steps", []):
                    with self.subTest(workflow=path.name, job=name, step=step.get("name", step.get("uses"))):
                        assert checks_out_main_source(step), f"{path}:{name}: alternate source checkout"
                    checkout_count += str(step.get("uses", "")).startswith("actions/checkout@")
        assert checkout_count == EXPECTED_CHECKOUTS, "CI checkout inventory changed"
        print(f"Checked {checkout_count} CI checkout steps")

    def test_rejects_checkout_ref_inputs_and_alternate_branches(self) -> None:
        for ref in ["${{ inputs.branch }}", "${{ github.event.inputs.branch || github.sha }}", "codex/example"]:
            with self.subTest(ref=ref):
                assert not checks_out_main_source({"uses": "actions/checkout@v7", "with": {"ref": ref}})

    def test_retains_pinned_external_dependency_checkouts(self) -> None:
        step = {"uses": "actions/checkout@v7", "with": {"repository": "xberg-io/crawlberg", "ref": "v1.0.0"}}
        assert checks_out_main_source(step)

    def test_nli_advisories_remain_scheduled_main_only_without_model_builds(self) -> None:
        workflow = yaml.safe_load((WORKFLOWS / "ci-nli-advisories.yaml").read_text())
        triggers = workflow.get("on", workflow.get(True))
        assert set(triggers) == {"schedule", "workflow_dispatch"}
        assert triggers["schedule"] == [{"cron": "0 6 * * 1"}]
        assert workflow["permissions"] == {"contents": "read"}
        assert set(workflow["jobs"]) == {"audit"}
        job = workflow["jobs"]["audit"]
        assert requires_main(job["if"])
        assert not requires_main(job["if"].replace("github.ref == 'refs/heads/main'", "true"))
        commands = [step["run"] for step in job["steps"] if "run" in step]
        assert commands == [
            "mise run nli:audit -- --advisories",
            "mise run nli:audit:advisory-control",
        ]
        setup = [step for step in job["steps"] if step.get("uses") == "xberg-io/actions/setup-mise@v1"]
        assert len(setup) == 1 and setup[0]["with"]["install-args"] == "cargo-deny"
        assert not any("onnx" in str(step.get("uses", "")) for step in job["steps"])

    def test_windows_pdf_path_memory_requires_opt_in_and_uses_shared_onnx_default(self) -> None:
        workflow = yaml.safe_load((WORKFLOWS / "ci-pdf-path-memory-windows.yaml").read_text())
        triggers = workflow.get("on", workflow.get(True))
        assert set(triggers) == {"workflow_dispatch"}
        inputs = triggers["workflow_dispatch"]["inputs"]
        assert set(inputs) == {"verify-pdf-path-memory"}
        assert inputs["verify-pdf-path-memory"]["type"] == "boolean"
        assert inputs["verify-pdf-path-memory"]["default"] is False
        assert workflow["permissions"] == {"contents": "read"}
        assert set(workflow["jobs"]) == {"pdf-path-memory-windows"}
        job = workflow["jobs"]["pdf-path-memory-windows"]
        assert " ".join(job["if"].split()) == (
            "${{ github.ref == 'refs/heads/main' && github.repository == 'xberg-io/xberg' && "
            "github.event_name == 'workflow_dispatch' && inputs.verify-pdf-path-memory }}"
        )
        setup = [step for step in job["steps"] if step.get("uses") == "./.github/actions/setup-onnx-runtime"]
        assert len(setup) == 1 and not setup[0].get("with")

    def test_accepts_main_guard_with_existing_job_conditions(self) -> None:
        conditions = [
            "github.ref == 'refs/heads/main'",
            "${{ github.ref == 'refs/heads/main' && (always() && !cancelled()) }}",
            "${{ needs.setup.result == 'success' && github.ref == 'refs/heads/main' }}",
            "${{ !cancelled() &&\n  github.ref == 'refs/heads/main' &&\n  (success() || failure()) }}",
        ]
        for condition in conditions:
            with self.subTest(condition=condition):
                assert requires_main(condition)

    def test_rejects_missing_ref_guard_even_with_branch_push_filter(self) -> None:
        assert not requires_main("github.repository == 'xberg-io/xberg'")

    def test_rejects_manual_dispatch_escape_from_main_guard(self) -> None:
        condition = "${{ github.ref == 'refs/heads/main' || github.event_name == 'workflow_dispatch' }}"
        assert not requires_main(condition)

    def test_rejects_main_guard_in_only_one_alternative(self) -> None:
        condition = "${{ (github.ref == 'refs/heads/main' && success()) || always() }}"
        assert not requires_main(condition)
        multiline_condition = "${{ (github.ref == 'refs/heads/main' && success()) ||\n  always() }}"
        assert not requires_main(multiline_condition)

    def test_rejects_branch_or_tag_guard_instead_of_main(self) -> None:
        for ref in ["refs/heads/codex/example", "refs/pull/42/merge", "refs/tags/v1.4.0"]:
            with self.subTest(ref=ref):
                assert not requires_main(f"github.ref == '{ref}'")


if __name__ == "__main__":
    unittest.main()

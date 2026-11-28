"""Prepare, predict, evaluate and import a run of OmniDocBench's official end-to-end evaluator.

    prepare   ground-truth subset of the frozen selection, from the pinned OmniDocBench.json
    predict   one Markdown prediction per page and framework, from `run --save-extractions`
    evaluate  `pdf_validation.py --config` per framework in the pinned evaluator, then import
    import    rebuild omnidocbench-official.json from an earlier evaluation

See README.md for the environment and the end-to-end commands.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

from .contracts import (
    ContractError,
    build_report,
    evaluator_config,
    import_results,
    load_pin,
    load_prepared,
    prepare,
    require_empty,
    require_private,
    save_name,
    write_json,
    write_predictions,
)

REQUIREMENTS = Path(__file__).resolve().parent / "requirements.in"
REPORT_FILE = "omnidocbench-official.json"
_PIN = re.compile(r"^([A-Za-z0-9_.-]+)==([^\s#]+)")
VERSION_PROBE = (
    "import importlib.metadata as m, json, sys\n"
    "def version(name):\n"
    "    try:\n"
    "        return m.version(name)\n"
    "    except m.PackageNotFoundError:\n"
    "        return None\n"
    "print(json.dumps({name: version(name) for name in json.loads(sys.argv[1])}))\n"
)
# Only these variables reach the evaluator: offline Hugging Face access, and none of upstream's
# switches that change scoring (such as OMNIDOCBENCH_DISABLE_LATEX_TO_TEXT). ~keep
PASSED_ENVIRONMENT = ("PATH", "HOME", "LANG", "LC_ALL", "TMPDIR")


def pinned_requirements(path: Path = REQUIREMENTS) -> dict[str, str]:
    """Package name -> exact version from `requirements.in`."""
    pins = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        match = _PIN.match(line.strip())
        if match:
            pins[match.group(1)] = match.group(2)
    return pins


def check_environment(python: Path, checkout: Path, revision: str) -> None:
    """The evaluator checkout is clean at the pinned revision and its environment matches the pins."""
    git = shutil.which("git")
    if git is None:
        raise ContractError("git is required to verify the evaluator checkout")
    head = subprocess.run(
        [git, "-C", str(checkout), "rev-parse", "HEAD"], capture_output=True, text=True, check=True
    ).stdout.strip()
    if head != revision:
        raise ContractError(f"{checkout} is at {head}, expected the pinned evaluator revision {revision}")
    dirty = subprocess.run(
        [git, "-C", str(checkout), "status", "--porcelain", "--untracked-files=no"],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()
    if dirty:
        raise ContractError(f"{checkout} has local changes")
    pins = pinned_requirements()
    probe = subprocess.run(
        [str(python), "-I", "-c", VERSION_PROBE, json.dumps(sorted(pins))],
        capture_output=True,
        text=True,
        check=True,
    )
    installed = json.loads(probe.stdout)
    mismatched = {
        name: (installed.get(name), version)
        for name, version in pins.items()
        if (installed.get(name) or "").lower() != version.lower()
    }
    if mismatched:
        raise ContractError(f"evaluator environment differs from requirements.in: {mismatched}")


def evaluator_environment(checkout: Path) -> dict[str, str]:
    """The evaluator's whole environment: offline, its checkout importable, nothing else inherited."""
    environment = {name: os.environ[name] for name in PASSED_ENVIRONMENT if name in os.environ}
    environment.update(
        {
            "PYTHONPATH": str(checkout),
            "HF_HUB_OFFLINE": "1",
            "HF_DATASETS_OFFLINE": "1",
            "TRANSFORMERS_OFFLINE": "1",
            "PYTHONHASHSEED": "0",
        }
    )
    return environment


def evaluate_framework(
    framework: str, prepared_dir: Path, predictions: Path, work: Path, args: argparse.Namespace
) -> None:
    """Run `pdf_validation.py --config` for one framework in its own working directory."""
    directory = work / predictions.name
    require_empty(directory)
    directory.mkdir(parents=True, exist_ok=True)
    config = directory / "config.yaml"
    # YAML is a superset of JSON, and upstream loads the config with yaml.load. ~keep
    write_json(
        config, evaluator_config((prepared_dir / "ground_truth.json").resolve(), predictions.resolve(), args.workers)
    )
    with (directory / "evaluator.log").open("w", encoding="utf-8") as log:
        completed = subprocess.run(
            [
                str(args.python.absolute()),
                str(args.checkout.resolve() / "pdf_validation.py"),
                "--config",
                str(config.resolve()),
            ],
            cwd=directory,
            env=evaluator_environment(args.checkout.resolve()),
            stdout=log,
            stderr=subprocess.STDOUT,
            timeout=args.timeout,
            check=False,
        )
    if completed.returncode != 0:
        raise ContractError(f"the evaluator failed for {framework}; see {directory / 'evaluator.log'}")


def import_all(prepared_dir: Path, predictions_root: Path, work: Path) -> Path:
    """Import every evaluated framework into `omnidocbench-official.json`."""
    prepared, pages = load_prepared(prepared_dir)
    status = json.loads((predictions_root / "predictions.json").read_text(encoding="utf-8"))
    frameworks = {}
    for framework, entry in status.items():
        predictions = predictions_root / entry["directory"]
        frameworks[framework] = import_results(
            work / entry["directory"] / "result", save_name(predictions), pages, entry
        )
    report = work / REPORT_FILE
    write_json(report, build_report(prepared, frameworks))
    return report


def main(argv: list[str] | None = None) -> None:
    """Dispatch one pipeline step; a contract violation raises and exits non-zero."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)

    prepare_parser = commands.add_parser("prepare", help="write the ground-truth subset of the frozen selection")
    prepare_parser.add_argument("--annotations", type=Path, required=True, help="pinned OmniDocBench.json")
    prepare_parser.add_argument("--selection", type=Path, required=True, help="cohorts/omnidocbench-v1.selection.json")
    prepare_parser.add_argument("--descriptors", type=Path, required=True, help="fixtures-reference/omnidocbench")
    prepare_parser.add_argument("--cohort", action="append", help="limit to these selection cohorts")
    prepare_parser.add_argument("--output", type=Path, required=True)

    predict_parser = commands.add_parser("predict", help="write one prediction per page and framework")
    predict_parser.add_argument("--prepared", type=Path, required=True)
    predict_parser.add_argument(
        "--extractions",
        type=Path,
        action="append",
        required=True,
        help="a run --save-extractions directory (repeatable)",
    )
    predict_parser.add_argument("--framework", action="append", help="limit to these frameworks")
    predict_parser.add_argument("--output", type=Path, required=True)

    for name, help_text in (("evaluate", "run the evaluator, then import"), ("import", "import an earlier evaluation")):
        sub = commands.add_parser(name, help=help_text)
        sub.add_argument("--prepared", type=Path, required=True)
        sub.add_argument("--predictions", type=Path, required=True, help="the predict --output directory")
        sub.add_argument("--work", type=Path, required=True, help="evaluator working directories and report")
        if name == "evaluate":
            sub.add_argument("--checkout", type=Path, required=True, help="OmniDocBench at the pinned revision")
            sub.add_argument("--python", type=Path, required=True, help="the evaluator environment's python")
            sub.add_argument("--workers", type=int, default=4)
            sub.add_argument("--timeout", type=int, default=None, help="seconds per framework")

    args = parser.parse_args(argv)
    if args.command == "prepare":
        prepared = prepare(
            args.annotations,
            args.selection,
            args.descriptors,
            cohorts=args.cohort,
            output=args.output,
            pin=load_pin(),
        )
        sys.stdout.write(f"prepared {prepared['pages']} pages in {args.output}\n")
    elif args.command == "predict":
        _, pages = load_prepared(args.prepared)
        status = write_predictions(args.extractions, pages, args.output, args.framework)
        sys.stdout.write(json.dumps(status, indent=2) + "\n")
    else:
        require_private(args.work)
        if args.command == "evaluate":
            prepared, _ = load_prepared(args.prepared)
            check_environment(args.python, args.checkout, prepared["evaluator_revision"])
            status = json.loads((args.predictions / "predictions.json").read_text(encoding="utf-8"))
            for framework, entry in status.items():
                evaluate_framework(framework, args.prepared, args.predictions / entry["directory"], args.work, args)
        sys.stdout.write(f"wrote {import_all(args.prepared, args.predictions, args.work)}\n")


if __name__ == "__main__":
    main()

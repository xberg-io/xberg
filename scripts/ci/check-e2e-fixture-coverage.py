#!/usr/bin/env python3
"""Inventory authored Alef E2E calls and fixture assertions.

The call recipes define the function inventory for this gate. Generated coverage and
execution have their own checks. Report existing gaps by default. Use --strict to
require every supported function to have a fixture and every runnable fixture
to declare a behavior assertion. Call recipe gaps are also reported by name.
"""

from __future__ import annotations

import argparse
import json
import sys
import tomllib
from pathlib import Path
from typing import TYPE_CHECKING

import bindings_surface

if TYPE_CHECKING:
    from collections.abc import Iterable

REPO_ROOT = Path(__file__).resolve().parents[2]
BACKEND_LANGUAGE = {
    "brew": "homebrew",
    "extendr": "r",
    "ffi": "c",
    "magnus": "ruby",
    "napi": "node",
    "pyo3": "python",
    "rustler": "elixir",
}


def language_names(targets: Iterable[str]) -> set[str]:
    return {BACKEND_LANGUAGE.get(target, target) for target in targets}


def supported_languages(crate: dict, call: dict, languages: set[str]) -> set[str]:
    """Apply the validated binding exclusions and the configured call profile."""
    function = call["function"]
    bridges = {
        bridge[key]: (key, language_names(bridge.get("exclude_languages", [])))
        for bridge in crate.get("trait_bridges", [])
        for key in ("register_fn", "unregister_fn", "clear_fn")
        if key in bridge
    }
    bridge = bridges.get(function)
    shared = set(crate["exclude"].get("functions", []))
    selected = set()
    skipped = language_names(call.get("skip_languages", [])) | language_names(call.get("unsupported_in", {}))
    bridge_key, bridge_exclusions = bridge or ("", set())
    for language in languages - skipped - bridge_exclusions:
        if bridge_key == "register_fn" and f"{language}:callbacks" in bridge_exclusions:
            continue
        excluded = function in shared or function in crate.get(language, {}).get("exclude_functions", [])
        if not excluded or (bridge and function not in shared):
            selected.add(language)
    return selected


def applying_to(languages: set[str], skip: dict | bool) -> set[str]:
    if isinstance(skip, bool):
        return set() if skip else languages
    if not skip["reason"].strip():
        msg = "fixture or assertion skip has no reason"
        raise ValueError(msg)
    skipped = set(skip.get("languages", []))
    return languages - skipped if skipped else set()


def has_behavior(assertion: dict, languages: set[str]) -> bool:
    kind = assertion["type"]
    if kind == "not_error" or not applying_to(languages, assertion.get("skip", False)):
        return False
    return not (kind in {"count_min", "min_length"} and assertion.get("value", 0) <= 0)


def audit(root: Path) -> dict:
    config = tomllib.loads((root / "alef.toml").read_text(encoding="utf-8"))
    ledger = tomllib.loads((root / "scripts/ci/bindings-exclusions.toml").read_text(encoding="utf-8"))
    problems = bindings_surface.check(config, ledger)
    if problems:
        raise ValueError("\n".join(problems))

    (crate,) = (crate for crate in config["crates"] if crate["name"] == "xberg")
    e2e = crate["e2e"]
    # Homebrew exercises CLI installation rather than the library call recipes.
    languages = set(e2e["languages"]) - {"homebrew"}
    calls = e2e["calls"]
    eligible = {call: supported_languages(crate, recipe, languages) for call, recipe in calls.items()}
    enabled_calls = {call for call, targets in eligible.items() if targets}
    supported_functions = {calls[call]["function"] for call in enabled_calls}
    if not languages or not supported_functions:
        msg = "fixture audit has no supported library call inventory"
        raise ValueError(msg)

    fixture_dir = root / e2e["fixtures"]
    seen: set[str] = set()
    covered_calls: set[str] = set()
    no_behavior: list[str] = []
    excluded: list[str] = []
    for path in sorted(fixture_dir.rglob("*.json")):
        if path.name == "schema.json" or path.name.endswith(".schema.json"):
            continue
        data = json.loads(path.read_text(encoding="utf-8"))
        fixtures = data if isinstance(data, list) else [data]
        for fixture in fixtures:
            fixture_id, call = fixture["id"], fixture["call"]
            if fixture_id in seen:
                msg = f"{path.relative_to(root)}: duplicate fixture ID {fixture_id}"
                raise ValueError(msg)
            seen.add(fixture_id)
            if call not in eligible:
                msg = f"{fixture_id}: unknown Alef call {call}"
                raise ValueError(msg)
            active = applying_to(eligible[call], fixture.get("skip", False))
            if not active:
                excluded.append(fixture_id)
                continue
            covered_calls.add(call)
            if not any(has_behavior(assertion, active) for assertion in fixture.get("assertions", [])):
                no_behavior.append(fixture_id)

    if not seen or not covered_calls:
        msg = "fixture audit found no runnable declarations"
        raise ValueError(msg)

    covered_functions = {calls[call]["function"] for call in covered_calls}
    return {
        "fixtures": len(seen),
        "runnable_behavior_fixtures": len(seen) - len(excluded) - len(no_behavior),
        "fixtures_without_behavior": sorted(no_behavior),
        "excluded_fixtures": sorted(excluded),
        "supported_call_recipes": len(enabled_calls),
        "covered_call_recipes": len(covered_calls),
        "uncovered_call_recipes": sorted(enabled_calls - covered_calls),
        "supported_functions": len(supported_functions),
        "covered_functions": len(covered_functions),
        "uncovered_functions": sorted(supported_functions - covered_functions),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=REPO_ROOT)
    parser.add_argument("--strict", action="store_true", help="fail when the report has coverage gaps")
    args = parser.parse_args()
    try:
        report = audit(args.root)
    except (OSError, KeyError, TypeError, ValueError) as error:
        print(f"Fixture inventory failed: {error}", file=sys.stderr)
        return 2
    print(json.dumps(report, indent=2, sort_keys=True))
    gaps = report["fixtures_without_behavior"] or report["uncovered_functions"]
    return int(bool(args.strict and gaps))


if __name__ == "__main__":
    sys.exit(main())

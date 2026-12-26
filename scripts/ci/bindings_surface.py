#!/usr/bin/env python3
"""Guard the per-language binding surface declared in `alef.toml`.

Two rules:

* Go, Java, C# and Zig link the C library built from `[crates.ffi].features`, and alef filters
  their glue by each language's own literal `features` list, so the lists must name the same set.
* Every exclusion in a `[crates.<language>]` table, and every trait bridge's `exclude_languages`,
  is listed with a reason in `bindings-exclusions.toml`. A name that `[crates.exclude]` already
  covers, or that every binding language excludes, belongs there alone.

Exit codes: 0 = holds, 1 = violated, 2 = unreadable input.
"""

from __future__ import annotations

import sys
import tomllib
from pathlib import Path

CONFIG = Path("alef.toml")
ALLOWLIST = Path(__file__).with_name("bindings-exclusions.toml")

FFI_HOSTS = ("go", "java", "csharp", "zig")
GLOBAL_KEYS = {"exclude_functions": "functions", "exclude_types": "types"}
# The JNI crate is the native half of `kotlin_android` and declares no exclusions of its own. ~keep
NO_OWN_SURFACE = frozenset({"jni"})

Exclusion = tuple[str, str, str]


def exclusions(crate: dict) -> set[Exclusion]:
    """Return `(language, key, name)` for every exclusion of a language table or trait bridge."""
    bridges = {
        (language, "trait_bridges", bridge["trait_name"])
        for bridge in crate.get("trait_bridges", [])
        for language in bridge.get("exclude_languages", [])
    }
    return bridges | {
        (language, key, name)
        for language, table in crate.items()
        if language != "exclude" and isinstance(table, dict)
        for key, names in table.items()
        if key.startswith(("exclude_", "excluded_"))
        for name in names
    }


def feature_problems(crate: dict) -> list[str]:
    expected = set(crate["ffi"]["features"])
    problems = []
    for language in FFI_HOSTS:
        actual = set(crate[language]["features"])
        for label, names in (("lacks", expected - actual), ("adds", actual - expected)):
            if names:
                problems.append(f"[crates.{language}].features {label} {', '.join(sorted(names))}")
    return problems


def redundancy_problems(crate: dict, declared: set[Exclusion], languages: list[str]) -> list[str]:
    problems = []
    shared = crate.get("exclude", {})
    for language, key, name in sorted(declared):
        if name in shared.get(GLOBAL_KEYS.get(key, ""), []):
            problems.append(f"[crates.{language}].{key}: {name} is already in [crates.exclude]")
    lists = [
        set(crate.get(language, {}).get("exclude_functions", []))
        for language in languages
        if language not in NO_OWN_SURFACE
    ]
    for name in sorted(set.intersection(*lists)):
        problems.append(f"every binding language excludes {name}: move it to [crates.exclude].functions")
    return problems


def allowed(entries: list[dict]) -> tuple[set[Exclusion], list[str]]:
    listed: set[Exclusion] = set()
    problems = []
    for entry in entries:
        for language in entry["languages"]:
            for name in entry["names"]:
                item = (language, entry["key"], name)
                if not entry.get("reason", "").strip():
                    problems.append(f"allowlist: {'.'.join(item)} has no reason")
                if item in listed:
                    problems.append(f"allowlist: {'.'.join(item)} is listed twice")
                listed.add(item)
    return listed, problems


def check(config: dict, allowlist: dict) -> list[str]:
    listed, problems = allowed(allowlist.get("allow", []))
    declared: set[Exclusion] = set()
    for crate in config["crates"]:
        found = exclusions(crate)
        declared |= found
        languages = crate.get("languages") or config["workspace"]["languages"]
        problems += feature_problems(crate) + redundancy_problems(crate, found, languages)
    problems += [f"unreviewed exclusion [crates.{lang}].{key}: {name}" for lang, key, name in sorted(declared - listed)]
    problems += [f"stale allowlist entry {lang}.{key}: {name}" for lang, key, name in sorted(listed - declared)]
    return problems


def main(argv: list[str]) -> int:
    config_path = Path(argv[1]) if len(argv) > 1 else CONFIG
    try:
        config = tomllib.loads(config_path.read_text(encoding="utf-8"))
        allowlist = tomllib.loads(ALLOWLIST.read_text(encoding="utf-8"))
        problems = check(config, allowlist)
    except (OSError, KeyError, tomllib.TOMLDecodeError) as error:
        print(f"FAIL: {error!r}", file=sys.stderr)
        return 2
    for problem in problems:
        print(f"FAIL: {problem}", file=sys.stderr)
    if problems:
        return 1
    reviewed = len(allowed(allowlist["allow"])[0])
    print(f"OK: {', '.join(FFI_HOSTS)} features match ffi; {reviewed} reviewed exclusion(s).")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

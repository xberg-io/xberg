#!/usr/bin/env python3
"""Guard the per-language binding surface declared in `alef.toml`.

Rules:

* Go, Java, C# and Zig link the C library built from `[crates.ffi].features`, and alef filters
  their glue by each language's own literal `features` list, so the lists must name the same set.
* Every exclusion in a `[crates.<language>]` table, and every trait bridge's `exclude_languages`,
  is listed with a reason in `bindings-exclusions.toml`. A name that `[crates.exclude]` already
  covers belongs there alone. A function excluded in every binding also belongs there unless
  a single reviewed row keeps it in the Rust reference with `keep_in_rust_reference = true`.
* The generated Dart bridge can only name features declared by its own Cargo manifest.

Exit codes: 0 = holds, 1 = violated, 2 = unreadable input.
"""

from __future__ import annotations

import re
import sys
import tomllib
from pathlib import Path

CONFIG = Path("alef.toml")
ALLOWLIST = Path(__file__).with_name("bindings-exclusions.toml")
DART_MANIFEST = Path("packages/dart/rust/Cargo.toml")
DART_BRIDGE = Path("packages/dart/rust/src/frb_generated.rs")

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


def dart_feature_problems(manifest: dict, bridge: str) -> list[str]:
    """Check Rust bridge cfg feature names against the Dart crate's own features."""
    declared = set(manifest.get("features", {}))
    used = set()
    # Read balanced cfg attributes, including multiline and nested any/all/not.
    # String tokens are consumed whole so parentheses in them do not affect depth.
    token = re.compile(r'"(?:\\.|[^"\\])*"|[()]')
    feature = re.compile(r'\bfeature\s*=\s*"([^"]+)"')
    for start in re.finditer(r"^[ \t]*#\s*\[\s*cfg(?:_attr)?\s*\(", bridge, re.MULTILINE):
        depth = 1
        for match in token.finditer(bridge, start.end()):
            value = match.group()
            if value == "(":
                depth += 1
            elif value == ")":
                depth -= 1
                if depth == 0:
                    used.update(feature.findall(bridge[start.end() : match.start()]))
                    break
        else:
            raise ValueError("unclosed cfg attribute in Dart Rust bridge")
    return [f"Dart Rust bridge uses undeclared Cargo feature: {name}" for name in sorted(used - declared)]


def redundancy_problems(
    crate: dict, declared: set[Exclusion], languages: frozenset[str], rust_reference: set[str]
) -> list[str]:
    problems = []
    shared = crate.get("exclude", {})
    for language, key, name in sorted(declared):
        if name in shared.get(GLOBAL_KEYS.get(key, ""), []):
            problems.append(f"[crates.{language}].{key}: {name} is already in [crates.exclude]")
    lists = [set(crate.get(language, {}).get("exclude_functions", [])) for language in languages]
    universal = set.intersection(*lists) if lists else set()
    for name in sorted(universal - rust_reference):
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


def rust_reference_exclusions(
    entries: list[dict], language_groups: set[frozenset[str]]
) -> tuple[dict[frozenset[str], set[str]], list[str]]:
    """Accept an exception only when one reviewed function row covers a complete binding surface."""
    retained: dict[frozenset[str], set[str]] = {}
    problems = []
    for entry in entries:
        keep = entry.get("keep_in_rust_reference", False)
        if not isinstance(keep, bool):
            problems.append("allowlist: keep_in_rust_reference must be a boolean")
            continue
        if not keep:
            continue
        languages = frozenset(entry["languages"])
        if (
            entry["key"] != "exclude_functions"
            or not entry["names"]
            or not languages
            or len(languages) != len(entry["languages"])
            or languages not in language_groups
        ):
            problems.append(
                "allowlist: keep_in_rust_reference requires a nonempty exclude_functions row "
                "with exactly the binding languages that have their own surface"
            )
            continue
        if entry.get("reason", "").strip():
            retained.setdefault(languages, set()).update(entry["names"])
    return retained, problems


def check(config: dict, allowlist: dict) -> list[str]:
    entries = allowlist.get("allow", [])
    listed, problems = allowed(entries)
    crate_surfaces = [
        (crate, frozenset(crate.get("languages") or config["workspace"]["languages"]) - NO_OWN_SURFACE)
        for crate in config["crates"]
    ]
    retained, reference_problems = rust_reference_exclusions(entries, {languages for _, languages in crate_surfaces})
    problems += reference_problems
    declared: set[Exclusion] = set()
    for crate, languages in crate_surfaces:
        found = exclusions(crate)
        declared |= found
        problems += feature_problems(crate)
        problems += redundancy_problems(crate, found, languages, retained.get(languages, set()))
    problems += [f"unreviewed exclusion [crates.{lang}].{key}: {name}" for lang, key, name in sorted(declared - listed)]
    problems += [f"stale allowlist entry {lang}.{key}: {name}" for lang, key, name in sorted(listed - declared)]
    return problems


def main(argv: list[str]) -> int:
    config_path = Path(argv[1]) if len(argv) > 1 else CONFIG
    try:
        config = tomllib.loads(config_path.read_text(encoding="utf-8"))
        allowlist = tomllib.loads(ALLOWLIST.read_text(encoding="utf-8"))
        problems = check(config, allowlist)
        if any("dart" in crate for crate in config["crates"]):
            root = config_path.parent
            manifest = tomllib.loads((root / DART_MANIFEST).read_text(encoding="utf-8"))
            bridge = (root / DART_BRIDGE).read_text(encoding="utf-8")
            problems += dart_feature_problems(manifest, bridge)
    except (OSError, KeyError, ValueError) as error:
        print(f"FAIL: {error!r}", file=sys.stderr)
        return 2
    for problem in problems:
        print(f"FAIL: {problem}", file=sys.stderr)
    if problems:
        return 1
    reviewed = len(allowed(allowlist["allow"])[0])
    print(f"OK: {', '.join(FFI_HOSTS)} features match ffi; Dart guards checked; {reviewed} reviewed exclusion(s).")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

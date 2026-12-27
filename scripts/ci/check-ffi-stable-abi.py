#!/usr/bin/env python3
"""Compare the stable ABI declared in two Xberg cbindgen headers."""

from __future__ import annotations

import argparse
import re
import runpy
import sys
import tomllib
from dataclasses import dataclass
from pathlib import Path

# Reuse the repository's C declaration scanner, without running managed-binding parity.
PARITY = runpy.run_path(
    str(Path(__file__).with_name("check-ffi-declaration-parity.py"))
)
HEADER_FUNCTION = PARITY["_HEADER_FN"]
split_params = PARITY["split_params"]

IDENTIFIER = r"[a-zA-Z_]\w*"
QUALIFIER = r"(?:const|volatile|restrict)"
PRIMITIVE_WORD = r"(?:signed|unsigned|short|long|int|char|double)"
BASE_TYPE = rf"(?:(?:struct|enum)\s+{IDENTIFIER}|{PRIMITIVE_WORD}(?:\s+{PRIMITIVE_WORD})*|{IDENTIFIER})"
C_TYPE = re.compile(
    rf"(?:{QUALIFIER}\s+)*{BASE_TYPE}(?:\s*\*\s*(?:{QUALIFIER}\b\s*)?)*"
)
CALLBACK = re.compile(rf"(.+?)\(\s*\*\s*({IDENTIFIER})\s*\)\s*\(([^()]*)\)", re.DOTALL)
ABI_MACRO = re.compile(
    r"^\s*#\s*define\s+XBERG_ABI_VERSION\s+(\d+)[ \t]*$", re.MULTILINE
)
COMMENT = re.compile(r"/\*.*?\*/|//[^\n]*", re.DOTALL)
DIRECTIVE = re.compile(r"^[ \t]*#(?:\\\n|[^\n])*", re.MULTILINE)
ENUM_ALIAS = r"typedef\s+[^;{}]+\bXbergErrorCode\s*;"
ERROR_ALIASES = re.compile(
    rf"\s*(?:#if[^\n]*\n\s*{ENUM_ALIAS}\s*#else[^\n]*\n\s*{ENUM_ALIAS}\s*#endif[^\n]*|{ENUM_ALIAS})"
)


Signature = tuple[str, tuple[str, ...]]
Field = tuple[str, str, tuple[str, ...] | None]


@dataclass(frozen=True)
class StableABI:
    version: int
    functions: dict[str, Signature]
    internal_functions: dict[str, Signature]
    guards: dict[str, tuple[str, ...]]
    handle: str
    error_layout: str
    error_values: dict[str, int]
    vtables: dict[str, tuple[Field, ...]]


def tokens(source: str) -> str:
    """Canonical spelling of tokens, preserving identifiers, qualifiers and punctuation."""
    return " ".join(re.findall(r"\w+|[^\s]", source))


def c_type(source: str) -> str:
    if C_TYPE.fullmatch(source.strip()) is None:
        raise ValueError(f"unrecognized C type: {source.strip()}")
    return tokens(source)


def named_type(source: str) -> tuple[str, str]:
    match = re.fullmatch(rf"(.+?)(\b{IDENTIFIER})", source.strip(), re.DOTALL)
    if match is None:
        raise ValueError(f"unrecognized C declarator: {source.strip()}")
    return match[2], c_type(match[1])


def parameter_type(source: str) -> str:
    # Vtable destructors allow anonymous parameters, while public prototypes are named.
    if C_TYPE.fullmatch(source.strip()):
        return c_type(source)
    return named_type(source)[1]


def signature(return_type: str, arguments: str) -> Signature:
    if not arguments.strip():
        raise ValueError("C declaration must use void to specify zero parameters")
    return c_type(return_type), tuple(
        parameter_type(param) for param in split_params(arguments.strip())
    )


def one_match(pattern: str, source: str, name: str) -> re.Match[str]:
    matches = list(re.finditer(pattern, source, re.MULTILINE))
    if len(matches) != 1:
        raise ValueError(
            f"expected exactly one declaration for {name}, found {len(matches)}"
        )
    return matches[0]


def guarded_declarations(header: str):
    """Scan generated prototypes with their enclosing preprocessor branches.

    Compare normalized syntax conservatively. This does not evaluate arbitrary
    C expressions or prove differently spelled conditions equivalent.
    """
    directives = list(DIRECTIVE.finditer(header))
    masked = DIRECTIVE.sub(lambda match: re.sub(r"[^\n]", " ", match[0]), header)
    stack: list[list[str]] = []
    index = 0

    def advance(stop: int) -> None:
        nonlocal index
        while index < len(directives) and directives[index].start() < stop:
            directive = directives[index][0].replace("\\\n", " ").strip()
            match = re.match(r"#\s*(\w+)\b(.*)", directive, re.DOTALL)
            index += 1
            if match is None:
                continue
            kind, expression = match[1], tokens(match[2])
            if kind in ("if", "ifdef", "ifndef"):
                # The generated header's outer include guard is not an ABI condition.
                if not stack and kind == "ifndef" and expression == "XBERG_H":
                    stack.append([])
                else:
                    stack.append([f"{kind} {expression}"])
            elif kind in ("elif", "else"):
                if not stack:
                    raise ValueError(f"unmatched preprocessor directive: {kind}")
                stack[-1].append(f"{kind} {expression}".strip())
            elif kind == "endif":
                if not stack:
                    raise ValueError("unmatched preprocessor directive: endif")
                stack.pop()

    for match in HEADER_FUNCTION.finditer(masked):
        advance(match.start())
        yield match, tuple(" / ".join(frame) for frame in stack if frame)
    advance(len(header))
    if stack:
        raise ValueError("unterminated preprocessor conditional")


def error_codes(header: str) -> tuple[str, dict[str, int]]:
    enum = one_match(
        r"^enum\s+XbergErrorCode([^;{]*)\{([^{}]*)\}\s*;", header, "XbergErrorCode"
    )
    aliases = ERROR_ALIASES.match(header, enum.end())
    if aliases is None:
        raise ValueError("unrecognized XbergErrorCode typedef layout")
    values: dict[str, int] = {}
    for member in enum[2].strip().rstrip(",").split(","):
        match = re.fullmatch(rf"\s*({IDENTIFIER})\s*=\s*(-?\d+)\s*", member)
        if match is None or match[1] in values:
            raise ValueError(
                f"unrecognized or duplicate XbergErrorCode member: {member.strip()}"
            )
        values[match[1]] = int(match[2])
    return tokens(enum[1] + aliases[0]), values


def vtable_fields(header: str, name: str) -> tuple[Field, ...]:
    body = one_match(
        rf"^typedef\s+struct\s+{name}\s*\{{([^{{}}]*)\}}\s*{name}\s*;", header, name
    )[1]
    fields = []
    for field in body.strip().removesuffix(";").split(";"):
        callback = CALLBACK.fullmatch(field.strip())
        if callback is not None:
            result, params = signature(callback[1], callback[3])
            fields.append((callback[2], result, params))
        else:
            field_name, field_type = named_type(field)
            fields.append((field_name, field_type, None))
    if fields[0][0] != "struct_size" or len({field[0] for field in fields}) != len(
        fields
    ):
        raise ValueError(f"{name} must start with struct_size and have unique fields")
    return tuple(fields)


def read_abi(
    header_source: str, config: dict, *, allow_unversioned: bool = False
) -> StableABI | None:
    crates = config["crates"]
    # Xberg configures one [[crates]] entry for the xberg library.
    [crate] = [entry for entry in crates if entry["name"] == "xberg"]
    ffi = crate["ffi"]
    version = ffi.get("abi_version")
    stable = ffi.get("stable_exports")
    # Keep offsets and newlines for the preprocessor-context scanner.
    header = COMMENT.sub(lambda match: re.sub(r"[^\n]", " ", match[0]), header_source)
    versions = ABI_MACRO.findall(header)
    if allow_unversioned and version is None and stable is None and not versions:
        return None
    if type(version) is not int or version <= 0 or versions != [str(version)]:
        raise ValueError("expected one positive XBERG_ABI_VERSION matching alef.toml")
    if (
        not isinstance(stable, list)
        or not stable
        or any(
            not isinstance(name, str) or re.fullmatch(r"xberg_\w+", name) is None
            for name in stable
        )
    ):
        raise ValueError(
            "expected a nonempty stable_exports list of xberg_ function names"
        )
    if len(set(stable)) != len(stable):
        raise ValueError("duplicate symbols in stable_exports")
    functions: dict[str, Signature] = {}
    internal_functions: dict[str, Signature] = {}
    guards: dict[str, tuple[str, ...]] = {}
    for match, guard in guarded_declarations(header):
        result, name, arguments = match.groups()
        internal = result.lstrip().startswith("XBERG_INTERNAL")
        if name not in stable and not internal:
            continue
        if name in guards or (name in stable and internal):
            raise ValueError(
                f"duplicate or internal declaration for stable function {name}"
            )
        if internal:
            result = re.sub(r"^\s*XBERG_INTERNAL\b\s*", "", result)
            internal_functions[name] = signature(result, arguments)
        else:
            functions[name] = signature(result, arguments)
        guards[name] = guard
    missing = sorted(set(stable) - functions.keys())
    if missing:
        raise ValueError(f"missing stable declarations: {', '.join(missing)}")
    if functions.get("xberg_abi_version") != ("uint32_t", ()):
        raise ValueError("expected stable uint32_t xberg_abi_version(void)")
    handle = one_match(
        r"^typedef\s+([^;{}\n]+)\s+XbergHandle\s*;", header, "XbergHandle"
    )[1]
    error_layout, values = error_codes(header)
    # A stable plugin registration names its vtable in the C parameter type.
    names = {
        name
        for _, params in functions.values()
        for param in params
        for name in re.findall(r"\bstruct\s+(Xberg\w+VTable)\b", param)
    }
    vtables = {name: vtable_fields(header, name) for name in sorted(names)}
    return StableABI(
        version,
        functions,
        internal_functions,
        guards,
        c_type(handle),
        error_layout,
        values,
        vtables,
    )


def incompatible_changes(baseline: StableABI, current: StableABI) -> list[str]:
    if current.version < baseline.version:
        return [f"ABI version decreased from {baseline.version} to {current.version}"]
    if current.version > baseline.version:
        return []
    changes = [
        f"stable function removed or signature/guard changed: {name}"
        for name, old in sorted(baseline.functions.items())
        if current.functions.get(name) != old
        or current.guards.get(name) != baseline.guards[name]
    ]
    current_declarations = current.internal_functions | current.functions
    changes.extend(
        f"wrapper-internal function removed or signature/guard changed: {name}"
        for name, old in sorted(baseline.internal_functions.items())
        if current_declarations.get(name) != old
        or current.guards.get(name) != baseline.guards[name]
    )
    if current.handle != baseline.handle:
        changes.append("XbergHandle type changed")
    if current.error_layout != baseline.error_layout:
        changes.append("XbergErrorCode type or conditional layout changed")
    changes.extend(
        f"XbergErrorCode member removed or value changed: {name}"
        for name, old in sorted(baseline.error_values.items())
        if current.error_values.get(name) != old
    )
    for name, fields in baseline.vtables.items():
        updated = current.vtables.get(name, ())
        if updated[: len(fields)] != fields or any(
            field[2] is None for field in updated[len(fields) :]
        ):
            changes.append(f"{name} fields changed or callbacks were not appended")
    return changes


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline-header", type=Path, required=True)
    parser.add_argument("--baseline-config", type=Path, required=True)
    parser.add_argument("--current-header", type=Path, required=True)
    parser.add_argument("--current-config", type=Path, required=True)
    args = parser.parse_args()
    try:
        baseline = read_abi(
            args.baseline_header.read_text(),
            tomllib.loads(args.baseline_config.read_text()),
            allow_unversioned=True,
        )
        current = read_abi(
            args.current_header.read_text(),
            tomllib.loads(args.current_config.read_text()),
        )
        assert current is not None
    except (OSError, KeyError, TypeError, ValueError) as error:
        print(f"Cannot read stable C ABI: {error}", file=sys.stderr)
        return 2
    if baseline is None:
        print(
            f"Introduced stable C ABI {current.version} with {len(current.functions)} functions"
        )
        return 0
    changes = incompatible_changes(baseline, current)
    if changes:
        for change in changes:
            print(f"Stable C ABI: {change}", file=sys.stderr)
        print(
            f"Baseline ABI {baseline.version}, current ABI {current.version}",
            file=sys.stderr,
        )
        return 1
    print(f"Stable C ABI {current.version} checked against ABI {baseline.version}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

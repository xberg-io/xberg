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

RUST_ATTRIBUTE = re.compile(r"#\s*\[")
RUST_INNER_CFG = re.compile(r"#\s*!\s*\[\s*cfg(?:_attr)?\s*\(")
RUST_EXPORT_NAME = re.compile(
    r'#\[\s*(?:unsafe\s*\(\s*export_name\s*=\s*"([a-zA-Z_]\w*)"\s*\)|export_name\s*=\s*"([a-zA-Z_]\w*)")\s*\]'
)
RUST_RAW_STRING = re.compile(r'(?:br|cr|r)(#*)"')
RUST_CHAR = re.compile(r"'(?:\\(?:u\{[0-9a-fA-F_]+\}|x[0-9a-fA-F]{2}|.)|[^'\\\n])'")


def rust_source_masks(source: str) -> tuple[str, str]:
    """Mask comments, then also literals, preserving offsets and line breaks.

    The first view retains strings used by attributes and extern declarations.
    The second distinguishes actual Rust code from definitions quoted in text.
    """
    comments = list(source)
    code = list(source)

    def mask(start: int, end: int, *, comment: bool) -> None:
        for pos in range(start, end):
            if source[pos] not in "\r\n":
                code[pos] = " "
                if comment:
                    comments[pos] = " "

    pos = 0
    while pos < len(source):
        if source.startswith("//", pos):
            end = source.find("\n", pos + 2)
            end = len(source) if end < 0 else end
            mask(pos, end, comment=True)
            pos = end
        elif source.startswith("/*", pos):
            start = pos
            pos += 2
            depth = 1
            while pos < len(source) and depth:
                if source.startswith("/*", pos):
                    depth += 1
                    pos += 2
                elif source.startswith("*/", pos):
                    depth -= 1
                    pos += 2
                else:
                    pos += 1
            mask(start, pos, comment=True)
        elif source[pos] in "rbc" and (raw := RUST_RAW_STRING.match(source, pos)):
            close = '"' + raw[1]
            end = source.find(close, raw.end())
            end = len(source) if end < 0 else end + len(close)
            mask(pos, end, comment=False)
            pos = end
        elif source[pos] == '"':
            start = pos
            pos += 1
            while pos < len(source):
                if source[pos] == "\\":
                    pos = min(pos + 2, len(source))
                elif source[pos] == '"':
                    pos += 1
                    break
                else:
                    pos += 1
            mask(start, pos, comment=False)
        elif source[pos] == "'" and (char := RUST_CHAR.match(source, pos)):
            mask(pos, char.end(), comment=False)
            pos = char.end()
        else:
            pos += 1
    return "".join(comments), "".join(code)


def rust_at_root(code: str, offset: int) -> bool:
    """Whether an offset is outside every delimited Rust scope or token tree."""
    return all(
        code.count(opener, 0, offset) == code.count(closer, 0, offset)
        for opener, closer in ("{}", "()", "[]")
    )


def rust_outer_attributes(code: str) -> dict[int, int]:
    """Map each outer attribute's end to its start using the literal-masked view."""
    attributes = {}
    pos = 0
    while match := RUST_ATTRIBUTE.search(code, pos):
        depth = 1
        end = match.end()
        while end < len(code) and depth:
            if code[end] == "[":
                depth += 1
            elif code[end] == "]":
                depth -= 1
            end += 1
        if depth:
            raise ValueError("unterminated Rust attribute")
        attributes[end] = match.start()
        pos = end
    return attributes


Signature = tuple[str, tuple[str, ...]]
Field = tuple[str, str, tuple[str, ...] | None]


@dataclass(frozen=True)
class StableABI:
    version: int
    functions: dict[str, Signature]
    internal_functions: dict[str, Signature]
    excluded_functions: dict[str, Signature]
    guards: dict[str, tuple[str, ...]]
    handle: str
    error_layout: str
    error_values: dict[str, int]
    error_guards: tuple[tuple[str, ...], ...]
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


def excluded_exports(cbindgen: dict, source: str, additional: tuple[str, ...] = ()) -> dict[str, Signature]:
    """Read header-excluded C exports from their Rust definitions.

    The declaration parity checker also reads these definitions, but its width
    classes intentionally discard pointer qualifiers. ABI versioning compares
    the complete spelling, including pointer mutability. Reject declarations
    outside the simple exported-function form instead of silently skipping them.
    """
    excluded = cbindgen.get("export", {}).get("exclude", [])
    if not isinstance(excluded, list) or any(not isinstance(name, str) for name in excluded):
        raise ValueError("expected cbindgen export.exclude to be a list of names")
    names = {name for name in (*excluded, *additional) if re.fullmatch(r"xberg_\w+", name)}
    source, code = rust_source_masks(source)
    outer_attributes = rust_outer_attributes(code)
    declaration_source = list(source)
    for end, start in outer_attributes.items():
        declaration_source[start:end] = re.sub(r"[^\r\n]", " ", source[start:end])
    declaration_source = "".join(declaration_source)
    crate_cfg = any(rust_at_root(code, match.start()) for match in RUST_INNER_CFG.finditer(code))
    result: dict[str, Signature] = {}
    for name in sorted(names):
        declaration = re.compile(
            r"^[ \t]*"
            rf'(?P<pub>pub)\s+(?:unsafe\s+)?extern\s+"C"\s+fn\s+{re.escape(name)}\s*'
            r"\((?P<args>[^()]*)\)\s*(?:->\s*(?P<ret>[^{]+?)\s*)?\{",
            re.MULTILINE,
        )
        matches = [match for match in declaration.finditer(declaration_source) if code.startswith("pub", match.start("pub"))]
        if len(matches) > 1:
            raise ValueError(f"duplicate excluded Rust export: {name}")
        if not matches:
            # A removed export is compared as missing. A declaration using an
            # unsupported form must not be mistaken for a removed/new export.
            if re.search(rf"\bfn\s+{re.escape(name)}\b", code):
                raise ValueError(f"unrecognized excluded Rust export: {name}")
            continue
        match = matches[0]
        # Module and other enclosing scopes can carry cfg attributes. Their
        # availability is not represented by the function's own attributes.
        pub = match.start("pub")
        if not rust_at_root(code, pub):
            raise ValueError(f"nested excluded Rust export is unsupported: {name}")
        attributes = []
        cursor = pub
        while True:
            while cursor and source[cursor - 1].isspace():
                cursor -= 1
            start = outer_attributes.get(cursor)
            if start is None:
                break
            attr = re.sub(r"^#\s*\[", "#[", source[start:cursor])
            attributes.append(attr)
            cursor = start
        attributes.reverse()
        export_names = []
        for attr in attributes:
            explicit = RUST_EXPORT_NAME.fullmatch(attr)
            if explicit:
                export_names.append(explicit[1] or explicit[2])
            elif re.match(r"#\[\s*(?:unsafe\s*\(\s*)?export_name\b", attr):
                raise ValueError(f"unrecognized excluded Rust export name: {name}")
            elif re.match(r"#\[\s*cfg_attr\s*\(", attr) and re.search(r"\b(?:export_name|no_mangle)\b", attr):
                # Conditional symbol naming requires evaluating the target cfg.
                # Refuse to silently assume either spelling is always exported.
                raise ValueError(f"conditional excluded Rust export name: {name}")
        if len(export_names) > 1:
            raise ValueError(f"duplicate excluded Rust export name: {name}")
        no_mangle = any(
            re.fullmatch(r"#\[\s*(?:unsafe\s*\(\s*no_mangle\s*\)|no_mangle)\s*\]", attr) for attr in attributes
        )
        if not no_mangle and not export_names:
            continue
        if crate_cfg:
            raise ValueError(f"crate-level conditional excluded Rust export is unsupported: {name}")
        exported_name = export_names[0] if export_names else name
        if exported_name in result:
            raise ValueError(f"duplicate excluded Rust export: {exported_name}")
        # Attributes in the argument list were masked for declaration matching.
        # Conditional parameters change the ABI and cannot be discarded.
        args_start, args_end = match.span("args")
        if any(
            args_start <= start < end <= args_end
            and re.match(r"#\s*\[\s*cfg(?:_attr)?\s*\(", code[start:end])
            for end, start in outer_attributes.items()
        ):
            raise ValueError(f"conditional excluded Rust parameter is unsupported: {name}")
        params = []
        for param in match["args"].split(","):
            if not param.strip():
                continue
            if ":" not in param:
                raise ValueError(f"unrecognized excluded Rust parameter: {name}")
            _, ty = param.split(":", 1)
            if not ty.strip():
                raise ValueError(f"unrecognized excluded Rust parameter type: {name}")
            params.append(tokens(ty))
        # Conditional compilation attributes affect availability of the symbol.
        guards = [tokens(attr) for attr in attributes if re.match(r"#\[\s*cfg(?:_attr)?\s*\(", attr)]
        result[exported_name] = (tokens(match["ret"] or "()"), tuple(params + guards))
    return result


def one_match(pattern: str, source: str, name: str) -> re.Match[str]:
    matches = list(re.finditer(pattern, source, re.MULTILINE))
    if len(matches) != 1:
        raise ValueError(
            f"expected exactly one declaration for {name}, found {len(matches)}"
        )
    return matches[0]


def guarded_declarations(header: str, pattern=HEADER_FUNCTION):
    """Scan declarations with their enclosing preprocessor branches.

    Compare normalized syntax conservatively. This does not evaluate arbitrary
    C expressions or prove differently spelled conditions equivalent.
    """
    directives = list(DIRECTIVE.finditer(header))
    masked = DIRECTIVE.sub(lambda match: re.sub(r"[^\n]", " ", match[0]), header)
    stack: list[list[str]] = []
    definitions: dict[str, list[str]] = {}
    index = 0

    def branch(kind: str, expression: str) -> str:
        # Keep relevant definition history at the point where this branch is
        # evaluated, including names used by macro replacements and their guards.
        pending = set(re.findall(IDENTIFIER, expression))
        seen = set()
        referenced = {}
        while pending:
            name = pending.pop()
            if name in seen:
                continue
            seen.add(name)
            if history := definitions.get(name):
                referenced[name] = history
                for definition in history:
                    pending.update(re.findall(IDENTIFIER, definition))
        provenance = "; ".join(
            f"{name}: {' / '.join(history)}" for name, history in sorted(referenced.items())
        )
        condition = f"{kind} {expression}".strip()
        return f"{condition} [{provenance}]" if provenance else condition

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
                    stack.append([branch(kind, expression)])
            elif kind in ("elif", "else"):
                if not stack:
                    raise ValueError(f"unmatched preprocessor directive: {kind}")
                stack[-1].append(branch(kind, expression))
            elif kind == "endif":
                if not stack:
                    raise ValueError("unmatched preprocessor directive: endif")
                stack.pop()
            elif kind in ("define", "undef"):
                macro = re.match(rf"\s*({IDENTIFIER})(.*)", match[2], re.DOTALL)
                if macro:
                    name, replacement = macro.groups()
                    if kind == "define" and replacement.startswith("("):
                        kind = "define-function"
                    context = " / ".join(part for frame in stack for part in frame)
                    definitions.setdefault(name, []).append(f"{kind} {tokens(replacement)} @ {context}")

    for match in pattern.finditer(masked):
        advance(match.start())
        yield match, tuple(" / ".join(frame) for frame in stack if frame)
    advance(len(header))
    if stack:
        raise ValueError("unterminated preprocessor conditional")


def error_codes(
    header: str,
) -> tuple[str, dict[str, int], tuple[tuple[str, ...], ...]]:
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
    pattern = re.compile(
        rf"^enum\s+XbergErrorCode[^;{{}}]*\{{[^{{}}]*\}}\s*;|\b{ENUM_ALIAS}",
        re.MULTILINE,
    )
    guards = tuple(guard for _, guard in guarded_declarations(header, pattern))
    return tokens(enum[1] + aliases[0]), values, guards


def vtable_fields(header: str, name: str) -> tuple[tuple[Field, ...], tuple[str, ...]]:
    pattern = re.compile(
        rf"^typedef\s+struct\s+{name}\s*\{{([^{{}}]*)\}}\s*{name}\s*;", re.MULTILINE
    )
    matches = list(guarded_declarations(header, pattern))
    if len(matches) != 1:
        raise ValueError(f"expected exactly one declaration for {name}, found {len(matches)}")
    match, guard = matches[0]
    # The scanner masks directives. Parse the original body so conditional
    # fields cannot be mistaken for an unconditional layout.
    body = header[match.start(1) : match.end(1)]
    if DIRECTIVE.search(body):
        raise ValueError(f"conditional {name} fields are unsupported")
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
    return tuple(fields), guard


def read_abi(
    header_source: str,
    config: dict,
    *,
    allow_unversioned: bool = False,
    cbindgen: dict | None = None,
    rust_source: str | None = None,
    additional_excluded: tuple[str, ...] = (),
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
    if (cbindgen is None) != (rust_source is None):
        raise ValueError("cbindgen configuration and Rust source must be supplied together")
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
        if DIRECTIVE.search(header, match.start(), match.end()):
            raise ValueError(f"preprocessor directive inside function prototype: {name}")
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
    handle_pattern = re.compile(r"^typedef\s+([^;{}\n]+)\s+XbergHandle\s*;", re.MULTILINE)
    handles = list(guarded_declarations(header, handle_pattern))
    if len(handles) != 1:
        raise ValueError(f"expected exactly one declaration for XbergHandle, found {len(handles)}")
    handle, guards["XbergHandle"] = handles[0]
    error_layout, values, error_guards = error_codes(header)
    # A stable plugin registration names its vtable in the C parameter type.
    names = {
        name
        for _, params in functions.values()
        for param in params
        for name in re.findall(r"\bstruct\s+(Xberg\w+VTable)\b", param)
    }
    vtables = {}
    for name in sorted(names):
        vtables[name], guards[name] = vtable_fields(header, name)
    return StableABI(
        version,
        functions,
        internal_functions,
        excluded_exports(cbindgen, rust_source, additional_excluded)
        if cbindgen is not None and rust_source is not None
        else {},
        guards,
        c_type(handle[1]),
        error_layout,
        values,
        error_guards,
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
    changes.extend(
        f"header-excluded function removed or signature/guard changed: {name}"
        for name, old in sorted(baseline.excluded_functions.items())
        if current.excluded_functions.get(name) != old
    )
    if current.handle != baseline.handle:
        changes.append("XbergHandle type changed")
    if current.guards["XbergHandle"] != baseline.guards["XbergHandle"]:
        changes.append("XbergHandle availability changed")
    if current.error_guards != baseline.error_guards:
        changes.append("XbergErrorCode availability changed")
    if current.error_layout != baseline.error_layout:
        changes.append("XbergErrorCode type or conditional layout changed")
    changes.extend(
        f"XbergErrorCode member removed or value changed: {name}"
        for name, old in sorted(baseline.error_values.items())
        if current.error_values.get(name) != old
    )
    for name, fields in baseline.vtables.items():
        updated = current.vtables.get(name, ())
        if current.guards.get(name) != baseline.guards[name]:
            changes.append(f"{name} availability changed")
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
    parser.add_argument("--baseline-cbindgen", type=Path, required=True)
    parser.add_argument("--baseline-rust", type=Path, required=True)
    parser.add_argument("--current-cbindgen", type=Path, required=True)
    parser.add_argument("--current-rust", type=Path, required=True)
    args = parser.parse_args()
    try:
        baseline = read_abi(
            args.baseline_header.read_text(),
            tomllib.loads(args.baseline_config.read_text()),
            allow_unversioned=True,
            cbindgen=tomllib.loads(args.baseline_cbindgen.read_text()),
            rust_source=args.baseline_rust.read_text(),
        )
        current = read_abi(
            args.current_header.read_text(),
            tomllib.loads(args.current_config.read_text()),
            cbindgen=tomllib.loads(args.current_cbindgen.read_text()),
            rust_source=args.current_rust.read_text(),
            additional_excluded=tuple(baseline.excluded_functions) if baseline else (),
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

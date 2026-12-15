#!/usr/bin/env python3
"""Choose the test documents that a push can change. Standard library only.

  corpus-reach.py select --repo R (--changed-z FILE | --changed FILE) [--reference DIR] [--base-rev REV]
                         [--out FILE] [--include-out FILE]
  corpus-reach.py check-map --repo R

`select` reads the changed paths and prints `SELECT full`, `SELECT none` or `SELECT some <n>`. `--changed-z` takes
the paths split by NUL, as `git diff -z --name-only` writes them: NUL is the one byte that no path holds, so every
path arrives whole. `--changed` takes a list written by hand, one path for each line. A path that is not UTF-8
gives `full`.
`full` means every document, `none` means no check and no build. With `some` it also prints one `DOC <path>` line for
each document to check, writes the paths to `--out` and the same paths as glob patterns to `--include-out`.

The reference is the word lists of the newest reference run (see corpus-baseline.py). It records the MIME type
that the CLI detected for each document, so the choice follows the content, never the file extension. A reference
with no `mime` cell, written before that cell existed, gives `full`. No reference gives `none` for an extractor
change, because the check would compare nothing, and `full` for a path that any format can reach. When the
ledger of intended losses is among the changed paths, `select` reads it with the parser of corpus-baseline.py:
a malformed line ends the command with an error and no verdict.

The reference documents were read with the extractors of the revision where the changed paths start. With
`--base-rev` the reach joins the MIME types that the extractors list at that revision to the types they list now, so a
format that a push removes from a list after that revision still selects its documents. A revision whose sources git
cannot read gives `full`. Without `--base-rev` the reach comes from the checkout alone. The job passes the reference
commit. When a reference exists and the history lacks its commit, the job runs the full check and does not call
`select`: no range says which documents the push reached since that commit.

The map `corpus-baseline/reach.json` holds the decisions that no source file states. The MIME types of an extractor
come from its own `supported_mime_types`, never from the map. `check-map` fails when an extractor has no entry in the
map, an entry has no extractor, or a MIME type name cannot be resolved. A path that no rule names reaches every format.
"""

from __future__ import annotations

import argparse
import fnmatch
import importlib.util
import json
import re
import subprocess
import sys
import tempfile
from collections import defaultdict
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from types import ModuleType

HERE = Path(__file__).resolve().parent
MAP = "scripts/ci/corpus-baseline/reach.json"
EXTRACTORS = "crates/xberg/src/extractors"
MIME_TABLE = "crates/xberg/src/core/mime.rs"
CLI_CRATE = "xberg-cli"
CONST_STR = re.compile(r"const\s+([A-Z][A-Z0-9_]*)\s*:\s*&(?:'static\s+)?str\s*=\s*\"([^\"]*)\"")
CONST_LIST = re.compile(
    r"const\s+([A-Z][A-Z0-9_]*)\s*:\s*&(?:'static\s+)?\[&(?:'static\s+)?str\]\s*=\s*&\[(.*?)\];", re.DOTALL
)
GLOB_MARKS = re.compile(r"([\\*?\[\]])")


def baseline() -> ModuleType:
    """The word check itself: one reader of the manifest, so no second copy of its format exists here."""
    spec = importlib.util.spec_from_file_location("corpus_baseline", HERE / "corpus-baseline.py")
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def is_test_file(p: Path) -> bool:
    return p.name == "tests.rs" or p.name.endswith("_tests.rs") or "tests" in p.parts or "test_support" in p.name


def top_of(repo: Path, p: Path) -> str:
    """The extractor module of a source file: its folder, or its own name for a file with no folder."""
    return p.relative_to(repo / EXTRACTORS).parts[0].removesuffix(".rs")


def source_files(repo: Path) -> list[Path]:
    return sorted(p for p in (repo / EXTRACTORS).rglob("*.rs") if not is_test_file(p))


def consts_of(files: list[Path]) -> dict[str, list[str]]:
    """The `const NAME: &str` and `const NAME: &[&str]` strings of the sources: the names of the MIME types."""
    table: dict[str, list[str]] = {}
    for p in files:
        text = p.read_text(errors="replace")
        for m in CONST_STR.finditer(text):
            table[m[1]] = [m[2]]
        for m in CONST_LIST.finditer(text):
            table[m[1]] = re.findall(r'"([^"]*)"', m[2])
    return table


def body_of(text: str, start: int) -> str:
    """The braces after `start`, with the braces inside them."""
    depth, first = 0, text.index("{", start)
    for j in range(first, len(text)):
        depth += text[j] == "{"
        depth -= text[j] == "}"
        if depth == 0:
            return text[first : j + 1]
    return text[first:]


def mimes_by_extractor(repo: Path) -> tuple[dict[str, set[str]], list[str]]:
    """{extractor module: the MIME types its `supported_mime_types` lists}, and the names that no constant resolves."""
    files = source_files(repo)
    table = consts_of([repo / MIME_TABLE, *files])
    mimes: dict[str, set[str]] = defaultdict(set)
    unresolved: list[str] = []
    for p in files:
        text = p.read_text(errors="replace")
        for m in re.finditer(r"fn supported_mime_types\(&self\)[^{]*", text):
            body = body_of(text, m.end() - 1)
            found = set(re.findall(r'"([^"]+/[^"]*)"', body))
            for name in re.findall(r"\b([A-Z][A-Z0-9_]{2,})\b", body):
                if name in table:
                    found |= set(table[name])
                else:
                    unresolved.append(f"{p.relative_to(repo)}: {name}")
            mimes[top_of(repo, p)] |= found
    return mimes, unresolved


def strip_comments(text: str) -> str:
    text = re.sub(r"/\*.*?\*/", "", text, flags=re.DOTALL)
    return re.sub(r"(?<!:)//[^\n]*", "", text)


SUPER_PATH = re.compile(r"\b((?:super::)+)(?:\{([^}]*)\}|(\w+))")


def super_hits(repo: Path, p: Path, text: str) -> set[str]:
    """The extractor modules that a file names with `super::`.

    The `super::` chain reaches a sibling extractor only when it climbs out of the file's own top module, that is, when
    its length equals the depth of the file's module path inside the extractors folder.
    """
    parts = list(p.relative_to(repo / EXTRACTORS).parts)
    name = parts.pop().removesuffix(".rs")
    module = parts if name == "mod" else [*parts, name]
    hits: set[str] = set()
    for m in SUPER_PATH.finditer(text):
        if len(module) == m[1].count("super::"):
            items = m[2].split(",") if m[2] is not None else [m[3]]
            hits |= {i.strip().split("::")[0] for i in items if i.strip()}
    return hits


def import_edges(repo: Path, tops: set[str]) -> dict[str, set[str]]:
    """{module B: the modules A that name B in code}: a change of B can change the output of A.

    A name is `extractors::B`, `super::B` that climbs out of the file's own module, or a type that the
    folder's `mod.rs` re-exports from B. Comments are stripped first, because a name in a comment is no call:
    with the comments kept, the doc comment of one helper names the pdf extractor and a pdf change reaches
    nearly every document. The scan reads names, not types, so it can only select too much.
    """
    modrs = (repo / EXTRACTORS / "mod.rs").read_text(encoding="utf-8")
    names: dict[str, str] = {}
    for m in re.finditer(r"pub use (\w+)::(?:\{([^}]*)\}|(\w+))\s*;", modrs):
        for n in re.split(r"[,\s]+", (m[2] or m[3] or "").strip()):
            if n:
                names[n.split("::")[-1]] = m[1]
    edges: dict[str, set[str]] = defaultdict(set)
    for p in source_files(repo):
        a = top_of(repo, p)
        text = strip_comments(p.read_text(errors="replace"))
        hits = set(re.findall(r"extractors::(\w+)", text))
        for m in re.finditer(r"extractors::\{([^}]*)\}", text):
            hits |= {x.strip().split("::")[0] for x in m.group(1).split(",") if x.strip()}
        hits |= super_hits(repo, p, text)
        hits |= {mod for n, mod in names.items() if re.search(rf"\b{n}\b", text)}
        for b in hits & tops:
            if b != a:
                edges[b].add(a)
    return edges


def closure(top: str, edges: dict[str, set[str]]) -> set[str]:
    """`top` and every module that names it, directly or through another module."""
    seen, todo = {top}, [top]
    while todo:
        for a in edges.get(todo.pop(), ()):
            if a not in seen:
                seen.add(a)
                todo.append(a)
    return seen


def outside_crates(repo: Path) -> list[str]:
    """The folders of the workspace crates that the CLI does not depend on: they cannot change its output."""
    done = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1", "--manifest-path", str(repo / "Cargo.toml")],
        capture_output=True,
        text=True,
        check=True,
    )
    pkgs = {p["name"]: p for p in json.loads(done.stdout)["packages"]}
    dirs = {Path(p["manifest_path"]).parent: n for n, p in pkgs.items()}
    seen: set[str] = set()
    todo = [CLI_CRATE]
    while todo:
        n = todo.pop()
        if n in seen:
            continue
        seen.add(n)
        for d in pkgs[n]["dependencies"]:
            if d.get("kind") != "dev" and d.get("path") and Path(d["path"]) in dirs:
                todo.append(dirs[Path(d["path"])])
    root = repo.resolve()
    folders = (
        Path(p["manifest_path"]).parent.relative_to(root).as_posix() + "/" for n, p in pkgs.items() if n not in seen
    )
    return sorted(folders)


def load_map(repo: Path) -> dict:
    return json.loads((repo / MAP).read_text(encoding="utf-8"))


def matches(pattern: str, path: str) -> bool:
    """A trailing slash names a folder and what it holds; any other pattern names one path or a folder of that name.

    A `*` stands for one path segment, never for several.
    """
    want = pattern.rstrip("/").split("/")
    parts = path.split("/")
    holds_something = pattern.endswith("/")
    if len(parts) < len(want) + int(holds_something):
        return False
    return all(fnmatch.fnmatchcase(part, pat) for part, pat in zip(parts, want, strict=False))


def classify(path: str, rules: dict, outside: list[str]) -> tuple[str, str]:
    """(kind, detail) of a changed path. The kind is all, none, mods or ledger.

    The longest matching rule wins. When two rules tie, the one that reaches more wins.
    """
    cands: list[tuple[int, int, str, str]] = []  # (length, rank, kind, detail); rank 0 reaches the most
    for pat in rules.get("everything", []):
        if matches(pat, path):
            cands.append((len(pat), 0, "all", pat))
    for pat in rules.get("nothing", []):
        if matches(pat, path):
            cands.append((len(pat), 2, "none", pat))
    for pat in outside:
        if matches(pat, path):
            cands.append((len(pat), 2, "none", pat + " (not a dependency of the CLI)"))
    for key in rules.get("extractors", {}):
        if path == key + ".rs" or path.startswith(key + "/"):
            cands.append((len(key) + 1, 1, "mods", key.rsplit("/", 1)[1]))
    if rules.get("ledger") == path:
        cands.append((len(path), 1, "ledger", path))
    if not cands:
        return "all", "no rule (an unmapped path reaches every format)"
    cands.sort(key=lambda c: (-c[0], c[1]))
    return cands[0][2], cands[0][3]


def read_reference(folder: Path | None) -> tuple[dict[str, str] | None, str]:
    """{document: detected MIME type} of the documents that read ok; or none and the reason."""
    if folder is None or not (folder / "manifest.tsv").exists():
        return None, "no reference"
    rows = baseline().load_manifest(folder)
    if any(r["mime"] is None for r in rows.values()):
        return None, "the reference has no mime cell"
    return {p: r["mime"] for p, r in rows.items() if r["status"] == "ok"}, ""


def ledger_docs(repo: Path, rules: dict) -> set[str]:
    """The documents that the ledger of intended losses names, read with the parser of the word check."""
    return {entry[0] for entry in baseline().read_ledger(repo / rules["ledger"])}


def mime_hit(mime: str, wanted: set[str]) -> bool:
    """A MIME type is wanted when it is listed, or when a listed `type/*` covers it."""
    return mime in wanted or any(w.endswith("/*") and mime.startswith(w[:-1]) for w in wanted)


def glob_literal(path: str) -> str:
    """The path as a glob pattern that matches that path only."""
    return GLOB_MARKS.sub(r"\\\1", path)


def export_revision(repo: Path, rev: str, dest: Path) -> bool:
    """Write the extractor sources and the MIME table of a revision under `dest`; false when git cannot read them."""
    archive = subprocess.run(
        ["git", "-C", str(repo), "archive", "--format=tar", rev, "--", EXTRACTORS, MIME_TABLE],
        capture_output=True,
        check=False,
    )
    if archive.returncode != 0:
        return False
    unpack = subprocess.run(["tar", "-x", "-C", str(dest)], input=archive.stdout, capture_output=True, check=False)
    return unpack.returncode == 0


def formats_in(repo: Path, rules: dict, mods: set[str]) -> set[str]:
    """The MIME types of the changed extractors, of the modules that name them and of the container formats."""
    mimes, _ = mimes_by_extractor(repo)
    edges = import_edges(repo, {top_of(repo, p) for p in source_files(repo)})
    reach: set[str] = set()
    for m in mods:
        reach |= closure(m, edges)
    if mods:  # a container reads its members with the whole registry, so any extractor change can change them
        reach |= set(rules.get("containers", []))
    return set().union(*(mimes.get(m, set()) for m in reach)) if reach else set()


def reached_formats(repo: Path, rules: dict, mods: set[str], earlier: Path | None = None) -> set[str]:
    """The formats of `formats_in` at the checkout, and at the earlier tree when one is given.

    The reference documents were read with the earlier sources. A format that the push removes from a list is in the
    earlier tree only, and its documents are the ones that can change, so the two sets join.
    """
    now = formats_in(repo, rules, mods)
    return now | formats_in(earlier, rules, mods) if earlier is not None else now


def changed_names(a: argparse.Namespace) -> list[bytes]:
    """The changed paths as bytes: split by NUL and by nothing else, or one for each line of a list written by hand."""
    if a.changed_z is not None:
        return [name for name in a.changed_z.read_bytes().split(b"\0") if name]
    return [line.strip() for line in a.changed.read_bytes().split(b"\n") if line.strip()]


def on_one_line(name: bytes) -> str:
    """The name as one printed line: a byte that is not UTF-8 and a character that does not print show as escapes."""
    text = name.decode("utf-8", "backslashreplace")
    return "".join(c if c.isprintable() else c.encode("unicode_escape").decode("ascii") for c in text)


def path_kinds(names: list[bytes], rules: dict, outside: list[str]) -> list[tuple[str, str, str]]:
    """(printed name, kind, detail) of each changed path. A name that is not UTF-8 reaches every format."""
    kinds = []
    for name in names:
        try:
            kind, detail = classify(name.decode("utf-8"), rules, outside)
        except UnicodeDecodeError:
            kind, detail = "all", "not UTF-8 (no rule can name this path, so it reaches every format)"
        kinds.append((on_one_line(name), kind, detail))
    return kinds


def cmd_select(a: argparse.Namespace) -> int:
    repo = a.repo
    rules = load_map(repo)
    kinds = path_kinds(changed_names(a), rules, outside_crates(repo))
    # each name prints on one line, so a name that holds a line end cannot print a line that reads as a verdict ~keep
    for p, kind, detail in kinds:
        print(f"PATH {p} -> {kind} {detail}")
    ledger = any(k == "ledger" for _, k, _ in kinds)
    # a malformed line of a changed ledger ends the command here, before any verdict ~keep
    named = ledger_docs(repo, rules) if ledger else set()
    if any(k == "all" for _, k, _ in kinds):
        print("SELECT full")
        return 0
    mods = {d for _, k, d in kinds if k == "mods"}
    if not mods and not ledger:
        print("SELECT none")
        return 0
    docs, why = read_reference(a.reference)
    if docs is None:
        print("SELECT none" if why == "no reference" else "SELECT full", f"({why})")
        return 0
    earlier: Path | None = None
    with tempfile.TemporaryDirectory() as folder:
        if mods and a.base_rev is not None:
            if not export_revision(repo, a.base_rev, Path(folder)):
                print(f"SELECT full (the extractor sources at {a.base_rev} cannot be read)")
                return 0
            earlier = Path(folder)
        wanted = reached_formats(repo, rules, mods, earlier)
    chosen = {d for d, mime in docs.items() if mime_hit(mime, wanted)}
    if ledger:
        chosen |= named & set(docs)
    if not chosen:
        print("SELECT none (no document reads as a reached format)")
        return 0
    print(f"SELECT some {len(chosen)}")
    for d in sorted(chosen):
        print(f"DOC {d}")
    if a.out:
        a.out.write_text("\n".join(sorted(chosen)) + "\n", encoding="utf-8")
    if a.include_out:
        a.include_out.write_text("\n".join(glob_literal(d) for d in sorted(chosen)) + "\n", encoding="utf-8")
    return 0


def check_problems(rules: dict, mimes: dict[str, set[str]], unresolved: list[str]) -> list[str]:
    problems = [f"UNRESOLVED supported_mime_types name {u}" for u in unresolved]
    keys = {k.rsplit("/", 1)[1]: k for k in rules.get("extractors", {})}
    for top in sorted(mimes):
        if top not in keys:
            problems.append(f"NOENTRY {EXTRACTORS}/{top} serves {sorted(mimes[top])[:3]} but the map has no entry")
        elif not mimes[top]:
            problems.append(f"NOMIME {top} lists no MIME type")
    for top, key in keys.items():
        if top not in mimes:
            problems.append(f"STALE {key} is in the map but no extractor source lists MIME types there")
        if rules["extractors"][key] != "own":
            problems.append(f"BADVALUE {key} must be own")
    problems += [f"BADCONTAINER {c} is no extractor" for c in rules.get("containers", []) if c not in mimes]
    return problems


def cmd_check_map(a: argparse.Namespace) -> int:
    rules = load_map(a.repo)
    mimes, unresolved = mimes_by_extractor(a.repo)
    problems = check_problems(rules, mimes, unresolved)
    print(f"CHECKED {len(mimes)} extractors, {len(rules.get('extractors', {}))} entries, {len(problems)} problems")
    print("\n".join(problems))
    return 1 if problems else 0


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    s = sub.add_parser("select")
    s.add_argument("--repo", type=Path, required=True)
    listed = s.add_mutually_exclusive_group(required=True)
    listed.add_argument("--changed-z", type=Path, help="a file with the changed paths split by NUL, as git -z writes")
    listed.add_argument("--changed", type=Path, help="a file written by hand with one changed path on each line")
    s.add_argument("--reference", type=Path, help="the lists of the newest reference run")
    s.add_argument("--base-rev", help="the revision that the changed paths start at; its MIME lists join the reach")
    s.add_argument("--out", type=Path, help="receives the selected paths")
    s.add_argument("--include-out", type=Path, help="receives the selected paths as glob patterns")
    c = sub.add_parser("check-map")
    c.add_argument("--repo", type=Path, required=True)
    a = ap.parse_args()
    sys.exit(cmd_select(a) if a.cmd == "select" else cmd_check_map(a))


if __name__ == "__main__":
    main()

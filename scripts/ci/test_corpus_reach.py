"""Exercise scripts/ci/corpus-reach.py on a small synthetic repository and on the real extractor sources."""

from __future__ import annotations

import argparse
import contextlib
import importlib.util
import io
import json
import shutil
import signal
import subprocess
import tempfile
import unittest
from pathlib import Path
from typing import TYPE_CHECKING
from unittest import mock

if TYPE_CHECKING:
    from collections.abc import Iterator

SCRIPT = Path(__file__).with_name("corpus-reach.py").resolve()
REPO = SCRIPT.parents[2]
EXTR = "crates/xberg/src/extractors"
LEDGER = "ledger.tsv"

spec = importlib.util.spec_from_file_location("corpus_reach", SCRIPT)
assert spec is not None and spec.loader is not None
reach = importlib.util.module_from_spec(spec)
spec.loader.exec_module(reach)


def mime_fn(*names: str) -> str:
    return f"impl X {{\n    fn supported_mime_types(&self) -> &[&str] {{\n        &[{', '.join(names)}]\n    }}\n}}\n"


SOURCES = {
    "mod.rs": "pub use alpha::AlphaExtractor;\npub use beta::BetaExtractor;\n",
    "alpha.rs": mime_fn('"text/alpha"'),
    # beta names alpha in code and takes its own MIME type from a constant
    "beta/mod.rs": 'use crate::extractors::alpha::AlphaExtractor;\nconst BETA_MIME: &str = "text/beta";\n'
    + mime_fn("BETA_MIME"),
    # gamma names beta in a comment only, and lists a wildcard
    "gamma.rs": "// see extractors::beta and BetaExtractor\n/* extractors::alpha */\n" + mime_fn('"image/*"'),
    # arch is a container: it reads its members with the whole registry
    "arch.rs": mime_fn('"application/zip"'),
    "beta/tests/t.rs": "use crate::extractors::gamma::GammaExtractor;\n",
    # chain names beta, and beta names alpha: a change of alpha reaches chain only through beta
    "chain.rs": "use crate::extractors::beta::BetaExtractor;\n" + mime_fn('"text/chain"'),
}
RULES = {
    "everything": ["tools/check/"],
    "nothing": ["docs/", "crates/*/tests/", "docs/keep/"],
    "ledger": LEDGER,
    "containers": ["arch"],
    "extractors": {f"{EXTR}/{n}": "own" for n in ("alpha", "beta", "gamma", "arch", "chain")},
}
DOCS = {
    "a1.alpha": "text/alpha",
    "b1.beta": "text/beta",
    "c1.chain": "text/chain",
    "g1.png": "image/png",
    "z1.zip": "application/zip",
    "odd[1]*.png": "image/png",
    "broken.alpha": "text/alpha",
}


class ReachTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="corpus-reach-test-"))
        self.addCleanup(shutil.rmtree, self.tmp)
        self.repo = self.tmp / "repo"
        for rel, text in SOURCES.items():
            self.write(f"{EXTR}/{rel}", text)
        self.write(reach.MIME_TABLE, "")
        self.write(LEDGER, "# comment\nz1.zip\tword\t2\t0\treason\n")
        self.rules = json.loads(json.dumps(RULES))
        self.save_rules()
        self.reference = self.write_reference("ref", 7)
        patch = mock.patch.object(reach, "outside_crates", return_value=["crates/other/"])
        patch.start()
        self.addCleanup(patch.stop)

    def write(self, rel: str, text: str) -> Path:
        path = self.repo / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path

    def save_rules(self) -> None:
        self.write(reach.MAP, json.dumps(self.rules))

    def write_reference(self, name: str, cells: int, broken: bool = True) -> Path:
        folder = self.tmp / name
        folder.mkdir()
        rows = ["# test_documents pin", f"# documents {len(DOCS)}", f"# universe {len(DOCS)}"]
        for doc, mime in DOCS.items():
            status = "error" if doc == "broken.alpha" and broken else "ok"
            row = [doc, status, "3", "0", "0", "1"]
            rows.append("\t".join([*row, mime] if cells == 7 else row))
        (folder / "manifest.tsv").write_text("\n".join(rows) + "\n", encoding="utf-8")
        return folder

    def select(self, *changed: str, reference: Path | str | None = "default") -> tuple[str, list[str]]:
        listing = self.tmp / "changed.txt"
        listing.write_text("\n".join(changed) + "\n", encoding="utf-8")
        self.out, self.include = self.tmp / "only.txt", self.tmp / "include.txt"
        ref = self.reference if reference == "default" else reference
        args = argparse.Namespace(
            repo=self.repo, changed=listing, reference=ref, out=self.out, include_out=self.include
        )
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            assert reach.cmd_select(args) == 0
        lines = buffer.getvalue().splitlines()
        verdict = next(ln[len("SELECT ") :] for ln in lines if ln.startswith("SELECT "))
        return verdict, [ln[4:] for ln in lines if ln.startswith("DOC ")]

    def check_map(self) -> tuple[int, str]:
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            code = reach.cmd_check_map(argparse.Namespace(repo=self.repo))
        return code, buffer.getvalue()

    def test_should_reach_the_extractor_the_modules_that_name_it_in_code_and_the_containers(self) -> None:
        verdict, docs = self.select(f"{EXTR}/alpha.rs")
        assert verdict == "some 4"
        # beta names alpha, chain names beta; broken.alpha did not read; not the png
        assert docs == ["a1.alpha", "b1.beta", "c1.chain", "z1.zip"]

    def test_should_not_follow_a_name_in_a_comment_or_in_a_test_file(self) -> None:
        verdict, docs = self.select(f"{EXTR}/beta/mod.rs")
        assert (verdict, docs) == (
            "some 3",
            ["b1.beta", "c1.chain", "z1.zip"],
        )  # gamma names beta in a comment; its test file is skipped

    def test_should_match_a_listed_wildcard_by_prefix(self) -> None:
        verdict, docs = self.select(f"{EXTR}/gamma.rs")
        assert (verdict, docs) == ("some 3", ["g1.png", "odd[1]*.png", "z1.zip"])

    def test_should_take_the_union_of_two_changed_extractors_and_ignore_the_docs_path(self) -> None:
        _, docs = self.select(f"{EXTR}/gamma.rs", f"{EXTR}/alpha.rs", "docs/a.md")
        assert docs == ["a1.alpha", "b1.beta", "c1.chain", "g1.png", "odd[1]*.png", "z1.zip"]

    def test_should_write_the_include_patterns_so_that_a_glob_character_matches_itself(self) -> None:
        self.select(f"{EXTR}/gamma.rs")
        assert "odd\\[1\\]\\*.png" in self.include.read_text(encoding="utf-8").splitlines()
        assert "odd[1]*.png" in self.out.read_text(encoding="utf-8").splitlines()

    def test_should_run_no_check_for_a_path_that_no_extractor_reads(self) -> None:
        for path in ("docs/a.md", "docs/keep/x.md", "crates/other/src/lib.rs", "crates/any/tests/t.rs"):
            with self.subTest(path=path):
                assert self.select(path) == ("none", [])
        assert self.select() == ("none", [])

    def test_should_run_the_full_check_for_a_pinned_or_unmapped_path_beside_a_mapped_one(self) -> None:
        for path in ("tools/check/run.py", "crates/xberg/src/core/mod.rs", f"{EXTR}/security.rs", "Cargo.lock"):
            with self.subTest(path=path):
                assert self.select(f"{EXTR}/alpha.rs", "docs/a.md", path)[0] == "full"

    def test_should_let_the_longest_rule_win_and_the_wider_rule_win_a_tie(self) -> None:
        rules = {"everything": ["docs/x/", "same/"], "nothing": ["docs/", "same/"]}
        assert reach.classify("docs/x/a.md", rules, [])[0] == "all"
        assert reach.classify("docs/y/a.md", rules, [])[0] == "none"
        assert reach.classify("same/a.md", rules, [])[0] == "all"
        assert reach.classify("elsewhere/a.md", rules, [])[0] == "all"

    def test_should_let_a_star_stand_for_one_path_segment(self) -> None:
        assert reach.matches("crates/*/tests/", "crates/xberg/tests/a.rs")
        assert not reach.matches("crates/*/tests/", "crates/xberg/src/tests/a.rs")
        assert not reach.matches("crates/*/tests/", "crates/xberg/tests")
        assert reach.matches("README.md", "README.md")
        assert not reach.matches("README.md", "docs/README.md")
        assert reach.matches("scripts/ci/x", "scripts/ci/x/y.py")

    def test_should_run_the_full_check_when_the_reference_has_no_mime_cell(self) -> None:
        old = self.write_reference("old", 6)
        assert self.select(f"{EXTR}/alpha.rs", reference=old) == ("full (the reference has no mime cell)", [])

    def test_should_run_no_check_when_no_reference_exists_for_an_extractor_change(self) -> None:
        assert self.select(f"{EXTR}/alpha.rs", reference=self.tmp / "absent") == ("none (no reference)", [])
        assert self.select(f"{EXTR}/alpha.rs", reference=None) == ("none (no reference)", [])
        assert self.select("tools/check/run.py", reference=None)[0] == "full"

    def test_should_run_no_check_when_no_document_has_a_reached_format(self) -> None:
        self.rules["extractors"][f"{EXTR}/delta"] = "own"
        self.save_rules()
        self.write(f"{EXTR}/delta.rs", mime_fn('"text/delta"'))
        verdict, docs = self.select(f"{EXTR}/delta.rs")
        assert verdict == "some 1" and docs == ["z1.zip"]  # the container reads members
        self.rules["containers"] = []
        self.save_rules()
        assert self.select(f"{EXTR}/delta.rs")[0].startswith("none")

    def test_should_select_the_documents_that_the_ledger_names(self) -> None:
        assert self.select(LEDGER) == ("some 1", ["z1.zip"])
        self.write(LEDGER, "# only a comment\n")
        assert self.select(LEDGER)[0].startswith("none")

    def test_should_pass_the_map_test_when_every_extractor_has_an_entry(self) -> None:
        code, text = self.check_map()
        assert (code, text.splitlines()[0]) == (0, "CHECKED 5 extractors, 5 entries, 0 problems")

    def test_should_fail_the_map_test_for_an_extractor_with_no_entry(self) -> None:
        self.write(f"{EXTR}/newfmt/mod.rs", mime_fn('"application/x-new"'))
        code, text = self.check_map()
        assert code == 1 and "NOENTRY" in text and "newfmt" in text

    def test_should_fail_the_map_test_for_an_entry_with_no_extractor(self) -> None:
        self.rules["extractors"][f"{EXTR}/ghost"] = "own"
        self.save_rules()
        code, text = self.check_map()
        assert code == 1 and "STALE" in text and "ghost" in text

    def test_should_fail_the_map_test_for_a_mime_name_that_no_constant_resolves(self) -> None:
        self.write(f"{EXTR}/alpha.rs", mime_fn("UNKNOWN_MIME"))
        code, text = self.check_map()
        assert code == 1 and "UNRESOLVED" in text and "UNKNOWN_MIME" in text

    def test_should_fail_the_map_test_for_a_bad_value_and_a_bad_container(self) -> None:
        self.rules["containers"] = ["nothing-here"]
        for value in ("some", "all"):
            with self.subTest(value=value):
                self.rules["extractors"][f"{EXTR}/alpha"] = value
                self.save_rules()
                code, text = self.check_map()
                assert code == 1 and "BADVALUE" in text and "BADCONTAINER" in text

    def test_should_fail_the_map_test_for_an_extractor_that_lists_no_mime_type(self) -> None:
        self.rules["extractors"][f"{EXTR}/empty"] = "own"
        self.save_rules()
        self.write(f"{EXTR}/empty.rs", mime_fn())
        code, text = self.check_map()
        assert code == 1 and "NOMIME empty" in text
        assert "NOENTRY" not in text and "STALE" not in text

    def test_should_reach_a_sibling_that_a_module_names_with_super(self) -> None:
        self.write(f"{EXTR}/kappa/mod.rs", "use super::alpha::AlphaExtractor;\n" + mime_fn('"text/kappa"'))
        self.write(f"{EXTR}/kappa/inner.rs", "use super::super::beta::Helper;\nuse super::gamma::Local;\n")
        self.write(f"{EXTR}/lambda.rs", "use super::{alpha::A, arch};\n" + mime_fn('"text/lambda"'))
        self.write(f"{EXTR}/mu.rs", "// use super::gamma::A;\n" + mime_fn('"text/mu"'))
        tops = {reach.top_of(self.repo, p) for p in reach.source_files(self.repo)}
        edges = reach.import_edges(self.repo, tops)
        assert edges["alpha"] >= {"kappa", "lambda"}  # super:: in a mod.rs, and in a brace list
        assert "lambda" in edges["arch"]
        assert "kappa" in edges["beta"]  # two supers out of kappa/inner.rs
        assert "kappa" not in edges["gamma"]  # one super out of kappa/inner.rs names the gamma of kappa itself
        assert "mu" not in edges["gamma"]  # a name in a comment is no call

    def test_should_widen_the_reach_when_a_new_call_appears(self) -> None:
        assert "g1.png" not in self.select(f"{EXTR}/alpha.rs")[1]
        self.write(f"{EXTR}/gamma.rs", "use crate::extractors::alpha::AlphaExtractor;\n" + mime_fn('"image/*"'))
        assert "g1.png" in self.select(f"{EXTR}/alpha.rs")[1]


@contextlib.contextmanager
def deadline(seconds: int) -> Iterator[None]:
    """Turn a hang into a failure."""

    def expired(*_args: object) -> None:
        raise AssertionError(f"no result after {seconds} s")

    old = signal.signal(signal.SIGALRM, expired)
    signal.alarm(seconds)
    try:
        yield
    finally:
        signal.alarm(0)
        signal.signal(signal.SIGALRM, old)


class ClosureTests(unittest.TestCase):
    def test_should_follow_a_chain_of_names_to_its_end_and_stop_at_a_cycle(self) -> None:
        with deadline(10):
            assert reach.closure("a", {"a": {"b"}, "b": {"c"}, "c": {"a", "d"}}) == {"a", "b", "c", "d"}
            assert reach.closure("x", {}) == {"x"}
            assert reach.closure("a", {"a": {"a"}}) == {"a"}

    def test_should_end_on_the_import_cycles_of_the_real_tree(self) -> None:
        with deadline(60):
            edges = reach.import_edges(REPO, {reach.top_of(REPO, p) for p in reach.source_files(REPO)})
            assert "markdown" in reach.closure("markdown", edges)
            assert "epub" in edges["html"]  # epub/mod.rs names html with super:: ~keep


def metadata(root: Path) -> str:
    """The `cargo metadata --no-deps` of a workspace: the CLI needs core, codegen (build) and, through core, leaf."""

    def dep(name: str, kind: str | None = None, inside: bool = True) -> dict:
        return {"name": name, "kind": kind, "path": str(root / "crates" / name) if inside else "/elsewhere/" + name}

    def package(name: str, *deps: dict) -> dict:
        return {"name": name, "manifest_path": str(root / "crates" / name / "Cargo.toml"), "dependencies": list(deps)}

    registry = {"name": "serde", "kind": None}
    packages = [
        package(
            "xberg-cli", dep("core"), dep("codegen", "build"), dep("benchdev", "dev"), registry, dep("far", None, False)
        ),
        package("core", dep("leaf")),
        package("leaf", dep("core")),  # cargo refuses a cycle; the walk must still end
        package("codegen"),
        package("benchdev", dep("leaf")),
        package("other", dep("leaf")),
        package("far"),
    ]
    return json.dumps({"packages": packages})


class OutsideCratesTests(unittest.TestCase):
    def test_should_list_the_crates_that_the_cli_does_not_need_and_skip_its_dev_dependencies(self) -> None:
        root = Path(tempfile.mkdtemp(prefix="corpus-reach-crates-")).resolve()
        self.addCleanup(shutil.rmtree, root)
        calls: list[list[str]] = []

        def fake_run(cmd: list[str], **kwargs: object) -> subprocess.CompletedProcess:
            calls.append(cmd)
            assert kwargs.get("check") is True and kwargs.get("capture_output") is True
            return subprocess.CompletedProcess(cmd, 0, metadata(root), "")

        with mock.patch.object(reach.subprocess, "run", fake_run), deadline(10):
            folders = reach.outside_crates(root)
        # benchdev is a dev dependency only; far is a path outside the workspace, so the walk does not enter it
        assert folders == ["crates/benchdev/", "crates/far/", "crates/other/"]
        assert calls[0][:3] == ["cargo", "metadata", "--no-deps"]
        assert calls[0][-2:] == ["--manifest-path", str(root / "Cargo.toml")]

    def test_should_keep_the_crates_of_the_cli_in_the_real_workspace(self) -> None:
        folders = reach.outside_crates(REPO)
        assert folders == sorted(folders) and all(f.endswith("/") for f in folders)
        assert "crates/xberg/" not in folders and "crates/xberg-cli/" not in folders


class RealTreeTests(unittest.TestCase):
    def test_should_have_a_map_entry_for_every_extractor_of_the_tree(self) -> None:
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            code = reach.cmd_check_map(argparse.Namespace(repo=REPO))
        assert code == 0, buffer.getvalue()
        assert "CHECKED" in buffer.getvalue() and " 0 problems" in buffer.getvalue()

    def test_should_read_the_mime_types_of_the_extractors_from_their_sources(self) -> None:
        mimes, unresolved = reach.mimes_by_extractor(REPO)
        assert unresolved == []
        assert "application/pdf" in mimes["pdf"]
        assert "application/epub+zip" in mimes["epub"]


if __name__ == "__main__":
    unittest.main()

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
import sys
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


class ReachFixture(unittest.TestCase):
    """A small repository with five extractors, a map, a ledger and a reference."""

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

    def git(self, *args: str) -> str:
        """One git command in the fixture repository, which it creates on first use."""
        if not (self.repo / ".git").exists():
            subprocess.run(["git", "init", "--quiet"], cwd=self.repo, check=True)
        done = subprocess.run(
            ["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", *args],
            cwd=self.repo,
            check=True,
            capture_output=True,
            text=True,
        )
        return done.stdout.strip()

    def commit_sources(self) -> str:
        """Commit the present state of the fixture and return its commit: the start of a range of pushed commits."""
        self.git("add", "--all")
        self.git("commit", "--quiet", "--allow-empty", "-m", "sources")
        return self.git("rev-parse", "HEAD")

    def select(
        self, *changed: str | bytes, reference: Path | str | None = "default", base_rev: str | None = None
    ) -> tuple[str, list[str]]:
        """The verdict and the documents for a list split by NUL, as the job passes it."""
        listing = self.tmp / "changed.z"
        listing.write_bytes(b"".join((c if isinstance(c, bytes) else c.encode("utf-8")) + b"\0" for c in changed))
        self.out, self.include = self.tmp / "only.txt", self.tmp / "include.txt"
        ref = self.reference if reference == "default" else reference
        args = argparse.Namespace(
            repo=self.repo,
            changed=None,
            changed_z=listing,
            reference=ref,
            base_rev=base_rev,
            out=self.out,
            include_out=self.include,
        )
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            assert reach.cmd_select(args) == 0
        self.printed = buffer.getvalue()
        lines = self.printed.split("\n")
        verdict = next(ln[len("SELECT ") :] for ln in lines if ln.startswith("SELECT "))
        return verdict, [ln[4:] for ln in lines if ln.startswith("DOC ")]

    def check_map(self) -> tuple[int, str]:
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            code = reach.cmd_check_map(argparse.Namespace(repo=self.repo))
        return code, buffer.getvalue()


class ReachTests(ReachFixture):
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

    def test_should_take_the_base_revision_from_the_command_line(self) -> None:
        start = self.commit_sources()
        self.write(f"{EXTR}/alpha.rs", mime_fn('"text/alpha-v2"'))
        changed = self.tmp / "listed.txt"
        changed.write_text(f"{EXTR}/alpha.rs\n", encoding="utf-8")
        base = ["select", "--repo", str(self.repo), "--changed", str(changed), "--reference", str(self.reference)]
        assert "DOC a1.alpha" not in self.main(*base)[1]
        code, text = self.main(*base, "--base-rev", start)
        assert code == 0 and "SELECT some 4" in text and "DOC a1.alpha" in text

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
        for path in (
            "tools/check/run.py",
            "crates/xberg/src/core/mod.rs",
            f"{EXTR}/security.rs",
            "crates/xberg/src/security/mod.rs",
            "crates/xberg/src/security/ocr_call_budget.rs",
            "Cargo.lock",
        ):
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

    def edges(self) -> dict[str, set[str]]:
        return reach.import_edges(self.repo, {reach.top_of(self.repo, p) for p in reach.source_files(self.repo)})

    def test_should_read_each_way_that_a_file_names_another_extractor(self) -> None:
        # none of the named modules is re-exported by mod.rs, except iota, theta and omega
        self.write(
            f"{EXTR}/mod.rs",
            "pub use alpha::AlphaExtractor;\npub use iota::{IotaOne, IotaTwo};\npub use theta::Single;\n"
            "pub use omega::{inner::Deep};\n",
        )
        for module in ("epsilon", "eta", "zeta", "iota", "theta", "omega", "plain"):
            self.write(f"{EXTR}/{module}.rs", mime_fn(f'"text/{module}"'))
        self.write(f"{EXTR}/by_path.rs", "use crate::extractors::epsilon::helper;\n")
        self.write(f"{EXTR}/by_group.rs", "use crate::extractors::{eta::One, zeta};\n")
        self.write(f"{EXTR}/by_type.rs", "fn f(a: IotaTwo, b: Single, c: Deep) {}\n")
        edges = self.edges()
        assert edges["epsilon"] == {"by_path"}
        assert edges["eta"] == edges["zeta"] == {"by_group"}
        for module in ("iota", "theta", "omega"):
            assert "by_type" in edges[module]  # mod.rs names them too, in the lines that re-export them
        assert "plain" not in edges  # a module that nobody names has no edge

    def test_should_end_the_body_of_a_function_at_its_closing_brace(self) -> None:
        text = "fn a() { { inner } } fn b() { OTHER }"
        assert reach.body_of(text, 0) == "{ { inner } }"
        assert reach.body_of("fn x() { open", 0) == "{ open"
        self.write(
            f"{EXTR}/alpha.rs", mime_fn('"text/alpha"') + 'fn other() {\n    let x = "image/png"; SOME_NAME;\n}\n'
        )
        mimes, unresolved = reach.mimes_by_extractor(self.repo)
        assert mimes["alpha"] == {"text/alpha"}  # the next function is no part of the list
        assert unresolved == []

    def test_should_pick_the_rule_by_length_and_then_by_reach_whatever_the_order_of_the_map(self) -> None:
        longer_nothing = {"everything": ["docs/"], "nothing": ["docs/x/y/"]}
        assert reach.classify("docs/x/y/a.md", longer_nothing, [])[0] == "none"
        tie = {"nothing": [f"{EXTR}/foo/"], "extractors": {f"{EXTR}/foo": "own"}}
        assert reach.classify(f"{EXTR}/foo/a.rs", tie, []) == ("mods", "foo")
        real = reach.load_map(REPO)
        assert reach.classify(real["ledger"], real, [])[0] == "ledger"  # crates/*/tests/ names it too, and is shorter

    def main(self, *argv: str) -> tuple[object, str]:
        """The command line of the script, in this process: its exit code and what it printed."""
        buffer = io.StringIO()
        code: object = None
        with (
            mock.patch.object(sys, "argv", ["corpus-reach.py", *argv]),
            contextlib.redirect_stdout(buffer),
            contextlib.redirect_stderr(io.StringIO()),
        ):
            try:
                reach.main()
            except SystemExit as stop:
                code = stop.code
        return code, buffer.getvalue()

    def test_should_take_every_flag_of_the_select_command(self) -> None:
        changed = self.tmp / "listed.txt"
        changed.write_text(f"{EXTR}/gamma.rs\n", encoding="utf-8")
        only, include = self.tmp / "o.txt", self.tmp / "i.txt"
        base = ["select", "--repo", str(self.repo), "--changed", str(changed)]
        code, text = self.main(
            *base, "--reference", str(self.reference), "--out", str(only), "--include-out", str(include)
        )
        assert code == 0 and "SELECT some 3" in text
        assert only.read_text(encoding="utf-8").split() == ["g1.png", "odd[1]*.png", "z1.zip"]
        assert "odd\\[1\\]\\*.png" in include.read_text(encoding="utf-8").splitlines()
        only.unlink()
        include.unlink()
        code, text = self.main(*base, "--reference", str(self.reference))
        assert code == 0 and "SELECT some 3" in text and not only.exists() and not include.exists()
        assert self.main(*base) == (
            0,
            "PATH crates/xberg/src/extractors/gamma.rs -> mods gamma\nSELECT none (no reference)\n",
        )

    def test_should_read_each_path_of_a_list_split_by_nul_whole(self) -> None:
        """A line end, a space and a quote are bytes of the name. Each half of such a name alone has another class."""
        alpha = f"{EXTR}/alpha.rs"
        assert self.select(alpha)[0] == "some 4" and self.select("docs/a.md")[0] == "none"  # the halves alone
        for name, verdict in (
            (f"{alpha}\ndocs/a.md", "full"),  # split at the line end: some 4
            ("docs/a.md\ndocs/a.md", "none"),  # a file of docs/
            ("Cargo.lock\ndocs/a.md", "full"),
            ("docs/a.md\rb.md", "none"),  # split at the carriage return: b.md, which no rule names
            (" docs/a.md", "full"),  # the space is the first byte of the name, and no rule names that folder
            ("docs/a b.md", "none"),
        ):
            with self.subTest(name=name):
                assert self.select(name)[0] == verdict
        assert self.select("docs/a.md\ntools/check/run.py", "docs/b.md")[0] == "none"
        assert self.select("docs/a.md", "tools/check/run.py")[0] == "full"  # control: two paths, two classes
        assert self.select()[0] == "none"  # an empty list

    def test_should_run_the_full_check_for_a_path_that_is_not_utf8(self) -> None:
        name = b"docs/caf\xe9.md"
        assert name.decode("utf-8", "ignore").encode() != name  # control: the name is not UTF-8
        assert self.select(name)[0] == "full"
        assert "PATH docs/caf\\xe9.md -> all not UTF-8" in self.printed
        assert self.select(alpha := f"{EXTR}/alpha.rs", name)[0] == "full" and self.select(alpha)[0] == "some 4"
        assert self.select("docs/café.md")[0] == "none"  # control: the same name in UTF-8 is a file of docs/
        assert "PATH docs/café.md -> none docs/" in self.printed

    def test_should_print_each_path_on_one_line(self) -> None:
        """The job reads the verdict from the lines that start with SELECT, so no path may print such a line."""
        assert self.select("docs/a\nSELECT full")[0] == "none"
        assert self.printed == "PATH docs/a\\nSELECT full -> none docs/\nSELECT none\n"

    def test_should_take_the_list_split_by_nul_or_the_list_of_lines_and_never_both(self) -> None:
        by_nul, by_line = self.tmp / "listed.z", self.tmp / "listed.txt"
        by_nul.write_bytes(f"{EXTR}/gamma.rs\0docs/a\nb.md\0".encode())
        by_line.write_bytes(f"{EXTR}/gamma.rs\r\n\n  docs/a.md  \ndocs/caf".encode() + b"\xe9.md\n")
        base = ["select", "--repo", str(self.repo)]
        assert self.main(*base, "--changed-z", str(by_nul)) == (
            0,
            f"PATH {EXTR}/gamma.rs -> mods gamma\nPATH docs/a\\nb.md -> none docs/\nSELECT none (no reference)\n",
        )
        code, text = self.main(*base, "--changed", str(by_line))
        lines = text.splitlines()
        assert code == 0 and lines[:2] == [f"PATH {EXTR}/gamma.rs -> mods gamma", "PATH docs/a.md -> none docs/"]
        assert lines[2].startswith("PATH docs/caf\\xe9.md -> all not UTF-8") and lines[3] == "SELECT full"
        assert self.main(*base, "--changed-z", str(by_nul), "--changed", str(by_line))[0] == 2
        assert self.main(*base)[0] == 2  # no list at all

    def test_should_take_the_map_test_as_a_command_and_exit_with_its_result(self) -> None:
        code, text = self.main("check-map", "--repo", str(self.repo))
        assert code == 0 and text.startswith("CHECKED 5 extractors, 5 entries, 0 problems")
        self.rules["extractors"][f"{EXTR}/ghost"] = "own"
        self.save_rules()
        code, text = self.main("check-map", "--repo", str(self.repo))
        assert code == 1 and "STALE" in text

    def test_should_refuse_a_command_line_that_lacks_a_command_or_a_required_flag(self) -> None:
        repo = str(self.repo)
        for argv in (
            [],
            ["select", "--changed", "c.txt"],
            ["select", "--repo", repo],
            ["check-map"],
            ["select", "--repo", repo, "--changed", "c.txt", "--include-out"],
            ["unknown", "--repo", repo],
        ):
            with self.subTest(argv=argv):
                assert self.main(*argv)[0] == 2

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


class BaseRevisionTests(ReachFixture):
    """A push that removes a format from a list still checks the documents that the reference read as that format."""

    def test_should_keep_the_documents_of_a_format_that_the_push_removes_from_a_list(self) -> None:
        start = self.commit_sources()
        self.write(f"{EXTR}/alpha.rs", mime_fn('"text/alpha-v2"'))  # alpha stops listing text/alpha
        # control: the checkout alone drops a1.alpha, which the reference read as text/alpha
        assert self.select(f"{EXTR}/alpha.rs")[1] == ["b1.beta", "c1.chain", "z1.zip"]
        verdict, docs = self.select(f"{EXTR}/alpha.rs", base_rev=start)
        assert (verdict, docs) == ("some 4", ["a1.alpha", "b1.beta", "c1.chain", "z1.zip"])

    def test_should_read_a_removed_format_that_the_earlier_list_names_by_a_constant_of_the_mime_table(self) -> None:
        self.write(reach.MIME_TABLE, 'pub const OLD_MIME: &str = "text/alpha";\n')
        self.write(f"{EXTR}/alpha.rs", mime_fn("OLD_MIME"))
        start = self.commit_sources()
        self.write(reach.MIME_TABLE, "")
        self.write(f"{EXTR}/alpha.rs", mime_fn('"text/alpha-v2"'))
        assert "a1.alpha" not in self.select(f"{EXTR}/alpha.rs")[1]
        assert "a1.alpha" in self.select(f"{EXTR}/alpha.rs", base_rev=start)[1]

    def test_should_keep_the_documents_of_a_format_that_leaves_with_a_removed_extractor(self) -> None:
        start = self.commit_sources()
        (self.repo / EXTR / "chain.rs").unlink()
        assert "c1.chain" not in self.select(f"{EXTR}/chain.rs")[1]  # control: the checkout lists no chain format
        assert self.select(f"{EXTR}/chain.rs", base_rev=start)[1] == ["c1.chain", "z1.zip"]

    def test_should_select_the_same_documents_with_a_base_revision_when_no_format_leaves(self) -> None:
        start = self.commit_sources()
        self.write(f"{EXTR}/alpha.rs", mime_fn('"text/alpha"') + "// a new comment\n")
        for path in (f"{EXTR}/alpha.rs", f"{EXTR}/beta/mod.rs", f"{EXTR}/gamma.rs", "docs/a.md"):
            with self.subTest(path=path):
                assert self.select(path, base_rev=start) == self.select(path)

    def test_should_run_the_full_check_when_the_sources_of_the_base_revision_cannot_be_read(self) -> None:
        start = self.commit_sources()
        assert self.select(f"{EXTR}/alpha.rs", base_rev=start)[0] == "some 4"  # control: a readable revision
        assert self.select(f"{EXTR}/alpha.rs", base_rev="no-such-revision")[0].startswith("full (")
        assert "no-such-revision" in self.printed
        assert self.select(LEDGER, base_rev="no-such-revision") == ("some 1", ["z1.zip"])  # the ledger alone: no read
        self.git("rm", "--quiet", "-r", "--", EXTR)
        self.git("commit", "--quiet", "-m", "no extractors")
        gone = self.git("rev-parse", "HEAD")
        assert self.select(f"{EXTR}/alpha.rs", base_rev=gone)[0].startswith("full (")  # a revision with no sources
        assert self.select("docs/a.md", base_rev="no-such-revision") == ("none", [])  # no extractor changed: no read

    def test_should_run_the_full_check_when_the_sources_of_the_base_revision_do_not_unpack(self) -> None:
        start = self.commit_sources()
        real = subprocess.run

        def tar_fails(command: list[str], **kwargs: object) -> subprocess.CompletedProcess:
            if command[0] == "tar":
                if kwargs.get("check"):  # a run that asks for the raise must not escape the verdict
                    raise subprocess.CalledProcessError(2, command)
                return subprocess.CompletedProcess(command, 2, b"", b"")
            return real(command, **kwargs)

        assert self.select(f"{EXTR}/alpha.rs", base_rev=start)[0] == "some 4"  # control: the same revision unpacks
        with mock.patch.object(reach.subprocess, "run", side_effect=tar_fails):
            assert self.select(f"{EXTR}/alpha.rs", base_rev=start)[0].startswith("full (")

    def test_should_run_the_full_check_when_git_archive_fails_after_it_wrote_an_archive(self) -> None:
        start = self.commit_sources()
        real = subprocess.run

        def archive_fails(command: list[str], **kwargs: object) -> subprocess.CompletedProcess:
            done = real(command, **kwargs)
            if "archive" in command:  # the archive is whole, the status is 128
                if kwargs.get("check"):
                    raise subprocess.CalledProcessError(128, command)
                return subprocess.CompletedProcess(command, 128, done.stdout, done.stderr)
            return done

        assert self.select(f"{EXTR}/alpha.rs", base_rev=start)[0] == "some 4"  # control: the same archive, status 0
        with mock.patch.object(reach.subprocess, "run", side_effect=archive_fails):
            assert self.select(f"{EXTR}/alpha.rs", base_rev=start)[0].startswith("full (")

    def test_should_keep_the_documents_of_a_format_that_the_push_adds_to_a_list(self) -> None:
        start = self.commit_sources()
        self.write(f"{EXTR}/alpha.rs", mime_fn('"text/alpha"', '"image/png"'))  # alpha adds a format
        everything = ["a1.alpha", "b1.beta", "c1.chain", "g1.png", "odd[1]*.png", "z1.zip"]
        assert self.select(f"{EXTR}/alpha.rs") == ("some 6", everything)  # control: the checkout lists the new format
        assert self.select(f"{EXTR}/alpha.rs", base_rev=start) == ("some 6", everything)  # the earlier list lacks it


class LedgerTests(ReachFixture):
    def refusal(self, *changed: str, reference: Path | str | None = "default") -> str:
        """The message that `select` ends with in place of a verdict; empty when it gives a verdict."""
        try:
            self.select(*changed, reference=reference)
        except SystemExit as stop:
            return str(stop.code)
        return ""

    def test_should_refuse_a_malformed_line_of_a_changed_ledger_before_any_verdict(self) -> None:
        """The word check refuses such a ledger, so the push that writes it must not end with a verdict."""
        self.write(LEDGER, "# only a comment\noops\n")
        expected = "line 2: expected path, word, count before, count now"
        assert expected in self.refusal(LEDGER)
        assert expected in self.refusal(LEDGER, reference=None)
        assert expected in self.refusal(LEDGER, "tools/check/x.py")
        assert self.refusal(f"{EXTR}/alpha.rs") == ""  # a push that leaves the ledger alone does not read it

    def test_should_select_a_ledger_document_whose_name_starts_with_a_hash(self) -> None:
        with (self.reference / "manifest.tsv").open("a", encoding="utf-8") as handle:
            handle.write("#hash.txt\tok\t3\t0\t0\t1\ttext/plain\n")
        self.write(LEDGER, "# path\tword\tcount before\tcount now\treason\n#hash.txt\tword\t1\t0\treason\n")
        assert self.select(LEDGER) == ("some 1", ["#hash.txt"])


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

    @unittest.skipUnless(
        shutil.which("cargo"), "the real workspace is read by `cargo metadata`, and cargo is not on PATH"
    )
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

    def test_should_pass_the_map_test_when_the_script_runs_as_a_program(self) -> None:
        done = subprocess.run(
            [sys.executable, str(SCRIPT), "check-map", "--repo", str(REPO)],
            capture_output=True,
            text=True,
            check=False,
            stdin=subprocess.DEVNULL,
            timeout=60,
        )
        assert done.returncode == 0, done.stdout + done.stderr
        assert done.stdout.startswith("CHECKED ") and " 0 problems" in done.stdout

    def test_should_read_the_mime_types_of_the_extractors_from_their_sources(self) -> None:
        mimes, unresolved = reach.mimes_by_extractor(REPO)
        assert unresolved == []
        assert "application/pdf" in mimes["pdf"]
        assert "application/epub+zip" in mimes["epub"]


if __name__ == "__main__":
    unittest.main()

"""Exercise scripts/ci/corpus-baseline.py through its command line, with a fake extractor."""

from __future__ import annotations

import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("corpus-baseline.py").resolve()

# The fake `xberg extract`. It refuses a call that lacks the flags the check must pass, reads the document
# as UTF-8 text and prints the CLI's JSON shape. XBERG_PLANT_LOSS drops the last word of a document whose
# path ends with the value, XBERG_FAKE_FAIL makes such a document exit 1 (`|` splits several paths), and
# FAKE_COUNTER makes noisy.txt gain a different word on every call. XBERG_FAKE_FAIL_ONCE makes such a document fail
# on its first call only, XBERG_FAKE_FAIL_ALL makes every call exit 127 like a binary that lacks a library, and
# XBERG_FAKE_SLOW makes such a document sleep past any timeout, and XBERG_FAKE_OK_FIRST makes such a document read ok
# once (FAKE_OK_MARK names the file that records it) and exit 1 on every later call.
# FAKE_CALLS names a file that receives the path of every call.
FAKE = """#!/usr/bin/env python3
import json, os, re, sys, time
args = sys.argv[1:]
cache = os.environ.get("XBERG_CACHE_DIR", "")
if not cache or not os.path.isdir(cache) or os.listdir(cache):
    sys.exit(3)
for flag in ("--no-cache", "--ocr-no-cache"):
    if args[args.index(flag) + 1] != "true":
        sys.exit(4)
path = args[1]
calls = os.environ.get("FAKE_CALLS")
if calls:
    open(calls, "a").write(path + "\\n")
fail = os.environ.get("XBERG_FAKE_FAIL")
once = os.environ.get("XBERG_FAKE_FAIL_ONCE")
slow = os.environ.get("XBERG_FAKE_SLOW")
if os.environ.get("XBERG_FAKE_FAIL_ALL"):
    sys.exit(127)
if slow and any(path.endswith(s) for s in slow.split("|")):
    time.sleep(60)
okfirst = os.environ.get("XBERG_FAKE_OK_FIRST")
if okfirst and path.endswith(okfirst):
    mark = os.environ["FAKE_OK_MARK"]
    if os.path.exists(mark):
        sys.stderr.write("fails after its first good read")
        sys.exit(1)
    open(mark, "w").close()
if once and path.endswith(once) and not os.path.exists(os.environ["FAKE_ONCE_MARK"]):
    open(os.environ["FAKE_ONCE_MARK"], "w").close()
    sys.stderr.write("killed by a busy machine")
    sys.exit(137)
if (fail and any(path.endswith(s) for s in fail.split("|"))) or (os.path.basename(path).startswith("bad") and not os.path.exists(path + ".fixed")):
    sys.exit(1)
text = open(path, encoding="utf-8").read()
plant = os.environ.get("XBERG_PLANT_LOSS")
if plant and path.endswith(plant):
    text = re.sub(r"\\s*\\w+\\s*$", "", text)
counter = os.environ.get("FAKE_COUNTER")
if counter and path.endswith("noisy.txt"):
    n = int(open(counter).read()) + 1 if os.path.exists(counter) else 1
    open(counter, "w").write(str(n))
    text += f" extra{n}"
print(json.dumps({"result": {"content": text, "metadata": {"ocr_used": path.endswith(".scan")}}}))
"""

DOCS = {
    "a.txt": "alpha beta gamma beta possible",
    "dir/b.txt": "one two three",
    "page.scan": "scanned words here",
    "noisy.txt": "stable core words",
    "bad.bin": "unreadable at first",
    "empty.txt": "",
    **{f"many/m{i:02d}.txt": f"filler word{i}" for i in range(13)},
}
TOTAL = len(DOCS) + 1  # and the one document that only the lock file lists
TOOLING = {"dirs": ["scripts"], "root_globs": ["*.md", "*.toml"], "globs": ["vendored/*/LICENSE"]}
NOISE = "ACCEPTED"


def run_full(
    *args: str, env: dict[str, str] | None = None, cwd: Path | None = None
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-I", str(SCRIPT), *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        cwd=cwd,
        env=dict(os.environ, **(env or {})),
        check=False,
    )


def run(*args: str, env: dict[str, str] | None = None) -> tuple[int, str]:
    done = run_full(*args, env=env)
    return done.returncode, done.stdout


class CheckTests(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.mkdtemp(prefix="corpus-baseline-test-")
        self.addCleanup(shutil.rmtree, tmp)
        self.tmp = Path(tmp)
        self.root = self.tmp / "td"
        self.ref = self.tmp / "reference"
        self.runs = 0
        for rel, text in DOCS.items():
            self.put(rel, text)
        self.put("only-in-lock.txt", "fetched from the lock file")
        (self.root / "corpus.lock.json").write_text(json.dumps({"objects": {"only-in-lock.txt": {}}}))
        self.tooling = self.tmp / "tooling.json"
        self.tooling.write_text(json.dumps(TOOLING))
        self.config = self.tmp / "config.json"
        self.config.write_text("{}")
        self.ledger_path = self.tmp / "ledger.tsv"
        subprocess.run(["git", "-C", str(self.root), "init", "-q"], check=True)
        subprocess.run(["git", "-C", str(self.root), "add", *DOCS], check=True)
        self.exe = self.tmp / "fake-xberg"
        self.exe.write_text(FAKE)
        self.exe.chmod(0o700)
        code, out = self.cli(self.ref, "--noise-passes", "1")
        assert code == 0, out

    def cli_full(
        self, out: Path | str, *extra: str, env: dict[str, str] | None = None, cwd: Path | None = None
    ) -> subprocess.CompletedProcess[str]:
        args = ["--exe", str(self.exe), "--root", str(self.root), "--jobs", "2", "--tooling", str(self.tooling)]
        args += ["--config", str(self.config), "--ledger", str(self.ledger_path), "--out", str(out)]
        return run_full("run", *args, *extra, env=env, cwd=cwd)

    def put(self, rel: str, text: str) -> None:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def ledger(self, *lines: str) -> None:
        self.ledger_path.write_text("".join(f"{ln}\n" for ln in lines))

    def cli(self, out: Path, *extra: str, env: dict[str, str] | None = None) -> tuple[int, str]:
        args = ["--exe", str(self.exe), "--root", str(self.root), "--jobs", "2", "--tooling", str(self.tooling)]
        args += ["--config", str(self.config), "--ledger", str(self.ledger_path), "--out", str(out)]
        return run("run", *args, *extra, env=env)

    def check(self, *extra: str, env: dict[str, str] | None = None) -> tuple[int, list[str]]:
        """Run against the reference; the lines are the findings, without the summary and the accepted lines."""
        self.runs += 1
        out = self.tmp / f"out-{self.runs}"
        code, text = self.cli(out, "--reference", str(self.ref), "--noise-passes", "1", *extra, env=env)
        return code, [ln for ln in text.splitlines() if not ln.startswith(("CHECKED", "READ ", NOISE))]

    def test_should_list_the_tracked_files_and_the_lock_file_objects(self) -> None:
        manifest = (self.ref / "manifest.tsv").read_text()
        for rel in [*DOCS, "only-in-lock.txt"]:
            assert f"\n{rel}\t" in manifest, rel
        assert "\npage.scan\tok\t3\t1\t0\t" in manifest  # the OCR flag comes from result.metadata.ocr_used

    def test_should_leave_the_repository_tooling_out_of_the_check(self) -> None:
        for rel in [
            ".github/ci.yaml",
            "dir/.hidden.txt",
            "scripts/tool.py",
            "README.md",
            "mise.toml",
            "vendored/up/LICENSE",
        ]:
            self.put(rel, "tooling words")
        subprocess.run(
            ["git", "-C", str(self.root), "add", ".github", "dir", "scripts", "README.md", "mise.toml", "vendored"],
            check=True,
        )
        assert self.check() == (0, [])

    def test_should_keep_a_document_next_to_the_tooling_in_the_check(self) -> None:
        for rel in ["vendored/up/sample.txt", "notes.txt"]:
            self.put(rel, "a document")
        subprocess.run(["git", "-C", str(self.root), "add", "vendored", "notes.txt"], check=True)
        code, lines = self.check()
        assert (code, "NEW vendored/up/sample.txt" in lines, "NEW notes.txt" in lines) == (0, True, True)

    def test_should_list_a_dot_path_when_no_tooling_file_exists(self) -> None:
        self.tooling.unlink()
        self.put(".github/ci.yaml", "tooling words")
        self.put("scripts/tool.py", "tooling words")
        subprocess.run(["git", "-C", str(self.root), "add", ".github", "scripts"], check=True)
        code, lines = self.check()
        assert (code, "NEW scripts/tool.py" in lines, "NEW .github/ci.yaml" in lines) == (0, True, False)

    def test_should_pass_a_clean_check_over_every_document(self) -> None:
        assert self.check() == (0, [])

    def test_should_write_the_lists_and_pass_when_no_reference_exists(self) -> None:
        code, out = self.cli(self.tmp / "first", env={"XBERG_PLANT_LOSS": "a.txt"})
        assert (code, "NOREFERENCE no reference existed" in out) == (0, True)
        assert (self.tmp / "first" / "words" / "a.txt.tsv").read_text() == "1\talpha\n2\tbeta\n1\tgamma\n"
        code, out = self.cli(self.tmp / "second", "--reference", str(self.tmp / "none"))
        assert (code, "NOREFERENCE" in out) == (0, True)

    def test_should_fail_one_lost_word_and_name_the_file_and_the_word(self) -> None:
        code, lines = self.check(env={"XBERG_PLANT_LOSS": "a.txt"})
        assert code == 1
        assert "LOST a.txt possible x1" in lines

    def test_should_fail_a_lost_word_of_a_scanned_document(self) -> None:
        code, lines = self.check(env={"XBERG_PLANT_LOSS": "page.scan"})
        assert (code, "LOST page.scan here x1" in lines) == (1, True)

    def test_should_fail_a_lost_copy_of_a_repeated_word_with_its_count(self) -> None:
        self.put("a.txt", "alpha beta gamma possible")
        code, lines = self.check()
        assert code == 1
        assert "LOST a.txt beta x1" in lines

    def test_should_print_and_pass_a_gained_word_with_no_ledger_line(self) -> None:
        self.put("dir/b.txt", "one two three four")
        assert self.check() == (0, ["GAINED dir/b.txt four x1"])

    def test_should_print_and_pass_a_gained_word_of_a_document_with_no_words(self) -> None:
        self.put("empty.txt", "now it has words")
        code, lines = self.check()
        assert (code, "GAINED empty.txt now x1" in lines) == (0, True)

    def test_should_fail_the_lost_word_of_a_document_that_also_gained_one(self) -> None:
        self.put("dir/b.txt", "one two four")
        code, lines = self.check()
        assert (code, "LOST dir/b.txt three x1" in lines, "GAINED dir/b.txt four x1" in lines) == (1, True, True)

    def test_should_fail_a_document_that_read_ok_and_now_errors(self) -> None:
        code, lines = self.check(env={"XBERG_FAKE_FAIL": "dir/b.txt"})
        assert (code, any(x.startswith("STATUS dir/b.txt baseline=ok now=error rc=1") for x in lines)) == (1, True)

    def test_should_name_the_exit_code_and_second_try_of_an_error(self) -> None:
        code, lines = self.check(env={"XBERG_FAKE_FAIL": "dir/b.txt"})
        assert (
            code,
            "STATUS dir/b.txt baseline=ok now=error rc=1 stderr= (second try; first: rc=1 stderr=)" in lines,
        ) == (
            1,
            True,
        )

    def calls_of(self, rel: str) -> int:
        calls = self.tmp / "calls"
        return calls.read_text().splitlines().count(str(self.root / rel)) if calls.exists() else 0

    def test_should_retry_a_document_that_fails_once(self) -> None:
        env = {
            "XBERG_FAKE_FAIL_ONCE": "dir/b.txt",
            "FAKE_ONCE_MARK": str(self.tmp / "once"),
            "FAKE_CALLS": str(self.tmp / "calls"),
        }
        code, lines = self.check(env=env)
        assert (code, (self.tmp / "once").exists(), lines, self.calls_of("dir/b.txt")) == (0, True, [], 2)

    def test_should_try_a_failing_document_exactly_twice(self) -> None:
        env = {"XBERG_FAKE_FAIL": "dir/b.txt", "FAKE_CALLS": str(self.tmp / "calls")}
        code, _ = self.check(env=env)
        assert (code, self.calls_of("dir/b.txt")) == (1, 2)

    def test_should_read_a_document_that_reads_ok_once(self) -> None:
        code, _ = self.check(env={"FAKE_CALLS": str(self.tmp / "calls")})
        assert (code, self.calls_of("dir/b.txt")) == (0, 1)

    def test_should_print_and_pass_a_document_that_read_error_and_now_reads(self) -> None:
        (self.root / "bad.bin.fixed").write_text("")
        night1 = self.tmp / "night1"
        code, out = self.cli(night1, "--reference", str(self.ref), "--noise-passes", "1")
        lines = [ln for ln in out.splitlines() if not ln.startswith(("CHECKED", "READ "))]
        assert (code, lines) == (0, ["FIXED bad.bin baseline=error now=ok"])
        # The run passes, so the nightly run publishes it and the next night holds the words of the document.
        assert "bad.bin\tok\t3\t" in (night1 / "manifest.tsv").read_text()
        self.ref = night1
        assert self.check() == (0, [])

    def test_should_print_and_pass_a_document_that_read_timeout_and_now_reads(self) -> None:
        timed_out = self.tmp / "timed-out"
        code, _ = self.cli(timed_out, "--noise-passes", "1", "--timeout", "3", env={"XBERG_FAKE_SLOW": "dir/b.txt"})
        assert code == 0
        assert "dir/b.txt\ttimeout\t" in (timed_out / "manifest.tsv").read_text()
        self.ref = timed_out
        code, lines = self.check()
        assert (code, [x for x in lines if "dir/b.txt" in x]) == (0, ["FIXED dir/b.txt baseline=timeout now=ok"])

    def test_should_pass_a_document_that_read_error_and_still_does_not_read(self) -> None:
        # error to timeout is no loss: the reference holds no words of the document
        env = {"XBERG_FAKE_SLOW": "bad.bin"}
        code, lines = self.check("--timeout", "3", env=env)
        assert (code, lines) == (0, [])

    def test_should_fail_a_document_that_read_ok_and_now_times_out(self) -> None:
        env = {"XBERG_FAKE_SLOW": "dir/b.txt"}
        code, lines = self.check("--timeout", "3", env=env)
        assert code == 1
        status = [ln for ln in lines if ln.startswith("STATUS dir/b.txt baseline=ok now=timeout timeout after 3s")]
        assert len(status) == 1
        assert not [ln for ln in lines if ln.startswith("LOST")]

    def test_should_fail_a_document_that_read_ok_and_now_reads_no_words(self) -> None:
        self.put("dir/b.txt", "")
        code, lines = self.check()
        assert (code, [x for x in lines if x.startswith("LOST")]) == (
            1,
            ["LOST dir/b.txt one x1", "LOST dir/b.txt three x1", "LOST dir/b.txt two x1"],
        )

    def test_should_print_the_count_of_documents_by_read_status_on_every_run(self) -> None:
        code, out = self.cli(self.tmp / "counts", "--reference", str(self.ref), "--noise-passes", "1")
        assert (code, f"READ ok={TOTAL - 1} error=1 timeout=0" in out.splitlines()) == (0, True)
        code, out = self.cli(self.tmp / "counts0", "--noise-passes", "1")
        assert (code, f"READ ok={TOTAL - 1} error=1 timeout=0" in out.splitlines()) == (0, True)

    def test_should_fail_a_first_run_in_which_no_document_reads(self) -> None:
        # a binary that lacks a library exits 127 for every document; that run must never become the reference
        broken = self.tmp / "broken"
        code, out = self.cli(broken, "--noise-passes", "1", env={"XBERG_FAKE_FAIL_ALL": "1"})
        assert (code, "UNREAD only 0 of 20 documents read ok; at least 90% must" in out.splitlines()) == (1, True)
        assert f"READ ok=0 error={TOTAL} timeout=0" in out.splitlines()
        # and a later run against those lists fails too, instead of comparing error with error
        self.ref = broken
        code, lines = self.check(env={"XBERG_FAKE_FAIL_ALL": "1"})
        assert (code, any(x.startswith("UNREAD only 0 of 20") for x in lines)) == (1, True)

    def test_should_fail_when_fewer_than_ninety_percent_of_the_documents_read_ok(self) -> None:
        # the reference already holds bad.bin as error: 18 of 20 read ok is the limit, 17 is under it
        code, lines = self.check(env={"XBERG_FAKE_FAIL": "dir/b.txt"})
        assert (code, any(x.startswith("UNREAD") for x in lines)) == (1, False)
        code, lines = self.check(env={"XBERG_FAKE_FAIL": "dir/b.txt|a.txt"})
        assert (code, "UNREAD only 17 of 20 documents read ok; at least 90% must" in lines) == (1, True)

    def test_should_fail_a_reference_that_lists_a_document_as_ok_and_holds_no_words_of_it(self) -> None:
        (self.ref / "words" / "a.txt.tsv").unlink()
        code, lines = self.check()
        assert code == 1
        assert [x for x in lines if x.startswith("INCOMPLETE a.txt ")] != []
        assert not [x for x in lines if x.startswith(("GAINED", "LOST"))]

    def test_should_print_and_pass_a_document_that_the_reference_does_not_list(self) -> None:
        self.put("new.txt", "fresh words")
        subprocess.run(["git", "-C", str(self.root), "add", "new.txt"], check=True)
        assert self.check() == (0, ["NEW new.txt"])

    def test_should_fail_a_listed_document_that_left_the_corpus(self) -> None:
        subprocess.run(["git", "-C", str(self.root), "rm", "-q", "-f", "dir/b.txt"], check=True)
        code, lines = self.check()
        assert (code, "STALE dir/b.txt" in lines) == (1, True)

    def test_should_fail_a_tracked_file_that_is_not_on_disk_instead_of_skipping_it(self) -> None:
        (self.root / "dir/b.txt").unlink()
        code, lines = self.check()
        assert (code, "MISSING dir/b.txt" in lines) == (1, True)
        code, out = self.cli(self.tmp / "nodisk")
        assert (code, "MISSING dir/b.txt" in out) == (1, True)

    def test_should_tolerate_gained_words_of_a_noisy_document_and_fail_its_stable_core(self) -> None:
        env = {"FAKE_COUNTER": str(self.tmp / "counter")}
        code, out = self.cli(self.ref, "--noise-passes", "2", "--jobs", "1", env=env)
        assert code == 0, out
        rows = (self.ref / "manifest.tsv").read_text().splitlines()
        assert [ln.split("\t")[4] for ln in rows if ln.startswith("noisy.txt")] == ["1"]
        assert (self.ref / "words/noisy.txt.tsv").read_text() == "1\tcore\n1\tstable\n1\twords\n"
        assert self.check(env=env) == (0, [])
        code, lines = self.check(env=dict(env, XBERG_PLANT_LOSS="noisy.txt"))
        assert (code, "LOST noisy.txt words x1" in lines) == (1, True)

    def test_should_check_every_document_once_over_two_shards(self) -> None:
        counts = []
        for i in range(2):
            code, out = self.cli(self.tmp / f"s{i}", "--reference", str(self.ref), "--shard", f"{i}/2")
            assert code == 0
            counts.append(int(out.splitlines()[-1].split()[1]))
        assert sum(counts) == TOTAL
        assert all(n > 0 for n in counts)
        merged = self.tmp / "merged"
        code, out = run("merge", "--out", str(merged), "--commit", "abc123", str(self.tmp / "s0"), str(self.tmp / "s1"))
        assert (code, f"MERGED {TOTAL} documents from 2 parts, commit abc123" in out) == (0, True)
        assert (merged / "commit.txt").read_text() == "abc123\n"
        assert (merged / "manifest.tsv").read_text().splitlines()[0] == "# commit abc123"
        assert sorted(p.name for p in (merged / "words").rglob("*.tsv")) == sorted(
            p.name for p in (self.ref / "words").rglob("*.tsv")
        )

    def test_should_split_the_documents_over_two_shards_when_no_reference_exists(self) -> None:
        counts = []
        for i in range(2):
            code, out = self.cli(self.tmp / f"n{i}", "--shard", f"{i}/2")
            assert code == 0
            counts.append(int(out.splitlines()[-1].split()[1]))
        assert sum(counts) == TOTAL
        assert all(n > 0 for n in counts)

    def test_should_give_the_extractor_a_fresh_empty_cache_whatever_the_caller_exports(self) -> None:
        # The fake exits 3 on a shared or non-empty folder, which reads as a STATUS finding.
        assert self.check(env={"XBERG_CACHE_DIR": ""}) == (0, [])

    def test_should_accept_a_lost_word_with_a_ledger_line_for_that_word_and_those_counts(self) -> None:
        self.ledger("a.txt\tpossible\t1\t0\tthe last word is a footer")
        code, out = self.cli(self.tmp / "acc", "--reference", str(self.ref), env={"XBERG_PLANT_LOSS": "a.txt"})
        assert (code, "ACCEPTED a.txt possible 1->0 (ledger line)" in out) == (0, True)

    def test_should_fail_a_lost_word_when_the_ledger_line_names_another_word_or_other_counts(self) -> None:
        wrong = ["a.txt\tgamma\t1\t0", "a.txt\tpossible\t2\t0", "a.txt\tpossible\t1\t1", "dir/b.txt\tpossible\t1\t0"]
        for line in wrong:
            self.ledger(f"{line}\tthe wrong line")
            code, lines = self.check(env={"XBERG_PLANT_LOSS": "a.txt"})
            assert (code, "LOST a.txt possible x1" in lines) == (1, True), line

    def test_should_accept_each_lost_word_only_with_its_own_ledger_line(self) -> None:
        self.put("a.txt", "alpha beta")
        self.ledger("a.txt\tgamma\t1\t0\tdropped on purpose")
        code, lines = self.check()
        assert (code, "LOST a.txt beta x1" in lines, "LOST a.txt possible x1" in lines) == (1, True, True)
        assert not any(x.startswith("LOST a.txt gamma") for x in lines)

    def test_should_fail_a_later_loss_that_a_stale_ledger_line_does_not_name(self) -> None:
        # Night 1 loses `possible` on purpose, a line accepts it and the run writes the next reference.
        self.ledger("a.txt\tpossible\t1\t0\tthe last word is a footer")
        night1 = self.tmp / "night1"
        plant = {"XBERG_PLANT_LOSS": "a.txt"}
        code, _ = self.cli(night1, "--reference", str(self.ref), "--noise-passes", "1", env=plant)
        assert code == 0
        self.ref = night1
        # The line stays, and the extractor still loses the word that the reference lacks.
        assert self.check(env=plant) == (0, [])
        # Night 3 loses `gamma`, one word like night 1. Nothing accepted it.
        self.put("a.txt", "alpha beta beta")
        code, lines = self.check()
        assert (code, "LOST a.txt gamma x1" in lines) == (1, True)

    def test_should_not_accept_a_loss_with_a_ledger_line_that_holds_only_a_count(self) -> None:
        self.ledger("a.txt\t1\ta line that holds only a count")
        done = self.cli_full(self.tmp / "count-only", "--reference", str(self.ref), env={"XBERG_PLANT_LOSS": "a.txt"})
        assert (done.returncode, "ACCEPTED" in done.stdout, "ledger" in done.stderr) == (1, False, True)

    def test_should_read_a_ledger_line_of_a_document_whose_name_starts_with_a_hash(self) -> None:
        self.put("#hash.txt", "some words here")
        subprocess.run(["git", "-C", str(self.root), "add", "#hash.txt"], check=True)
        withhash = self.tmp / "withhash"
        assert self.cli(withhash, "--noise-passes", "1")[0] == 0
        self.ref = withhash
        self.put("#hash.txt", "some words")
        self.ledger("# a comment line", "", "#hash.txt\there\t1\t0\tthe last word is a footer")
        code, out = self.cli(self.tmp / "hash-out", "--reference", str(self.ref), "--noise-passes", "1")
        assert (code, "ACCEPTED #hash.txt here 1->0 (ledger line)" in out.splitlines()) == (0, True)
        assert "LOST" not in out

    def test_should_read_a_hash_line_that_names_the_columns_with_tabs_as_a_comment(self) -> None:
        self.ledger("# path\tword\tcount before\tcount now\treason", "#\t#\t#\t#", "a.txt\tpossible\t1\t0\tan old loss")
        done = self.cli_full(self.tmp / "tab-comment", "--reference", str(self.ref))
        assert (done.returncode, "ledger" in done.stderr) == (0, False)

    def test_should_pass_a_ledger_line_for_a_document_that_lost_nothing(self) -> None:
        self.ledger("a.txt\tpossible\t1\t0\tan old loss that is part of the reference now")
        assert self.check() == (0, [])

    def test_should_never_accept_a_changed_read_status_with_a_ledger_line(self) -> None:
        self.ledger(*(f"dir/b.txt\t{w}\t1\t0\tthe status changed too" for w in ("one", "two", "three")))
        code, lines = self.check(env={"XBERG_FAKE_FAIL": "dir/b.txt"})
        assert (code, any(x.startswith("STATUS dir/b.txt") for x in lines)) == (1, True)

    def test_should_fail_a_document_dropped_by_listing_it_as_tooling(self) -> None:
        self.tooling.write_text(json.dumps(dict(TOOLING, dirs=["scripts", "dir"])))
        code, lines = self.check()
        assert (code, "STALE dir/b.txt" in lines) == (1, True)

    def test_should_accept_a_dropped_document_only_with_a_ledger_line_of_its_word_count(self) -> None:
        self.tooling.write_text(json.dumps(dict(TOOLING, dirs=["scripts", "dir"])))
        self.ledger("dir/b.txt\t*\t2\t0\tthe wrong count")
        assert self.check()[0] == 1
        self.ledger("dir/b.txt\t*\t3\t0\tthe folder holds tooling")
        assert self.check() == (0, [])

    def test_should_end_with_a_message_and_no_traceback_on_a_malformed_ledger_line(self) -> None:
        self.ledger("a.txt possible 1 0 spaces instead of tabs")
        done = self.cli_full(self.tmp / "bad-ledger", "--reference", str(self.ref))
        assert (done.returncode, "Traceback" in done.stderr, "ledger" in done.stderr) == (1, False, True)

    def test_should_fail_a_reference_folder_that_has_no_manifest(self) -> None:
        empty = self.tmp / "empty-reference"
        empty.mkdir()
        done = self.cli_full(self.tmp / "no-manifest", "--reference", str(empty))
        assert (done.returncode, "manifest.tsv" in done.stderr, "NOREFERENCE" in done.stdout) == (1, True, False)

    def test_should_check_a_tracked_document_with_a_non_ascii_name(self) -> None:
        names = ["café.txt", "line break.txt"]
        for rel in names:
            self.put(rel, "some words here")
        subprocess.run(["git", "-C", str(self.root), "add", *names], check=True)
        withdocs = self.tmp / "withdocs"
        code, out = self.cli(withdocs, "--noise-passes", "1")
        assert (code, "MISSING" in out) == (0, False)
        manifest = (withdocs / "manifest.tsv").read_text(encoding="utf-8")
        assert all(f"\n{rel}\tok\t3\t" in manifest for rel in names)
        self.ref = withdocs
        assert self.check() == (0, [])
        self.put("café.txt", "some words")
        code, lines = self.check()
        assert (code, "LOST café.txt here x1" in lines) == (1, True)

    def test_should_end_with_a_message_for_a_file_name_that_a_tsv_cannot_hold(self) -> None:
        self.put("tab\tname.txt", "words")
        subprocess.run(["git", "-C", str(self.root), "add", "tab\tname.txt"], check=True)
        done = self.cli_full(self.tmp / "tabname", "--reference", str(self.ref))
        assert (done.returncode, "Traceback" in done.stderr, "file name" in done.stderr) == (1, False, True)

    def test_should_read_a_document_as_error_when_a_later_pass_fails_after_a_good_first_pass(self) -> None:
        env = {"XBERG_FAKE_OK_FIRST": "a.txt", "FAKE_OK_MARK": str(self.tmp / "okmark")}
        first = self.tmp / "twopass"
        code, out = self.cli(first, "--noise-passes", "2", env=env)
        rows = [ln.split("\t") for ln in (first / "manifest.tsv").read_text().splitlines() if ln.startswith("a.txt\t")]
        assert (code, "READ ok=18 error=2 timeout=0" in out) == (0, True)
        assert (rows[0][1], rows[0][2], (first / "words" / "a.txt.tsv").exists()) == ("error", "0", False)

    def test_should_fail_a_document_that_fails_in_a_later_pass_even_with_a_ledger_line_for_its_words(self) -> None:
        self.ledger("a.txt\talpha\t1\t0\tintended", "a.txt\tbeta\t2\t0\tintended", "a.txt\tgamma\t1\t0\tintended")
        env = {"XBERG_FAKE_OK_FIRST": "a.txt", "FAKE_OK_MARK": str(self.tmp / "okmark")}
        code, lines = self.check("--noise-passes", "2", env=env)
        assert code == 1
        assert [x for x in lines if x.startswith("STATUS a.txt baseline=ok now=error")] != []
        assert not [x for x in lines if x.startswith(("ACCEPTED", "LOST"))]

    def test_should_keep_a_document_whose_name_starts_with_a_hash_in_the_reference(self) -> None:
        self.put("#hash.txt", "some words here")
        subprocess.run(["git", "-C", str(self.root), "add", "#hash.txt"], check=True)
        withhash = self.tmp / "withhash"
        code, _ = self.cli(withhash, "--noise-passes", "1")
        assert code == 0
        self.ref = withhash
        assert self.check() == (0, [])
        self.put("#hash.txt", "some words")
        code, lines = self.check()
        assert (code, "LOST #hash.txt here x1" in lines) == (1, True)

    def test_should_fail_a_reference_whose_word_list_does_not_add_up_to_the_manifest_total(self) -> None:
        with (self.ref / "words" / "a.txt.tsv").open("a", encoding="utf-8") as lst:
            lst.write("1\textra\n")
        code, lines = self.check()
        assert code == 1
        assert [x for x in lines if x.startswith("INCOMPLETE a.txt ")] != []

    def test_should_fail_a_truncated_word_list_that_would_hide_a_loss(self) -> None:
        words = self.ref / "words" / "a.txt.tsv"
        rows = words.read_text(encoding="utf-8").splitlines()
        kept = [row for row in rows if not row.endswith("\tpossible")]
        assert len(kept) == len(rows) - 1
        words.write_text("".join(f"{row}\n" for row in kept), encoding="utf-8")
        code, lines = self.check(env={"XBERG_PLANT_LOSS": "a.txt"})
        assert code == 1
        assert [x for x in lines if x.startswith("INCOMPLETE a.txt ")] != []
        assert not [x for x in lines if x.startswith("LOST")]

    def test_should_pass_an_empty_word_list_whose_manifest_total_is_zero(self) -> None:
        assert (self.ref / "words" / "empty.txt.tsv").read_text() == ""
        assert [r for r in (self.ref / "manifest.tsv").read_text().splitlines() if r.startswith("empty.txt\tok\t0\t")]
        assert self.check() == (0, [])

    def test_should_refuse_an_output_folder_that_is_the_reference_before_it_writes(self) -> None:
        before = (self.ref / "words" / "a.txt.tsv").read_text()
        for alias in (str(self.ref), str(self.ref) + "/."):
            done = self.cli_full(
                self.ref, "--reference", alias, "--noise-passes", "1", env={"XBERG_PLANT_LOSS": "a.txt"}
            )
            assert (done.returncode, "same folder" in done.stderr, "Traceback" in done.stderr) == (1, True, False)
            assert (self.ref / "words" / "a.txt.tsv").read_text() == before

    def test_should_refuse_an_output_folder_that_reaches_the_reference_by_a_link_or_a_relative_path(self) -> None:
        before = (self.ref / "words" / "a.txt.tsv").read_text()
        link = self.tmp / "link-to-reference"
        link.symlink_to(self.ref, target_is_directory=True)
        plant = {"XBERG_PLANT_LOSS": "a.txt"}
        for out, reference, cwd in [
            (self.ref, link, None),
            (link, self.ref, None),
            ("reference", "td/../reference", self.tmp),
        ]:
            done = self.cli_full(out, "--reference", str(reference), "--noise-passes", "1", env=plant, cwd=cwd)
            assert (done.returncode, "same folder" in done.stderr, "Traceback" in done.stderr) == (1, True, False)
            assert (self.ref / "words" / "a.txt.tsv").read_text() == before

    def test_should_stop_a_check_that_requires_a_reference_when_none_exists(self) -> None:
        out = self.tmp / "required"
        done = self.cli_full(out, "--reference", str(self.tmp / "none"), "--require-reference")
        assert (done.returncode, "NOREFERENCE" in done.stdout, out.exists()) == (1, False, False)
        assert "no reference lists" in done.stderr
        done = self.cli_full(out, "--reference", str(self.ref), "--require-reference", "--noise-passes", "1")
        assert done.returncode == 0

    def test_should_pass_the_require_reference_flag_in_the_command_of_the_local_check_task_only(self) -> None:
        tasks = tomllib.loads((SCRIPT.parents[2] / "mise-tasks" / "corpus.toml").read_text(encoding="utf-8"))
        flagged = {
            name: "--require-reference" in " ".join([task["run"]] if isinstance(task["run"], str) else task["run"])
            for name, task in tasks.items()
            if name.startswith("corpus:baseline")
        }
        assert flagged == {"corpus:baseline:write": False, "corpus:baseline:check": True, "corpus:baseline:test": False}


class TessdataTests(unittest.TestCase):
    def test_should_fail_when_the_checksum_through_shasum_does_not_match(self) -> None:
        done, calls = self.stage(1)
        assert (done.returncode != 0, calls.read_text().count("-a 256 --check")) == (True, 1), done.stderr
        assert done.stdout == ""

    def test_should_check_the_checksum_with_shasum_when_sha256sum_is_missing(self) -> None:
        done, calls = self.stage(0)
        assert (done.returncode, calls.read_text().count("-a 256 --check")) == (0, 2), done.stderr

    def stage(self, shasum_exit: int) -> tuple[subprocess.CompletedProcess[str], Path]:
        """Run the helper with a fake curl and a fake `shasum` that drains its input and exits `shasum_exit`."""
        tmp = Path(tempfile.mkdtemp(prefix="corpus-tessdata-test-"))
        self.addCleanup(shutil.rmtree, tmp)
        fakes = tmp / "bin"
        fakes.mkdir()
        (fakes / "curl").write_text(
            '#!/bin/sh\nwhile [ $# -gt 0 ]; do [ "$1" = --output ] && echo data > "$2"; shift; done\n'
        )
        (fakes / "shasum").write_text(
            f'#!/bin/sh\necho "$@" >> {tmp / "calls"}\nwhile read -r _; do :; done\nexit {shasum_exit}\n'
        )
        (fakes / "mkdir").symlink_to(shutil.which("mkdir") or "/bin/mkdir")
        for fake in ("curl", "shasum"):
            (fakes / fake).chmod(0o700)
        script = SCRIPT.with_name("corpus-baseline-tessdata.sh")
        bash = shutil.which("bash") or "/bin/bash"
        done = subprocess.run(
            [bash, str(script), str(tmp / "data")],
            capture_output=True,
            text=True,
            env={"PATH": str(fakes), "BASH_ENV": ""},
            check=False,
        )
        return done, tmp / "calls"


class MergeTests(unittest.TestCase):
    def test_should_merge_the_manifest_rows_sorted_and_keep_the_commit(self) -> None:
        tmp = Path(tempfile.mkdtemp(prefix="corpus-merge-test-"))
        self.addCleanup(shutil.rmtree, tmp)
        for name, docs in (("p0", ["m.txt", "z.txt"]), ("p1", ["a.txt"])):
            (tmp / name / "words").mkdir(parents=True)
            rows = "".join(f"{doc}\tok\t1\t0\t0\t3\n" for doc in docs)
            (tmp / name / "manifest.tsv").write_text(f"# test_documents pin1\n{rows}")
            for doc in docs:
                (tmp / name / "words" / f"{doc}.tsv").write_text("1\tword\n")
        code, _ = run("merge", "--out", str(tmp / "m"), "--commit", "c0ffee", str(tmp / "p0"), str(tmp / "p1"))
        rows = (tmp / "m" / "manifest.tsv").read_text().splitlines()
        assert code == 0
        assert [r.split("\t")[0] for r in rows if not r.startswith("#")] == ["a.txt", "m.txt", "z.txt"]
        assert len(list((tmp / "m" / "words").glob("*.tsv"))) == 3
        assert rows[:2] == ["# commit c0ffee", "# test_documents pin1"]

    def test_should_merge_a_row_whose_document_name_starts_with_a_hash(self) -> None:
        tmp = Path(tempfile.mkdtemp(prefix="corpus-merge-test-"))
        self.addCleanup(shutil.rmtree, tmp)
        (tmp / "p0").mkdir()
        (tmp / "p0" / "manifest.tsv").write_text(
            "# test_documents pin1\n#h.txt\tok\t1\t0\t0\t3\nb.txt\tok\t1\t0\t0\t3\n"
        )
        code, _ = run("merge", "--out", str(tmp / "m"), "--commit", "c0ffee", str(tmp / "p0"))
        rows = (tmp / "m" / "manifest.tsv").read_text().splitlines()
        assert (code, [r.split("\t")[0] for r in rows if "\t" in r]) == (0, ["#h.txt", "b.txt"])


class WordTests(unittest.TestCase):
    def test_should_count_nfc_runs_without_case_folding(self) -> None:
        spec = importlib.util.spec_from_file_location("corpus_baseline", SCRIPT)
        assert spec
        assert spec.loader
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        text = "Café café Café, 3.14 snake_case"  # a decomposed and a composed Cafe are one word
        assert dict(mod.words_of(text)) == {"Café": 2, "café": 1, "3": 1, "14": 1, "snake_case": 1}


if __name__ == "__main__":
    unittest.main()

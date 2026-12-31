"""Exercise scripts/ci/corpus-baseline.py through its command line, with a fake extractor."""

from __future__ import annotations

import argparse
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
from typing import Any

SCRIPT = Path(__file__).with_name("corpus-baseline.py").resolve()

# The fake `xberg extract`. It refuses a call that lacks the flags the check must pass, reads the document
# as UTF-8 text and prints the CLI's JSON shape. XBERG_PLANT_LOSS drops the last word of a document whose
# path ends with the value (the last XBERG_PLANT_LOSS_WORDS words when set), XBERG_FAKE_FAIL makes such a document
# exit 1 (`|` splits several paths), and
# FAKE_COUNTER makes noisy.txt gain a different word on every call. XBERG_FAKE_FAIL_ONCE makes such a document fail
# on its first call only, XBERG_FAKE_FAIL_ALL makes every call exit 127 like a binary that lacks a library, and
# XBERG_FAKE_SLOW makes such a document sleep past any timeout, and XBERG_FAKE_OK_FIRST makes such a document read ok
# once (FAKE_OK_MARK names the file that records it) and exit 1 on every later call.
# XBERG_FAKE_STDERR is the text that a failing document writes to stderr. A file `<document>.out` replaces the text
# that the fake reads from the document, and XBERG_FAKE_OCR makes a document whose path ends with the value read
# through OCR, as a `.scan` document always does.
# XBERG_FAKE_EMPTY makes such a document read ok with no words (`|` splits several paths).
# FAKE_CALLS names a file that receives the path of every call. FAKE_DIR names a folder that holds one file for each
# fake process that runs: XBERG_FAKE_SLOW_FOR (`suffix:seconds|...`) makes such a document read ok after that many
# seconds, and XBERG_FAKE_ALONE makes such a document exit 137 while another fake process runs.
FAKE = """#!/usr/bin/env python3
import json, os, re, sys, time
args = sys.argv[1:]
cache = os.environ.get("XBERG_CACHE_DIR", "")
if not cache or not os.path.isdir(cache) or os.listdir(cache):
    sys.exit(3)
for flag in ("--no-cache", "--ocr-no-cache"):
    if flag not in args:
        sys.exit(4)
path = args[1]
calls = os.environ.get("FAKE_CALLS")
if calls:
    open(calls, "a").write(path + "\\n")
fake_dir = os.environ.get("FAKE_DIR")
if fake_dir:
    os.makedirs(fake_dir, exist_ok=True)
    mine = os.path.join(fake_dir, str(os.getpid()))
    open(mine, "w").close()
    import atexit
    atexit.register(lambda: os.path.exists(mine) and os.remove(mine))
    for spec in filter(None, os.environ.get("XBERG_FAKE_SLOW_FOR", "").split("|")):
        suffix, seconds = spec.rsplit(":", 1)
        if path.endswith(suffix):
            time.sleep(float(seconds))
    alone = os.environ.get("XBERG_FAKE_ALONE")
    if alone and path.endswith(alone):
        time.sleep(0.3)
        for name in os.listdir(fake_dir):
            if name != str(os.getpid()):
                try:
                    os.kill(int(name), 0)
                    sys.exit(137)
                except (OSError, ValueError):
                    pass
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
    sys.stderr.write(os.environ.get("XBERG_FAKE_STDERR", ""))
    sys.exit(1)
side = path + ".out"
text = open(side if os.path.exists(side) else path, encoding="utf-8").read()
empty = os.environ.get("XBERG_FAKE_EMPTY")
if empty and any(path.endswith(s) for s in empty.split("|")):
    text = ""
plant = os.environ.get("XBERG_PLANT_LOSS")
if "--content-format" in args:
    output_format = args[args.index("--content-format") + 1]
elif "--config" in args:
    with open(args[args.index("--config") + 1], encoding="utf-8") as config:
        output_format = json.load(config).get("output_format", "plain")
else:
    output_format = "plain"
if output_format in ("markdown", "md"):
    text = "## " + text
    plant = os.environ.get("XBERG_PLANT_MARKDOWN_LOSS", plant)
if plant and path.endswith(plant):
    text = re.sub(r"(?:\\s*\\w+){%d}\\s*$" % int(os.environ.get("XBERG_PLANT_LOSS_WORDS", "1")), "", text)
counter = os.environ.get("FAKE_COUNTER")
if counter and path.endswith("noisy.txt"):
    n = int(open(counter).read()) + 1 if os.path.exists(counter) else 1
    open(counter, "w").write(str(n))
    text += f" extra{n}"
ocr = path.endswith(".scan") or path.endswith(os.environ.get("XBERG_FAKE_OCR") or "\\0")
mime = "image/tiff" if path.endswith(".scan") else "text/plain"
print(json.dumps({"result": {"content": text, "mime_type": mime, "metadata": {"ocr_used": ocr}}}))
"""

# The stand-in for `tesseract`: it prints the words of `<image>.ocr` as the TSV of the real one, and no word with no such
# file. It fails when `<image>.fail` exists. `word~40` gives the word a confidence of 40, else it is 96. A page that pdftoppm made is looked up by its name
# in the folder FAKE_TESSERACT_PAGES. FAKE_TESSERACT_VERSION is the version that it names, FAKE_TESSERACT_CALLS a file
# that receives the path of each page, and FAKE_TESSERACT_SLEEP the seconds that a page takes. ~keep
FAKE_TESSERACT = """#!/usr/bin/env python3
import os, sys, time
if sys.argv[1] == "--version":
    print("tesseract " + os.environ.get("FAKE_TESSERACT_VERSION", "5.0.0"))
    sys.exit(0)
image = sys.argv[1]
if os.environ.get("FAKE_TESSERACT_CALLS"):
    open(os.environ["FAKE_TESSERACT_CALLS"], "a").write(image + "\\n")
time.sleep(float(os.environ.get("FAKE_TESSERACT_SLEEP", "0")))
pages = os.environ.get("FAKE_TESSERACT_PAGES")
if pages and image.endswith(".pgm"):
    image = os.path.join(pages, os.path.basename(image))
if "tessedit_create_tsv=1" not in sys.argv or os.path.exists(image + ".fail"):
    sys.exit(1)
print("\\t".join("level page_num block_num par_num line_num word_num left top width height conf text".split()))
for n, line in enumerate(open(image + ".ocr", encoding="utf-8") if os.path.exists(image + ".ocr") else [], 1):
    print("\\t".join(["4", "1", "1", "1", str(n), "0", "0", "0", "0", "0", "-1", ""]))
    for word in line.split():
        text, _, sure = word.partition("~")
        print("\\t".join(["5", "1", "1", "1", str(n), "1", "0", "0", "0", "0", sure or "96", text]))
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


class CheckCase(unittest.TestCase):
    """The fixture of the word check: a corpus, a fake extractor and a reference."""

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
        # the one reading of the scanned page; no `git add` lists it, so it is no document of the corpus ~keep
        self.put("ground_truth/scan/page.txt", DOCS["page.scan"])
        (self.root / "corpus.lock.json").write_text(json.dumps({"objects": {"only-in-lock.txt": {}}}))
        self.tooling = self.tmp / "tooling.json"
        self.tooling.write_text(json.dumps(TOOLING))
        self.config = self.tmp / "config.json"
        self.config.write_text(json.dumps({"output_format": "plain"}))
        self.ledger_path = self.tmp / "ledger.tsv"
        subprocess.run(["git", "-C", str(self.root), "init", "-q"], check=True)
        subprocess.run(["git", "-C", str(self.root), "add", *DOCS], check=True)
        self.exe = self.tmp / "fake-xberg"
        self.exe.write_text(FAKE)
        self.exe.chmod(0o700)
        self.tools = self.tmp / "tools"
        self.tools.mkdir()
        (self.tools / "tesseract").write_text(FAKE_TESSERACT)
        (self.tools / "tesseract").chmod(0o700)
        code, out = self.cli(self.ref, "--noise-passes", "1")
        assert code == 0, out

    def with_tools(self, env: dict[str, str] | None) -> dict[str, str]:
        """The environment of a run: the stand-in `tesseract` comes first on the PATH, unless `env` sets its own."""
        return {"PATH": f"{self.tools}{os.pathsep}{os.environ['PATH']}", **(env or {})}

    def cli_full(
        self, out: Path | str, *extra: str, env: dict[str, str] | None = None, cwd: Path | None = None
    ) -> subprocess.CompletedProcess[str]:
        args = ["--exe", str(self.exe), "--root", str(self.root), "--jobs", "2", "--tooling", str(self.tooling)]
        args += ["--config", str(self.config), "--ledger", str(self.ledger_path), "--out", str(out)]
        return run_full("run", *args, *extra, env=self.with_tools(env), cwd=cwd)

    def merge_reference(self, revision: str) -> None:
        merged = self.tmp / "merged-reference"
        done = run_full("merge", "--out", str(merged), "--commit", revision, str(self.ref))
        assert done.returncode == 0, done.stderr
        self.ref = merged

    def put(self, rel: str, text: str) -> None:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def read_as(self, rel: str, text: str) -> None:
        """The fake extractor reads the document as `text` from now on; the file stays whole and is its own reading."""
        self.put(f"{rel}.out", text)

    def ledger(self, *lines: str) -> None:
        self.ledger_path.write_text("".join(f"{ln}\n" for ln in lines))

    def cli(self, out: Path, *extra: str, env: dict[str, str] | None = None) -> tuple[int, str]:
        args = ["--exe", str(self.exe), "--root", str(self.root), "--jobs", "2", "--tooling", str(self.tooling)]
        args += ["--config", str(self.config), "--ledger", str(self.ledger_path), "--out", str(out)]
        return run("run", *args, *extra, env=self.with_tools(env))

    def calls_of(self, rel: str) -> int:
        calls = self.tmp / "calls"
        return calls.read_text().splitlines().count(str(self.root / rel)) if calls.exists() else 0

    def check(self, *extra: str, env: dict[str, str] | None = None) -> tuple[int, list[str]]:
        """Run against the reference; the lines are the findings, without the summary and the accepted lines."""
        self.runs += 1
        out = self.tmp / f"out-{self.runs}"
        code, text = self.cli(out, "--reference", str(self.ref), "--noise-passes", "1", *extra, env=env)
        return code, [ln for ln in text.splitlines() if not ln.startswith(("CHECKED", "READ ", NOISE))]


class MarkdownReferenceTests(CheckCase):
    def markdown_reference(self) -> tuple[Path, str]:
        part = self.tmp / "markdown-part"
        code, output = self.cli(part, "--output-format", "markdown", "--noise-passes", "1")
        assert code == 0 and "NOREFERENCE" in output
        receipt = json.loads((part / "findings.json").read_text())
        assert not receipt["words_graded"], "writing a reference is not grading"
        reference = self.tmp / "markdown-reference"
        revision = "b" * 40
        merged = run_full("merge", "--out", str(reference), "--commit", revision, str(part))
        assert merged.returncode == 0, merged.stderr
        assert "# output-format markdown\n" in (reference / "manifest.tsv").read_text()
        assert "# output-format plain\n" in (self.ref / "manifest.tsv").read_text()
        return reference, revision

    def test_detects_only_markdown_loss_against_its_pinned_reference(self) -> None:
        reference, revision = self.markdown_reference()
        args = (
            "--output-format",
            "markdown",
            "--reference",
            str(reference),
            "--reference-commit",
            revision,
            "--noise-passes",
            "1",
        )
        clean = self.tmp / "markdown-clean"
        done = self.cli_full(clean, *args)
        assert done.returncode == 0, done.stdout + done.stderr
        report = json.loads((clean / "findings.json").read_text())
        assert report["words_graded"] and "a.txt" in report["ok"] and not report["rows"]

        loss = {"XBERG_PLANT_MARKDOWN_LOSS": "a.txt"}
        broken = self.tmp / "markdown-broken"
        done = self.cli_full(broken, *args, env=loss)
        assert done.returncode == 1 and "LOST a.txt possible x1" in done.stdout
        report = json.loads((broken / "findings.json").read_text())
        assert report["words_graded"] and [row["path"] for row in report["rows"]] == ["a.txt"]
        assert report["reference"]["commit"] == revision

        code, lines = self.check(env=loss)
        assert code == 0 and all(not line.startswith("LOST") for line in lines)

    def test_markdown_preserves_read_failures_and_requires_its_reference_pin(self) -> None:
        reference, revision = self.markdown_reference()
        args = ("--output-format", "markdown", "--reference", str(reference), "--noise-passes", "1")
        calls = self.tmp / "calls"
        done = self.cli_full(self.tmp / "no-pin", *args, env={"FAKE_CALLS": str(calls)})
        assert done.returncode != 0 and "requires --reference-commit" in done.stderr
        done = self.cli_full(
            self.tmp / "wrong-pin", *args, "--reference-commit", "a" * 40, env={"FAKE_CALLS": str(calls)}
        )
        assert done.returncode != 0 and "does not record the pinned commit" in done.stderr
        assert not calls.exists(), "an unpinned reference must stop before extraction"

        failed = self.tmp / "markdown-read-failure"
        done = self.cli_full(failed, *args, "--reference-commit", revision, env={"XBERG_FAKE_FAIL": "a.txt"})
        assert done.returncode == 1 and "STATUS a.txt baseline=ok now=error" in done.stdout
        report = json.loads((failed / "findings.json").read_text())
        assert "a.txt" not in report["ok"]
        assert [row["path"] for row in report["rows"]] == ["a.txt"]

    def test_markdown_config_requires_pin_and_cli_plain_overrides_it(self) -> None:
        reference, revision = self.markdown_reference()
        self.config.write_text(json.dumps({"output_format": "markdown"}))
        args = ("--reference", str(reference), "--noise-passes", "1")
        calls = self.tmp / "calls"
        done = self.cli_full(self.tmp / "config-no-pin", *args, env={"FAKE_CALLS": str(calls)})
        assert done.returncode != 0 and "requires --reference-commit" in done.stderr
        assert not calls.exists()

        output = self.tmp / "config-pinned"
        done = self.cli_full(output, *args, "--reference-commit", revision, env={"XBERG_PLANT_MARKDOWN_LOSS": "a.txt"})
        assert done.returncode == 1 and "LOST a.txt possible x1" in done.stdout
        assert json.loads((output / "findings.json").read_text())["words_graded"]

        code, lines = self.check("--output-format", "plain", env={"XBERG_PLANT_MARKDOWN_LOSS": "a.txt"})
        assert code == 0, lines

    def test_markdown_alias_requires_pin_and_grades_against_canonical_reference(self) -> None:
        reference, revision = self.markdown_reference()
        for output_format in ("markdown", "md"):
            with self.subTest(output_format=output_format):
                self.config.write_text(json.dumps({"output_format": output_format}))
                args = ("--reference", str(reference), "--noise-passes", "1")
                calls = self.tmp / f"calls-{output_format}"
                done = self.cli_full(self.tmp / f"no-pin-{output_format}", *args, env={"FAKE_CALLS": str(calls)})
                assert done.returncode != 0 and "requires --reference-commit" in done.stderr
                assert not calls.exists(), "checking provenance must run before extraction"

                output = self.tmp / f"pinned-{output_format}"
                done = self.cli_full(
                    output,
                    *args,
                    "--reference-commit",
                    revision,
                    env={"XBERG_PLANT_MARKDOWN_LOSS": "a.txt"},
                )
                assert done.returncode == 1 and "LOST a.txt possible x1" in done.stdout
                assert "# output-format markdown\n" in (output / "manifest.tsv").read_text()
                report = json.loads((output / "findings.json").read_text())
                assert report["words_graded"] and report["reference"]["commit"] == revision

    def test_plain_alias_grades_with_the_shipped_ledger_and_historical_alias(self) -> None:
        relative = "docbook/docbook-reader.docbook"
        prose = "each original source sentence contains many"
        self.put(relative, prose)
        subprocess.run(["git", "-C", str(self.root), "add", "--", relative], check=True)
        reference = self.tmp / "plain-ledger-reference"
        done = self.cli_full(reference, "--noise-passes", "1")
        assert done.returncode == 0, done.stdout + done.stderr
        self.read_as(relative, prose.removesuffix(" many"))
        for output_format, reference_format in (("plain", "plain"), ("text", "plain"), ("plain", "text")):
            with self.subTest(output_format=output_format, reference_format=reference_format):
                self.config.write_text(json.dumps({"output_format": output_format}))
                manifest = reference / "manifest.tsv"
                manifest.write_text(
                    manifest.read_text().replace("# output-format plain\n", f"# output-format {reference_format}\n")
                )
                output = self.tmp / f"plain-ledger-{output_format}-{reference_format}"
                done = run_full(
                    "run",
                    "--exe",
                    str(self.exe),
                    "--root",
                    str(self.root),
                    "--tooling",
                    str(self.tooling),
                    "--config",
                    str(self.config),
                    "--out",
                    str(output),
                    "--reference",
                    str(reference),
                    "--noise-passes",
                    "1",
                    env=self.with_tools(None),
                )
                assert done.returncode == 0, done.stdout + done.stderr
                assert f"ACCEPTED {relative} many 1->0 (ledger line)" in done.stdout
                assert "# output-format plain\n" in (output / "manifest.tsv").read_text()
                assert json.loads((output / "findings.json").read_text())["words_graded"]

    def test_outdated_markdown_lists_cannot_pass_without_grading(self) -> None:
        reference, revision = self.markdown_reference()
        manifest = reference / "manifest.tsv"
        manifest.write_text(manifest.read_text().replace("# words-format 2\n", "# words-format 1\n"))
        for selection, output_format in (("cli", "plain"), ("config", "markdown"), ("alias", "md")):
            with self.subTest(selection=selection):
                override = ("--output-format", "markdown") if selection == "cli" else ()
                self.config.write_text(json.dumps({"output_format": output_format}))
                output = self.tmp / f"markdown-outdated-{selection}"
                done = self.cli_full(
                    output,
                    *override,
                    "--reference",
                    str(reference),
                    "--reference-commit",
                    revision,
                    "--noise-passes",
                    "1",
                )
                assert done.returncode == 1 and "FORMAT the Markdown reference needs word-list format" in done.stdout
                report = json.loads((output / "findings.json").read_text())
                assert not report["words_graded"]
                assert [row["kind"] for row in report["run"]] == ["FORMAT"]


class CheckTests(CheckCase):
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
        self.read_as("a.txt", "alpha beta gamma possible")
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
        self.read_as("dir/b.txt", "one two four")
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

    def test_should_retry_a_document_that_fails_once(self) -> None:
        env = {
            "XBERG_FAKE_FAIL_ONCE": "dir/b.txt",
            "FAKE_ONCE_MARK": str(self.tmp / "once"),
            "FAKE_CALLS": str(self.tmp / "calls"),
        }
        code, lines = self.check(env=env)
        want = (0, True, ["RECOVERED dir/b.txt"], 2)
        assert (code, (self.tmp / "once").exists(), lines, self.calls_of("dir/b.txt")) == want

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
        code, lines = self.check("--timeout", "3", "--retry-timeout", "3", env=env)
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

    def test_should_fail_a_shard_that_holds_no_document(self) -> None:
        # 21 documents over 50 shards leave the last shard empty: 0 of 0 read ok is no pass
        for extra in ([], ["--reference", str(self.ref)]):
            with self.subTest(reference=bool(extra)):
                code, out = self.cli(self.tmp / f"empty{len(extra)}", "--shard", "49/50", "--noise-passes", "1", *extra)
                assert code == 1
                assert "UNREAD only 0 of 0 documents read ok; at least 90% must" in out.splitlines()

    def test_should_fail_a_shard_that_holds_fewer_than_ninety_percent_of_the_documents_of_the_reference(self) -> None:
        # a corpus that lost documents: the ledger accepts each removal and every document left reads, so the count fails
        self.put("bad.bin.fixed", "")
        self.ledger(*(f"many/m{i:02d}.txt\t*\t2\t0\tremoved" for i in range(13)))
        removed = [f"many/m{i:02d}.txt" for i in range(13)]

        def findings(count: int) -> tuple[int, list[str]]:
            self.tooling.write_text(json.dumps(dict(TOOLING, globs=[*TOOLING["globs"], *removed[:count]])))
            code, lines = self.check()
            return code, [ln for ln in lines if not ln.startswith("FIXED")]

        # 18 of 20 documents is the floor, 17 is under it
        assert findings(2) == (0, [])
        shrunk = "SHRUNK the shard holds 17 of the 20 reference documents of its slot; at least 90%"
        assert findings(3) == (1, [shrunk])
        assert findings(13) == (1, [shrunk.replace("17", "7")])


class ReadingOrderTests(CheckCase):
    def test_should_report_wrong_prose_order_and_alternate_caption_order_without_failing(self) -> None:
        # A question should precede its answer. A caption can be read before or after a figure.
        self.read_as("a.txt", "Question asks where? Answer replies here.")
        self.read_as("dir/b.txt", "Caption shows regions. Diagram maps locations.")
        code, log = self.cli(self.ref)
        assert code == 0, log
        self.read_as("a.txt", "Answer replies here. Question asks where?")
        self.read_as("dir/b.txt", "Diagram maps locations. Caption shows regions.")

        out = self.tmp / "ordered"
        done = self.cli_full(out, "--reference", str(self.ref))
        assert done.returncode == 0, done.stdout
        assert "ORDER" not in done.stdout
        assert [line for line in done.stderr.splitlines() if line.startswith("ORDER-CHANGED")] == [
            "ORDER-CHANGED a.txt moved=3 shared=6",
            "ORDER-CHANGED dir/b.txt moved=3 shared=6",
        ]
        findings = json.loads((out / "findings.json").read_text())
        assert not findings["rows"] and not findings["run"]
        for rel in ("a.txt", "dir/b.txt"):
            assert (out / "words" / (rel + ".tsv")).read_bytes() == (self.ref / "words" / (rel + ".tsv")).read_bytes()

    def test_should_skip_order_with_a_legacy_reference_and_keep_stable_samples(self) -> None:
        old_order = self.ref / "order/a.txt.tsv"
        old_order.unlink()
        self.read_as("a.txt", "possible beta gamma beta alpha")
        only = self.tmp / "only"
        only.write_text("a.txt\n")
        out = self.tmp / "legacy"
        done = self.cli_full(out, "--reference", str(self.ref), "--only", str(only))
        assert done.returncode == 0, done.stdout
        assert "ORDER" not in done.stdout
        assert "ORDER compared=0 changed=0 unavailable=1" in done.stderr
        assert "ORDER-CHANGED" not in done.stderr
        assert not old_order.exists()
        assert (out / "order/a.txt.tsv").is_file()

    def test_should_skip_unstable_order_when_counts_match(self) -> None:
        mod = load_script()
        first = {"status": "ok", "words": mod.words_of("alpha beta gamma")}
        reordered = {"status": "ok", "words": mod.words_of("gamma beta alpha")}
        sidecar = self.tmp / "order.tsv"
        mod.write_order(sidecar, [{"a.txt": first}, {"a.txt": first}], "a.txt", first)
        assert sidecar.is_file()
        assert first["words"] == reordered["words"]
        mod.write_order(sidecar, [{"a.txt": first}, {"a.txt": reordered}], "a.txt", first)
        assert not sidecar.exists()

        runs = [{"a.txt": first}, {"a.txt": {**first, "status": "timeout"}}]
        selected, _, _ = mod.stable_core(runs, "a.txt")
        mod.write_order(sidecar, runs, "a.txt", selected)
        assert not sidecar.exists()

    def test_should_skip_order_across_formats_and_keep_the_existing_format_failure(self) -> None:
        self.read_as("a.txt", "possible beta gamma beta alpha")
        self.config.write_text(json.dumps({"output_format": "markdown"}))
        revision = "b" * 40
        self.merge_reference(revision)
        only = self.tmp / "only"
        only.write_text("a.txt\n")
        out = self.tmp / "cross-format"
        done = self.cli_full(out, "--reference", str(self.ref), "--reference-commit", revision, "--only", str(only))
        assert done.returncode == 1, (done.stdout, done.stderr)
        assert "FORMAT the reference names the output format plain, this run reads markdown" in done.stdout
        assert "ORDER" not in done.stdout
        assert "ORDER compared=0 changed=0 unavailable=1" in done.stderr
        assert "ORDER-CHANGED" not in done.stderr
        findings = json.loads((out / "findings.json").read_text())
        assert [finding["kind"] for finding in findings["run"]] == ["FORMAT"]


class ReferenceTests(CheckCase):
    def test_should_not_let_new_documents_stand_in_for_reference_documents_that_a_shard_dropped(self) -> None:
        # three reference documents leave with a ledger line each, and four new documents arrive: the run reads 21
        # documents, but only 17 of the 20 reference documents are held
        removed = [f"many/m{i:02d}.txt" for i in range(3)]
        self.tooling.write_text(json.dumps(dict(TOOLING, globs=[*TOOLING["globs"], *removed])))
        self.ledger(*(f"{rel}\t*\t2\t0\tremoved" for rel in removed))
        fresh = [f"new/n{i}.txt" for i in range(4)]
        for rel in fresh:
            self.put(rel, "brand new words")
        subprocess.run(["git", "-C", str(self.root), "add", *fresh], check=True)
        code, lines = self.check()
        assert (code, [x for x in lines if x.startswith("SHRUNK")]) == (
            1,
            ["SHRUNK the shard holds 17 of the 20 reference documents of its slot; at least 90%"],
        )
        # the same drop with one new document fewer than needed to matter still fails; two dropped documents pass
        self.tooling.write_text(json.dumps(dict(TOOLING, globs=[*TOOLING["globs"], *removed[:2]])))
        self.ledger(*(f"{rel}\t*\t2\t0\tremoved" for rel in removed[:2]))
        assert [x for x in self.check()[1] if x.startswith("SHRUNK")] == []

    def test_should_fail_a_run_in_which_every_document_reads_ok_with_no_words(self) -> None:
        # no reference: 19 documents read ok, none holds a word, so the lists must never become the reference
        every = "|".join([*DOCS, "only-in-lock.txt"])
        empty = {"XBERG_FAKE_EMPTY": every}
        code, out = self.cli(self.tmp / "hollow", "--noise-passes", "1", env=empty)
        assert (code, f"READ ok={TOTAL - 1} error=1 timeout=0" in out.splitlines()) == (1, True)
        assert "EMPTY only 0 of 19 documents that read ok hold words; at least 50%" in out.splitlines()
        # against the reference: the same run fails on the share and on the total, never on the read status
        code, lines = self.check(env=empty)
        assert code == 1
        assert not [x for x in lines if x.startswith("UNREAD")]
        assert "EMPTY 0 of the 18 documents with words in the reference hold words; at least 90%" in lines
        assert any(
            x.startswith("THIN the documents of the reference hold 0 words, the reference holds ") for x in lines
        )

    def test_should_fail_a_run_in_which_too_few_documents_with_words_keep_them(self) -> None:
        # a.txt becomes long, so the total stays over 90% of the reference while two short documents go empty
        self.put("a.txt", " ".join(f"w{i}" for i in range(300)))
        assert self.cli(self.ref, "--noise-passes", "1")[0] == 0
        empty = {"XBERG_FAKE_EMPTY": "many/m00.txt|many/m01.txt"}
        code, lines = self.check(env=empty)
        wanted = "EMPTY 16 of the 18 documents with words in the reference hold words; at least 90%"
        assert (code, [x for x in lines if x.startswith(("EMPTY", "THIN"))]) == (1, [wanted])
        # one empty document leaves 17 of 18, over the floor of 16.2
        code, lines = self.check(env={"XBERG_FAKE_EMPTY": "many/m00.txt"})
        assert [x for x in lines if x.startswith(("EMPTY", "THIN"))] == []

    def test_should_fail_a_run_whose_documents_keep_their_words_in_name_only(self) -> None:
        # every document still holds a word, but a.txt falls from 300 words to 1: under 90% of the reference total
        self.put("a.txt", " ".join(f"w{i}" for i in range(300)))
        assert self.cli(self.ref, "--noise-passes", "1")[0] == 0
        self.put("a.txt", "w0")
        code, lines = self.check()
        thin = [x for x in lines if x.startswith(("EMPTY", "THIN"))]
        assert (code, [x.split(" ")[0] for x in thin]) == (1, ["THIN"])
        assert thin[0].startswith("THIN the documents of the reference hold ")

    def test_should_judge_a_run_by_the_fixed_floor_when_the_reference_holds_no_words(self) -> None:
        # a reference that an empty run left behind must not lock the check: a run with words passes, an empty one fails
        every = "|".join([*DOCS, "only-in-lock.txt"])
        assert self.cli(self.ref, "--noise-passes", "1", env={"XBERG_FAKE_EMPTY": every})[0] == 1
        assert self.check()[0] == 0
        code, lines = self.check(env={"XBERG_FAKE_EMPTY": every})
        assert (code, "EMPTY only 0 of 19 documents that read ok hold words; at least 50%" in lines) == (1, True)

    def test_should_pass_a_run_in_which_half_of_the_documents_that_read_hold_words(self) -> None:
        # 19 documents read ok and empty.txt has no words: eight more empty ones leave 10 of 19, nine leave 9
        names = [f"many/m{i:02d}.txt" for i in range(9)]
        half = {"XBERG_FAKE_EMPTY": "|".join(names[:8])}
        code, out = self.cli(self.tmp / "half", "--noise-passes", "1", env=half)
        assert (code, "EMPTY" in out) == (0, False)
        under = {"XBERG_FAKE_EMPTY": "|".join(names)}
        code, out = self.cli(self.tmp / "under", "--noise-passes", "1", env=under)
        floor = "EMPTY only 9 of 19 documents that read ok hold words; at least 50%"
        assert (code, floor in out.splitlines()) == (1, True)

    def test_should_compare_a_shard_with_the_reference_documents_of_that_shard_only(self) -> None:
        for i in range(2):
            code, lines = self.check("--shard", f"{i}/2")
            assert (code, [ln for ln in lines if ln.startswith("SHRUNK")]) == (0, [])

    def test_should_not_fail_the_other_shard_when_a_costly_document_leaves_with_a_ledger_line(self) -> None:
        # 40 more documents, and a.txt costs 20 s in the reference: shard 0 holds a.txt and 20 cheap documents
        extra = [f"more/x{i:02d}.txt" for i in range(40)]
        for rel in extra:
            self.put(rel, "more words")
        subprocess.run(["git", "-C", str(self.root), "add", *extra], check=True)
        assert self.cli(self.ref, "--noise-passes", "1")[0] == 0
        manifest = self.ref / "manifest.tsv"
        rows = manifest.read_text(encoding="utf-8").split("\n")
        rows = ["\t".join([*r.split("\t")[:5], "20"]) if r.startswith("a.txt\t") else r for r in rows]
        manifest.write_text("\n".join(rows), encoding="utf-8")

        def shrunk(*removed: str) -> list[tuple[int, list[str]]]:
            self.tooling.write_text(json.dumps(dict(TOOLING, globs=[*TOOLING["globs"], *removed])))
            self.ledger("a.txt\t*\t5\t0\tremoved", *(f"{rel}\t*\t2\t0\tremoved" for rel in removed[1:]))
            results = []
            for i in range(2):
                code, lines = self.check("--shard", f"{i}/2")
                results.append((code, [ln for ln in lines if ln.startswith("SHRUNK")]))
            return results

        # a.txt leaves: shard 0 keeps 20 of its 21, and no document moves to it from shard 1
        assert shrunk("a.txt") == [(0, []), (0, [])]
        # three more documents of shard 0 leave: it holds 17 of its 21 and fails, shard 1 passes
        held = [r.split("\t")[0] for r in (self.tmp / "out-1" / "manifest.tsv").read_text().split("\n")]
        slot = [rel for rel in extra if rel in held]
        assert len(slot) >= 3
        shrunk_slot = "SHRUNK the shard holds 17 of the 21 reference documents of its slot; at least 90%"
        assert shrunk("a.txt", *slot[:3]) == [(1, [shrunk_slot]), (0, [])]

    def test_should_count_a_renamed_document_as_new_and_not_as_held(self) -> None:
        # each old name has a ledger line and each new name is a document the reference does not list: 2 renamed of 20
        # leave 18 reference documents held, which is the floor; 5 renamed leave 15
        old: list[str] = []

        def renamed(count: int) -> list[str]:
            for rel in [f"many/m{i:02d}.txt" for i in range(len(old), count)]:
                subprocess.run(
                    ["git", "-C", str(self.root), "mv", rel, rel.replace("many/m", "many/renamed-m")], check=True
                )
                old.append(rel)
            self.ledger(*(f"{rel}\t*\t2\t0\trenamed" for rel in old))
            return [ln for ln in self.check()[1] if ln.startswith("SHRUNK")]

        assert renamed(2) == []
        assert renamed(5) == ["SHRUNK the shard holds 15 of the 20 reference documents of its slot; at least 90%"]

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

    def test_should_read_each_document_twice_when_the_run_names_no_pass_count(self) -> None:
        env = {"FAKE_COUNTER": str(self.tmp / "counter")}
        code, out = self.cli(self.tmp / "default", "--jobs", "1", env=env)
        assert code == 0, out
        rows = (self.tmp / "default" / "manifest.tsv").read_text().splitlines()
        assert [ln.split("\t")[4] for ln in rows if ln.startswith("noisy.txt")] == ["1"]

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

    def test_should_record_the_tokenizer_version_in_a_reference_and_in_a_merge(self) -> None:
        assert (self.ref / "manifest.tsv").read_text().splitlines().count("# tokenizer 2") == 1
        merged = self.tmp / "merged-version"
        assert run("merge", "--out", str(merged), "--commit", "abc123", str(self.ref))[0] == 0
        assert (merged / "manifest.tsv").read_text().splitlines()[:2] == ["# commit abc123", "# tokenizer 2"]

    def test_should_refuse_a_reference_of_another_tokenizer_or_of_none_and_name_the_rebaseline(self) -> None:
        manifest = self.ref / "manifest.tsv"
        text = manifest.read_text()
        for label, changed in (
            ("unrecorded", text.replace("# tokenizer 2\n", "")),
            ("1", text.replace("er 2", "er 1")),
        ):
            manifest.write_text(changed)
            done = self.cli_full(self.tmp / f"refused-{label}", "--reference", str(self.ref))
            want = f"was built by tokenizer {label}, this checker uses tokenizer 2"
            assert (done.returncode, want in done.stderr, "`rebaseline`" in done.stderr) == (1, True, True)
            assert not (self.tmp / f"refused-{label}" / "findings.json").exists()
            assert run("merge", "--out", str(self.tmp / f"m-{label}"), "--commit", "c", str(self.ref))[0] == 1
        manifest.write_text(text)
        assert self.cli(self.tmp / "accepted", "--reference", str(self.ref))[0] == 0

    def test_should_fail_the_nightly_flow_on_a_planted_lost_word_and_pass_without_it(self) -> None:
        # the nightly flow with a fake extractor: two shards write, merge joins them, two shards check against the merge
        for i in range(2):
            assert self.cli(self.tmp / f"w{i}", "--shard", f"{i}/2", "--noise-passes", "1")[0] == 0
        merged = self.tmp / "nightly"
        done = run_full("merge", "--out", str(merged), "--commit", "abc123", str(self.tmp / "w0"), str(self.tmp / "w1"))
        assert done.returncode == 0, done.stderr

        def check_shards(env: dict[str, str]) -> list[tuple[int, list[str]]]:
            results = []
            for i in range(2):
                out = self.tmp / f"c{i}-{len(env)}"
                code, text = self.cli(
                    out, "--reference", str(merged), "--shard", f"{i}/2", "--noise-passes", "1", env=env
                )
                results.append((code, [ln for ln in text.splitlines() if ln.startswith("LOST")]))
            return results

        assert check_shards({}) == [(0, []), (0, [])]
        planted = check_shards({"XBERG_PLANT_LOSS": "a.txt"})
        assert sorted(planted) == [(0, []), (1, ["LOST a.txt possible x1"])]


class LedgerAndListTests(CheckCase):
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
        self.read_as("a.txt", "alpha beta")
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
        self.read_as("a.txt", "alpha beta beta")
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
        names = ["café.txt", "line\u2028break.txt"]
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
        self.read_as("café.txt", "some words")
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
        self.read_as("#hash.txt", "some words")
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
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="corpus-merge-test-"))
        self.addCleanup(shutil.rmtree, self.tmp)

    def part(
        self, name: str, docs: list[str], *, declared: int | None = None, universe: int | None = 3, count: bool = True
    ) -> Path:
        """A shard's lists: the header declares `declared` rows (default: all) and `universe` documents."""
        folder = self.tmp / name
        (folder / "words").mkdir(parents=True)
        header = "# tokenizer 2\n# test_documents pin1\n"
        header += f"# documents {len(docs) if declared is None else declared}\n" if count else ""
        header += "" if universe is None else f"# universe {universe}\n"
        (folder / "manifest.tsv").write_text(header + "".join(f"{doc}\tok\t1\t0\t0\t3\n" for doc in docs))
        for doc in docs:
            (folder / "words" / f"{doc}.tsv").write_text("1\tword\n")
        return folder

    def merge(self, *parts: Path) -> subprocess.CompletedProcess[str]:
        return run_full("merge", "--out", str(self.tmp / "m"), "--commit", "c0ffee", *map(str, parts))

    def test_should_fail_a_part_whose_manifest_holds_fewer_rows_than_its_header_declares(self) -> None:
        done = self.merge(self.part("p0", ["m.txt", "z.txt"], declared=3, universe=3))
        assert (done.returncode, "declares" in done.stderr, (self.tmp / "m").exists()) == (1, True, False)

    def test_should_fail_parts_that_hold_fewer_than_ninety_percent_of_the_documents_of_the_corpus(self) -> None:
        # one shard of two reached the merge: 1 of 3 documents
        done = self.merge(self.part("p0", ["m.txt"]))
        assert (done.returncode, "1 of the 3 documents of the corpus" in done.stderr) == (1, True)
        assert not (self.tmp / "m").exists()
        # 9 of 10 is the floor
        nine = [f"d{i}.txt" for i in range(9)]
        assert self.merge(self.part("p2", nine, universe=10)).returncode == 0
        done = self.merge(self.part("p3", nine[:-1], universe=10))
        assert (done.returncode, "8 of the 10 documents" in done.stderr) == (1, True)

    def test_should_fail_a_part_with_no_row_count_or_no_corpus_size_in_its_header(self) -> None:
        for kind, part in {
            "no universe": self.part("n0", ["a.txt"], universe=None),
            "no document count": self.part("n1", ["a.txt"], count=False, universe=1),
        }.items():
            with self.subTest(kind=kind):
                assert self.merge(part).returncode == 1

    def test_should_fail_parts_that_disagree_on_the_size_of_the_corpus_or_share_a_document(self) -> None:
        done = self.merge(self.part("a0", ["a.txt"], universe=2), self.part("a1", ["b.txt"], universe=3))
        assert (done.returncode, "disagree" in done.stderr) == (1, True)
        done = self.merge(self.part("b0", ["a.txt"], universe=2), self.part("b1", ["a.txt"], universe=2))
        assert (done.returncode, "more than one part" in done.stderr) == (1, True)

    def test_should_merge_the_manifest_rows_sorted_and_keep_the_commit(self) -> None:
        tmp = self.tmp
        p0, p1 = self.part("p0", ["m.txt", "z.txt"]), self.part("p1", ["a.txt"])
        order = p1 / "order/a.txt.tsv"
        order.parent.mkdir()
        order.write_text("# order-format 1\n" + "0" * 32 + "\n" + "1" * 32 + "\n")
        code = self.merge(p0, p1).returncode
        rows = (tmp / "m" / "manifest.tsv").read_text().splitlines()
        assert code == 0
        assert [r.split("\t")[0] for r in rows if not r.startswith("#")] == ["a.txt", "m.txt", "z.txt"]
        assert len(list((tmp / "m" / "words").glob("*.tsv"))) == 3
        assert rows[:3] == ["# commit c0ffee", "# tokenizer 2", "# test_documents pin1"]
        assert (tmp / "m/order/a.txt.tsv").read_bytes() == order.read_bytes()

    def test_should_keep_the_seventh_cell_of_a_row_when_it_merges_the_parts(self) -> None:
        part = self.part("p0", ["a.txt", "b.txt"], universe=2)
        manifest = part / "manifest.tsv"
        manifest.write_text(manifest.read_text().replace("\t3\n", "\t3\ttext/plain\n"))
        assert self.merge(part).returncode == 0
        rows = (self.tmp / "m" / "manifest.tsv").read_text().splitlines()
        assert [r for r in rows if "\t" in r] == [f"{d}\tok\t1\t0\t0\t3\ttext/plain" for d in ("a.txt", "b.txt")]

    def test_should_merge_a_row_whose_document_name_starts_with_a_hash(self) -> None:
        code = self.merge(self.part("p0", ["#h.txt", "b.txt"], universe=2)).returncode
        rows = (self.tmp / "m" / "manifest.tsv").read_text().splitlines()
        assert (code, [r.split("\t")[0] for r in rows if "\t" in r]) == (0, ["#h.txt", "b.txt"])


def load_script() -> Any:
    spec = importlib.util.spec_from_file_location("corpus_baseline", SCRIPT)
    assert spec
    assert spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


class LedgerPathTests(unittest.TestCase):
    def test_should_find_the_default_ledger_from_any_working_directory(self) -> None:
        mod = load_script()
        elsewhere = Path(tempfile.mkdtemp(prefix="corpus-cwd-test-"))
        self.addCleanup(shutil.rmtree, elsewhere)
        before = Path.cwd()
        self.addCleanup(os.chdir, before)
        os.chdir(elsewhere)
        ledger = Path(mod.DEFAULT_LEDGER)
        assert (ledger.is_absolute(), ledger.is_file()) == (True, True)
        assert ledger == SCRIPT.parents[2] / "crates/xberg/tests/fixtures/corpus_baseline/intended_losses.tsv"


class WordTests(unittest.TestCase):
    def test_should_count_nfc_runs_without_case_folding(self) -> None:
        mod = load_script()
        text = "Café café Café, 3.14 snake_case"  # a decomposed and a composed Cafe are one word
        assert dict(mod.words_of(text)) == {"Café": 2, "café": 1, "3": 1, "14": 1, "snake_case": 1}


class ReporterTests(unittest.TestCase):
    def test_should_treat_an_issue_without_a_body_as_empty_when_syncing(self) -> None:
        mod = load_script()
        args = argparse.Namespace(repo="o/r", pause=0, commit="a" * 40, run_url="u", limit=5)
        reporter = mod.Reporter(args, [])
        writes: list[tuple[str, str]] = []

        def call(method: str, path: str, *_: Any, **__: Any) -> Any:
            if method == "GET" and path.startswith("issues?"):
                return [{"number": 7, "id": 70, "title": "no body", "body": None}]  # GitHub sends null, not ""
            if method == "GET":
                return []
            writes.append((method, path))
            return {"number": 8, "id": 80, "body": ""}

        reporter.call = call
        reporter.sync(["only 0 of 1 shards wrote findings"], "ref")
        assert ("POST", "issues") in writes


if __name__ == "__main__":
    unittest.main()

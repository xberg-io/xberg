"""The word check on documents whose names and words must not reach a log: the start script and the manifest.

The tests run `corpus-baseline-private.py` with a fake extractor and a fake `tesseract`. A planted name and a planted word
stand in every place that an error can print. The output of the start script is compared whole, so one more character of
any kind is red.
"""

from __future__ import annotations

import hashlib
import importlib.util
import itertools
import json
import os
import re
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from typing import Any

HERE = Path(__file__).resolve().parent
START = HERE / "corpus-baseline-private.py"


def load(name: str, file: str) -> Any:
    spec = importlib.util.spec_from_file_location(name, HERE / file)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


FIXTURE = load("private_fixture", "test_corpus_baseline.py")
GRADING = load("private_grading", "test_corpus_grading.py")
CORPUS = FIXTURE.load_script()
NAME, WORD = "Quillfeather", "zanzibarite"  # invented: the planted name and the planted word
COMMIT = "c" * 40
LETTER, SCAN, PICTURE = "p1-aaaaaaaaaa", "p1-bbbbbbbbbb", "p1-cccccccccc"
REPEAT, OFFICE = "p2-dddddddddd", "p2-eeeeeeeeee"
LINES = [f"Line {n} of the letter pays {n}25.40 euro to {WORD}{n}." for n in range(11, 23)]
WHOLE = "\n".join(LINES)
DOCS = {LETTER: "txt", SCAN: "scan", PICTURE: "png", REPEAT: "txt", OFFICE: "docx"}
DOCS |= {f"p3-{n:010d}": "txt" for n in range(12)}
TYPES = {"txt": "text/plain", "docx": "application/vnd.openxmlformats-officedocument.wordprocessingml.document"}
# a check that writes the summary of a run without a finding
PASSED = "import sys, pathlib\n"
PASSED += "pathlib.Path(sys.argv[sys.argv.index('--private') + 1]).write_text('{\"result\": \"PASS\"}')\n"
REFUSED = "a folder or file here is the output of a private run, and this command is public. "
REFUSED += "Give it the output of a public run, or start `run` or `merge` with corpus-baseline-private.py.\n"
FILE_NAME = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,99}")


class Private(unittest.TestCase):
    """Seventeen generated documents, their manifest, and the lists of a build that read them whole."""

    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="corpus-private-test-"))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.root = self.tmp / NAME  # so the planted name is in the path of every document
        self.root.mkdir()
        self.runs = 0
        for doc in DOCS:
            self.file(doc).write_text(f"{WHOLE}\nend of {doc}\n")
        for doc in (SCAN, PICTURE):
            shutil.copy(self.file(doc), f"{self.file(doc)}.ocr")
        self.tools = self.tmp / "tools"
        self.tools.mkdir()
        # the fake extractor reads a `.scan` through OCR as an image; here it does so with a `.png` too
        fake = FIXTURE.FAKE.replace('path.endswith(".scan")', 'path.endswith((".scan", ".png"))')
        assert fake != FIXTURE.FAKE
        for tool, text in (("tesseract", FIXTURE.FAKE_TESSERACT), ("fake-xberg", fake)):
            head, _, body = text.partition("\n")
            assert head == "#!/usr/bin/env python3"
            # a real tool reads no PYTHON variable, so the stand-in does not either ~keep
            (self.tools / tool).write_text(f"#!{sys.executable} -I\n{body}")
            (self.tools / tool).chmod(0o700)
        self.config = self.tmp / "config.json"
        self.config.write_text(json.dumps({"output_format": "plain"}))
        self.manifest = self.tmp / "manifest.json"
        self.rows = [self.row(doc) for doc in DOCS]
        self.list_documents()
        done, self.ref = self.run_check()
        assert (done.returncode, done.stdout) == (0, "PASS\n"), self.log(self.ref)

    def file(self, doc: str) -> Path:
        return self.root / f"{doc}.{DOCS[doc]}"

    def row(self, doc: str) -> dict[str, Any]:
        data = self.file(doc).read_bytes()
        mime = TYPES.get(DOCS[doc], "image/png")
        sha = hashlib.sha256(data).hexdigest()
        return {"id": doc, "sha256": sha, "extension": DOCS[doc], "type": mime, "size": len(data)}

    def list_documents(self, **changes: Any) -> None:
        self.manifest.write_text(json.dumps({"schema": 1, "documents": self.rows, **changes}))

    def reads(self, doc: str, text: str) -> None:
        """The later build reads the document as `text`; the file keeps its bytes."""
        Path(f"{self.file(doc)}.out").write_text(text)

    def lose(self, doc: str) -> None:
        self.reads(doc, "\n".join(LINES[:-1]) + f"\nend of {doc}\n")

    def start(
        self, *args: str, env: dict[str, str] | None = None, start: Path = START
    ) -> subprocess.CompletedProcess[str]:
        """Run the start script as a user whose new files are closed for all others."""
        path = f"{self.tools}{os.pathsep}{os.environ['PATH']}"
        return subprocess.run(
            [sys.executable, "-I", str(start), *args],
            capture_output=True,
            text=True,
            env={**os.environ, "PATH": path, **(env or {})},
            umask=0o077,
            check=False,
        )

    def arguments(self, out: Path) -> list[str]:
        args = ["run", "--exe", str(self.tools / "fake-xberg"), "--root", str(self.root), "--out", str(out)]
        args += ["--manifest", str(self.manifest), "--config", str(self.config), "--commit", COMMIT]
        return [*args, "--jobs", "4", "--noise-passes", "1"]

    def run_check(self, *extra: str, **how: Any) -> tuple[subprocess.CompletedProcess[str], Path]:
        self.runs += 1
        self.last = self.tmp / f"out-{self.runs}"
        return self.start(*self.arguments(self.last), *extra, **how), self.last

    def compare(self, *extra: str, **how: Any) -> tuple[subprocess.CompletedProcess[str], Path]:
        return self.run_check("--reference", str(self.ref), *extra, **how)

    def log(self, out: Path) -> str:
        return (out / "private.log").read_text()

    def summary(self, out: Path) -> dict[str, Any]:
        return json.loads((out / "summary.json").read_text())

    def expect(self, done: subprocess.CompletedProcess[str], word: str, code: int) -> None:
        """One word on stdout and nothing on stderr: no name, word or digit can hide in that."""
        log = self.last / "private.log"
        why = log.read_text()[-2000:] if log.exists() else "no private.log"
        assert (done.stdout, done.stderr, done.returncode) == (f"{word}\n", "", code), (done, why)

    def expect_error(self, done: subprocess.CompletedProcess[str], out: Path, code: int = 3) -> None:
        self.expect(done, "ERROR", code)
        assert not (out / "summary.json").exists()
        self.expect_open(out)

    def expect_open(self, out: Path) -> None:
        """Another user can read everything in `out`, and it holds only plain files and folders with plain names."""
        assert stat.S_IMODE(out.stat().st_mode) & 0o055 == 0o055
        for path in out.rglob("*"):
            info = path.lstat()
            assert FILE_NAME.fullmatch(path.name), path
            if stat.S_ISDIR(info.st_mode):
                assert stat.S_IMODE(info.st_mode) == 0o755, path
            else:
                assert stat.S_ISREG(info.st_mode) and info.st_nlink == 1, path
                assert stat.S_IMODE(info.st_mode) == 0o644, path

    def with_check(self, text: str) -> Path:
        """A copy of the start script beside another check."""
        folder = self.tmp / f"{NAME}-scripts"
        folder.mkdir(exist_ok=True)
        shutil.copy(START, folder)
        (folder / "corpus-baseline.py").write_text(text)
        return folder / START.name

    def real_check(self, change: str) -> Path:
        """A copy of the start script beside the real check; `change` can replace a step of it, called `check`."""
        return self.with_check(f"""import importlib.util, os, pathlib, sys, time
spec = importlib.util.spec_from_file_location("check", {str(HERE / "corpus-baseline.py")!r})
check = importlib.util.module_from_spec(spec)
sys.modules["check"] = check
spec.loader.exec_module(check)
os.environ["PATH"] = {str(self.tools)!r} + os.pathsep + os.environ["PATH"]
out = pathlib.Path(sys.argv[sys.argv.index("--out") + 1])
def wait():
    new = out.with_name(out.name + ".new")
    new.write_text(str(os.getpid()))
    new.rename(out.with_name(out.name + ".mark"))
    time.sleep(50)
def after(name, act):
    step = getattr(check, name)
    def changed(*args, **how):
        result = step(*args, **how)
        act()
        return result
    setattr(check, name, changed)
{change}
check.main()
""")

    def begin(self, start: Path, out: Path, mark: Path, *extra: str) -> tuple[subprocess.Popen[str], int]:
        """Start the script and wait until its child has written its process id to `mark`."""
        process = subprocess.Popen(
            [sys.executable, "-I", str(start), *self.arguments(out), *extra],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            start_new_session=True,
        )
        self.addCleanup(process.communicate)
        self.addCleanup(process.kill)
        self.wait_for(mark)
        return process, int(mark.read_text())

    def wait_for(self, mark: Path) -> None:
        deadline = time.monotonic() + 50
        while not mark.exists():
            assert time.monotonic() < deadline, f"no {mark.name}"
            time.sleep(0.01)

    @staticmethod
    def alive(process: int) -> bool:
        try:
            os.kill(process, 0)
        except ProcessLookupError:
            return False
        return True

    def merge(self, *parts: Path, commit: str = COMMIT) -> tuple[subprocess.CompletedProcess[str], Path]:
        self.runs += 1
        out = self.tmp / f"merged-{self.runs}"
        return self.start("merge", "--out", str(out), "--commit", commit, *map(str, parts)), out


class OutputTests(Private):
    def test_should_print_one_word_and_write_a_summary_when_nothing_is_lost(self) -> None:
        done, out = self.compare()
        self.expect(done, "PASS", 0)
        head = {"schema": 1, "shard": None, "commit": COMMIT, "documents": len(DOCS), "read": len(DOCS)}
        assert self.summary(out) == {**head, "result": "PASS", "findings": []}
        assert "CHECKED 17 documents" in self.log(out)
        self.expect_open(out)

    def test_should_name_a_lost_word_in_the_private_log_only(self) -> None:
        self.reads(LETTER, "\n".join(LINES[:-2]) + f"\nend of {LETTER}\n")  # two lines, so that a word is lost twice
        done, out = self.compare()
        self.expect(done, "FAIL", 1)
        lost = [ln for ln in self.log(out).splitlines() if ln.startswith("LOST ")]
        assert any(WORD in ln for ln in lost), self.log(out)
        (entry,) = self.summary(out)["findings"]
        assert (entry["id"], entry["kind"]) == (LETTER, "LOST")
        assert entry["count"] == sum(int(ln.rsplit(" x", 1)[1]) for ln in lost) > len(lost)
        text = (out / "summary.json").read_text()
        assert not [w for w in (NAME, WORD, str(self.tmp), "2225") if w in text]
        self.expect_open(out)

    def test_should_give_one_entry_for_a_document_that_loses_words_and_repeats_its_text(self) -> None:
        self.reads(LETTER, "\n".join(LINES[:-1] * 2))
        self.reads(REPEAT, f"{WHOLE}\nend of {REPEAT}\n" * 2)
        done, out = self.compare()
        self.expect(done, "FAIL", 1)
        assert f"REPEATED {LETTER}.txt" in self.log(out)
        found = self.summary(out)["findings"]
        assert [(e["id"], e["kind"]) for e in found] == [(LETTER, "LOST"), (REPEAT, "REPEATED")]
        assert found[1]["count"] == 1

    def test_should_report_growth_that_no_reading_can_judge(self) -> None:
        whole = f"{WHOLE}\nend of {OFFICE}\n"
        for more, code in (("", 0), ("\n".join(LINES[:3]), 0), (whole, 1)):
            with self.subTest(lines=len(more.splitlines())):
                self.reads(OFFICE, whole + more)
                done, out = self.compare()
                self.expect(done, "FAIL" if code else "PASS", code)
                found = [{"id": OFFICE, "kind": "GREW", "count": 1}] if code else []
                assert self.summary(out)["findings"] == found, self.log(out)
        line = next(ln for ln in self.log(out).splitlines() if ln.startswith("GREW "))
        words = [int(word) for word in line.split() if word.isdigit()]
        assert "no independent reading" in line
        assert words[1] == 2 * words[0]
        assert WORD not in line
        ledger = self.tmp / "ledger.tsv"
        ledger.write_text(f"{OFFICE}.docx\t*\t{words[0]}\t{words[1]}\ttest\n")
        self.expect(self.compare("--ledger", str(ledger))[0], "PASS", 0)

    def test_should_not_call_a_text_longer_when_other_words_take_the_place_of_the_lost_ones(self) -> None:
        before = f"{WHOLE}\nend of {OFFICE}\n"
        after = re.sub(r"\b(of|the|letter|pays|euro|to)\b", r"new\1", before)
        held, now = CORPUS.words_of(before), CORPUS.words_of(after)
        assert held.total() == now.total()
        assert (now - held).total() > 0.3 * held.total(), "the control: the new words alone are over the limit"
        self.reads(OFFICE, after)
        done, out = self.compare()
        self.expect(done, "FAIL", 1)
        assert "LOST " in self.log(out)
        assert "GREW " not in self.log(out), self.log(out)
        ledger = self.tmp / "ledger.tsv"
        ledger.write_text("".join(f"{OFFICE}.docx\t{w}\t{held[w]}\t{now[w]}\ttest\n" for w in held - now))
        self.expect(self.compare("--ledger", str(ledger))[0], "PASS", 0)

    def test_should_accept_growth_that_the_text_of_the_file_proves(self) -> None:
        self.reads(LETTER, "\n".join(LINES[:4]))
        done, self.ref = self.run_check()
        self.expect(done, "PASS", 0)
        self.reads(LETTER, f"{WHOLE}\nend of {LETTER}\n")
        done, out = self.compare()
        self.expect(done, "PASS", 0)
        assert f"GAINED {LETTER}.txt" in self.log(out), self.log(out)

    def test_should_report_a_repeat_of_a_scan_with_an_unread_page_as_one_unread_scan(self) -> None:
        pages, scan = self.tmp / "pages", "p4-ffffffffff"
        pages.mkdir()
        (pages / "page-1.pgm.ocr").write_text(WHOLE)
        (pages / "page-2.pgm.fail").write_text("")
        pdf = self.root / f"{scan}.pdf"
        pdf.write_bytes(GRADING.minimal_pdf("a", "b"))  # fewer words than a text layer needs
        sha = hashlib.sha256(pdf.read_bytes()).hexdigest()
        size = pdf.stat().st_size
        self.rows.append({"id": scan, "sha256": sha, "extension": "pdf", "type": "application/pdf", "size": size})
        self.list_documents()
        env = {"XBERG_FAKE_OCR": pdf.name, "FAKE_TESSERACT_PAGES": str(pages)}
        Path(f"{pdf}.out").write_text(WHOLE)
        done, self.ref = self.run_check(env=env)
        self.expect(done, "PASS", 0)
        Path(f"{pdf}.out").write_text(f"{WHOLE}\n" * 2)
        done, out = self.compare(env=env)
        self.expect(done, "FAIL", 1)
        assert self.summary(out)["findings"] == [{"id": scan, "kind": "UNREAD-SCAN", "count": 1}], self.log(out)
        assert "GREW" not in self.log(out)

    def test_should_report_growth_of_a_scan_that_tesseract_cannot_read(self) -> None:
        Path(f"{self.file(PICTURE)}.fail").write_text("")
        for times, code in ((1, 0), (2, 1)):
            with self.subTest(times=times):
                self.reads(PICTURE, f"{WHOLE}\nend of {PICTURE}\n" * times)
                done, out = self.compare()
                self.expect(done, "FAIL" if code else "PASS", code)
                found = [{"id": PICTURE, "kind": "GREW", "count": 1}] if code else []
                assert self.summary(out)["findings"] == found, self.log(out)

    def test_should_name_the_digest_of_the_manifest_as_the_version_of_the_documents(self) -> None:
        lines = (self.ref / "manifest.tsv").read_text().splitlines()
        assert f"# test_documents {CORPUS.file_digest(self.manifest)}" in lines, lines[:8]

    def test_should_print_one_word_after_each_error_of_the_check(self) -> None:
        (self.tmp / "ledger.tsv").write_text(f"{NAME} {WORD}\tnot a number\tx\ty\n")
        (self.tmp / "bad.json").write_text(f'{{"{NAME}": {WORD}')
        cases = {
            "a broken ledger": (["--ledger", str(self.tmp / "ledger.tsv")], 3, "ledger "),
            "a missing manifest": (["--manifest", str(self.tmp / NAME / "none.json")], 3, "cannot be read as JSON"),
            "a manifest that is no JSON": (["--manifest", str(self.tmp / "bad.json")], 3, "cannot be read as JSON"),
            "a config that is no JSON": (["--config", str(self.tmp / "bad.json")], 3, ""),
            "a missing reference": (["--reference", str(self.root / "none"), "--require-reference"], 3, NAME),
            "an argument that is not known": ([f"--{NAME}"], 2, NAME),
            "a commit that is no commit": (["--commit", NAME], 2, "--commit"),
            "a shard outside the run": (["--shard", "2/2"], 3, "0/2 to 1/2"),
            "a program that is not there": (["--exe", str(self.root / "none")], 3, NAME),
        }
        for case, (extra, code, logged) in cases.items():
            with self.subTest(case=case):
                done, out = self.compare(*extra)
                self.expect_error(done, out, code)
                assert self.log(out) and logged in self.log(out), self.log(out)

    def test_should_keep_the_error_text_of_the_program_in_the_private_log(self) -> None:
        env = {"XBERG_FAKE_FAIL": f"{LETTER}.txt", "XBERG_FAKE_STDERR": f"{NAME} {WORD} 4711"}
        done, out = self.compare(env=env)
        self.expect(done, "FAIL", 1)
        assert f"{NAME} {WORD} 4711" in self.log(out)
        assert self.summary(out)["findings"] == [{"id": LETTER, "kind": "STATUS", "count": 1}]
        assert self.summary(out)["read"] == len(DOCS) - 1

    def test_should_report_a_finding_on_the_whole_run_with_no_id(self) -> None:
        done, out = self.compare(env={"XBERG_FAKE_FAIL_ALL": "1"})
        self.expect(done, "FAIL", 1)
        assert {"id": None, "kind": "UNREAD", "count": 1} in self.summary(out)["findings"]

    def test_should_count_the_unknown_names_of_the_only_file_and_name_them_in_the_private_log(self) -> None:
        only = self.tmp / "only.txt"
        unknown = [f"{NAME} {WORD}", f"{REPEAT}.md"]
        only.write_text("\n".join([*(self.file(doc).name for doc in DOCS), *unknown]))
        done, out = self.compare("--only", str(only))
        self.expect(done, "FAIL", 1)
        found = [{"id": None, "kind": "UNKNOWN", "count": 2}]
        assert self.summary(out)["findings"] == found, self.log(out)
        assert all(f"UNKNOWN {name} " in self.log(out) for name in unknown)
        assert NAME not in (out / "summary.json").read_text()
        parts = [self.compare("--only", str(only), "--shard", f"{n}/2")[1] for n in range(2)]
        self.last = self.tmp / "joined"
        done = self.start("merge", "--out", str(self.last), "--commit", COMMIT, *map(str, parts))
        self.expect(done, "FAIL", 1)
        assert self.summary(self.last)["findings"] == found

    def test_should_print_error_when_the_folder_for_the_output_is_missing_or_cannot_be_written_to(self) -> None:
        self.expect(self.start(), "ERROR", 2)
        self.expect(self.start("run", "--exe", NAME), "ERROR", 2)
        self.expect(self.start("run", "--out"), "ERROR", 2)
        blocked = self.tmp / f"{NAME}-file"
        blocked.write_text("")
        self.expect(self.start(*self.arguments(blocked / "out")), "ERROR", 3)
        closed = self.tmp / f"{NAME}-closed"
        closed.mkdir(mode=0o500)
        if not os.access(closed, os.W_OK):  # root writes to a read-only folder
            self.expect(self.start(*self.arguments(closed)), "ERROR", 3)

    def test_should_refuse_the_commands_that_write_no_private_folder(self) -> None:
        out = self.tmp / "x"
        for command in ("report", "since", NAME):
            self.expect(self.start(command, "--out", str(out)), "ERROR", 2)
        assert not out.exists()


class ChildTests(Private):
    """What the child prints before, during and after the check."""

    def test_should_keep_what_python_prints_before_the_check_starts(self) -> None:
        for case, text in {
            "an import that fails": f"import {NAME}_{WORD}\n",
            "a syntax error": f"{NAME} {WORD} (\n",
        }.items():
            with self.subTest(case=case):
                done, out = self.compare(start=self.with_check(text))
                self.expect_error(done, out)
                assert WORD in self.log(out)
                assert f"{NAME}-scripts" in self.log(out)

    def test_should_ignore_a_bad_python_variable(self) -> None:
        done, _ = self.compare(env={"PYTHONHASHSEED": NAME, "PYTHONWARNINGS": NAME, "PYTHONPATH": str(self.root)})
        self.expect(done, "PASS", 0)

    def test_should_end_with_an_error_when_the_child_is_killed(self) -> None:
        text = f"import os, signal\nprint('{NAME}', flush=True)\nos.kill(os.getpid(), signal.SIGKILL)\n"
        done, out = self.compare(start=self.with_check(text))
        self.expect_error(done, out)
        assert NAME in self.log(out)

    def test_should_end_with_an_error_when_the_child_leaves_no_summary_or_another_result(self) -> None:
        passed = PASSED
        for case, text in {
            "an end with 1 and no summary": "raise SystemExit(1)\n",
            "an end with 0 and no summary": "",
            "an end with 1 and PASS": f"{passed}raise SystemExit(1)\n",
            "a crash after the summary": f"{passed}raise SystemExit(70)\n",
        }.items():
            with self.subTest(case=case):
                done, out = self.compare(start=self.with_check(text))
                self.expect_error(done, out)

    def test_should_end_with_an_error_when_the_readings_stop_in_any_way(self) -> None:
        self.last = self.tmp / "stopped"
        for code in (1, 70):
            with self.subTest(code=code):
                start = self.with_check(f"raise SystemExit({code})\n")
                self.expect_error(self.start("readings", "--out", str(self.last), start=start), self.last)

    def files(self, folder: Path) -> dict[str, bytes | None]:
        return {str(p.relative_to(folder)): None if p.is_dir() else p.read_bytes() for p in folder.rglob("*")}

    def test_should_change_nothing_in_a_folder_that_is_not_empty(self) -> None:
        self.lose(LETTER)
        _, finished = self.compare()
        _, merged = self.merge(self.ref)
        other = self.tmp / "other"
        other.mkdir()
        (other / "notes").write_text("keep")
        passed = self.with_check(PASSED)
        for folder in (finished, merged, other):
            before = self.files(folder)
            assert before
            for args in (self.arguments(folder), ["merge", "--out", str(folder), "--commit", COMMIT, str(self.ref)]):
                with self.subTest(folder=folder.name, command=args[0]):
                    self.last = folder
                    self.expect(self.start(*args, start=passed), "ERROR", 2)
                    assert self.files(folder) == before
        empty = self.tmp / "empty"
        empty.mkdir()
        self.expect(self.start(*self.arguments(empty)), "PASS", 0)

    def test_should_not_start_the_check_when_it_cannot_write_the_private_log(self) -> None:
        started = self.tmp / "started"
        start = self.with_check(f"import pathlib\npathlib.Path({str(started)!r}).write_text('')\n{PASSED}")
        blocked, closed = self.tmp / "blocked", self.tmp / "closed"
        (blocked / "private.log").mkdir(parents=True)  # root cannot write a file over a folder either
        self.expect_no_start(self.start("readings", "--out", str(blocked), start=start), started)
        closed.mkdir(mode=0o500)
        if not os.access(closed, os.W_OK):  # root writes to a read-only folder
            self.expect_no_start(self.start(*self.arguments(closed), start=start), started)
            assert not list(closed.iterdir())
        self.expect(self.start(*self.arguments(self.tmp / "open"), start=start), "PASS", 0)
        assert started.exists(), "the control: this check leaves a file when it starts"

    def expect_no_start(self, done: subprocess.CompletedProcess[str], started: Path) -> None:
        assert (done.stdout, done.stderr, done.returncode) == ("ERROR\n", "", 3)
        assert not started.exists()

    def test_should_let_only_one_of_two_starts_use_an_empty_folder(self) -> None:
        out = self.tmp / "raced"
        start = self.with_check(PASSED)
        text = start.read_text()
        step = "    log = out / "
        assert text.count(step) == 1  # the other start makes its log after this one saw an empty folder
        start.write_text(text.replace(step, f"    (out / LOG).write_text('first')\n{step}"))
        self.last = out
        self.expect(self.start(*self.arguments(out), start=start), "ERROR", 3)
        assert self.files(out) == {"private.log": b"first"}

    def test_should_refuse_an_output_folder_that_holds_more_than_plain_files(self) -> None:
        head = f"import os\n{PASSED}out = pathlib.Path(sys.argv[sys.argv.index('--out') + 1])\n"
        big = CORPUS_LIMIT + 1
        for case, text in {
            "a link": f"os.symlink('/etc', out / '{NAME}')\n",
            "a second hard link": "os.link(out / 'private.log', out / 'again.log')\n",
            "a pipe": "os.mkfifo(out / 'pipe')\n",
            "a name with a space": f"(out / '{NAME} {WORD}').write_text('')\n",
            "a hidden file": "(out / '.hidden').write_text('')\n",
            "a long name": "(out / ('a' * 101)).write_text('')\n",
            "a file over the limit": f"os.truncate(os.open(out / 'big', os.O_CREAT | os.O_WRONLY), {big})\n",
        }.items():
            with self.subTest(case=case):
                done, out = self.compare(start=self.with_check(head + text))
                self.expect(done, "ERROR", 3)
                assert not (out / "summary.json").exists()
                assert "is not a plain file or folder" in self.log(out)

    def test_should_write_nothing_through_a_link_that_stands_in_the_folder_of_the_readings(self) -> None:
        other = self.tmp / "other"
        other.mkdir()
        (other / "file").write_text("keep")
        writes = "import pathlib, sys\npathlib.Path(sys.argv[3], 'link', 'new').write_text('')\n"
        for name, target, text, word, code in (
            ("private.log", "file", "", "PASS", 0),
            ("link", "", writes, "ERROR", 3),
        ):
            with self.subTest(link=name):
                self.last = self.tmp / f"linked-{name}"
                self.last.mkdir()
                (self.last / name).symlink_to(other / target)
                start = self.with_check(text)
                self.expect(self.start("readings", "--out", str(self.last), start=start), word, code)
                assert [f.name for f in other.iterdir()] == ["file"]
                assert (other / "file").read_text() == "keep"
                assert not (self.last / "private.log").is_symlink()

    def test_should_end_the_check_and_wait_for_it_when_it_is_terminated(self) -> None:
        mark, out = self.tmp / "started", self.tmp / "stopped"
        text = f"import os, pathlib, time\nprint('{NAME}', flush=True)\nnew = pathlib.Path('{mark}.new')\n"
        text += f"new.write_text(str(os.getpid()))\nnew.rename('{mark}')\ntime.sleep(20)\n"
        start = self.with_check(text)
        process, child = self.begin(start, out, mark)
        process.terminate()
        printed, errors = process.communicate(timeout=30)
        assert (printed, errors, process.returncode) == ("ERROR\n", "", 3)
        assert not self.alive(child)
        assert not (out / "summary.json").exists()
        assert self.log(out).startswith(f"{NAME}\n"), "what the check printed before the signal"
        assert "SystemExit" in self.log(out)

    def test_should_leave_the_folder_alone_when_the_check_of_a_killed_start_still_runs(self) -> None:
        out = self.tmp / "shared"
        process, child = self.begin(self.real_check("after('write_lists', wait)"), out, self.tmp / "shared.mark")
        process.kill()
        process.communicate(timeout=30)
        self.addCleanup(os.kill, child, signal.SIGKILL)
        assert self.alive(child), "the control: the check outlives its start script"
        before = self.files(out)
        self.last = out
        self.expect(self.start(*self.arguments(out)), "ERROR", 2)
        assert self.files(out) == before

    def test_should_leave_no_file_under_its_name_when_the_write_of_it_stops(self) -> None:
        change = """write = pathlib.Path.write_text
def stopped(file, text, *args, **how):
    write(file, text[:5], *args, **how)
    if file.name.startswith("NAME"):
        raise OSError("the disk is full")
    return write(file, text, *args, **how)
pathlib.Path.write_text = stopped
"""
        for name in ("manifest.tsv", "findings.json"):
            with self.subTest(file=name):
                done, out = self.compare(start=self.real_check(change.replace("NAME", name)))
                self.expect_error(done, out)
                assert "the disk is full" in self.log(out)
                assert not (out / name).exists()

    def with_step(self, text: str) -> Path:
        """A copy of the start script beside a check without a finding; `text` can replace a step of it."""
        start = self.with_check(PASSED)
        head, main, tail = start.read_text().partition("def main() -> int:\n")
        assert main
        start.write_text(f"{head}{text}\n\n{main}{tail}")
        return start

    def test_should_leave_no_summary_when_it_is_killed_before_the_folder_is_checked(self) -> None:
        mark, out = self.tmp / "started", self.tmp / "killed"
        text = f"""import time
def settle(folder: Path) -> None:
    new = Path({f"{mark}.new"!r})
    new.write_text(str(os.getpid()))
    new.rename({str(mark)!r})
    time.sleep(20)
"""
        process, _ = self.begin(self.with_step(text), out, mark)
        process.kill()
        process.communicate(timeout=30)
        assert (out / "private.log").exists()
        assert not (out / "summary.json").exists()

    def test_should_print_the_result_when_a_stop_signal_comes_after_the_summary(self) -> None:
        for name in ("SIGTERM", "SIGINT"):
            with self.subTest(signal=name):
                mark = self.tmp / name
                text = f"""replace = os.replace
def stopped(old: Path, new: Path) -> None:
    replace(old, new)
    os.kill(os.getpid(), signal.{name})
    Path({str(mark)!r}).write_text("")
os.replace = stopped
"""
                done, out = self.compare(start=self.with_step(text))
                self.expect(done, "PASS", 0)
                assert mark.exists()
                assert self.summary(out) == {"result": "PASS"}
                assert sorted(path.name for path in out.iterdir()) == ["private.log", "summary.json"]

    def test_should_leave_no_summary_that_a_merge_takes_when_it_is_killed_and_the_check_goes_on(self) -> None:
        mark, ended, out = self.tmp / "started", self.tmp / "ended", self.tmp / "killed"
        # the real check, which starts only when the start script is gone ~keep
        text = f"""import os, pathlib, runpy, sys, time
parent, new = os.getppid(), pathlib.Path({f"{mark}.new"!r})
new.write_text(str(os.getpid()))
new.rename({str(mark)!r})
while os.getppid() == parent:
    time.sleep(0.01)
os.environ["PATH"] = {str(self.tools)!r} + os.pathsep + os.environ["PATH"]
sys.argv[0] = {str(HERE / "corpus-baseline.py")!r}
try:
    runpy.run_path(sys.argv[0], run_name="__main__")
except SystemExit as end:
    last = pathlib.Path({f"{ended}.new"!r})
    last.write_text(str(end.code))
    last.rename({str(ended)!r})
"""
        process, _ = self.begin(self.with_check(text), out, mark)
        process.kill()
        process.communicate(timeout=30)
        self.wait_for(ended)
        assert ended.read_text() == "0", "the control: the check itself ran to its end and found nothing"
        assert (out / "manifest.tsv").exists()
        self.last = self.tmp / "merged"
        done = self.start("merge", "--out", str(self.last), "--commit", COMMIT, str(out))
        self.expect_error(done, self.last)
        assert not (out / "summary.json").exists()

    def test_should_print_nothing_but_the_word_when_it_is_interrupted(self) -> None:
        mark, out = self.tmp / "started", self.tmp / "stopped"
        text = f"import time, pathlib\nprint('{NAME}', flush=True)\n"
        text += f"pathlib.Path('{mark}').write_text('')\ntime.sleep(60)\n"
        start = self.with_check(text)
        # a job that a shell starts in the background ignores this signal, and a child would inherit that ~keep
        self.addCleanup(signal.signal, signal.SIGINT, signal.signal(signal.SIGINT, signal.default_int_handler))
        process = subprocess.Popen(
            [sys.executable, "-I", str(start), *self.arguments(out)],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            start_new_session=True,
        )
        self.addCleanup(process.communicate)
        self.addCleanup(process.kill)
        self.wait_for(mark)
        os.killpg(process.pid, signal.SIGINT)
        printed, errors = process.communicate(timeout=30)
        assert (printed, errors, process.returncode) == ("ERROR\n", "", 3)
        assert self.log(out).startswith(f"{NAME}\n"), "the check had printed the name before the signal"


class ManifestTests(Private):
    def test_should_find_the_same_as_a_git_folder_with_the_same_files(self) -> None:
        names = [self.file(doc).name for doc in DOCS]
        (self.root / "corpus.lock.json").write_text(json.dumps({"objects": {}}))
        tooling = self.tmp / "tooling.json"
        tooling.write_text(json.dumps({"dirs": [], "root_globs": [], "globs": []}))
        subprocess.run(["git", "-C", str(self.root), "init", "-q"], check=True)
        subprocess.run(["git", "-C", str(self.root), "add", *names], check=True)
        env = {"PATH": f"{self.tools}{os.pathsep}{os.environ['PATH']}"}

        def run_public(out: Path, *extra: str) -> subprocess.CompletedProcess[str]:
            args = self.arguments(out)
            cut = args.index("--manifest")
            args[cut : cut + 2] = ["--tooling", str(tooling)]
            return FIXTURE.run_full(*args, *extra, env=env)

        reference, public = self.tmp / "public-reference", self.tmp / "public"
        done = run_public(reference)
        assert done.returncode == 0, done.stdout + done.stderr
        self.lose(LETTER)
        self.lose(SCAN)
        self.reads(REPEAT, f"{WHOLE}\nend of {REPEAT}\n" * 2)
        self.reads(OFFICE, f"{WHOLE}\nend of {OFFICE}\n" * 2)
        _, out = self.compare()
        done = run_public(public, "--reference", str(reference))
        assert done.returncode == 1, done.stdout + done.stderr
        found = [ln for ln in done.stdout.splitlines() if not ln.startswith("CHECKED ")]
        # only a private run reports growth that no reading can judge ~keep
        logged = self.log(out).splitlines()
        assert found == [ln for ln in logged if not ln.startswith(("CHECKED ", "GREW "))]
        assert sum(ln.startswith("GREW ") for ln in logged) == 1
        assert len({ln.split()[1] for ln in found if ln.startswith(("LOST ", "REPEATED "))}) == 3
        ours, theirs = (json.loads((folder / "findings.json").read_text()) for folder in (out, public))
        assert (ours.pop("private"), "private" in theirs) == (True, False)
        assert ours == theirs

    def test_should_report_a_missing_and_a_changed_file_with_the_id(self) -> None:
        self.file(LETTER).unlink()
        self.file(REPEAT).write_text(self.file(REPEAT).read_text().replace(WORD, WORD[::-1]))  # the same size
        with self.file(SCAN).open("a") as file:
            file.write("more")
        done, out = self.compare()
        self.expect(done, "FAIL", 1)
        found = {(e["id"], e["kind"], e["count"]) for e in self.summary(out)["findings"] if e["id"]}
        assert found == {(LETTER, "MISSING", 1), (REPEAT, "CHANGED", 1), (SCAN, "CHANGED", 1)}
        assert (self.summary(out)["documents"], self.summary(out)["read"]) == (len(DOCS), len(DOCS) - 3)

    def test_should_report_a_document_that_left_the_manifest(self) -> None:
        self.rows = [r for r in self.rows if r["id"] != REPEAT]
        self.list_documents()
        done, out = self.compare()
        self.expect(done, "FAIL", 1)
        assert self.summary(out)["findings"] == [{"id": REPEAT, "kind": "STALE", "count": 1}]

    def test_should_end_with_an_error_that_names_only_the_row_of_a_bad_manifest(self) -> None:
        first, second = self.rows[:2]
        for case, rows in {
            "an id that is a path": [{**first, "id": f"../{NAME}"}],
            "an id of another form": [{**first, "id": NAME}],
            "an id with a line end": [{**first, "id": f"{LETTER}\n"}],
            "an extension that is a path": [{**first, "extension": f"/{NAME}"}],
            "a hash in capitals": [{**first, "sha256": "A" * 64}],
            "a size that is a text": [{**first, "size": NAME}],
            "a size that is a truth value": [{**first, "size": True}],
            "a row that is no object": [NAME],
            "a double id": [first, {**second, "id": first["id"]}],
            "a double hash": [first, {**second, "sha256": first["sha256"]}],
            **{f"no {field}": [{k: v for k, v in first.items() if k != field}] for field in first},
        }.items():
            with self.subTest(case=case):
                self.rows = rows
                self.list_documents()
                done, out = self.compare()
                self.expect_error(done, out)
                log = self.log(out)
                assert log.startswith(f"row {len(rows)} of the manifest "), log
                assert NAME not in log
                assert LETTER not in log

    def test_should_refuse_an_unknown_schema_and_an_empty_list(self) -> None:
        for case, changes in {
            "another schema": {"schema": 2},
            "no document": {"documents": []},
            "a list that is no list": {"documents": {}},
        }.items():
            with self.subTest(case=case):
                self.list_documents(**changes)
                done, out = self.compare()
                self.expect_error(done, out)
                assert "is not of schema 1 with a list of documents" in self.log(out)

    def test_should_not_accept_a_loss_with_a_line_of_the_public_ledger(self) -> None:
        tree = self.tmp / "tree"
        public = tree / "crates/xberg/tests/fixtures/corpus_baseline/intended_losses.tsv"
        public.parent.mkdir(parents=True)
        scripts = tree / "scripts/ci"
        shutil.copytree(HERE / "corpus-baseline", scripts / "corpus-baseline")
        for script in (START, HERE / "corpus-baseline.py"):
            shutil.copy(script, scripts)
        after = f"{WHOLE}\nend of p1\n"
        self.reads(LETTER, after)
        held, now = CORPUS.words_of(self.file(LETTER).read_text()), CORPUS.words_of(after)
        lines = [f"{LETTER}.txt\t{w}\t{n}\t{now[w]}\ttest\n" for w, n in held.items() if now[w] < n]
        assert lines
        public.write_text("".join(lines))
        done, out = self.compare(start=scripts / START.name)
        self.expect(done, "FAIL", 1)
        assert "ACCEPTED" not in self.log(out)
        own = shutil.copy(public, self.tmp / "own.tsv")
        done, out = self.compare("--ledger", str(own), start=scripts / START.name)
        self.expect(done, "PASS", 0)
        assert "ACCEPTED" in self.log(out)


class ScanTests(Private):
    def setUp(self) -> None:
        super().setUp()
        self.store = self.tmp / "readings"
        self.command = ["readings", "--root", str(self.root), "--manifest", str(self.manifest)]
        self.command += ["--out", str(self.store)]

    def test_should_use_the_stored_reading_of_a_scan_and_read_none_itself(self) -> None:
        self.expect(self.start(*self.command), "PASS", 0)
        assert not (self.store / "summary.json").exists()
        assert (self.store / f"{PICTURE}.png.json").is_file()
        self.expect_open(self.store)
        self.lose(PICTURE)
        calls = self.tmp / "calls"
        env = {"FAKE_TESSERACT_CALLS": str(calls)}
        done, out = self.compare("--readings", str(self.store), "--scan-limit", "0", env=env)
        self.expect(done, "FAIL", 1)
        assert [(e["id"], e["kind"]) for e in self.summary(out)["findings"]] == [(PICTURE, "LOST")]
        # with no stored reading, the change is a finding of its own kind
        done, out = self.compare("--scan-limit", "0", env=env)
        self.expect(done, "FAIL", 1)
        assert self.summary(out)["findings"] == [{"id": PICTURE, "kind": "UNREAD-SCAN", "count": 1}]
        assert not calls.exists()

    def test_should_end_with_an_error_when_a_scan_for_the_readings_is_missing_or_changed(self) -> None:
        self.file(PICTURE).write_text(f"other {WORD}")
        self.expect_error(self.start(*self.command), self.store)
        assert "not the files of the manifest" in self.log(self.store)
        self.file(PICTURE).unlink()
        self.expect_error(self.start(*self.command), self.store)
        assert "not on the disk" in self.log(self.store)


class MergeTests(Private):
    def shards(self, count: int) -> list[Path]:
        return [self.compare("--shard", f"{n}/{count}")[1] for n in range(count)]

    def test_should_join_the_findings_of_all_shards_and_serve_as_the_next_reference(self) -> None:
        self.lose(LETTER)
        self.lose(REPEAT)
        _, whole = self.compare()
        parts = self.shards(3)
        assert [self.summary(p)["shard"] for p in parts] == ["0/3", "1/3", "2/3"]
        alone = self.summary(whole)
        findings = sorted(alone.pop("findings"), key=str)
        # in both orders, because all findings can be in one shard ~keep
        for order in (parts, parts[::-1]):
            done, out = self.merge(*order)
            self.expect(done, "FAIL", 1)
            joined = self.summary(out)
            assert sorted(joined.pop("findings"), key=str) == findings
            assert joined == alone
        self.expect_open(out)
        done, _ = self.run_check("--reference", str(out))
        self.expect(done, "PASS", 0)

    def test_should_name_a_document_that_left_the_manifest_once(self) -> None:
        self.rows = [row for row in self.rows if row["id"] != REPEAT]
        # a document with a new extension: its old file left the manifest, and its new file is not there ~keep
        next(row for row in self.rows if row["id"] == LETTER)["extension"] = "md"
        self.list_documents()
        named = [{"id": LETTER, "kind": "MISSING", "count": 1}, {"id": REPEAT, "kind": "STALE", "count": 1}]
        _, whole = self.compare()
        assert [e for e in self.summary(whole)["findings"] if e["id"]] == named, self.log(whole)
        parts = self.shards(3)
        for part in parts:
            assert named[1] in self.summary(part)["findings"], self.log(part)
        for order in (parts, parts[::-1]):
            done, out = self.merge(*order)
            self.expect(done, "FAIL", 1)
            found = self.summary(out)["findings"]
            assert [e for e in found if e["id"]] == named
            # a finding on a whole shard has no id, and each one stays ~keep
            shrunk = [e for part in order for e in self.summary(part)["findings"] if not e["id"]]
            assert shrunk
            assert [e for e in found if not e["id"]] == shrunk

    def test_should_end_with_an_error_when_a_shard_is_missing_double_or_of_another_commit(self) -> None:
        parts = self.shards(12)
        self.expect(self.merge(*parts)[0], "PASS", 0)
        # a shard with one of the sixteen documents is under the ten percent that the lists may lack ~keep
        small = next(p for p in parts if self.summary(p)["documents"] == 1)
        done, out = self.merge(*[p for p in parts if p != small])
        self.expect_error(done, out)
        assert "not all shards of one run" in self.log(out)
        self.expect_error(*self.merge(*parts, parts[0]))
        done, out = self.merge(*parts, commit="d" * 40)
        self.expect_error(done, out)
        assert "another commit" in self.log(out)

    def test_should_end_with_an_error_when_the_shards_read_different_manifests(self) -> None:
        first = self.compare("--shard", "0/2")[1]
        with self.file(LETTER).open("a") as file:
            file.write("\n")  # the same words, so each shard passes alone
        self.rows = [self.row(doc) for doc in DOCS]
        self.list_documents()
        second = self.compare("--shard", "1/2")[1]
        assert [self.summary(p)["result"] for p in (first, second)] == ["PASS", "PASS"]
        done, out = self.merge(first, second)
        self.expect_error(done, out)
        assert "different versions of the documents" in self.log(out)
        assert not (out / "manifest.tsv").exists()

    def test_should_write_no_lists_when_it_refuses_the_summaries(self) -> None:
        done, out = self.merge(*self.shards(2), commit="d" * 40)
        self.expect_error(done, out)
        assert "another commit" in self.log(out)
        assert [f.name for f in out.iterdir()] == ["private.log"]

    def test_should_ignore_files_that_it_does_not_know_in_a_part_and_in_the_reference(self) -> None:
        def add(folder: Path, *names: str) -> None:
            for name in names:
                (folder / name).write_text(f"{NAME} {WORD}\n")

        self.lose(LETTER)
        parts = self.shards(2)
        done, plain = self.merge(*parts)
        self.expect(done, "FAIL", 1)
        for part in parts:
            add(part, "inputs", "over-limit.txt")
        done, joined = self.merge(*parts)
        self.expect(done, "FAIL", 1)
        ours, theirs = (sorted(p.relative_to(out) for p in out.rglob("*")) for out in (joined, plain))
        assert ours == theirs
        assert self.summary(joined) == self.summary(plain)
        add(joined, "over-limit.txt")
        done, out = self.run_check("--reference", str(joined))
        self.expect(done, "PASS", 0)
        assert not (out / "over-limit.txt").exists()

    def test_should_refuse_a_part_that_is_not_from_a_private_run(self) -> None:
        first, second = self.shards(2)
        manifest = second / "manifest.tsv"
        text = manifest.read_text()
        assert text.startswith("# private\n")
        manifest.write_text(text.removeprefix("# private\n"))
        done, out = self.merge(first, second)
        self.expect_error(done, out)
        assert "read that shard again with corpus-baseline-private.py" in self.log(out)
        assert [f.name for f in out.iterdir()] == ["private.log"]

    def test_should_need_a_manifest_for_a_private_run(self) -> None:
        out = self.tmp / "x"
        args = self.arguments(out)
        cut = args.index("--manifest")
        del args[cut : cut + 2]
        self.expect_error(self.start(*args), out)
        assert "--private needs --manifest" in self.log(out)


class PublicCommandTests(Private):
    """What a private run leaves in each state, given to the public commands: each one refuses it as its first step."""

    def refuse(self, folder: Path) -> None:
        """Each command gets the folder, and `report` also gets each file of it alone and all of them together."""
        report = ["report", "--repo", "o/r", "--run-url", "https://x/actions/runs/7"]
        held = sorted(p for p in folder.iterdir() if p.suffix != ".part")
        alone = [p for p in held if p.name in ("private.log", "summary.json", "findings.json", "manifest.tsv")]
        assert alone, "the control: the folder holds a file with a mark"
        new, none = self.tmp / "taken", self.tmp / "none"
        public = self.arguments(new)
        commands = [[*report, str(folder)], [*report, *map(str, held)], *([*report, str(file)] for file in alone)]
        commands += [["merge", "--out", str(new), str(folder)], ["merge", "--out", str(new), str(none), str(folder)]]
        commands += [["since", "--out", str(new), "--reference", str(none), str(folder)]]
        commands += [["since", "--out", str(new), "--reference", str(folder), str(none)]]
        commands += [[*public, "--reference", str(folder)], [*public, "--readings", str(folder)]]
        env = {"GITHUB_REF": "refs/heads/main", "GITHUB_EVENT_NAME": "schedule", "GH_TOKEN": "none"}
        for args in commands:
            with self.subTest(folder=folder.name, command=args):
                done = FIXTURE.run_full(*args, "--commit", COMMIT, env=env)
                assert (done.returncode, done.stdout, done.stderr) == (1, "", REFUSED), (done, args)
                assert not new.exists()

    def holds_word(self, folder: Path) -> None:
        assert WORD in "".join(p.read_text(errors="replace") for p in folder.rglob("*") if p.is_file())

    def test_should_refuse_a_finished_run(self) -> None:
        done, out = self.compare()
        self.expect(done, "PASS", 0)
        self.refuse(out)
        self.lose(LETTER)
        done, out = self.compare()
        self.expect(done, "FAIL", 1)
        assert WORD in (out / "findings.json").read_text(), "the control: the planted word is there to get out"
        self.refuse(out)
        # an error at the start of a new run in this folder: the finished run stays as it was
        self.expect(self.start(*self.arguments(out), "--config", str(self.tmp / "none")), "ERROR", 2)
        assert (out / "summary.json").exists()
        self.refuse(out)

    def test_should_refuse_a_run_that_ended_with_an_error(self) -> None:
        self.lose(LETTER)
        start = self.real_check("after('write_findings', lambda: (out / 'a name').write_text(''))")
        done, out = self.compare(start=start)
        self.expect(done, "ERROR", 3)
        assert not (out / "summary.json").exists()
        assert WORD in (out / "findings.json").read_text()
        self.refuse(out)
        done, out = self.compare("--config", str(self.tmp / "none"))
        self.expect_error(done, out)
        assert [f.name for f in out.iterdir()] == ["private.log"]
        self.refuse(out)

    def test_should_refuse_a_run_that_was_stopped_at_any_step(self) -> None:
        self.lose(LETTER)
        steps = {
            "reads": ("check.run_all = lambda *args: wait()", set()),
            "lists": ("after('write_lists', wait)", {"manifest.tsv"}),
            "findings": ("after('write_findings', wait)", {"manifest.tsv", "findings.json"}),
        }
        for (step, (change, files)), name in itertools.product(steps.items(), (signal.SIGTERM, signal.SIGKILL)):
            with self.subTest(step=step, signal=name.name):
                out = self.tmp / f"{step}-{name.name}"
                mark = out.with_name(f"{out.name}.mark")
                process, child = self.begin(self.real_check(change), out, mark, "--reference", str(self.ref))
                process.send_signal(name)
                process.communicate(timeout=30)
                if name == signal.SIGKILL:
                    os.kill(child, signal.SIGKILL)
                left = {f.name for f in out.iterdir() if f.is_file()}
                assert left == {"private.log", *files}, left
                if files:
                    self.holds_word(out)
                self.refuse(out)

    def test_should_refuse_the_output_of_a_merge(self) -> None:
        self.lose(LETTER)
        _, part = self.compare()
        done, out = self.merge(part)
        self.expect(done, "FAIL", 1)
        self.holds_word(out)
        self.refuse(out)
        done, out = self.merge(part, commit="d" * 40)
        self.expect_error(done, out)
        self.refuse(out)

    def test_should_refuse_the_readings(self) -> None:
        self.last = self.tmp / "readings"
        args = ["readings", "--root", str(self.root), "--manifest", str(self.manifest), "--out", str(self.last)]
        self.expect(self.start(*args), "PASS", 0)
        self.holds_word(self.last)
        self.refuse(self.last)

    def test_should_refuse_a_file_that_was_copied_without_the_log(self) -> None:
        self.lose(LETTER)
        _, out = self.compare()
        _, merged = self.merge(out)
        whole = (out / "findings.json").read_text()
        texts = {"whole": whole, "cut": whole[:30], "spaced": json.dumps(json.loads(whole), indent=2, sort_keys=True)}
        for name, text in texts.items():
            folder = self.tmp / name
            folder.mkdir()
            (folder / "findings.json").write_text(text)
            self.refuse(folder)
        for source in (out, merged):
            folder = self.tmp / f"lists-{source.name}"
            folder.mkdir()
            shutil.copy(source / "manifest.tsv", folder)
            shutil.copytree(source / "words", folder / "words")
            self.refuse(folder)


CORPUS_LIMIT = load("private_start", START.name).MAX_BYTES

if __name__ == "__main__":
    unittest.main()

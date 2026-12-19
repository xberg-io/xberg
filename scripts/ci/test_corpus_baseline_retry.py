"""The second read of a failed document in scripts/ci/corpus-baseline.py, on the fixture of test_corpus_baseline."""

from __future__ import annotations

import argparse
import importlib.util
import re
import subprocess
import sys
import unittest
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))  # the fixture is a sibling file, whatever the working folder

from test_corpus_baseline import SCRIPT, CheckCase


class RetryTests(CheckCase):
    """A document that does not read ok is read again, alone, after the pass that failed it."""

    def env(self, **more: str) -> dict[str, str]:
        return {"FAKE_DIR": str(self.tmp / "act"), "FAKE_CALLS": str(self.tmp / "calls"), **more}

    def test_should_read_a_document_again_with_a_longer_timeout_when_it_times_out(self) -> None:
        code, lines = self.check("--timeout", "2", env=self.env(XBERG_FAKE_SLOW_FOR="dir/b.txt:3"))
        assert (code, lines, self.calls_of("dir/b.txt")) == (0, ["RECOVERED dir/b.txt"], 2)

    def test_should_read_a_failed_document_again_alone(self) -> None:
        slow = "|".join(f"{n}:1.5" for n in ("a.txt", "page.scan", "many/m00.txt", "many/m01.txt"))
        env = self.env(XBERG_FAKE_ALONE="dir/b.txt", XBERG_FAKE_SLOW_FOR=slow)
        code, lines = self.check("--jobs", "4", env=env)
        assert (code, [x for x in lines if "dir/b.txt" in x]) == (0, ["RECOVERED dir/b.txt"])

    def test_should_keep_a_document_that_still_times_out_as_a_finding(self) -> None:
        code, lines = self.check("--timeout", "2", env=self.env(XBERG_FAKE_SLOW_FOR="dir/b.txt:60"))
        status = [x for x in lines if x.startswith("STATUS dir/b.txt baseline=ok now=timeout")]
        assert (code, len(status), self.calls_of("dir/b.txt")) == (1, 1, 2), (code, lines)

    def test_should_not_read_a_document_again_that_the_reference_lists_as_failed(self) -> None:
        code, _ = self.check(env=self.env())
        assert (code, self.calls_of("bad.bin")) == (0, 1)

    def test_should_read_every_failed_document_again_when_there_is_no_reference(self) -> None:
        code, _ = self.cli(self.tmp / "first", "--noise-passes", "1", env=self.env())
        assert (code, self.calls_of("bad.bin")) == (0, 2)

    def test_should_stop_reading_again_when_the_retry_budget_is_spent(self) -> None:
        slow = "|".join(f"{n}:60" for n in ("a.txt", "dir/b.txt", "page.scan", "noisy.txt"))
        env = self.env(XBERG_FAKE_SLOW_FOR=slow)
        args = ("--timeout", "1", "--retry-timeout", "2", "--retry-budget", "2.5", "--jobs", "4")
        code, lines = self.check(*args, env=env)
        retried = sum(self.calls_of(p) == 2 for p in ("a.txt", "dir/b.txt", "page.scan", "noisy.txt"))
        spent = sum("retry budget spent" in x for x in lines)
        assert (code, retried, sum(x.startswith("STATUS") for x in lines), spent) == (1, 1, 4, 3)

    def test_should_end_a_retry_when_the_retry_budget_ends(self) -> None:
        env = self.env(XBERG_FAKE_SLOW_FOR="dir/b.txt:60")
        code, lines = self.check("--timeout", "1", "--retry-timeout", "30", "--retry-budget", "3", env=env)
        status = [x for x in lines if x.startswith("STATUS dir/b.txt")]
        assert (code, len(status)) == (1, 1), lines
        shown = re.search(r"timeout after (\S+?)s stderr= \(second try", status[0])
        assert shown is not None and 1 < float(shown[1]) <= 3, status

    def test_should_read_a_failed_document_again_that_the_reference_does_not_list(self) -> None:
        self.put("fresh.txt", "a new document")
        subprocess.run(["git", "-C", str(self.root), "add", "fresh.txt"], check=True)
        env = self.env(XBERG_FAKE_FAIL_ONCE="fresh.txt", FAKE_ONCE_MARK=str(self.tmp / "once"))
        code, lines = self.check(env=env)
        assert (code, lines, self.calls_of("fresh.txt")) == (0, ["RECOVERED fresh.txt", "NEW fresh.txt"], 2)

    def test_should_add_the_cost_of_both_reads_to_the_manifest_row(self) -> None:
        code, _ = self.check("--timeout", "2", env=self.env(XBERG_FAKE_SLOW_FOR="dir/b.txt:3"))
        rows = (self.tmp / "out-1" / "manifest.tsv").read_text().splitlines()
        cost = [int(ln.split("\t")[5]) for ln in rows if ln.startswith("dir/b.txt\t")]
        assert (code, [c >= 5 for c in cost]) == (0, [True]), cost

    def test_should_count_a_retried_read_in_the_noise_passes(self) -> None:
        env = self.env(XBERG_FAKE_SLOW_FOR="noisy.txt:3", FAKE_COUNTER=str(self.tmp / "counter"))
        args = ("--reference", str(self.ref), "--noise-passes", "2", "--timeout", "2")
        code, out = self.cli(self.tmp / "noise", *args, env=env)
        rows = (self.tmp / "noise" / "manifest.tsv").read_text().splitlines()
        noise = [ln.split("\t")[4] for ln in rows if ln.startswith("noisy.txt")]
        assert (code, noise) == (0, ["1"]), out

    def test_should_not_waive_a_lost_word_of_a_document_read_on_the_retry(self) -> None:
        env = self.env(XBERG_FAKE_SLOW_FOR="a.txt:3", XBERG_PLANT_LOSS="a.txt")
        code, lines = self.check("--timeout", "2", env=env)
        assert (code, [x for x in lines if x.startswith("LOST")]) == (1, ["LOST a.txt possible x1"])

    def test_should_not_print_recovered_for_a_document_that_fails_on_the_second_read(self) -> None:
        code, lines = self.check(env=self.env(XBERG_FAKE_FAIL="dir/b.txt"))
        status = [x for x in lines if x.startswith("STATUS dir/b.txt baseline=ok now=error")]
        assert (code, len(status), self.calls_of("dir/b.txt")) == (1, 1, 2), lines
        assert not [x for x in lines if x.startswith("RECOVERED")], lines

    def test_should_not_read_a_document_again_that_the_reference_lists_as_timeout(self) -> None:
        slow = {"FAKE_DIR": str(self.tmp / "ref-act"), "XBERG_FAKE_SLOW_FOR": "dir/b.txt:60"}
        timed_out = self.tmp / "ref-timeout"
        code, _ = self.cli(timed_out, "--noise-passes", "1", "--timeout", "1", "--retry-timeout", "1", env=slow)
        assert code == 0
        args = ("--reference", str(timed_out), "--noise-passes", "1", "--timeout", "1")
        code, out = self.cli(self.tmp / "out-timeout", *args, env=self.env(XBERG_FAKE_SLOW_FOR="dir/b.txt:60"))
        assert (code, self.calls_of("dir/b.txt"), "STATUS" in out) == (0, 1, False), out

    def test_should_read_again_with_twice_the_timeout_when_no_retry_timeout_is_given(self) -> None:
        code, lines = self.check("--timeout", "1", env=self.env(XBERG_FAKE_SLOW_FOR="dir/b.txt:60"))
        status = [x for x in lines if x.startswith("STATUS dir/b.txt")]
        assert (code, len(status)) == (1, 1), lines
        assert " timeout after 2s " in status[0], status

    def test_should_default_the_retry_budget_to_1800_seconds_and_the_time_limit_to_none(self) -> None:
        parsed = script().parser().parse_args(["run", "--exe", "x", "--root", "y", "--out", "z"])
        assert (parsed.retry_budget, parsed.time_limit, parsed.retry_timeout) == (1800, None, None)

    def test_should_cut_the_first_failure_to_120_characters_in_the_second_try_detail(self) -> None:
        stderr = " ".join(f"w{n:03d}" for n in range(60))
        env = self.env(XBERG_FAKE_FAIL="dir/b.txt", XBERG_FAKE_STDERR=stderr)
        code, lines = self.check(env=env)
        status = [x for x in lines if x.startswith("STATUS dir/b.txt")]
        shown = re.search(r"\(second try; first: (.*)\)$", status[0]) if status else None
        assert code == 1 and shown is not None, lines
        assert shown[1] == ("rc=1 stderr=" + stderr[-160:])[:120], shown[1]

    def test_should_stop_the_second_reads_when_the_time_limit_is_spent(self) -> None:
        env = self.env(XBERG_FAKE_SLOW_FOR="dir/b.txt:60")
        args = ("--noise-passes", "2", "--timeout", "1", "--retry-timeout", "1", "--time-limit", "1")
        code, lines = self.check(*args, env=env)
        spent = [x for x in lines if "retry budget spent" in x]
        assert (code, self.calls_of("dir/b.txt"), len(spent) >= 1) == (1, 2, True), lines

    def test_should_read_again_in_every_pass_when_no_time_limit_is_given(self) -> None:
        env = self.env(XBERG_FAKE_SLOW_FOR="dir/b.txt:60")
        code, _ = self.check("--noise-passes", "2", "--timeout", "1", "--retry-timeout", "1", env=env)
        assert (code, self.calls_of("dir/b.txt")) == (1, 4)

    def test_should_give_a_retry_phase_the_budget_that_the_limit_leaves(self) -> None:
        def seconds(limit: float | None, elapsed: float, main: float, passes_left: int) -> float:
            args = argparse.Namespace(retry_budget=1800.0, time_limit=limit)
            return script().retry_budget(args, elapsed, main, passes_left)

        assert seconds(None, 99999, 99999, 5) == 1800  # no limit: the budget of the pass alone
        assert seconds(5400, 600, 300, 1) == 1800  # the limit leaves more than the budget
        assert seconds(1000, 600, 300, 1) == 100  # the pass still to read keeps its main-pass time
        assert seconds(1000, 900, 50, 0) == 100  # the time spent counts, and no pass is left to keep
        assert seconds(100, 900, 50, 0) == 0  # a limit already past leaves nothing, never a negative budget


def script() -> Any:
    """The word check as a module, to call its functions without a process."""
    spec = importlib.util.spec_from_file_location("corpus_baseline_script", SCRIPT)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


if __name__ == "__main__":
    unittest.main()

"""Controls for the Markdown workflow's independent corpus receipts."""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("markdown-corpus-receipts.py")
CANDIDATE = "a" * 40
CORPUS = "b" * 40
REFERENCE = "c" * 40


class MarkdownCorpusReceiptTests(unittest.TestCase):
    def setUp(self) -> None:
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.reference = self.root / "reference"
        self.reference.mkdir()
        (self.reference / "manifest.tsv").write_text("a.txt\tok\nb.txt\tok\nc.txt\terror\n", encoding="utf-8")
        self.summary = self.root / "summary.md"
        self.env = {
            **os.environ,
            "MODE": "grade",
            "CORPUS": CORPUS,
            "REFERENCE_BUILD": REFERENCE,
            "GITHUB_SHA": CANDIDATE,
            "GITHUB_RUN_ATTEMPT": "1",
            "GITHUB_STEP_SUMMARY": str(self.summary),
        }

    def shard(
        self, index: int, documents: str, *, graded: bool = True, outcome: str = "success", unread_scans: int = 0
    ) -> None:
        part = self.root / f"markdown-corpus-shard-{index}-attempt-1"
        part.mkdir()
        words = part / "markdown-words"
        if documents:
            words.mkdir()
            (words / "manifest.tsv").write_text(
                f"# test_documents {CORPUS}\n# output-format markdown\n# universe 3\n"
                f"# documents {len(documents.splitlines())}\n{documents}",
                encoding="utf-8",
            )
            (words / "findings.json").write_text(
                json.dumps(
                    {
                        "shard": f"{index}/2",
                        "scope": "all",
                        "reference": {"commit": REFERENCE},
                        "words_graded": graded,
                        "rows": [],
                        "run": [],
                    }
                ),
                encoding="utf-8",
            )
        checker = part / "checker"
        if outcome != "skipped":
            checker.write_text(f"{int(outcome != 'success')} {unread_scans}\n", encoding="utf-8")
        subprocess.run(
            [sys.executable, SCRIPT, "shard", words, self.reference, checker, part / "markdown-receipt.json"],
            env={**self.env, "SHARD": f"{index}/2", "READ_OUTCOME": outcome},
            capture_output=True,
            text=True,
            check=True,
        )

    def aggregate(self) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, SCRIPT, "aggregate", self.root], env=self.env, capture_output=True, text=True, check=False
        )

    def test_complete_comparison_reports_inherited_read_error(self) -> None:
        self.shard(0, "a.txt\tok\nc.txt\terror\n")
        self.shard(1, "b.txt\tok\n")
        result = self.aggregate()
        assert result.returncode == 0, result.stderr
        assert "Complete receipts: 2/2. Successful shards: 2/2." in result.stdout
        assert "Read totals: {'error': 1, 'ok': 2}. Unreported documents: 0." in result.stdout
        assert result.stdout == self.summary.read_text(encoding="utf-8")

    def test_ungrounded_grade_cannot_pass_even_when_both_reads_succeed(self) -> None:
        self.shard(0, "a.txt\tok\nc.txt\terror\n")
        self.shard(1, "b.txt\tok\n", graded=False)
        result = self.aggregate()
        assert result.returncode == 1
        assert "| 1/2 | success | 0 | 1 | 0 | 0 | False |" in result.stdout
        assert "Complete receipts: 1/2." in result.stdout

    def test_skipped_and_missing_shards_stay_visible(self) -> None:
        self.shard(0, "a.txt\tok\nc.txt\terror\n")
        self.shard(1, "", outcome="skipped")
        result = self.aggregate()
        assert result.returncode == 1
        assert "| 1/2 | skipped |" in result.stdout
        assert "Unreported documents: 1." in result.stdout
        shutil.rmtree(self.root / "markdown-corpus-shard-1-attempt-1")
        result = self.aggregate()
        assert result.returncode == 1
        assert "| 1/2 | Missing receipt |" in result.stdout

    def test_failed_checker_reports_unread_scans_without_a_finding_row(self) -> None:
        self.shard(0, "a.txt\tok\nc.txt\terror\n")
        self.shard(1, "b.txt\tok\n", outcome="failure", unread_scans=1)
        result = self.aggregate()
        assert result.returncode == 1
        assert "| 1/2 | failure | 1 | 1 | 0 | 0 | True | 1 | 0 | 1 |" in result.stdout
        assert "Unread scan findings: 1." in result.stdout
        assert "Complete receipts: 2/2. Successful shards: 1/2." in result.stdout


if __name__ == "__main__":
    unittest.main()

"""Check the table and heading report of scripts/ci/corpus-baseline.py against controls that a person can check.

`corpus-baseline/structure-controls/harbour.html` is a page of our own. `controls.json` holds its tables and headings,
checked against the page by the first test, and small edits of them: some break a table or a heading, and some do not.
"""

from __future__ import annotations

import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from html.parser import HTMLParser
from pathlib import Path
from typing import Any

SCRIPT = Path(__file__).with_name("corpus-baseline.py").resolve()
CONTROLS_DIR = SCRIPT.with_name("corpus-baseline") / "structure-controls"
CONTROLS: dict[str, Any] = json.loads((CONTROLS_DIR / "controls.json").read_text(encoding="utf-8"))
SPEC = importlib.util.spec_from_file_location("corpus_baseline", SCRIPT)
assert SPEC is not None and SPEC.loader is not None
BASELINE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(BASELINE)

# The fake `xberg extract` prints the result that a file beside the document holds. A list gives one result for each
# read, the last one again when the reads go on. ~keep
FAKE = """#!/usr/bin/env python3
import json, os, sys
path = sys.argv[2]
result = json.load(open(path + ".result", encoding="utf-8"))
if isinstance(result, list):
    count = path + ".reads"
    n = int(open(count).read()) if os.path.exists(count) else 0
    open(count, "w").write(str(n + 1))
    result = result[min(n, len(result) - 1)]
print(json.dumps({"result": result}))
"""


class Page(HTMLParser):
    """The headings and the table cells of the source page."""

    def __init__(self) -> None:
        super().__init__()
        self.headings: list[list[Any]] = []
        self.tables: list[list[list[str]]] = []
        self.tag = ""

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        self.tag = tag
        if tag == "table":
            self.tables.append([])
        elif tag == "tr":
            self.tables[-1].append([])

    def handle_endtag(self, tag: str) -> None:
        self.tag = ""

    def handle_data(self, data: str) -> None:
        if re.fullmatch(r"h[1-6]", self.tag):
            self.headings.append([int(self.tag[1]), data])
        elif self.tag in ("td", "th"):
            self.tables[-1][-1].append(data)


def result_of(tables: Any, content: str) -> dict[str, Any]:
    named = [{"cells": cells, "page_number": 1} for cells in tables] if isinstance(tables, list) else tables
    return {"content": content, "mime_type": "text/html", "metadata": {}, "tables": named}


class StructureCase(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="corpus-structure-test-"))
        self.addCleanup(shutil.rmtree, self.tmp)
        self.root = self.tmp / "td"
        self.root.mkdir()
        self.config = self.tmp / "config.json"
        self.config.write_text(json.dumps({"output_format": "markdown"}))
        self.tooling = self.tmp / "tooling.json"
        self.tooling.write_text(json.dumps({"dirs": [], "root_globs": ["*.result", "*.reads"], "globs": []}))
        self.exe = self.tmp / "fake-xberg"
        self.exe.write_text(FAKE)
        self.exe.chmod(0o700)
        (self.root / "corpus.lock.json").write_text(json.dumps({"objects": {}}))
        subprocess.run(["git", "-C", str(self.root), "init", "-q"], check=True)

    def add(self, *names: str) -> None:
        for name in names:
            shutil.copyfile(CONTROLS_DIR / CONTROLS["source"], self.root / name)
        subprocess.run(["git", "-C", str(self.root), "add", *names], check=True)

    def reads(self, name: str, *results: dict[str, Any]) -> None:
        (self.root / f"{name}.result").write_text(json.dumps(results[0] if len(results) == 1 else results))
        (self.root / f"{name}.reads").unlink(missing_ok=True)

    def run_check(self, out: Path, *extra: str) -> subprocess.CompletedProcess[str]:
        args = ["--exe", str(self.exe), "--root", str(self.root), "--tooling", str(self.tooling), "--out", str(out)]
        args += ["--config", str(self.config), "--ledger", str(self.tmp / "no-ledger"), "--scan-limit", "0", *extra]
        return subprocess.run(
            [sys.executable, "-I", str(SCRIPT), "run", *args],
            capture_output=True,
            text=True,
            encoding="utf-8",
            env=dict(os.environ),
            check=False,
        )

    def reference(self) -> tuple[str, ...]:
        """Write the lists of the results as they are now, and return the arguments that compare with them."""
        part, merged, commit = self.tmp / "part", self.tmp / "reference", "b" * 40
        done = self.run_check(part)
        assert done.returncode == 0, done.stdout + done.stderr
        joined = subprocess.run(
            [sys.executable, "-I", str(SCRIPT), "merge", "--out", str(merged), "--commit", commit, str(part)],
            capture_output=True,
            text=True,
            check=False,
        )
        assert joined.returncode == 0, joined.stderr
        return "--reference", str(merged), "--reference-commit", commit

    def compare(self, reference: tuple[str, ...]) -> list[str]:
        """The lines of the report. The run must pass and file nothing, whatever the report says."""
        out = self.tmp / "now"
        done = self.run_check(out, *reference)
        assert done.returncode == 0, done.stdout + done.stderr
        findings = json.loads((out / "findings.json").read_text())
        assert not findings["rows"] and not findings["run"]
        assert "TABLES" not in done.stdout and "HEADINGS" not in done.stdout
        return [line for line in done.stderr.splitlines() if line.startswith(("TABLES", "HEADINGS"))]


class ControlTests(StructureCase):
    def test_should_hold_the_tables_and_headings_of_the_source_page(self) -> None:
        page = Page()
        page.feed((CONTROLS_DIR / CONTROLS["source"]).read_text(encoding="utf-8"))
        assert page.tables == CONTROLS["tables"]
        assert page.headings == CONTROLS["headings"]
        assert BASELINE.headings_of(CONTROLS["content"]) == CONTROLS["headings"]

    def test_should_report_each_broken_control_and_no_harmless_one(self) -> None:
        controls = CONTROLS["controls"]
        assert {c["changed"] for c in controls} == {True, False}
        names = {f"{c['name']}.html": c for c in controls}
        self.add(*names)
        for name in names:
            self.reads(name, result_of(CONTROLS["tables"], CONTROLS["content"]))
        reference = self.reference()
        for name, control in names.items():
            content = CONTROLS["content"]
            for old, new in control.get("replace", []):
                assert content.count(old) == 1, (name, old)
                content = content.replace(old, new)
            self.reads(name, result_of(control.get("tables", CONTROLS["tables"]), content))
        lines = self.compare(reference)
        for name, control in names.items():
            said = [line.replace(f" {name}", "", 1) for line in lines if f" {name} " in line]
            assert said == control["expect"], (name, said)
            assert bool(control["expect"]) == control["changed"], name
        total = len(controls)
        tables = sum(line.startswith("TABLES-") for c in controls for line in c["expect"])
        headings = sum(line.startswith("HEADINGS-") for c in controls for line in c["expect"])
        assert lines[-2:] == [
            f"TABLES compared={total} changed={tables} unavailable=0",
            f"HEADINGS compared={total} changed={headings} unavailable=0",
        ]


class AvailabilityTests(StructureCase):
    def setUp(self) -> None:
        super().setUp()
        self.whole = result_of(CONTROLS["tables"], CONTROLS["content"])
        self.broken = result_of(CONTROLS["tables"][:1], CONTROLS["content"])
        self.add("a.html", "b.html")
        for name in ("a.html", "b.html"):
            self.reads(name, self.whole)

    def test_should_compare_tables_alone_when_the_format_shows_no_heading(self) -> None:
        self.config.write_text(json.dumps({"output_format": "plain"}))
        reference = self.reference()
        self.reads("a.html", self.broken)
        assert self.compare(reference) == [
            "TABLES-CHANGED a.html count=2->1 lost=[3x2]",
            "TABLES compared=2 changed=1 unavailable=0",
            "HEADINGS compared=0 changed=0 unavailable=2",
        ]

    def test_should_report_a_document_that_loses_its_only_table_or_gains_its_first(self) -> None:
        self.reads("a.html", result_of([], CONTROLS["content"]))
        self.reads("b.html", self.broken)
        reference = self.reference()
        self.reads("a.html", self.broken)
        self.reads("b.html", result_of(None, CONTROLS["content"]))
        assert self.compare(reference)[:2] == [
            "TABLES-CHANGED a.html count=0->1 gained=[4x3]",
            "TABLES-CHANGED b.html count=1->0 lost=[4x3]",
        ]

    def test_should_skip_a_document_whose_reads_of_one_run_differ(self) -> None:
        reference = self.reference()
        self.reads("a.html", self.whole, self.broken)
        assert self.compare(reference) == [
            "TABLES compared=1 changed=0 unavailable=1",
            "HEADINGS compared=1 changed=0 unavailable=1",
        ]
        assert not (self.tmp / "now/structure/a.html.json").exists()

    def test_should_skip_missing_damaged_and_unsupported_sidecars(self) -> None:
        reference = self.reference()
        held = self.tmp / "reference/structure"
        (held / "a.html.json").unlink()
        sound = json.loads((held / "b.html.json").read_text())
        damaged = [
            "",
            "[",
            "[" * 100_000,
            "[]",
            json.dumps({**sound, "format": 2}),
            json.dumps({**sound, "tables": [[1, 2]]}),
            json.dumps({**sound, "tables": [[["1", 2]]]}),
            json.dumps({**sound, "tables": [[[1, 2, 3]]]}),
            json.dumps({**sound, "tables": {"1": 1}}),
            json.dumps({**sound, "row_words": []}),
            json.dumps({**sound, "row_words": {"x": None}}),
            json.dumps({**sound, "headings": [[1]]}),
            json.dumps({**sound, "headings": [[1, None]]}),
            json.dumps({**sound, "headings": "abc"}),
        ]
        for text in damaged:
            (held / "b.html.json").write_text(text)
            assert BASELINE.read_structure(self.tmp / "reference", "b.html") == {}, text[:80]
        (held / "b.html.json").write_bytes(b"\xff")
        assert self.compare(reference) == [
            "TABLES compared=0 changed=0 unavailable=2",
            "HEADINGS compared=0 changed=0 unavailable=2",
        ]

    def test_should_not_fail_a_read_whose_tables_have_another_form(self) -> None:
        for tables in ("x", 3, {"cells": []}, [None, 1, {}], [{"cells": "x"}], [{"cells": [None, "x", [None, 1]]}]):
            held = BASELINE.structure_of(tables, "")
            assert not held["row_words"], tables
        self.reads("a.html", {**self.whole, "tables": {"cells": 1}})
        done = self.run_check(self.tmp / "odd")
        assert done.returncode == 0 and "READ ok=2 error=0" in done.stdout, done.stdout

    def test_should_keep_the_word_check_when_a_sidecar_cannot_be_written(self) -> None:
        reference = self.reference()
        self.reads("a.html", self.broken)
        out = self.tmp / "now"
        out.mkdir()
        (out / "structure").write_text("a file where the folder should be")
        assert self.compare(reference)[0] == "TABLES-CHANGED a.html count=2->1 lost=[3x2]"

    def test_should_report_a_row_whose_cells_change_between_the_widest_and_the_narrowest(self) -> None:
        old = BASELINE.structure_of([{"cells": [["a", "b"], ["c", "d"], ["e", "f", "g"]]}], None)
        new = BASELINE.structure_of([{"cells": [["a", "b"], ["c", "d", ""], ["e", "f", "g"]]}], None)
        assert BASELINE.table_changes(old, new) == ["lost=[2x2+1x3]", "gained=[1x2+2x3]"]

    def test_should_leave_out_whole_what_reaches_a_limit(self) -> None:
        limits = {"STRUCTURE_LIMIT": 3, "ROW_WORD_LIMIT": 4, "HEADING_TEXT_LIMIT": 9}
        for name, limit in limits.items():
            self.addCleanup(setattr, BASELINE, name, getattr(BASELINE, name))
            setattr(BASELINE, name, limit)
        table = {"cells": [["one", "two"], ["three", "four"]]}
        held = BASELINE.structure_of([table] * 3, "# a\n" * 3)
        assert len(held["tables"]) == 3 and len(held["headings"]) == 3 and held["row_words"] == {}
        assert len(BASELINE.structure_of([table], None)["row_words"]) == 4
        assert BASELINE.structure_of([table] * 4, "# a\n" * 4)["tables"] is None
        assert BASELINE.headings_of("# a\n" * 4) is None
        assert BASELINE.headings_of("# ten signs!") is None
        assert BASELINE.table_shapes([{"cells": [["x"] * n for n in range(4)]}]) is None
        assert BASELINE.row_words([{"cells": [["one two three", "four"], ["five"]]}]) is None

    def test_should_count_the_documents_whose_row_words_are_unavailable(self) -> None:
        reference = self.reference()
        held = self.tmp / "reference/structure/a.html.json"
        held.write_text(json.dumps({**json.loads(held.read_text()), "row_words": None}))
        self.reads("a.html", self.broken)
        assert self.compare(reference)[:2] == [
            "TABLES-CHANGED a.html count=2->1 lost=[3x2]",
            "TABLES compared=2 changed=1 unavailable=0 row-words-unavailable=1",
        ]

    def test_should_finish_the_check_with_a_reference_that_lacks_a_list(self) -> None:
        reference = self.reference()
        held = self.tmp / "reference/structure/a.html.json"
        whole = json.loads(held.read_text())
        self.reads("a.html", result_of(CONTROLS["tables"][:1], CONTROLS["content"].replace("### Shifts", "## Shifts")))
        tables = "TABLES-CHANGED a.html count=2->1 lost=[3x2]"
        headings = 'HEADINGS-CHANGED a.html level=["Shifts" 3->2]'
        ends = {
            "row_words": [tables, headings, "TABLES compared=2 changed=1 unavailable=0 row-words-unavailable=1"],
            "tables": [headings, "TABLES compared=2 changed=0 unavailable=0 shapes-unavailable=1"],
            "headings": [tables, "TABLES compared=2 changed=1 unavailable=0"],
        }
        for missing, lines in ends.items():
            held.write_text(json.dumps({key: value for key, value in whole.items() if key != missing}))
            assert self.compare(reference)[:-1] == lines, missing
        held.write_text(json.dumps({"format": whole["format"]}))
        assert self.compare(reference)[0] == "TABLES compared=1 changed=0 unavailable=1"

    def test_should_report_row_word_changes_without_shape_data(self) -> None:
        self.reads("a.html", result_of([[["alpha beta"], ["gamma delta"]]], CONTROLS["content"]))
        reference = self.reference()
        held = self.tmp / "reference/structure/a.html.json"
        previous = json.loads(held.read_text())
        held.write_text(json.dumps({key: value for key, value in previous.items() if key != "tables"}))

        self.reads("a.html", result_of([[["alpha gamma"], ["beta delta"]]], CONTROLS["content"]))
        assert self.compare(reference) == [
            "TABLES-CHANGED a.html row-words split=2 joined=2 shared=4",
            "TABLES compared=2 changed=1 unavailable=0 shapes-unavailable=1",
            "HEADINGS compared=2 changed=0 unavailable=0",
        ]

    def test_should_copy_a_sidecar_only_from_the_shard_that_owns_its_document(self) -> None:
        owner = self.tmp / "owner"
        other = self.tmp / "other"
        for shard, part in enumerate((owner, other)):
            result = self.run_check(part, "--shard", f"{shard}/2")
            assert result.returncode == 0, result.stdout + result.stderr
        [owned] = (owner / "structure").glob("*.json")
        [current] = (other / "structure").glob("*.json")
        assert owned.name != current.name
        actual = owned.read_bytes()
        stale = other / "structure" / owned.name
        stale.write_text(json.dumps({**json.loads(actual), "headings": [[1, "Stale"]]}))
        assert stale.read_bytes() != actual

        out = self.tmp / "joined"
        args = ["merge", "--out", str(out), "--commit", "b" * 40, str(owner), str(other)]
        for expected in (actual, None):
            done = subprocess.run(
                [sys.executable, "-I", str(SCRIPT), *args], capture_output=True, text=True, check=False
            )
            assert done.returncode == 0 and "MERGED 2 documents" in done.stdout, done.stderr
            selected = out / "structure" / owned.name
            assert (out / "structure" / current.name).read_bytes() == current.read_bytes()
            assert (selected.read_bytes() if selected.is_file() else None) == expected
            owned.unlink(missing_ok=True)

    def test_should_merge_the_required_lists_when_the_place_of_the_sidecars_is_taken(self) -> None:
        self.reference()
        part, plain = self.tmp / "part", self.tmp / "reference"
        assert len(list((plain / "structure").glob("*.json"))) == 2

        def merge(out: Path) -> subprocess.CompletedProcess[str]:
            args = ["merge", "--out", str(out), "--commit", "b" * 40, str(part)]
            return subprocess.run(
                [sys.executable, "-I", str(SCRIPT), *args], capture_output=True, text=True, check=False
            )

        def required(folder: Path) -> dict[str, bytes]:
            files = (path for path in folder.rglob("*") if path.is_file())
            named = {path.relative_to(folder).as_posix(): path.read_bytes() for path in files}
            return {name: data for name, data in named.items() if not name.startswith("structure")}

        folder_taken, file_taken = self.tmp / "folder-taken", self.tmp / "file-taken"
        folder_taken.mkdir()
        (folder_taken / "structure").write_text("a file where the folder should be")
        (file_taken / "structure/a.html.json/x").mkdir(parents=True)
        (file_taken / "structure/old.html.json").write_text("from an earlier merge")
        for out in (folder_taken, file_taken):
            done = merge(out)
            assert done.returncode == 0, done.stderr
            assert "STRUCTURE-UNWRITTEN" in done.stderr and "MERGED 2 documents" in done.stdout
            assert required(out) == required(plain) and "manifest.tsv" in required(out)
        assert (file_taken / "structure/b.html.json").is_file()
        assert not (file_taken / "structure/old.html.json").exists()


class HeadingTests(unittest.TestCase):
    def test_should_read_atx_headings_outside_code(self) -> None:
        text = """# One #
   ###   Three  words   \r
##
#hashtag
    # indented code
####### seven
# C#
````python
# comment
```
# comment
````
~~~
# comment
~~~ text
~~~
``` a`b
## After \\#1
"""
        wanted = [[1, "One"], [3, "Three words"], [2, ""], [1, "C#"], [2, "After \\#1"]]
        assert BASELINE.headings_of(text) == wanted

    def test_should_tell_indented_code_from_a_fence_in_a_list(self) -> None:
        controls = {
            "    ```\n    code\n\n# Shown\n": [[1, "Shown"]],
            "text\n\n    ~~~\n\n# Shown\n": [[1, "Shown"]],
            "- item\n\n      ```\n\n# Shown\n": [[1, "Shown"]],
            "1. a\n   - b\n\n     ```\n# hidden by no fence\n": [[1, "hidden by no fence"]],
            "1. a\n   - b\n\n     ```\n     # hidden\n     ```\n\n# Shown\n": [[1, "Shown"]],
            "- ```\n  # hidden\n  ```\n# Shown\n": [[1, "Shown"]],
            "```\n    ```\n# hidden\n```\n# Shown\n": [[1, "Shown"]],
        }
        for text, wanted in controls.items():
            assert BASELINE.headings_of(text) == wanted, text

    def test_should_keep_a_mark_that_has_no_partner(self) -> None:
        same = {
            "**a** _b_ ~~c~~ `d`": "a b c d",
            "***a** b*": "a b",
            "a*b*c": "abc",
            "`` `*` ``": "`*`",
            "`a\\*`": "a\\*",
            "snake_case_name": "snake_case_name",
            "\\*a\\*": "*a*",
        }
        for text, key in same.items():
            assert BASELINE.heading_key(text) == key, text
        for text in ("C*", "C* and D*", "* a", "***", "a ~ b", "~a~", "`a", "_a", "a_", "2 * 3 * 4", "**a"):
            assert BASELINE.heading_key(text) == text, text

    def test_should_read_a_long_run_of_marks_in_linear_time(self) -> None:
        size = 100_000
        texts = [f"a{mark * size}b" for mark in "_*`~#"] + ["*a " * size, "a* " * size, "`" + "a``" * size]
        texts += ["# " * size, "#" + " " * size + "#x", "- " * size, "_a" * size, "_" * size + "a_ " * size]
        start = time.monotonic()
        for text in texts:
            BASELINE.heading_key(text)
            BASELINE.headings_of(f"# {text}\n{text}")
        assert time.monotonic() - start < 20, "one of the texts takes more than linear time"

    def test_should_pair_equal_headings_by_their_level(self) -> None:
        old = {"headings": [[2, "Notes"], [2, "Notes"], [3, "Notes"], [2, "***"]]}
        new = {"headings": [[2, "Notes"], [4, "Notes"], [2, "***"]]}
        assert BASELINE.heading_changes(old, new) == [
            "count=4->3",
            'level=["Notes" 2->4]',
            'lost=["Notes" level 3]',
        ]

    def test_should_compare_every_sign_and_the_whole_text_of_a_heading(self) -> None:
        def changes(old: str, new: str) -> list[str]:
            return BASELINE.heading_changes({"headings": [[1, old]]}, {"headings": [[1, new]]})

        long = "word " * 60
        for old, new in (
            ("C++", "C#"),
            ("C*", "C"),
            ("Cost $5", "Cost €5"),
            ("a \\* b", "a b"),
            (f"{long}one", f"{long}two"),
        ):
            assert len(changes(old, new)) == 2, (old, new)
        assert len(changes(f"{long}one", "x")[0]) < 250
        for old, new in (("**Crew** list", "Crew _list_"), ("`run` it", "run it"), ("C\\#", "C#"), ("a_b", "a\\_b")):
            assert not changes(old, new), (old, new)

    def test_should_name_a_few_changes_and_count_the_others(self) -> None:
        old = {"headings": [[1, f"Part {n}"] for n in range(7)]}
        assert BASELINE.heading_changes(old, {"headings": []})[1].endswith('"Part 4" level 1, and 2 more]')


if __name__ == "__main__":
    unittest.main()

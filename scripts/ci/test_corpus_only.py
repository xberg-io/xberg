"""Exercise the seventh manifest cell and the --only file of scripts/ci/corpus-baseline.py."""

from __future__ import annotations

import importlib.util
import subprocess
import unittest
from pathlib import Path

SIBLING = Path(__file__).with_name("test_corpus_baseline.py").resolve()


def load_check_case() -> type[unittest.TestCase]:
    spec = importlib.util.spec_from_file_location("test_corpus_baseline_fixture", SIBLING)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.CheckCase


class OnlyAndMimeTests(load_check_case()):  # type: ignore[misc]
    def manifest_rows(self, folder: Path) -> dict[str, list[str]]:
        lines = (folder / "manifest.tsv").read_text(encoding="utf-8").split("\n")
        return {ln.split("\t")[0]: ln.split("\t") for ln in lines if ln.count("\t") >= 5}

    def test_should_write_the_detected_mime_type_as_the_seventh_cell_and_a_dash_for_a_document_that_did_not_read(
        self,
    ) -> None:
        env = {"XBERG_FAKE_FAIL": "dir/b.txt"}
        code, out = self.cli(self.tmp / "mime", "--noise-passes", "1", env=env)
        rows = self.manifest_rows(self.tmp / "mime")
        assert (code, rows["a.txt"][6], rows["page.scan"][6]) == (0, "text/plain", "image/tiff")
        assert (rows["dir/b.txt"][1], rows["dir/b.txt"][6], rows["bad.bin"][6]) == ("error", "-", "-")
        assert {len(r) for r in rows.values()} == {7}, out

    def test_should_read_a_reference_of_six_cells_written_before_the_mime_cell(self) -> None:
        manifest = self.ref / "manifest.tsv"
        lines = manifest.read_text(encoding="utf-8").split("\n")
        manifest.write_text("\n".join("\t".join(ln.split("\t")[:6]) if ln.count("\t") == 6 else ln for ln in lines))
        assert {len(r) for r in self.manifest_rows(self.ref).values()} == {6}
        assert self.check() == (0, [])
        code, lines = self.check(env={"XBERG_PLANT_LOSS": "a.txt"})
        assert (code, "LOST a.txt possible x1" in lines) == (1, True)

    def test_should_refuse_a_manifest_row_of_five_or_eight_cells(self) -> None:
        manifest = self.ref / "manifest.tsv"
        good = manifest.read_text(encoding="utf-8")
        for row in ("x.txt\tok\t1\t0\t0", "x.txt\tok\t1\t0\t0\t1\ttext/plain\textra"):
            with self.subTest(cells=row.count("\t") + 1):
                manifest.write_text(good.rstrip("\n") + "\n" + row + "\n", encoding="utf-8")
                done = self.cli_full(self.tmp / "refused", "--reference", str(self.ref))
                assert done.returncode == 1
                assert "expected six or seven cells split by tabs" in done.stderr

    def only(self, *docs: str) -> str:
        listing = self.tmp / "only.txt"
        listing.write_text("".join(f"{d}\n" for d in docs), encoding="utf-8")
        return str(listing)

    def test_should_read_and_compare_only_the_documents_of_the_only_file(self) -> None:
        listing = self.only("a.txt", "dir/b.txt")
        code, out = self.cli(self.tmp / "only", "--reference", str(self.ref), "--noise-passes", "1", "--only", listing)
        assert code == 0 and "CHECKED 2 documents" in out, out
        assert sorted(self.manifest_rows(self.tmp / "only")) == ["a.txt", "dir/b.txt"]

    def test_should_fail_a_lost_word_inside_the_only_file_and_not_read_one_outside_it(self) -> None:
        listing = self.only("a.txt", "dir/b.txt")
        code, lines = self.check("--only", listing, env={"XBERG_PLANT_LOSS": "a.txt"})
        assert (code, "LOST a.txt possible x1" in lines) == (1, True)
        code, lines = self.check("--only", listing, env={"XBERG_PLANT_LOSS": "page.scan"})
        assert (code, lines) == (0, [])  # control: the same loss fails over every document
        assert self.check(env={"XBERG_PLANT_LOSS": "page.scan"})[0] == 1

    def test_should_count_the_floors_over_the_documents_of_the_only_file(self) -> None:
        listing = self.only("a.txt", "dir/b.txt", "page.scan", "noisy.txt", "empty.txt")
        env = {"XBERG_FAKE_FAIL": "a.txt|dir/b.txt"}
        code, lines = self.check("--only", listing, env=env)
        assert (code, "UNREAD only 3 of 5 documents read ok; at least 90% must" in lines) == (1, True)
        subprocess.run(
            ["git", "-C", str(self.root), "rm", "-q", "-f", "empty.txt", "noisy.txt", "page.scan"], check=True
        )
        code, lines = self.check("--only", self.only("a.txt", "dir/b.txt", "empty.txt", "noisy.txt", "page.scan"))
        assert code == 1 and "STALE empty.txt" in lines
        shrunk = [ln for ln in lines if ln.startswith("SHRUNK")]
        assert shrunk == ["SHRUNK the shard holds 2 of the 5 reference documents of its slot; at least 90%"]

    def test_should_report_a_stale_document_only_when_the_only_file_names_it(self) -> None:
        subprocess.run(["git", "-C", str(self.root), "rm", "-q", "-f", "dir/b.txt"], check=True)
        assert "STALE dir/b.txt" in self.check("--only", self.only("a.txt", "dir/b.txt"))[1]
        _, lines = self.check("--only", self.only("a.txt", "page.scan", "noisy.txt", "empty.txt"))
        assert "STALE dir/b.txt" not in lines

    def test_should_fail_a_name_of_the_only_file_that_neither_the_corpus_nor_the_reference_holds(self) -> None:
        unknown = "UNKNOWN typo.txt is in the --only file, and neither the corpus nor the reference holds it"
        assert self.check("--only", self.only("a.txt", "typo.txt")) == (1, [unknown])
        code, out = self.cli(self.tmp / "first", "--noise-passes", "1", "--only", self.only("a.txt", "typo.txt"))
        assert code == 1, out
        assert [ln for ln in out.splitlines() if ln.startswith("UNKNOWN")] == [unknown], out
        subprocess.run(["git", "-C", str(self.root), "rm", "-q", "-f", "dir/b.txt"], check=True)
        code, lines = self.check("--only", self.only("a.txt", "dir/b.txt"))  # in the reference: stale
        assert code == 1 and "STALE dir/b.txt" in lines
        assert not [ln for ln in lines if ln.startswith("UNKNOWN")], lines

    def test_should_fail_an_only_file_with_no_document(self) -> None:
        code, out = self.cli(self.tmp / "none", "--reference", str(self.ref), "--only", self.only())
        assert (code, "UNREAD only 0 of 0 documents read ok" in out) == (1, True)


if __name__ == "__main__":
    unittest.main()

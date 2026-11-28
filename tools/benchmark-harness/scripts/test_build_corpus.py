import hashlib
import json
import sys
import tempfile
import unittest
from collections import Counter
from pathlib import Path
from unittest.mock import patch

# ~keep: This script intentionally uses unittest so it can run without pytest.
# ruff: noqa: D101, D102, PT009, PT027

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build_corpus as bc


class StripToTextTests(unittest.TestCase):
    def test_should_keep_the_text_of_fenced_code_and_drop_fences_and_info_string(self):
        md = "Intro.\n\n```python\n>>> import datetime\n# a comment | with pipe\n```\n\nAfter.\n"

        self.assertEqual(bc.strip_to_text(md), "Intro.\n>>> import datetime\n# a comment | with pipe\nAfter.\n")

    def test_should_keep_inline_code_text_separated_by_spaces(self):
        md = "An attacker with the`iam:CreatePolicyVersion`permission and a `validate()` method.\n"

        self.assertEqual(
            bc.strip_to_text(md), "An attacker with the iam:CreatePolicyVersion permission and a validate() method.\n"
        )

    def test_should_drop_gfm_math_blocks_and_spans(self):
        md = "Eq:\n\n``` math\nx^2\n```\n\nCell $`N_{r}`$ and $y$ end.\n"

        self.assertEqual(bc.strip_to_text(md), "Eq:\nCell and end.\n")

    def test_should_still_strip_markup_outside_code(self):
        md = "# Title\n\n| a | **b** |\n| --- | --- |\n\n> quote with $160 price\n"

        self.assertEqual(bc.strip_to_text(md), "Title\na b\n--- ---\nquote with $160 price\n")


def _sha(text: str) -> str:
    return hashlib.sha256(text.encode()).hexdigest()


class GtOverrideTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        self.gt_dir = root / "gt"
        self.gt_dir.mkdir()
        self.manifest = root / "corpus_manifest.json"
        self.md, self.txt = "# Corrected\n\nText on the page.\n", "Corrected\nText on the page.\n"
        (self.gt_dir / "doc1.md").write_text(self.md)
        (self.gt_dir / "doc1.txt").write_text(self.txt)
        self.doc = {
            "id": "doc1",
            "source_dataset": "federal_register",
            "gt_override": "manual",
            "out_gt_md_sha256": _sha(self.md),
            "gt_txt_sha256": _sha(self.txt),
        }
        self.manifest.write_text(json.dumps({"documents": [self.doc]}))
        self.patches = [
            patch.object(bc, "MANIFEST", self.manifest),
            patch.object(bc, "_dest", lambda _r: (root / "pdf", self.gt_dir, "prefix")),
        ]
        for p in self.patches:
            p.start()

    def tearDown(self):
        for p in self.patches:
            p.stop()
        self.tmp.cleanup()

    def test_should_carry_the_override_mark_and_hashes_from_the_manifest_into_the_ledger(self):
        records = {"doc1": {"id": "doc1", "out_gt_md_sha256": "stale", "gt_txt_sha256": "stale"}}

        bc._merge_overrides(records)

        self.assertEqual(records["doc1"]["gt_override"], "manual")
        self.assertEqual(records["doc1"]["out_gt_md_sha256"], _sha(self.md))

    def test_should_not_overwrite_the_override_hash_with_the_regenerated_gt(self):
        rec = dict(self.doc)

        bc._record_generated_gt(rec, "# Upstream\n")

        self.assertEqual(rec["out_gt_md_sha256"], _sha(self.md))

    def test_should_read_the_published_override_files(self):
        self.assertEqual(bc._read_overrides([dict(self.doc)]), {"doc1": (self.md, self.txt)})

    def test_should_fail_when_the_published_override_no_longer_matches_the_manifest(self):
        (self.gt_dir / "doc1.md").write_text("# Regenerated upstream\n")

        with self.assertRaises(RuntimeError):
            bc._read_overrides([dict(self.doc)])


GROUPS_RS = """
const FROZEN_DOCS: &[&str] = &[
    "frozen-a",
    concat!("froz", "en-b"),
];

pub const GROUPS: &[BenchmarkGroup] = &[
    BenchmarkGroup {
        name: "fast",
        docs: &["inline-gate"],
        size_tiers: &[],
    },
    BenchmarkGroup {
        name: "promotion",
        docs: FROZEN_DOCS,
        size_tiers: &["smoke"],
    },
    BenchmarkGroup {
        name: "smoke",
        docs: &[],
        size_tiers: &["smoke"],
    },
];
"""


def _ids_with_salted_role(role: str, count: int) -> list[str]:
    ids = (f"doc-{n}" for n in range(10_000))
    return [i for i in ids if bc.role_for(i, frozenset()) == role][:count]


class RoleTests(unittest.TestCase):
    def test_should_hold_out_some_of_the_docs_the_tier_hash_ranks_first(self):
        ids = sorted((f"doc-{n}" for n in range(400)), key=bc._hash01)[:40]

        roles = {bc.role_for(i, frozenset()) for i in ids}

        self.assertTrue(all(bc._hash01(i) < bc.TUNE_FRACTION for i in ids))
        self.assertEqual(roles, {"tune", "eval"})

    def test_should_read_the_role_from_the_salted_hash(self):
        for i in (f"doc-{n}" for n in range(200)):
            expected = "eval" if bc._hash01(bc.ROLE_SALT + i) >= bc.TUNE_FRACTION else "tune"
            self.assertEqual(bc.role_for(i, frozenset()), expected)

    def test_should_keep_a_gate_document_in_tune_when_its_hash_would_hold_it_out(self):
        (held_out,) = _ids_with_salted_role("eval", 1)

        self.assertEqual(bc.role_for(held_out, frozenset({held_out})), "tune")


class GateDocsTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.groups_rs = Path(self.tmp.name) / "groups.rs"

    def tearDown(self):
        self.tmp.cleanup()

    def test_should_collect_inline_const_and_concat_docs_lists(self):
        self.groups_rs.write_text(GROUPS_RS)

        self.assertEqual(bc.gate_docs(self.groups_rs), frozenset({"frozen-a", "frozen-b", "inline-gate"}))

    def test_should_fail_when_no_group_names_a_document(self):
        self.groups_rs.write_text('BenchmarkGroup { name: "smoke", docs: &[], size_tiers: &["smoke"] },\n')

        with self.assertRaises(RuntimeError):
            bc.gate_docs(self.groups_rs)

    def test_should_parse_the_maintained_groups_file(self):
        gates = bc.gate_docs()

        self.assertTrue({"pdfa_001", "160428551", "0903.1810"} <= gates)
        self.assertFalse(any('"' in d or "concat" in d for d in gates))


def _generated(stem: str, role: str) -> dict:
    return {
        "document": f"../pdf/{stem}.pdf",
        "metadata": {"source": "readoc", "size_tier": "core", "role": role},
        "ground_truth": {"text_file": f"../gt/{stem}.txt", "source": "readoc"},
    }


class ReassignRolesTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        self.fixtures = root / "fixtures"
        self.fixtures.mkdir()
        self.groups_rs = root / "groups.rs"
        self.manifest = root / "corpus_manifest.json"
        self.held_out, self.tuned, self.extended = _ids_with_salted_role("eval", 3)
        self.groups_rs.write_text(f'BenchmarkGroup {{ name: "fast", docs: &["{self.tuned}"], size_tiers: &[] }},\n')
        self.manual_text = json.dumps({"metadata": {"role": "eval"}, "ground_truth": {"source": "manual"}})
        (self.fixtures / "manual.json").write_text(self.manual_text)
        for stem in (self.held_out, self.tuned):
            (self.fixtures / f"{stem}.json").write_text(
                json.dumps(_generated(stem, "tune" if stem == self.held_out else "eval"))
            )
        docs = sorted(
            [
                {"id": self.held_out, "gate_verdict": "ACCEPT", "size_tier": "core", "role": "tune"},
                {"id": self.tuned, "gate_verdict": "ACCEPT", "size_tier": "core", "role": "eval"},
                {"id": self.extended, "gate_verdict": "ACCEPT", "size_tier": "extended", "role": "tune"},
                {"id": "rejected", "gate_verdict": "REVIEW", "size_tier": "", "role": ""},
            ],
            key=lambda d: d["id"],
        )
        self.manifest.write_text(json.dumps({"schema": 1, "manifest_sha256": "stale", "documents": docs}))

    def tearDown(self):
        self.tmp.cleanup()

    def _reassign(self, dry: bool = False) -> Counter:
        return bc.reassign_roles(dry, self.fixtures, self.groups_rs, self.manifest)

    def _role(self, stem: str) -> str:
        return json.loads((self.fixtures / f"{stem}.json").read_text())["metadata"]["role"]

    def _manifest_roles(self) -> dict[str, str]:
        return {d["id"]: d["role"] for d in json.loads(self.manifest.read_text())["documents"]}

    def test_should_rewrite_generated_roles_with_the_gate_exclusion(self):
        counts = self._reassign()

        self.assertEqual((self._role(self.held_out), self._role(self.tuned)), ("eval", "tune"))
        self.assertEqual(counts, {("core", "eval"): 1, ("core", "tune"): 1})
        self.assertEqual(
            (self.fixtures / f"{self.held_out}.json").read_text(),
            json.dumps(_generated(self.held_out, "eval"), indent=2) + "\n",
        )

    def test_should_rewrite_accepted_manifest_roles_and_the_manifest_hash(self):
        self._reassign()

        manifest = json.loads(self.manifest.read_text())
        self.assertEqual(
            self._manifest_roles(),
            {self.held_out: "eval", self.tuned: "tune", self.extended: "eval", "rejected": ""},
        )
        self.assertEqual(manifest["manifest_sha256"], bc._manifest_sha256(manifest["documents"]))

    def test_should_leave_hand_written_fixtures_untouched(self):
        self._reassign()

        self.assertEqual((self.fixtures / "manual.json").read_text(), self.manual_text)

    def test_should_write_nothing_on_a_dry_run(self):
        before = self.manifest.read_text()

        self._reassign(dry=True)

        self.assertEqual((self._role(self.held_out), self._role(self.tuned)), ("tune", "eval"))
        self.assertEqual(self.manifest.read_text(), before)

    def test_should_fail_without_writing_when_the_manifest_is_missing(self):
        self.manifest.unlink()

        with self.assertRaises(RuntimeError):
            self._reassign()
        self.assertEqual(self._role(self.held_out), "tune")

    def test_should_fail_without_writing_when_a_fixture_has_no_accepted_manifest_entry(self):
        (self.fixtures / "orphan.json").write_text(json.dumps(_generated("orphan", "tune")))
        before = self.manifest.read_text()

        with self.assertRaises(RuntimeError):
            self._reassign()
        self.assertEqual((self._role(self.held_out), self.manifest.read_text()), ("tune", before))

    def test_should_assign_the_roles_curate_assigns(self):
        records = {
            stem: {"id": stem, "gate_verdict": "ACCEPT", "source_dataset": "readoc"}
            for stem in (self.held_out, self.tuned, self.extended)
        }
        missing = Path(self.tmp.name) / "missing.md"
        with (
            patch.object(bc, "GROUPS_RS", self.groups_rs),
            patch.object(bc, "_parsebench_records", list),
            patch.object(bc, "_normalized_gt", lambda _r: missing),
        ):
            bc.stage_curate(records, dry=True)
        self._reassign()

        manifest_roles = self._manifest_roles()
        for stem, rec in records.items():
            self.assertEqual(rec["role"], manifest_roles[stem])
        for stem in (self.held_out, self.tuned):
            self.assertEqual(records[stem]["role"], self._role(stem))


if __name__ == "__main__":
    unittest.main()

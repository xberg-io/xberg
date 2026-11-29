"""Controls for the OmniDocBench official-evaluator adapter, on synthetic inputs only.

They check the ground-truth and prediction writers and the result import; they never run the
evaluator and say nothing about extraction quality.
"""

import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HARNESS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(HARNESS))
sys.path.insert(0, str(HARNESS / "scripts"))

from import_omnidocbench import SELECTION_SCHEMA_VERSION, group_pages_by_pdf  # noqa: E402
from omnidocbench_official import contracts  # noqa: E402
from omnidocbench_official.runner import evaluator_environment, pinned_requirements  # noqa: E402

SAMPLE_REPORT = HARNESS / "omnidocbench_official" / "testdata" / "omnidocbench-official.sample.json"
REVISION = "baf13e5a009cb3bc7400ab7891b6a05d7fd330b7"

# ruff: noqa: PT027


def _page(image: str, page_no: int = 0) -> dict:
    return {
        "layout_dets": [{"category_type": "text_block", "text": image}],
        "page_info": {"image_path": f"images/{image}", "page_no": page_no, "page_attribute": {"language": "english"}},
    }


ANNOTATIONS = [_page("doc_a.jpg"), _page("doc_b.png"), _page("unselected.jpg")]


def _selection(annotations_sha256: str) -> dict:
    return {
        "schema_version": SELECTION_SCHEMA_VERSION,
        "name": "synthetic-v1",
        "annotations_sha256": annotations_sha256,
        "evaluator_revision": REVISION,
        "cohorts": {
            "native": {"documents": [{"page_id": "doc_a"}]},
            "ocr": {"documents": [{"page_id": "doc_b"}]},
        },
    }


def _descriptor(page_id: str, fixture: str) -> dict:
    return {"document": f"../cache/pdf/{fixture}.pdf", "metadata": {"omnidocbench": {"page_id": page_id}}}


class Workspace:
    """A temporary directory with synthetic annotations, selection lock and descriptors."""

    def __init__(self, root: Path):
        """Write the synthetic inputs under `root`."""
        self.root = root
        self.annotations = root / "OmniDocBench.json"
        self.annotations.write_text(json.dumps(ANNOTATIONS), encoding="utf-8")
        digest = hashlib.sha256(self.annotations.read_bytes()).hexdigest()
        self.pin = {"annotations_sha256": digest, "evaluator_revision": REVISION}
        self.selection = root / "selection.json"
        self.selection.write_text(json.dumps(_selection(digest)), encoding="utf-8")
        self.descriptors = root / "descriptors"
        self.descriptors.mkdir()
        for page_id, fixture in (("doc_a", "omnidoc_doc_a"), ("doc_b", "omnidoc_doc_b")):
            (self.descriptors / f"{fixture}.json").write_text(json.dumps(_descriptor(page_id, fixture)))
        self.prepared = root / "prepared"

    def prepare(self, cohorts=None):
        """Run prepare on the synthetic inputs."""
        return contracts.prepare(
            self.annotations, self.selection, self.descriptors, cohorts=cohorts, output=self.prepared, pin=self.pin
        )

    def extractions(self, entries, output_format="markdown", files=None):
        """Write a harness extraction dump."""
        directory = self.root / "extractions"
        directory.mkdir()
        for relative, text in (files or {}).items():
            (directory / relative).parent.mkdir(parents=True, exist_ok=True)
            (directory / relative).write_text(text, encoding="utf-8")
        manifest = {"schema_version": 1, "output_format": output_format, "entries": entries}
        (directory / "extractions.json").write_text(json.dumps(manifest), encoding="utf-8")
        return directory


def _entry(framework, stem, file):
    return {
        "framework": framework,
        "document": f"/x/{stem}.pdf",
        "stem": stem,
        "success": file is not None,
        "error_kind": "None" if file else "FrameworkError",
        "file": file,
    }


class PrepareTest(unittest.TestCase):
    """The ground-truth subset holds exactly the selected pages of the pinned annotations."""

    def test_writes_the_selected_pages_in_annotation_order(self):
        """Writes the selected pages in annotation order."""
        with tempfile.TemporaryDirectory() as tmp:
            workspace = Workspace(Path(tmp))
            prepared = workspace.prepare()
            ground_truth = json.loads((workspace.prepared / "ground_truth.json").read_text())
            pages = json.loads((workspace.prepared / "pages.json").read_text())
        assert ground_truth == ANNOTATIONS[:2]
        assert prepared["pages"] == 2
        assert prepared["cohorts"] == ["native", "ocr"]
        assert prepared["selection"] == "synthetic-v1"
        assert pages[1] == (
            {
                "page_id": "doc_b",
                "cohort": "ocr",
                "fixture": "omnidoc_doc_b",
                "document_stem": "omnidoc_doc_b",
                "image_name": "doc_b.png",
                "prediction_file": "doc_b.md",
            }
        )

    def test_limits_to_requested_cohorts(self):
        """Limits to requested cohorts."""
        with tempfile.TemporaryDirectory() as tmp:
            workspace = Workspace(Path(tmp))
            prepared = workspace.prepare(["ocr"])
        assert (prepared["pages"], prepared["cohorts"]) == (1, ["ocr"])

    def test_rejects_other_annotations_and_unknown_cohorts(self):
        """Rejects other annotations and unknown cohorts."""
        with tempfile.TemporaryDirectory() as tmp:
            workspace = Workspace(Path(tmp))
            workspace.pin["annotations_sha256"] = "0" * 64
            with self.assertRaises(contracts.ContractError):
                workspace.prepare()
        with tempfile.TemporaryDirectory() as tmp, self.assertRaises(contracts.ContractError):
            Workspace(Path(tmp)).prepare(["missing"])

    def test_rejects_multi_page_documents_and_missing_descriptors(self):
        """Rejects multi page documents and missing descriptors."""
        pages = [_page("doc_a_p1.jpg", 1), _page("doc_a_p2.jpg", 2)]
        with self.assertRaises(contracts.ContractError):
            contracts.select_ground_truth(pages, {"doc_a": "native"})
        with self.assertRaises(contracts.ContractError):
            contracts.build_pages([_page("doc_a.jpg")], {"doc_a": "native"}, {})

    def test_page_ids_match_the_importer(self):
        """Page ids match the importer."""
        pages = [_page("x_p3.jpg", 3), _page("y.png", 0)]
        assert sorted(group_pages_by_pdf(pages)) == sorted(contracts.page_id_of(page) for page in pages)

    def test_refuses_a_non_empty_output(self):
        """Refuses a non empty output."""
        with tempfile.TemporaryDirectory() as tmp:
            workspace = Workspace(Path(tmp))
            workspace.prepared.mkdir()
            (workspace.prepared / "stale").write_text("x")
            with self.assertRaises(contracts.ContractError):
                workspace.prepare()


class PrivatePathTest(unittest.TestCase):
    """Outputs never land in a tracked part of a checkout."""

    def test_paths_in_a_checkout_must_be_ignored(self):
        """Paths in a checkout must be ignored."""
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "repo"
            repo.mkdir()
            subprocess.run([shutil.which("git") or "git", "init", "-q", str(repo)], check=True)
            (repo / ".gitignore").write_text("private/\n")
            with self.assertRaises(contracts.ContractError):
                contracts.require_private(repo / "tracked" / "out")
            contracts.require_private(repo / "private" / "out")
            contracts.require_private(Path(tmp) / "outside")


class PredictionTest(unittest.TestCase):
    """Predictions follow the evaluator lookup and account for every page."""

    def test_writes_one_prediction_per_page_and_framework(self):
        """Writes one prediction per page and framework."""
        with tempfile.TemporaryDirectory() as tmp:
            workspace = Workspace(Path(tmp))
            workspace.prepare()
            _, pages = contracts.load_prepared(workspace.prepared)
            extractions = workspace.extractions(
                [
                    _entry("xberg/md", "omnidoc_doc_a", "xberg_md/omnidoc_doc_a.md"),
                    _entry("xberg/md", "omnidoc_doc_b", "xberg_md/omnidoc_doc_b.md"),
                    _entry("docling", "omnidoc_doc_a", None),
                    _entry("docling", "omnidoc_doc_b", "docling/omnidoc_doc_b.md"),
                ],
                files={
                    "xberg_md/omnidoc_doc_a.md": "# A",
                    "xberg_md/omnidoc_doc_b.md": "B",
                    "docling/omnidoc_doc_b.md": "  \n",
                },
            )
            output = workspace.root / "predictions"
            status = contracts.write_predictions([extractions], pages, output, None)
            written = (output / "xberg_md" / "doc_a.md").read_text()
            failed = (output / "docling" / "doc_a.md").read_text()
            recorded = json.loads((output / "predictions.json").read_text())
        assert written == "# A"
        assert failed == ""
        assert status["docling"] == {"directory": "docling", "pages": 2, "empty": 2, "failed": 1}
        assert status["xberg/md"] == {"directory": "xberg_md", "pages": 2, "empty": 0, "failed": 0}
        assert recorded == status

    def test_a_page_the_run_never_extracted_is_an_error(self):
        """A page the run never extracted is an error."""
        with tempfile.TemporaryDirectory() as tmp:
            workspace = Workspace(Path(tmp))
            workspace.prepare()
            _, pages = contracts.load_prepared(workspace.prepared)
            extractions = workspace.extractions(
                [_entry("docling", "omnidoc_doc_a", "docling/a.md")], files={"docling/a.md": "a"}
            )
            with self.assertRaises(contracts.ContractError):
                contracts.write_predictions([extractions], pages, workspace.root / "predictions", None)

    def test_plaintext_dumps_and_unknown_frameworks_are_rejected(self):
        """Plaintext dumps and unknown frameworks are rejected."""
        with tempfile.TemporaryDirectory() as tmp:
            workspace = Workspace(Path(tmp))
            workspace.prepare()
            _, pages = contracts.load_prepared(workspace.prepared)
            extractions = workspace.extractions([], output_format="plaintext")
            with self.assertRaises(contracts.ContractError):
                contracts.write_predictions([extractions], pages, workspace.root / "p", None)
        with tempfile.TemporaryDirectory() as tmp:
            workspace = Workspace(Path(tmp))
            workspace.prepare()
            _, pages = contracts.load_prepared(workspace.prepared)
            extractions = workspace.extractions([])
            with self.assertRaises(contracts.ContractError):
                contracts.write_predictions([extractions], pages, workspace.root / "p", ["docling"])

    def test_merges_one_dump_per_cohort_run(self):
        """Merges one dump per cohort run."""
        with tempfile.TemporaryDirectory() as tmp:
            workspace = Workspace(Path(tmp))
            workspace.prepare()
            _, pages = contracts.load_prepared(workspace.prepared)
            dumps = []
            for stem in ("omnidoc_doc_a", "omnidoc_doc_b"):
                directory = workspace.root / f"dump_{stem}"
                (directory / "docling").mkdir(parents=True)
                (directory / "docling" / f"{stem}.md").write_text(stem)
                manifest = {
                    "schema_version": 1,
                    "output_format": "markdown",
                    "entries": [_entry("docling", stem, f"docling/{stem}.md")],
                }
                (directory / "extractions.json").write_text(json.dumps(manifest))
                dumps.append(directory)
            output = workspace.root / "predictions"
            status = contracts.write_predictions(dumps, pages, output, None)
            assert (output / "docling" / "doc_b.md").read_text() == "omnidoc_doc_b"
        assert status["docling"]["empty"] == 0

    def test_prediction_names_follow_the_evaluator_lookup(self):
        """Prediction names follow the evaluator lookup."""
        assert contracts.prediction_file_name("a.b.jpg") == "a.b.md"
        with self.assertRaises(contracts.ContractError):
            contracts.prediction_file_name("a.jpeg")


def _evaluator_results(result_dir: Path, name: str) -> None:
    """The files upstream's End2EndEval writes, with synthetic values."""
    result_dir.mkdir(parents=True)
    metric = {
        "text_block": {"all": {"Edit_dist": {"ALL_page_avg": 0.25, "edit_whole": 0.2, "edit_sample_avg": 0.3}}},
        "display_formula": {"all": {"Edit_dist": {"ALL_page_avg": "NaN"}}},
        "table": {
            "all": {
                "TEDS": {"all": 0.75},
                "TEDS_structure_only": {"all": 0.875},
                "Edit_dist": {"ALL_page_avg": 0.4, "edit_whole": 0.4, "edit_sample_avg": 0.4},
            }
        },
        "reading_order": {"all": {"Edit_dist": {"ALL_page_avg": 0.125, "edit_whole": 0.1, "edit_sample_avg": 0.1}}},
    }
    (result_dir / f"{name}_metric_result.json").write_text(json.dumps(metric))
    (result_dir / f"{name}_text_block_per_page_edit.json").write_text(json.dumps({"doc_a.jpg": 0.5, "doc_b.png": 0.0}))
    (result_dir / f"{name}_table_per_page_edit.json").write_text(json.dumps({"doc_a.jpg": 0.4}))
    (result_dir / f"{name}_reading_order_per_page_edit.json").write_text(
        json.dumps({"doc_a.jpg": 0.25, "doc_b.png": 0.0})
    )
    (result_dir / f"{name}_table_per_table_TEDS.json").write_text(
        json.dumps(
            {
                "doc_a.jpg_[1]": {"TEDS": 0.5, "TEDS_structure_only": 0.75},
                "doc_a.jpg_[0]": {"TEDS": 1.0, "TEDS_structure_only": 1.0},
            }
        )
    )


class ImportTest(unittest.TestCase):
    """Evaluator results become the report the harness consolidates."""

    def _report(self, tmp: Path) -> dict:
        workspace = Workspace(tmp)
        workspace.prepare()
        prepared, pages = contracts.load_prepared(workspace.prepared)
        predictions = tmp / "predictions" / "xberg_md"
        name = contracts.save_name(predictions)
        _evaluator_results(tmp / "work" / "xberg_md" / "result", name)
        status = {"directory": "xberg_md", "pages": 2, "empty": 1, "failed": 1}
        framework = contracts.import_results(tmp / "work" / "xberg_md" / "result", name, pages, status)
        return contracts.build_report(prepared, {"xberg/md": framework})

    def test_imports_aggregate_and_per_page_results(self):
        """Imports aggregate and per page results."""
        with tempfile.TemporaryDirectory() as tmp:
            report = self._report(Path(tmp))
        expected = json.loads(SAMPLE_REPORT.read_text(encoding="utf-8"))
        assert report == expected

    def test_missing_results_and_unknown_pages_are_errors(self):
        """Missing results and unknown pages are errors."""
        with tempfile.TemporaryDirectory() as tmp, self.assertRaises(contracts.ContractError):
            contracts.import_results(Path(tmp), "x_quick_match", [], {"empty": 0, "failed": 0})
        with tempfile.TemporaryDirectory() as tmp:
            result = Path(tmp) / "result"
            _evaluator_results(result, "p_quick_match")
            pages = [{"image_name": "doc_a.jpg", "fixture": "omnidoc_doc_a"}]
            with self.assertRaises(contracts.ContractError):
                contracts.import_results(result, "p_quick_match", pages, {"empty": 0, "failed": 0})


class EvaluatorContractTest(unittest.TestCase):
    """The evaluator runs upstream end-to-end scoring, offline, at the pinned versions."""

    def test_config_mirrors_upstream_end_to_end_without_cdm(self):
        """Config mirrors upstream end to end without cdm."""
        config = contracts.evaluator_config(Path("/gt.json"), Path("/preds/docling"), 2)["end2end_eval"]
        assert sorted(config["metrics"]) == sorted(contracts.ELEMENTS)
        assert "CDM" not in json.dumps(config)
        assert config["dataset"]["match_method"] == "quick_match"
        assert contracts.save_name(Path("/preds/docling")) == "docling_quick_match"

    def test_environment_is_offline_and_scrubbed(self):
        """Environment is offline and scrubbed."""
        environment = evaluator_environment(Path("/checkout"))
        assert environment["PYTHONPATH"] == "/checkout"
        assert environment["HF_HUB_OFFLINE"] == "1"
        assert "OMNIDOCBENCH_DISABLE_LATEX_TO_TEXT" not in environment

    def test_requirements_pin_upstream_versions(self):
        """Requirements pin upstream versions."""
        pins = pinned_requirements()
        assert pins["apted"] == "1.0.3"
        assert pins["lxml"] == "4.9.1"
        # 17 upstream pins plus pyarrow, which upstream leaves unpinned but must stay below 15 for numpy 1.24.4.
        assert pins["pyarrow"] == "14.0.2"
        assert len(pins) == 18


if __name__ == "__main__":
    unittest.main()

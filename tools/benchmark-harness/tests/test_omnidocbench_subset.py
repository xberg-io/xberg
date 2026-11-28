"""OmniDocBench subset selection and ground-truth conversion, on tiny inline annotations."""

import hashlib
import importlib.util
import json
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).parents[1] / "scripts" / "import_omnidocbench.py"
SPEC = importlib.util.spec_from_file_location("import_omnidocbench_subset_under_test", SCRIPT)
assert SPEC is not None and SPEC.loader is not None
IMPORTER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(IMPORTER)

SPAN_TABLE = (
    '<table><thead><tr><th rowspan="2">Compound</th><th colspan="2">Recovery</th></tr>'
    "<tr><th>Soxtec</th><th>PLE</th></tr></thead>"
    "<tbody><tr><td>NAP</td><td>68.3</td><td>60.0</td></tr></tbody></table>"
)


def block(anno_id: int, category: str, order: int | None, **fields: object) -> dict:
    return {"anno_id": anno_id, "category_type": category, "order": order, "ignore": False, **fields}


def page(image: str, blocks: list[dict], relations: list[dict] | None = None, **attributes: str) -> dict:
    return {
        "page_info": {"page_no": 0, "image_path": image, "page_attribute": attributes},
        "layout_dets": blocks,
        "extra": {"relation": relations or []},
    }


def test_rowspan_and_colspan_expand_to_a_rectangular_grid_without_shifting_cells() -> None:
    assert IMPORTER.html_table_to_grid(SPAN_TABLE) == [
        ["Compound", "Recovery", ""],
        ["", "Soxtec", "PLE"],
        ["NAP", "68.3", "60.0"],
    ]


def test_grid_renders_as_gfm_with_escaped_pipes() -> None:
    assert IMPORTER.grid_to_gfm([["a|b", "c"], ["1", ""]]) == "| a\\|b | c |\n|---|---|\n| 1 |  |"


def test_nested_table_text_stays_in_its_outer_cell() -> None:
    nested = "<table><tr><td>outer<table><tr><td>inner</td></tr></table></td><td>x</td></tr></table>"

    assert IMPORTER.html_table_to_grid(nested) == [["outerinner", "x"]]


def test_table_without_cells_yields_no_grid() -> None:
    assert IMPORTER.html_table_to_grid("<table></table>") == []


def test_title_level_defaults_to_two_because_omnidocbench_annotates_none() -> None:
    assert IMPORTER.title_level(block(1, "title", 0, text="T")) == 2


def test_title_level_uses_an_explicit_integer_level() -> None:
    assert IMPORTER.title_level(block(1, "title", 0, attribute={"title_level": 1})) == 1
    assert IMPORTER.title_level(block(1, "title", 0, attribute={"title_level": 9})) == 2
    assert IMPORTER.title_level(block(1, "title", 0, attribute={"title_level": True})) == 2


@pytest.mark.parametrize(
    ("latex", "body"),
    [("$$\nE=mc^2\n$$", "E=mc^2"), ("\\[ a+b \\]", "a+b"), ("$x$", "x"), ("y", "y"), ("$$ $$", "")],
)
def test_display_math_delimiters_are_removed_once(latex: str, body: str) -> None:
    assert IMPORTER.strip_math_delimiters(latex) == body


def test_display_formula_is_wrapped_once_and_recorded_for_formula_scoring() -> None:
    truth = IMPORTER.convert_page(page("p.jpg", [block(1, "equation_isolated", 0, latex="$$\nx^2\n$$")]))

    assert truth.markdown == "$$\nx^2\n$$"
    assert truth.formulas == ["x^2"]


def test_truncated_blocks_merge_in_order_like_upstream() -> None:
    blocks = [
        block(1, "text_block", 0, text="Begin"),
        block(2, "text_block", 5, text=" and end."),
        block(3, "text_block", 2, text="Middle."),
    ]
    relations = [{"source_anno_id": 1, "target_anno_id": 2, "relation_type": "truncated"}]

    assert IMPORTER.convert_page(page("p.jpg", blocks, relations)).blocks == ["Begin and end.", "Middle."]


def test_truncated_group_with_an_ignored_member_is_dropped() -> None:
    blocks = [block(1, "text_block", 0, text="kept?"), {**block(2, "text_block", 1, text="no"), "ignore": True}]
    relations = [{"source_anno_id": 1, "target_anno_id": 2, "relation_type": "truncated"}]

    assert IMPORTER.convert_page(page("p.jpg", blocks, relations)).blocks == []


def test_furniture_and_captions_leave_the_text_ground_truth_but_are_recorded() -> None:
    blocks = [
        block(1, "header", 0, text="Journal 2024"),
        block(2, "title", 1, text="Results"),
        block(3, "table_caption", 2, text="Table 1: Recovery."),
        block(4, "table", 3, html=SPAN_TABLE),
        block(5, "footer", 4, text="Footer"),
        block(6, "page_number", None, text="7"),
        block(7, "figure", 5),
        block(8, "abandon", 6, text="stray"),
    ]

    truth = IMPORTER.convert_page(page("p.jpg", blocks))

    assert truth.blocks[0] == "## Results"
    assert truth.blocks[1].startswith("| Compound | Recovery |  |")
    assert len(truth.blocks) == 2
    assert truth.tables_html == [SPAN_TABLE]
    recorded = {(entry["category_type"], entry["furniture"], entry["text"]) for entry in truth.ignorable}
    assert recorded == {
        ("page_number", True, "7"),
        ("header", True, "Journal 2024"),
        ("table_caption", False, "Table 1: Recovery."),
        ("footer", True, "Footer"),
    }


def test_text_projection_keeps_escaped_pipes_as_cell_text() -> None:
    assert IMPORTER.strip_markdown_to_text("| a\\|b | c |\n|---|---|\n| 1 | 2 |") == "a|b c\n1 2"


def test_allocation_is_proportional_with_one_per_stratum_and_sums_to_target() -> None:
    sizes = {("a",): 80, ("b",): 15, ("c",): 4, ("d",): 1}

    counts = IMPORTER.allocate(sizes, 10)

    assert counts == {("a",): 7, ("b",): 1, ("c",): 1, ("d",): 1}
    assert sum(counts.values()) == 10


def test_allocation_never_exceeds_a_stratum() -> None:
    counts = IMPORTER.allocate({("a",): 1, ("b",): 50}, 30)

    assert counts == {("a",): 1, ("b",): 29}


def test_allocation_without_room_for_every_stratum_is_proportional() -> None:
    counts = IMPORTER.allocate({("a",): 6, ("b",): 3, ("c",): 1}, 2)

    assert counts == {("a",): 1, ("b",): 1, ("c",): 0}


def test_allocation_rejects_a_target_larger_than_the_population() -> None:
    with pytest.raises(ValueError, match="cannot select 5 of 4"):
        IMPORTER.allocate({("a",): 4}, 5)


def test_selection_is_deterministic_seeded_and_order_independent() -> None:
    strata = {f"doc{i:02d}": ("src", "en", "single") if i < 12 else ("src", "zh", "double") for i in range(20)}
    reversed_strata = dict(reversed(list(strata.items())))

    first, summary = IMPORTER.stratified_selection(strata, 6, seed=7)
    again, _ = IMPORTER.stratified_selection(reversed_strata, 6, seed=7)
    other, _ = IMPORTER.stratified_selection(strata, 6, seed=8)

    assert first == again
    assert first != other
    assert summary == {("src", "en", "single"): (12, 4), ("src", "zh", "double"): (8, 2)}
    assert len(first) == len(set(first)) == 6


def write_dataset(root: Path) -> tuple[Path, Path, Path]:
    dataset = root / "dataset"
    (dataset / "ori_pdfs").mkdir(parents=True)
    pages = []
    for index, (source, language) in enumerate([("book", "english")] * 3 + [("exam_paper", "simplified_chinese")] * 3):
        name = f"doc{index}.pdf_1"
        (dataset / "ori_pdfs" / f"{name}.pdf").write_bytes(f"%PDF-1.7\n{name}\n".encode())
        blocks = [block(1, "title", 0, text=f"Title {index}"), block(2, "table", 1, html=SPAN_TABLE)]
        pages.append(page(f"{name}.jpg", blocks, data_source=source, language=language, layout="single_column"))
    annotations = dataset / "OmniDocBench.json"
    annotations.write_text(json.dumps(pages))
    upstream = root / "upstream.json"
    upstream.write_text(
        json.dumps(
            {
                "sources": {
                    "omnidocbench-v1": {
                        "dataset": "opendatalab/OmniDocBench",
                        "dataset_revision": "a" * 40,
                        "pdf_revision": "b" * 40,
                        "evaluator_revision": "c" * 40,
                        "annotations_sha256": hashlib.sha256(annotations.read_bytes()).hexdigest(),
                    }
                }
            }
        )
    )
    return dataset, root / "repository", upstream


def run_cli(*arguments: object) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, str(SCRIPT), *map(str, arguments)], capture_output=True, text=True, check=False
    )


def test_stratify_freezes_a_valid_private_cohort(tmp_path: Path) -> None:
    dataset, repository, upstream = write_dataset(tmp_path)

    result = run_cli(dataset, repository, "--stratify", "--target", "4", "--batch-size", "2", "--upstream", upstream)

    assert result.returncode == 0, result.stderr
    cohorts = repository / "tools" / "benchmark-harness" / "cohorts"
    cohort = json.loads((cohorts / "omnidocbench-v1.json").read_text())
    lock = json.loads((cohorts / "omnidocbench-v1.selection.json").read_text())
    assert set(cohort) == {"schema_version", "name", "batch_size", "ocr_enabled", "fixtures"}
    assert cohort["batch_size"] == 2
    assert len(cohort["fixtures"]) == 4
    assert [entry["data_source"] for entry in lock["documents"]] == ["book", "book", "exam_paper", "exam_paper"]
    assert lock["dataset_revision"] == "a" * 40
    fixtures_root = repository / "tools" / "benchmark-harness" / "fixtures-reference"
    fixture_path = fixtures_root / cohort["fixtures"][0]
    fixture = json.loads(fixture_path.read_text())
    assert fixture["metadata"]["opt_in"] is True
    assert fixture["metadata"]["redistribute"] == "reference"
    assert "pdfminer" in fixture["expected_frameworks"]
    assert fixture["ground_truth"]["revision"] == "a" * 40
    assert ".reference-ocr-cache/omnidocbench/pdf/" in fixture["document"]
    assert (fixture_path.parent / fixture["document"]).resolve().is_file()
    structural = json.loads((fixture_path.parent / fixture["metadata"]["structural_ground_truth"]["file"]).read_text())
    table = next(node for node in structural["nodes"] if node["kind"] == "table")
    assert table["spans_recoverable"] is True
    assert {(cell["rowspan"], cell["colspan"]) for cell in table["cells"]} >= {(2, 1), (1, 2)}


def test_select_reimports_the_frozen_lock_byte_identically(tmp_path: Path) -> None:
    dataset, repository, upstream = write_dataset(tmp_path)
    arguments = ("--target", "4", "--batch-size", "2", "--upstream", upstream)
    assert run_cli(dataset, repository, "--stratify", *arguments).returncode == 0
    outputs = sorted(path for path in repository.rglob("*") if path.is_file())
    before = {path: path.read_bytes() for path in outputs}
    lock = repository / "tools" / "benchmark-harness" / "cohorts" / "omnidocbench-v1.selection.json"

    result = run_cli(dataset, repository, "--select", lock, "--upstream", upstream)

    assert result.returncode == 0, result.stderr
    assert sorted(path for path in repository.rglob("*") if path.is_file()) == outputs
    assert {path: path.read_bytes() for path in outputs} == before


def test_stratify_rejects_annotations_that_do_not_match_the_pin(tmp_path: Path) -> None:
    dataset, repository, upstream = write_dataset(tmp_path)
    (dataset / "OmniDocBench.json").write_text("[]")

    result = run_cli(dataset, repository, "--stratify", "--target", "2", "--batch-size", "2", "--upstream", upstream)

    assert result.returncode != 0
    assert "differs from the pin" in result.stderr
    assert not repository.exists()


def test_stratify_rejects_a_target_that_is_not_a_batch_multiple(tmp_path: Path) -> None:
    dataset, repository, upstream = write_dataset(tmp_path)

    result = run_cli(dataset, repository, "--stratify", "--target", "3", "--batch-size", "2", "--upstream", upstream)

    assert result.returncode != 0
    assert "positive multiple of --batch-size" in result.stderr


def test_stratify_refuses_to_change_a_frozen_selection(tmp_path: Path) -> None:
    dataset, repository, upstream = write_dataset(tmp_path)
    assert (
        run_cli(
            dataset, repository, "--stratify", "--target", "4", "--batch-size", "2", "--upstream", upstream
        ).returncode
        == 0
    )

    result = run_cli(
        dataset, repository, "--stratify", "--target", "4", "--batch-size", "2", "--seed", "1", "--upstream", upstream
    )

    assert result.returncode != 0
    assert "frozen file differs" in result.stderr
    assert "Created:" not in result.stderr

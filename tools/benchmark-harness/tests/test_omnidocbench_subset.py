"""OmniDocBench subset selection and ground-truth conversion, on tiny inline annotations."""

import hashlib
import importlib.util
import json
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).parents[1] / "scripts" / "import_omnidocbench.py"
SPEC = importlib.util.spec_from_file_location("import_omnidocbench_subset_under_test", SCRIPT)
assert SPEC is not None and SPEC.loader is not None
IMPORTER = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = IMPORTER  # dataclasses resolve annotations through sys.modules ~keep
SPEC.loader.exec_module(IMPORTER)
sys.path.insert(0, str(SCRIPT.parent))
import omnidocbench_selection as rules  # noqa: E402

needs_pdftotext = pytest.mark.skipif(
    shutil.which("pdftotext") is None, reason="text-layer classification requires poppler pdftotext"
)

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

    counts = rules.allocate(sizes, 10)

    assert counts == {("a",): 7, ("b",): 1, ("c",): 1, ("d",): 1}
    assert sum(counts.values()) == 10


def test_allocation_never_exceeds_a_stratum() -> None:
    counts = rules.allocate({("a",): 1, ("b",): 50}, 30)

    assert counts == {("a",): 1, ("b",): 29}


def test_allocation_without_room_for_every_stratum_is_proportional() -> None:
    counts = rules.allocate({("a",): 6, ("b",): 3, ("c",): 1}, 2)

    assert counts == {("a",): 1, ("b",): 1, ("c",): 0}


def test_allocation_rejects_a_target_larger_than_the_population() -> None:
    with pytest.raises(ValueError, match="cannot select 5 of 4"):
        rules.allocate({("a",): 4}, 5)


def test_selection_is_reproducible_for_a_seed_and_independent_of_input_order() -> None:
    strata = {f"doc{i:02d}": ("src", "en", "single") if i < 12 else ("src", "zh", "double") for i in range(20)}
    reversed_strata = dict(reversed(list(strata.items())))

    first, summary = rules.stratified_selection(strata, 6, seed=7)
    again, _ = rules.stratified_selection(reversed_strata, 6, seed=7)

    assert first == again
    assert summary == {("src", "en", "single"): (12, 4), ("src", "zh", "double"): (8, 2)}
    assert len(first) == len(set(first)) == 6


def test_selection_takes_the_lowest_seeded_ranks_of_each_stratum() -> None:
    names = [f"doc{i}" for i in range(5)]
    expected = sorted(sorted(names, key=lambda name: rules.seeded_rank(3, name))[:2])

    chosen, _ = rules.stratified_selection(dict.fromkeys(names, ("s",)), 2, seed=3)

    assert chosen == expected


@pytest.mark.parametrize(
    ("chars", "language", "expected"),
    [
        (50, "english", {"text_layer_chars": 50, "has_text_layer": True}),
        (49, "english", {"text_layer_chars": 49, "has_text_layer": False, "ocr_language": "eng"}),
        (0, "en_ch_mixed", {"text_layer_chars": 0, "has_text_layer": False, "ocr_language": "chi_sim+eng"}),
        (0, "other", {"text_layer_chars": 0, "has_text_layer": False, "ocr_language": None}),
    ],
)
def test_text_layer_class_and_ocr_language(chars: int, language: str, expected: dict) -> None:
    assert rules.classify_text_layer(chars, language) == expected


def make_pdf(text: str | None) -> bytes:
    """A one-page PDF with `text` in its text layer, or with no content stream text at all."""
    content = f"BT /F1 12 Tf 72 720 Td ({text}) Tj ET".encode() if text else b""
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        (
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] "
            b"/Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>"
        ),
        b"<< /Length %d >>\nstream\n%s\nendstream" % (len(content), content),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ]
    out = bytearray(b"%PDF-1.4\n")
    offsets = []
    for number, body in enumerate(objects, start=1):
        offsets.append(len(out))
        out += b"%d 0 obj\n%s\nendobj\n" % (number, body)
    xref = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objects) + 1)
    out += b"".join(b"%010d 00000 n \n" % offset for offset in offsets)
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objects) + 1, xref)
    return bytes(out)


NATIVE_TEXT = "This native page carries a real text layer with well over fifty characters."


@needs_pdftotext
def test_pdftotext_counts_a_text_layer_and_sees_none_on_a_blank_scan(tmp_path: Path) -> None:
    native, scan = tmp_path / "native.pdf", tmp_path / "scan.pdf"
    native.write_bytes(make_pdf(NATIVE_TEXT))
    scan.write_bytes(make_pdf(None))

    assert rules.text_layer_chars(native) == len(NATIVE_TEXT.replace(" ", ""))
    assert rules.text_layer_chars(scan) == 0


DOCUMENTS = (
    [("book", "english", NATIVE_TEXT)] * 3
    + [("exam_paper", "simplified_chinese", None)] * 3
    + [("note", "other", None)]
)


def write_dataset(root: Path) -> tuple[Path, Path, Path]:
    dataset = root / "dataset"
    (dataset / "ori_pdfs").mkdir(parents=True)
    pages = []
    for index, (source, language, text) in enumerate(DOCUMENTS):
        name = f"doc{index}.pdf_1"
        (dataset / "ori_pdfs" / f"{name}.pdf").write_bytes(make_pdf(text))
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


TARGETS = ("--native-target", "2", "--ocr-target", "2", "--batch-size", "2")


def load_json(path: Path) -> dict:
    return json.loads(path.read_text())


@needs_pdftotext
def test_stratify_splits_native_and_scanned_pages_into_two_private_cohorts(tmp_path: Path) -> None:
    dataset, repository, upstream = write_dataset(tmp_path)

    result = run_cli(dataset, repository, "--stratify", *TARGETS, "--upstream", upstream)

    assert result.returncode == 0, result.stderr
    harness = repository / "tools" / "benchmark-harness"
    native = load_json(harness / "cohorts" / "omnidocbench-native-v1.json")
    ocr = load_json(harness / "cohorts" / "omnidocbench-ocr-v1.json")
    lock = load_json(harness / "cohorts" / "omnidocbench-v1.selection.json")
    assert set(native) == set(ocr) == {"schema_version", "name", "batch_size", "ocr_enabled", "fixtures"}
    assert (native["ocr_enabled"], ocr["ocr_enabled"]) == (False, True)
    assert (len(native["fixtures"]), len(ocr["fixtures"])) == (2, 2)
    assert lock["scans_without_ocr_language"] == 1
    assert lock["cohorts"]["omnidocbench-ocr-v1"]["eligible_documents"] == 3
    native_docs = lock["cohorts"]["omnidocbench-native-v1"]["documents"]
    ocr_docs = lock["cohorts"]["omnidocbench-ocr-v1"]["documents"]
    assert {doc["data_source"] for doc in native_docs} == {"book"}
    assert all(doc["has_text_layer"] for doc in native_docs)
    assert {(doc["data_source"], doc["has_text_layer"], doc["ocr_language"]) for doc in ocr_docs} == {
        ("exam_paper", False, "chi_sim")
    }

    fixtures_root = harness / "fixtures-reference"
    scan = load_json(fixtures_root / ocr["fixtures"][0])
    assert (scan["metadata"]["requires_ocr"], scan["metadata"]["ocr_language"]) == (True, "chi_sim")
    fixture_path = fixtures_root / native["fixtures"][0]
    fixture = load_json(fixture_path)
    assert fixture["metadata"]["requires_ocr"] is False
    assert "ocr_language" not in fixture["metadata"]
    assert fixture["metadata"]["opt_in"] is True
    assert fixture["metadata"]["redistribute"] == "reference"
    assert "pdfminer" in fixture["expected_frameworks"]
    assert fixture["ground_truth"]["revision"] == "a" * 40
    assert ".reference-ocr-cache/omnidocbench/pdf/" in fixture["document"]
    assert (fixture_path.parent / fixture["document"]).resolve().is_file()
    structural = load_json(fixture_path.parent / fixture["metadata"]["structural_ground_truth"]["file"])
    table = next(node for node in structural["nodes"] if node["kind"] == "table")
    assert table["spans_recoverable"] is True
    assert {(cell["rowspan"], cell["colspan"]) for cell in table["cells"]} >= {(2, 1), (1, 2)}


@needs_pdftotext
def test_select_reimports_the_frozen_lock_byte_identically(tmp_path: Path) -> None:
    dataset, repository, upstream = write_dataset(tmp_path)
    assert run_cli(dataset, repository, "--stratify", *TARGETS, "--upstream", upstream).returncode == 0
    outputs = sorted(path for path in repository.rglob("*") if path.is_file())
    before = {path: path.read_bytes() for path in outputs}
    lock = repository / "tools" / "benchmark-harness" / "cohorts" / "omnidocbench-v1.selection.json"

    result = run_cli(dataset, repository, "--select", lock, "--upstream", upstream)

    assert result.returncode == 0, result.stderr
    assert sorted(path for path in repository.rglob("*") if path.is_file()) == outputs
    assert {path: path.read_bytes() for path in outputs} == before


def descriptor_assets(path: Path, fixture: dict) -> list[tuple[Path, str | None]]:
    """The ground-truth files a descriptor names, resolved, with the sha256 it pinned for each."""
    named = [(fixture["ground_truth"]["markdown_file"], None), (fixture["ground_truth"]["text_file"], None)]
    named += [
        (fixture["metadata"][key]["file"], fixture["metadata"][key]["sha256"])
        for key in ("structural_ground_truth", "ignorable_ground_truth", "table_html_ground_truth")
    ]
    return [((path.parent / relative).resolve(), sha256) for relative, sha256 in named]


@needs_pdftotext
def test_select_restores_the_private_cache_its_committed_descriptors_name(tmp_path: Path) -> None:
    dataset, repository, upstream = write_dataset(tmp_path)
    assert run_cli(dataset, repository, "--stratify", *TARGETS, "--upstream", upstream).returncode == 0
    harness = repository / "tools" / "benchmark-harness"
    descriptors = sorted((harness / "fixtures-reference").rglob("*.json"))
    frozen = {path: path.read_bytes() for path in descriptors}
    cache = repository / "test_documents" / ".reference-ocr-cache" / "omnidocbench"
    shutil.rmtree(cache)
    cohorts = {path for path in (harness / "cohorts").rglob("*") if path.is_file()}
    lock_path = harness / "cohorts" / "omnidocbench-v1.selection.json"

    result = run_cli(dataset, repository, "--select", lock_path, "--upstream", upstream)

    assert result.returncode == 0, result.stderr
    assert {path: path.read_bytes() for path in descriptors} == frozen
    assert {path for path in (harness / "cohorts").rglob("*") if path.is_file()} == cohorts
    pinned = load_json(cache / "corpus.lock.fragment.json")["objects"]
    for path in descriptors:
        for asset, sha256 in descriptor_assets(path, load_json(path)):
            assert asset.is_file(), asset
            assert asset.relative_to(cache.parent).as_posix() in pinned
            if sha256 is not None:
                assert hashlib.sha256(asset.read_bytes()).hexdigest() == sha256


@needs_pdftotext
def test_select_rejects_a_cache_asset_that_differs_from_its_descriptor(tmp_path: Path) -> None:
    dataset, repository, upstream = write_dataset(tmp_path)
    assert run_cli(dataset, repository, "--stratify", *TARGETS, "--upstream", upstream).returncode == 0
    harness = repository / "tools" / "benchmark-harness"
    shutil.rmtree(repository / "test_documents" / ".reference-ocr-cache" / "omnidocbench")
    fixture_path = min((harness / "fixtures-reference").rglob("*.json"))
    recorded = load_json(fixture_path)["metadata"]["structural_ground_truth"]["file"]
    structural = (fixture_path.parent / recorded).resolve()
    structural.parent.mkdir(parents=True)
    structural.write_text('{"nodes": []}\n')
    lock_path = harness / "cohorts" / "omnidocbench-v1.selection.json"

    result = run_cli(dataset, repository, "--select", lock_path, "--upstream", upstream)

    assert result.returncode != 0, result.stderr
    assert "ground truth identity mismatch" in result.stderr
    assert ".structural.json" in result.stderr
    assert structural.read_text() == '{"nodes": []}\n'


@needs_pdftotext
def test_select_rejects_a_page_whose_text_layer_class_changed(tmp_path: Path) -> None:
    dataset, repository, upstream = write_dataset(tmp_path)
    assert run_cli(dataset, repository, "--stratify", *TARGETS, "--upstream", upstream).returncode == 0
    lock_path = repository / "tools" / "benchmark-harness" / "cohorts" / "omnidocbench-v1.selection.json"
    scanned = load_json(lock_path)["cohorts"]["omnidocbench-ocr-v1"]["documents"][0]["page_id"]
    (dataset / "ori_pdfs" / f"{scanned}.pdf").write_bytes(make_pdf(NATIVE_TEXT))

    result = run_cli(dataset, repository, "--select", lock_path, "--upstream", upstream)

    assert result.returncode != 0
    assert "text-layer class" in result.stderr


def test_stratify_rejects_annotations_that_do_not_match_the_pin(tmp_path: Path) -> None:
    dataset, repository, upstream = write_dataset(tmp_path)
    (dataset / "OmniDocBench.json").write_text("[]")

    result = run_cli(dataset, repository, "--stratify", *TARGETS, "--upstream", upstream)

    assert result.returncode != 0
    assert "differs from the pin" in result.stderr
    assert not repository.exists()


def test_stratify_rejects_a_target_that_is_not_a_batch_multiple(tmp_path: Path) -> None:
    dataset, repository, upstream = write_dataset(tmp_path)

    result = run_cli(
        dataset, repository, "--stratify", "--native-target", "3", "--batch-size", "2", "--upstream", upstream
    )

    assert result.returncode != 0
    assert "positive multiples of --batch-size" in result.stderr


@needs_pdftotext
def test_stratify_refuses_to_change_a_frozen_selection(tmp_path: Path) -> None:
    dataset, repository, upstream = write_dataset(tmp_path)
    assert run_cli(dataset, repository, "--stratify", *TARGETS, "--upstream", upstream).returncode == 0

    result = run_cli(dataset, repository, "--stratify", *TARGETS, "--seed", "1", "--upstream", upstream)

    assert result.returncode != 0
    assert "frozen file differs" in result.stderr
    assert "Created:" not in result.stderr

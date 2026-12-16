"""Regressions for the handwriting baseline scorer; vectors mirror the benchmark harness tests."""

import argparse
import json
import math
import sys
from pathlib import Path

import pytest
from handwriting_baseline import (
    CER_MAX_CHARS,
    ENGINES,
    char_error_rate,
    crop_box,
    jobs_for,
    load_manifest,
    normalize_for_error_rate,
    parse_page_xml_lines,
    parse_points,
    run_page_job,
    score_lines,
    select_engines,
    word_error_rate,
)

PAGE = """<?xml version="1.0" encoding="UTF-8"?>
<PcGts xmlns="http://schema.primaresearch.org/PAGE/gts/pagecontent/2018-07-15">
  <Page imageFilename="p.jpg" imageWidth="100" imageHeight="100">
    <TextRegion id="stub">
      <Coords points="0,0 1,0 1,1 0,1"/>
      <TextLine id="stub_line">
        <Coords points="0,0 1,0 1,1 0,1"/>
        <Word id="w0"><Coords points="0,0 1,0"/><TextEquiv><Unicode>word only</Unicode></TextEquiv></Word>
      </TextLine>
    </TextRegion>
    <TextRegion id="r0">
      <Coords points="0,0 100,0 100,50 0,50"/>
      <TextLine id="l0">
        <Coords points="10,20 90,20 90,30 10,30"/>
        <TextEquiv><Unicode>  the   cat
  sat </Unicode></TextEquiv>
      </TextLine>
      <TextLine id="l1">
        <Coords points="10,40 90,40 90,48 10,48"/>
        <TextEquiv><Unicode>   </Unicode></TextEquiv>
      </TextLine>
      <TextLine id="l2">
        <Coords points="10.9,60 90,60;"/>
        <TextEquiv index="1"><Unicode>second</Unicode></TextEquiv>
        <TextEquiv index="-1"><Unicode>e&#769;t&#233;</Unicode></TextEquiv>
      </TextLine>
    </TextRegion>
  </Page>
</PcGts>
"""


def write(path: Path, text: str) -> Path:
    """Write `text` to `path` and return it."""
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    return path


def test_should_count_one_wrong_char_in_four_as_quarter_cer() -> None:
    """One substitution over four reference characters is 0.25."""
    assert char_error_rate("abcd", "abXd") == 0.25  # noqa: S101


def test_should_report_nan_cer_past_the_cap_or_for_empty_reference() -> None:
    """The cap is exactly 16384 characters on either side."""
    at_cap = "a" * CER_MAX_CHARS
    assert char_error_rate(at_cap, at_cap) == 0.0  # noqa: S101
    assert math.isnan(char_error_rate(at_cap, at_cap + "a"))  # noqa: S101
    assert math.isnan(char_error_rate("", "anything"))  # noqa: S101


def test_should_count_word_edits_over_reference_words() -> None:
    """WER vectors copied from the harness tests."""
    assert word_error_rate("the cat sat", "the dog sat") == 1 / 3  # noqa: S101
    assert word_error_rate("the cat sat", "the sat") == 1 / 3  # noqa: S101
    assert word_error_rate("a b", "a b c d") == 1.0  # noqa: S101
    assert word_error_rate("kitten", "sitting") == 1.0  # noqa: S101


def test_should_normalise_nfc_and_rust_whitespace_only() -> None:
    """NFC folds combining marks; U+001F is not whitespace in Rust and stays."""
    assert normalize_for_error_rate(" a \u3000 b\n c ") == "a b c"  # noqa: S101
    assert normalize_for_error_rate("cafe\u0301") == "caf\u00e9"  # noqa: S101
    assert normalize_for_error_rate("a\x1fb") == "a\x1fb"  # noqa: S101


def test_should_extract_gold_lines_by_the_frozen_rules(tmp_path: Path) -> None:
    """Word-only and blank lines are skipped; the lowest TextEquiv index wins."""
    lines = parse_page_xml_lines(write(tmp_path / "p.xml", PAGE))
    assert [line["id"] for line in lines] == ["l0", "l2"]  # noqa: S101
    assert lines[0]["text"] == "the cat sat"  # noqa: S101
    assert lines[1]["text"] == "\u00e9t\u00e9"  # noqa: S101
    assert lines[1]["polygon"] == [(10, 60), (90, 60)]  # noqa: S101


def test_should_reject_a_scored_line_without_valid_coords(tmp_path: Path) -> None:
    """A line that cannot be cropped is an error, not a skip."""
    page = PAGE.replace('points="10,20 90,20 90,30 10,30"', 'points="10,20 x,20"')
    with pytest.raises(SystemExit):
        parse_page_xml_lines(write(tmp_path / "p.xml", page))


def test_should_reject_non_finite_and_rust_unparsable_coordinates() -> None:
    """`inf` parses to a non-finite value and `1_0` is not a Rust float."""
    assert parse_points("inf,1") is None  # noqa: S101
    assert parse_points("1_0,1") is None  # noqa: S101
    assert parse_points("1,2, 3,4;") == [(1, 2), (3, 4)]  # noqa: S101


def test_should_average_the_middle_pair_for_an_even_line_count() -> None:
    """Median of 0.0 and 1.0 is 0.5; micro CER sums distances over gold characters."""
    gold = [{"id": "a", "text": "ab"}, {"id": "b", "text": "cd"}]
    report = score_lines(gold, ["ab", "xy"])
    assert report["median_cer"] == 0.5  # noqa: S101
    assert report["micro_cer"] == 0.5  # noqa: S101


def test_should_keep_degenerate_crop_boxes_one_pixel_wide() -> None:
    """A zero-height polygon still yields a croppable box inside the image."""
    assert crop_box([(10, 60), (90, 60)], 100, 100) == (10, 60, 90, 61)  # noqa: S101
    assert crop_box([(-5, -5), (200, 200)], 100, 100) == (0, 0, 100, 100)  # noqa: S101


def manifest_fixture(tmp_path: Path, dataset: str = "read2016") -> tuple[Path, Path]:
    """A manifest with one PAGE XML item and one plain-text item."""
    root = tmp_path / "data"
    write(root / "p.jpg", "")
    write(root / "p.xml", PAGE)
    write(root / "p.txt", "the cat sat")
    manifest = {
        "schema_version": 1,
        "items": [
            {"id": "xml", "dataset": dataset, "image": "p.jpg", "page_xml": "p.xml", "ocr_languages": ["deu"]},
            {"id": "txt", "dataset": dataset, "image": "p.jpg", "text": "p.txt", "ocr_languages": ["deu"]},
        ],
    }
    return write(tmp_path / "manifest.json", json.dumps(manifest)), root


def test_should_skip_line_engines_for_items_without_page_xml(tmp_path: Path) -> None:
    """Two page jobs plus one line job for one PAGE XML item and one text item."""
    manifest, root = manifest_fixture(tmp_path)
    items = load_manifest(manifest, root)
    engines = [ENGINES["tesseract"], ENGINES["candle-trocr-large-handwritten-lines"]]
    jobs = jobs_for(items, engines)
    assert [(engine.name, item["id"]) for engine, item in jobs] == [  # noqa: S101
        ("tesseract", "xml"),
        ("tesseract", "txt"),
        ("candle-trocr-large-handwritten-lines", "xml"),
    ]


def test_should_refuse_remote_processing_unless_the_dataset_allows_it(tmp_path: Path) -> None:
    """The remote VLM engine fails closed on a dataset whose terms are unknown."""
    manifest, root = manifest_fixture(tmp_path)
    items = load_manifest(manifest, root)
    with pytest.raises(SystemExit):
        select_engines("vlm", None)
    with pytest.raises(SystemExit):
        jobs_for(items, select_engines("vlm", "provider/model"))


def test_should_reject_unknown_datasets_and_missing_files(tmp_path: Path) -> None:
    """A dataset outside the registry, or a file not on disk, stops the plan."""
    manifest, root = manifest_fixture(tmp_path, dataset="unregistered")
    with pytest.raises(SystemExit):
        load_manifest(manifest, root)
    manifest, root = manifest_fixture(tmp_path / "second")
    (root / "p.xml").unlink()
    with pytest.raises(SystemExit):
        load_manifest(manifest, root)


def fake_xberg(tmp_path: Path, envelope: dict) -> argparse.Namespace:
    """Arguments whose `xberg` binary prints `envelope`, whatever it is asked to do."""
    body = f"#!{sys.executable}\nprint({json.dumps(envelope)!r})\n"
    binary = write(tmp_path / "xberg", body)
    binary.chmod(0o755)
    return argparse.Namespace(xberg=binary, data_root=tmp_path, out=tmp_path / "out", timeout=60, vlm_model=None)


def test_should_read_page_content_from_the_extract_result_envelope(tmp_path: Path) -> None:
    """`xberg extract` nests the document under `result`, beside its timing and memory fields."""
    envelope = {"result": {"content": "the cat sat"}, "extraction_time_ms": 1.0, "peak_memory_bytes": 1}
    item = {"id": "txt", "image": "p.jpg", "ocr_languages": ["eng"]}
    record = run_page_job(fake_xberg(tmp_path, envelope), ENGINES["tesseract"], item)
    assert record["status"] == "ok"  # noqa: S101
    assert record["hypothesis"] == "the cat sat"  # noqa: S101


@pytest.mark.parametrize(
    "envelope",
    [{"content": "top level"}, {"result": {}}, {"result": None}],
)
def test_should_mark_a_page_without_result_content_unparsable(tmp_path: Path, envelope: dict) -> None:
    """Any other shape is a status, never an empty hypothesis."""
    item = {"id": "txt", "image": "p.jpg", "ocr_languages": ["eng"]}
    record = run_page_job(fake_xberg(tmp_path, envelope), ENGINES["tesseract"], item)
    assert record["status"] == "unparsable"  # noqa: S101
    assert "hypothesis" not in record  # noqa: S101

"""Inputs and outputs of OmniDocBench's official evaluator, for the harness's frozen selection.

Standard library only, so the writers and the result import are testable without the evaluator.
The evaluator is github.com/opendatalab/OmniDocBench at the revision pinned in
`scripts/data/omnidocbench-upstream.json`; its end-to-end task reads one Markdown prediction per
page image (`<image stem>.md`, `End2EndDataset._resolve_prediction_path`) and the page list of
`OmniDocBench.json`, and writes `./result/<save_name>_*` files in its working directory.
"""

from __future__ import annotations

import hashlib
import json
import math
import re
import shutil
import subprocess
from pathlib import Path

HARNESS_ROOT = Path(__file__).resolve().parents[1]
UPSTREAM_PINS = HARNESS_ROOT / "scripts" / "data" / "omnidocbench-upstream.json"
SOURCE_KEY = "omnidocbench-v1"
SELECTION_SCHEMA_VERSION = 2
EXTRACTIONS_SCHEMA_VERSION = 1
PREPARED_SCHEMA_VERSION = 1
REPORT_SCHEMA_VERSION = 1
MATCH_METHOD = "quick_match"
ELEMENTS = ("text_block", "display_formula", "table", "reading_order")
IMAGE_EXTENSION_CHARS = 4
_SAFE = re.compile(r"[^A-Za-z0-9._-]")
_PAGE_SUFFIX = re.compile(r"_p\d+$")
_TABLE_INDEX = re.compile(r"\[\s*(\d+)")


class ContractError(ValueError):
    """An input or output does not satisfy the evaluator contract."""


def sha256_file(path: Path) -> str:
    """SHA-256 of a file's bytes."""
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def load_pin(path: Path = UPSTREAM_PINS) -> dict:
    """The pinned OmniDocBench source entry (dataset, annotations hash, evaluator revision)."""
    return json.loads(path.read_text(encoding="utf-8"))["sources"][SOURCE_KEY]


def safe_name(name: str) -> str:
    """A path component for a framework name."""
    return _SAFE.sub("_", name)


def require_private(path: Path) -> None:
    """Refuse a path inside a Git work tree unless Git ignores it: outputs derive from
    reference-only documents and annotations and must never be committed.
    """
    target = path.resolve()
    probe = target
    while not probe.exists():
        probe = probe.parent
    if probe.is_file():
        probe = probe.parent
    git = shutil.which("git")
    if git is None:
        raise ContractError("git is required to check that outputs stay out of the checkout")
    top = subprocess.run(
        [git, "-C", str(probe), "rev-parse", "--show-toplevel"], capture_output=True, text=True, check=False
    )
    if top.returncode != 0:
        return
    ignored = subprocess.run([git, "-C", top.stdout.strip(), "check-ignore", "-q", str(target)], check=False)
    if ignored.returncode != 0:
        raise ContractError(f"{path} is inside the Git checkout {top.stdout.strip()} and not ignored")


def require_empty(path: Path) -> None:
    """Refuse to write into a directory that already holds anything."""
    if path.exists() and any(path.iterdir()):
        raise ContractError(f"{path} must be absent or empty")


def image_name_of(page: dict) -> str:
    """The page image's file name, the key the evaluator reports pages under."""
    return Path(page["page_info"]["image_path"]).name


def page_id_of(page: dict) -> str:
    """The document id the importer groups a page under (`group_pages_by_pdf`)."""
    stem = Path(image_name_of(page)).stem
    return _PAGE_SUFFIX.sub("", stem)


def prediction_file_name(image_name: str) -> str:
    """The file name the evaluator looks for first: `img_name[:-4] + '.md'`."""
    if len(Path(image_name).suffix) != IMAGE_EXTENSION_CHARS:
        raise ContractError(f"page image {image_name} does not have a three-letter extension")
    return image_name[:-IMAGE_EXTENSION_CHARS] + ".md"


def selected_page_ids(selection: dict, cohorts: list[str] | None) -> dict[str, str]:
    """page_id -> cohort of the selection lock, restricted to `cohorts` when given."""
    available = selection["cohorts"]
    names = cohorts or sorted(available)
    unknown = [name for name in names if name not in available]
    if unknown:
        raise ContractError(f"unknown cohorts: {', '.join(unknown)}")
    selected: dict[str, str] = {}
    for name in names:
        for entry in available[name]["documents"]:
            if entry["page_id"] in selected:
                raise ContractError(f"selection names {entry['page_id']} twice")
            selected[entry["page_id"]] = name
    return selected


def check_selection(selection: dict, pin: dict, annotations_sha256: str) -> None:
    """The annotations are the pinned ones and the selection lock was frozen from them."""
    if selection.get("schema_version") != SELECTION_SCHEMA_VERSION:
        raise ContractError(f"selection lock schema_version must be {SELECTION_SCHEMA_VERSION}")
    if annotations_sha256 != pin["annotations_sha256"]:
        raise ContractError("OmniDocBench.json does not match the pinned annotations SHA-256")
    if selection.get("annotations_sha256") != annotations_sha256:
        raise ContractError("the selection lock was frozen from different annotations")
    if selection.get("evaluator_revision") != pin["evaluator_revision"]:
        raise ContractError("the selection lock names another evaluator revision")


def select_ground_truth(pages: list[dict], page_ids: dict[str, str]) -> list[dict]:
    """The annotation pages of the selected documents, in annotation order; one page each."""
    chosen: dict[str, dict] = {}
    for page in pages:
        page_id = page_id_of(page)
        if page_id not in page_ids:
            continue
        if page_id in chosen:
            raise ContractError(f"{page_id} has more than one page; the adapter scores single pages")
        chosen[page_id] = page
    missing = sorted(set(page_ids) - set(chosen))
    if missing:
        raise ContractError(f"selected documents missing from the annotations: {', '.join(missing[:5])}")
    return [page for page in pages if page_id_of(page) in chosen]


def descriptor_index(descriptors_dir: Path) -> dict[str, dict]:
    """page_id -> {fixture, document_stem} from the committed fixture descriptors."""
    index: dict[str, dict] = {}
    for path in sorted(descriptors_dir.glob("*.json")):
        descriptor = json.loads(path.read_text(encoding="utf-8"))
        page_id = descriptor.get("metadata", {}).get("omnidocbench", {}).get("page_id")
        if page_id is None:
            continue
        if page_id in index:
            raise ContractError(f"two descriptors name {page_id}")
        index[page_id] = {"fixture": path.stem, "document_stem": Path(descriptor["document"]).stem}
    return index


def build_pages(ground_truth: list[dict], page_ids: dict[str, str], descriptors: dict[str, dict]) -> list[dict]:
    """The page map: page id, cohort, fixture, document stem, image and prediction file names."""
    pages = []
    for page in ground_truth:
        page_id = page_id_of(page)
        if page_id not in descriptors:
            raise ContractError(f"no fixture descriptor for {page_id}")
        image_name = image_name_of(page)
        pages.append(
            {
                "page_id": page_id,
                "cohort": page_ids[page_id],
                "fixture": descriptors[page_id]["fixture"],
                "document_stem": descriptors[page_id]["document_stem"],
                "image_name": image_name,
                "prediction_file": prediction_file_name(image_name),
            }
        )
    return pages


def write_json(path: Path, payload: object) -> None:
    """Pretty UTF-8 JSON without NaN."""
    path.write_text(json.dumps(payload, indent=2, ensure_ascii=False, allow_nan=False) + "\n", encoding="utf-8")


def prepare(
    annotations: Path,
    selection_path: Path,
    descriptors_dir: Path,
    *,
    cohorts: list[str] | None,
    output: Path,
    pin: dict,
) -> dict:
    """Write the ground-truth subset, the page map and their identity to `output`."""
    require_private(output)
    require_empty(output)
    annotations_sha256 = sha256_file(annotations)
    selection = json.loads(selection_path.read_text(encoding="utf-8"))
    check_selection(selection, pin, annotations_sha256)
    page_ids = selected_page_ids(selection, cohorts)
    ground_truth = select_ground_truth(json.loads(annotations.read_text(encoding="utf-8")), page_ids)
    pages = build_pages(ground_truth, page_ids, descriptor_index(descriptors_dir))
    output.mkdir(parents=True, exist_ok=True)
    write_json(output / "ground_truth.json", ground_truth)
    write_json(output / "pages.json", pages)
    prepared = {
        "schema_version": PREPARED_SCHEMA_VERSION,
        "evaluator_revision": pin["evaluator_revision"],
        "selection": selection["name"],
        "cohorts": sorted(set(page_ids.values())),
        "annotations_sha256": annotations_sha256,
        "ground_truth_sha256": sha256_file(output / "ground_truth.json"),
        "pages": len(pages),
    }
    write_json(output / "prepared.json", prepared)
    return prepared


def load_prepared(prepared_dir: Path) -> tuple[dict, list[dict]]:
    """`prepared.json` and `pages.json`, after checking the ground truth did not change."""
    prepared = json.loads((prepared_dir / "prepared.json").read_text(encoding="utf-8"))
    if prepared.get("schema_version") != PREPARED_SCHEMA_VERSION:
        raise ContractError(f"prepared.json schema_version must be {PREPARED_SCHEMA_VERSION}")
    if sha256_file(prepared_dir / "ground_truth.json") != prepared["ground_truth_sha256"]:
        raise ContractError("ground_truth.json changed after prepare")
    pages = json.loads((prepared_dir / "pages.json").read_text(encoding="utf-8"))
    if len(pages) != prepared["pages"]:
        raise ContractError("pages.json does not match prepared.json")
    return prepared, pages


def load_extractions(extractions_dirs: list[Path]) -> dict[tuple[str, str], tuple[Path, dict]]:
    """(framework, document stem) -> (dump directory, entry) across harness dumps
    (`run --save-extractions`), such as one per cohort run.
    """
    index: dict[tuple[str, str], tuple[Path, dict]] = {}
    for directory in extractions_dirs:
        manifest = json.loads((directory / "extractions.json").read_text(encoding="utf-8"))
        if manifest.get("schema_version") != EXTRACTIONS_SCHEMA_VERSION:
            raise ContractError(f"{directory}: extractions.json schema_version must be {EXTRACTIONS_SCHEMA_VERSION}")
        if manifest.get("output_format") != "markdown":
            raise ContractError(
                f"{directory}: the evaluator scores Markdown; run the harness with --output-format markdown"
            )
        for entry in manifest["entries"]:
            key = (entry["framework"], entry["stem"])
            if key in index:
                raise ContractError(f"{key[0]} has two results for {key[1]}")
            index[key] = (directory, entry)
    return index


def write_predictions(
    extractions_dirs: list[Path], pages: list[dict], output: Path, frameworks: list[str] | None
) -> dict:
    """Write `output/<framework>/<image stem>.md` for every page and framework of the harness
    dumps. A page whose extraction produced nothing gets an empty prediction, which the evaluator
    scores like a missing one; a page no run extracted is an error.
    """
    index = load_extractions(extractions_dirs)
    available = sorted({framework for framework, _ in index})
    chosen = frameworks or available
    unknown = [name for name in chosen if name not in available]
    if unknown:
        raise ContractError(f"frameworks absent from the extractions: {', '.join(unknown)}")
    if len({safe_name(name) for name in chosen}) != len(chosen):
        raise ContractError("two frameworks share a directory name")

    require_private(output)
    status: dict[str, dict] = {}
    for framework in chosen:
        directory = output / safe_name(framework)
        require_empty(directory)
        directory.mkdir(parents=True, exist_ok=True)
        empty = failed = 0
        for page in pages:
            found = index.get((framework, page["document_stem"]))
            if found is None:
                raise ContractError(f"{framework} has no result for {page['fixture']}")
            source, entry = found
            text = ""
            if entry["file"] is None:
                failed += 1
            else:
                text = (source / entry["file"]).read_text(encoding="utf-8")
            if not text.strip():
                empty += 1
            (directory / page["prediction_file"]).write_text(text, encoding="utf-8")
        status[framework] = {"directory": directory.name, "pages": len(pages), "empty": empty, "failed": failed}
    write_json(output / "predictions.json", status)
    return status


def evaluator_config(ground_truth: Path, predictions: Path, workers: int) -> dict:
    """Upstream `configs/end2end.yaml` without CDM, which needs a LaTeX and ImageMagick stack."""
    return {
        "end2end_eval": {
            "metrics": {
                "text_block": {"metric": ["Edit_dist"]},
                "display_formula": {"metric": ["Edit_dist"]},
                "table": {"metric": ["TEDS", "Edit_dist"], "teds_workers": workers},
                "reading_order": {"metric": ["Edit_dist"]},
            },
            "dataset": {
                "dataset_name": "end2end_dataset",
                "ground_truth": {"data_path": str(ground_truth)},
                "prediction": {"data_path": str(predictions)},
                "match_method": MATCH_METHOD,
                "match_workers": workers,
                "quick_match_truncated_timeout_sec": 300,
                "match_timeout_sec": 420,
                "timeout_fallback_max_chunk_span": 10,
                "timeout_fallback_order_penalty": 0.10,
            },
        }
    }


def save_name(predictions: Path) -> str:
    """Upstream `build_save_name` for a prediction directory."""
    return f"{predictions.name}_{MATCH_METHOD}"


def _score(value: object) -> float | None:
    """A reported score, `None` for the evaluator's `'NaN'` (no sample) or a missing one."""
    if value is None or isinstance(value, str):
        return None
    number = float(value)
    return None if math.isnan(number) else number


def _read_optional(path: Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8")) if path.exists() else {}


def _edit(metric: dict, element: str, key: str) -> float | None:
    return _score(metric.get(element, {}).get("all", {}).get("Edit_dist", {}).get(key))


def _teds(metric: dict, name: str) -> float | None:
    return _score(metric.get("table", {}).get("all", {}).get(name, {}).get("all"))


def import_results(result_dir: Path, name: str, pages: list[dict], status: dict) -> dict:
    """One framework's report entry from the evaluator's `result/` files."""
    metric_path = result_dir / f"{name}_metric_result.json"
    if not metric_path.exists():
        raise ContractError(f"the evaluator wrote no {metric_path.name}")
    metric = json.loads(metric_path.read_text(encoding="utf-8"))
    by_image = {page["image_name"]: page["fixture"] for page in pages}
    per_page = {
        page["fixture"]: {
            "text_edit": None,
            "formula_edit": None,
            "table_edit": None,
            "reading_order_edit": None,
            "table_teds": [],
            "table_teds_structure": [],
        }
        for page in pages
    }
    for element, field in (
        ("text_block", "text_edit"),
        ("display_formula", "formula_edit"),
        ("table", "table_edit"),
        ("reading_order", "reading_order_edit"),
    ):
        for image, value in _read_optional(result_dir / f"{name}_{element}_per_page_edit.json").items():
            if image not in by_image:
                raise ContractError(f"{element} scores an unknown page {image}")
            per_page[by_image[image]][field] = _score(value)
    tables = _read_optional(result_dir / f"{name}_table_per_table_TEDS.json")
    ordered: dict[str, list[tuple[int, dict]]] = {}
    for key, scores in tables.items():
        image = next((image for image in by_image if key.startswith(f"{image}_")), None)
        index = _TABLE_INDEX.search(key[len(image) + 1 :]) if image else None
        if image is None or index is None:
            raise ContractError(f"table score for an unknown page or table: {key}")
        ordered.setdefault(by_image[image], []).append((int(index.group(1)), scores))
    for fixture, entries in ordered.items():
        for _, scores in sorted(entries, key=lambda item: item[0]):
            teds, structure = _score(scores["TEDS"]), _score(scores["TEDS_structure_only"])
            if teds is None or structure is None:
                raise ContractError(f"{fixture} has a table without a TEDS score")
            per_page[fixture]["table_teds"].append(teds)
            per_page[fixture]["table_teds_structure"].append(structure)
    return {
        "omnidocbench_official_text_edit": _edit(metric, "text_block", "ALL_page_avg"),
        "omnidocbench_official_text_edit_whole": _edit(metric, "text_block", "edit_whole"),
        "omnidocbench_official_formula_edit": _edit(metric, "display_formula", "ALL_page_avg"),
        "omnidocbench_official_formula_edit_whole": _edit(metric, "display_formula", "edit_whole"),
        "omnidocbench_official_table_teds": _teds(metric, "TEDS"),
        "omnidocbench_official_table_teds_structure": _teds(metric, "TEDS_structure_only"),
        "omnidocbench_official_table_edit": _edit(metric, "table", "ALL_page_avg"),
        "omnidocbench_official_reading_order_edit": _edit(metric, "reading_order", "ALL_page_avg"),
        "pages": len(pages),
        "empty_predictions": status["empty"],
        "failed_extractions": status["failed"],
        "per_page": per_page,
    }


def build_report(prepared: dict, frameworks: dict[str, dict]) -> dict:
    """The `omnidocbench-official.json` the harness's `consolidate --omnidocbench-official` reads."""
    return {
        "schema_version": REPORT_SCHEMA_VERSION,
        "evaluator_revision": prepared["evaluator_revision"],
        "selection": prepared["selection"],
        "cohorts": prepared["cohorts"],
        "frameworks": frameworks,
    }

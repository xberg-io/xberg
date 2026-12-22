#!/usr/bin/env python3
"""Baseline handwriting recognition across xberg's OCR engines (xberg-io/xberg#3722, ADR 0028).

Three subcommands, run in order:

  plan   validate a local manifest against handwriting_datasets.json and print the job matrix
  run    call a built xberg CLI once per (engine, page) and keep every raw result
  score  compute page CER/WER and, for line engines, per-line CER on the gold PAGE XML lines

Page mode hands each engine the whole page, as a user would. Line mode crops each gold
`TextLine` and hands the crops to a line recognizer, so it measures recognition with perfect
segmentation; the gap between the two is what segmentation costs.

Datasets are never downloaded or committed by this script. The manifest names files under a
local `--data-root` (for example the git-ignored `tools/benchmark-harness/datasets/`), and every
output goes to a fresh `--out` directory that must not be tracked (for example under `reports/`).

Scoring mirrors `tools/benchmark-harness/src/quality` (`normalize_for_error_rate`,
`char_error_rate`, `word_error_rate`) and the frozen extraction rules of
`tools/benchmark-harness/src/quality/pagexml.rs`. A change to either side must change both.

A failed or rejected extraction is reported with its status and no metric. It is never scored
as an empty hypothesis, because that would turn "the engine refused" into a definite CER.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import re
import subprocess
import sys
import unicodedata
import xml.etree.ElementTree as ET
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path

TOOLS_DIR = Path(__file__).parent
DATASETS_FILE = TOOLS_DIR / "handwriting_datasets.json"
MANIFEST_SCHEMA_VERSION = 1

CER_MAX_CHARS = 16_384
WER_MAX_WORDS = 4_096
MAX_PAGE_XML_BYTES = 64 * 1024 * 1024
STDERR_TAIL_CHARS = 4_000
DEFAULT_TIMEOUT_SECS = 1_800

# Rust's `char::is_whitespace` (the Unicode White_Space property). Python's `str.split()` also
# splits on U+001C..U+001F, which Rust does not, so the harness's normalisation needs this set.
_RUST_WHITESPACE = re.compile(
    "[\t\n\x0b\x0c\r \x85\xa0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]+",
)
_RUST_I32 = re.compile(r"^[+-]?\d+$")
_RUST_F64 = re.compile(r"^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$")


@dataclass(frozen=True)
class Engine:
    """One OCR configuration under test."""

    name: str
    mode: str
    ocr: dict
    remote: bool = False


ENGINES: dict[str, Engine] = {
    engine.name: engine
    for engine in (
        Engine("tesseract", "page", {"backend": "tesseract"}),
        Engine("paddle-ocr", "page", {"backend": "paddle-ocr"}),
        Engine(
            "candle-trocr-page",
            "page",
            {"backend": "candle-trocr", "backend_options": {"variant": "large-handwritten"}},
        ),
        Engine(
            "candle-trocr-large-handwritten-full-page",
            "page",
            {
                "backend": "candle-trocr",
                "backend_options": {"variant": "large-handwritten", "full_page": True},
            },
        ),
        Engine(
            "candle-trocr-large-handwritten-german-full-page",
            "page",
            {
                "backend": "candle-trocr",
                "backend_options": {"variant": "large-handwritten-german", "full_page": True},
            },
        ),
        Engine("candle-paddleocr-vl", "page", {"backend": "candle-paddleocr-vl"}),
        Engine("candle-glm-ocr", "page", {"backend": "candle-glm-ocr"}),
        Engine("candle-deepseek-ocr", "page", {"backend": "candle-deepseek-ocr"}),
        Engine("vlm", "page", {"backend": "vlm"}, remote=True),
        Engine(
            "candle-trocr-base-handwritten-lines",
            "line",
            {"backend": "candle-trocr", "backend_options": {"variant": "base-handwritten"}},
        ),
        Engine(
            "candle-trocr-large-handwritten-lines",
            "line",
            {"backend": "candle-trocr", "backend_options": {"variant": "large-handwritten"}},
        ),
        Engine(
            "candle-trocr-large-handwritten-german-lines",
            "line",
            {"backend": "candle-trocr", "backend_options": {"variant": "large-handwritten-german"}},
        ),
    )
}
DEFAULT_ENGINES = [name for name, engine in ENGINES.items() if not engine.remote]


def emit(message: str = "") -> None:
    """Write one report line to stdout."""
    sys.stdout.write(f"{message}\n")


def fail(message: str) -> None:
    """Abort with a message on stderr."""
    sys.stderr.write(f"error: {message}\n")
    raise SystemExit(2)


def normalize_for_error_rate(text: str) -> str:
    """NFC-normalise and collapse every whitespace run to one space, trimmed."""
    nfc = unicodedata.normalize("NFC", text)
    return " ".join(part for part in _RUST_WHITESPACE.split(nfc) if part)


def edit_distance(a: list, b: list) -> int:
    """Levenshtein distance between two sequences."""
    if len(a) < len(b):
        a, b = b, a
    if not b:
        return len(a)
    prev = list(range(len(b) + 1))
    for i, item_a in enumerate(a):
        curr = [i + 1] + [0] * len(b)
        for j, item_b in enumerate(b):
            curr[j + 1] = min(prev[j] + (item_a != item_b), prev[j + 1] + 1, curr[j] + 1)
        prev = curr
    return prev[len(b)]


def char_error_rate(reference: str, hypothesis: str) -> float:
    """CER over already-normalised text; NaN for an empty reference or past the length cap."""
    ref, hyp = list(reference), list(hypothesis)
    if not ref or max(len(ref), len(hyp)) > CER_MAX_CHARS:
        return math.nan
    return edit_distance(ref, hyp) / len(ref)


def word_error_rate(reference: str, hypothesis: str) -> float:
    """WER over already-normalised text; NaN for an empty reference or past the word cap."""
    ref = [word for word in reference.split(" ") if word]
    hyp = [word for word in hypothesis.split(" ") if word]
    if not ref or max(len(ref), len(hyp)) > WER_MAX_WORDS:
        return math.nan
    return edit_distance(ref, hyp) / len(ref)


def _local(tag: str) -> str:
    return tag.rsplit("}", 1)[-1]


def _text_equiv_index(equiv: ET.Element) -> int:
    value = equiv.get("index", "")
    return int(value) if _RUST_I32.match(value) else 0


def _parse_coordinate(value: str) -> int | None:
    if not _RUST_F64.match(value):
        return None
    parsed = float(value)
    return int(parsed) if math.isfinite(parsed) else None


def parse_points(points: str) -> list[tuple[int, int]] | None:
    """Parse `Coords@points` by pagexml.rs rule 5; None when any pair is invalid or none exist."""
    polygon = []
    for raw_pair in points.split():
        pair = raw_pair.rstrip(",;")
        if not pair:
            continue
        x, sep, y = pair.partition(",")
        px, py = _parse_coordinate(x), _parse_coordinate(y)
        if not sep or px is None or py is None:
            return None
        polygon.append((px, py))
    return polygon or None


def parse_page_xml_lines(path: Path) -> list[dict]:
    """Gold lines of a PAGE XML file by the frozen rules of pagexml.rs."""
    if path.stat().st_size > MAX_PAGE_XML_BYTES:
        fail(f"{path} is larger than {MAX_PAGE_XML_BYTES} bytes")
    # Python's bundled expat (>= 2.4.1) rejects entity-expansion amplification. ~keep
    root = ET.parse(path).getroot()  # noqa: S314
    lines = []
    for line in root.iter():
        if _local(line.tag) != "TextLine":
            continue
        equivs = [child for child in line if _local(child.tag) == "TextEquiv"]
        if not equivs:
            continue
        equiv = min(equivs, key=_text_equiv_index)
        unicode_el = next((child for child in equiv if _local(child.tag) == "Unicode"), None)
        if unicode_el is None:
            continue
        text = normalize_for_error_rate("".join(unicode_el.itertext()))
        if not text:
            continue
        line_id = line.get("id", "")
        coords = next((child for child in line if _local(child.tag) == "Coords"), None)
        points = coords.get("points", "") if coords is not None else ""
        polygon = parse_points(points)
        if polygon is None:
            fail(f"{path}: line {line_id!r} has missing or invalid Coords@points {points!r}")
        lines.append({"id": line_id, "polygon": polygon, "text": text})
    return lines


def score_lines(gold: list[dict], hypotheses: list[str]) -> dict:
    """Per-line CER plus the median and micro CER, as in pagexml.rs `score_lines`."""
    if len(gold) != len(hypotheses):
        fail(f"{len(gold)} gold lines but {len(hypotheses)} hypotheses")
    if not gold:
        fail("no gold lines to score")
    scores = []
    for line, hypothesis in zip(gold, hypotheses, strict=True):
        ref, hyp = list(line["text"]), list(normalize_for_error_rate(hypothesis))
        distance = edit_distance(ref, hyp)
        scores.append({"id": line["id"], "edit_distance": distance, "reference_chars": len(ref)})
    cers = sorted(s["edit_distance"] / s["reference_chars"] for s in scores)
    mid = len(cers) // 2
    median = cers[mid] if len(cers) % 2 else (cers[mid - 1] + cers[mid]) / 2
    micro = sum(s["edit_distance"] for s in scores) / sum(s["reference_chars"] for s in scores)
    return {"lines": scores, "median_cer": median, "micro_cer": micro}


def load_json(path: Path) -> dict:
    """Read a JSON object from `path`."""
    with path.open(encoding="utf-8") as handle:
        data = json.load(handle)
    if not isinstance(data, dict):
        fail(f"{path} is not a JSON object")
    return data


def load_manifest(manifest_path: Path, data_root: Path) -> list[dict]:
    """Validate the manifest: known datasets, unique ids, gold present, every file on disk."""
    manifest = load_json(manifest_path)
    if manifest.get("schema_version") != MANIFEST_SCHEMA_VERSION:
        fail(f"{manifest_path}: schema_version must be {MANIFEST_SCHEMA_VERSION}")
    datasets = {entry["id"]: entry for entry in load_json(DATASETS_FILE)["datasets"]}
    items = manifest.get("items")
    if not isinstance(items, list) or not items:
        fail(f"{manifest_path}: items must be a non-empty list")
    seen = set()
    for item in items:
        item_id = item.get("id", "")
        if not re.fullmatch(r"[A-Za-z0-9_.-]+", item_id) or item_id in seen:
            fail(f"item id {item_id!r} is empty, unsafe as a file name, or repeated")
        seen.add(item_id)
        if item.get("dataset") not in datasets:
            fail(f"item {item_id}: dataset {item.get('dataset')!r} is not in {DATASETS_FILE.name}")
        if not item.get("ocr_languages"):
            fail(f"item {item_id}: ocr_languages (ISO 639-3, e.g. ['deu']) is required")
        if ("page_xml" in item) == ("text" in item):
            fail(f"item {item_id}: give exactly one of page_xml or text as ground truth")
        for key in ("image", "page_xml", "text"):
            if key in item and not (data_root / item[key]).is_file():
                fail(f"item {item_id}: {key} {data_root / item[key]} does not exist")
        item["_dataset"] = datasets[item["dataset"]]
    return items


def select_engines(names: str, vlm_model: str | None) -> list[Engine]:
    """Resolve `--engines`; the remote VLM engine needs `--vlm-model`."""
    selected = []
    for name in (part.strip() for part in names.split(",") if part.strip()):
        if name not in ENGINES:
            fail(f"unknown engine {name!r}; known: {', '.join(ENGINES)}")
        if ENGINES[name].remote and not vlm_model:
            fail(f"engine {name!r} sends pages to a remote model and needs --vlm-model")
        selected.append(ENGINES[name])
    if not selected:
        fail("no engines selected")
    return selected


def jobs_for(items: list[dict], engines: list[Engine]) -> list[tuple[Engine, dict]]:
    """Every (engine, item) pair to run; line engines need PAGE XML gold lines."""
    jobs = []
    for engine in engines:
        for item in items:
            if engine.mode == "line" and "page_xml" not in item:
                continue
            if engine.remote and item["_dataset"]["remote_processing"] != "allowed":
                fail(
                    f"item {item['id']}: dataset {item['dataset']} does not allow remote processing; "
                    "set remote_processing only after the maintainers confirm its terms",
                )
            jobs.append((engine, item))
    return jobs


def command_plan(args: argparse.Namespace) -> None:
    """Validate the inputs and print the job matrix without running anything."""
    items = load_manifest(args.manifest, args.data_root)
    engines = select_engines(args.engines, args.vlm_model)
    jobs = jobs_for(items, engines)
    for item in items:
        dataset = item["_dataset"]
        emit(f"item {item['id']}: dataset={dataset['id']} licence={dataset['licence']}")
    for engine in engines:
        count = sum(1 for job_engine, _ in jobs if job_engine is engine)
        emit(f"engine {engine.name} ({engine.mode}): {count} jobs")
    emit(f"total jobs: {len(jobs)}")


def config_json(engine: Engine, item: dict) -> str:
    """The extraction config one job passes as --config-json."""
    ocr = dict(engine.ocr)
    ocr["language"] = list(item["ocr_languages"])
    return json.dumps({"force_ocr": True, "ocr": ocr}, sort_keys=True)


def invoke(argv: list[str], timeout: int) -> dict:
    """Run one CLI call and keep its status, parsed JSON and stderr tail."""
    try:
        proc = subprocess.run(argv, capture_output=True, text=True, timeout=timeout, check=False)
    except subprocess.TimeoutExpired:
        return {"status": "timeout", "argv": argv}
    record = {
        "status": "ok" if proc.returncode == 0 else "failed",
        "returncode": proc.returncode,
        "argv": argv,
        "stderr": proc.stderr[-STDERR_TAIL_CHARS:],
    }
    # `batch` prints its envelope, per-input errors included, before exiting non-zero. ~keep
    try:
        output = json.loads(proc.stdout) if proc.stdout.strip() else None
    except json.JSONDecodeError:
        output = None
    if isinstance(output, dict):
        record["output"] = output
    elif record["status"] == "ok":
        record["status"] = "unparsable"
    return record


def cli_base(args: argparse.Namespace, subcommand: str, engine: Engine, item: dict) -> list[str]:
    """Common CLI arguments; the remote VLM model comes from --vlm-model."""
    argv = [
        str(args.xberg),
        subcommand,
        "--no-config-discovery",
        "--format",
        "json",
        "--content-format",
        "plain",
        "--config-json",
        config_json(engine, item),
    ]
    if engine.remote:
        argv += ["--vlm-model", args.vlm_model]
    return argv


def crop_box(polygon: list[tuple[int, int]], width: int, height: int) -> tuple[int, int, int, int]:
    """Bounding box of a line polygon clipped to the image, without padding; at least 1 px a side."""
    xs = [x for x, _ in polygon]
    ys = [y for _, y in polygon]
    left = min(max(min(xs), 0), width - 1)
    top = min(max(min(ys), 0), height - 1)
    right = max(min(max(xs), width), left + 1)
    bottom = max(min(max(ys), height), top + 1)
    return left, top, right, bottom


def crop_lines(image_path: Path, lines: list[dict], crop_dir: Path) -> list[Path]:
    """Write one PNG per gold line, cut by `crop_box`."""
    try:
        from PIL import Image  # noqa: PLC0415
    except ImportError:
        fail("line mode needs Pillow; run through a uv group that has it, e.g. bench-rapidocr")
    crop_dir.mkdir(parents=True)
    paths = []
    with Image.open(image_path) as image:
        width, height = image.size
        for index, line in enumerate(lines):
            path = crop_dir / f"{index:04d}.png"
            image.crop(crop_box(line["polygon"], width, height)).convert("RGB").save(path)
            paths.append(path)
    return paths


def run_page_job(args: argparse.Namespace, engine: Engine, item: dict) -> dict:
    """Extract one whole page."""
    argv = [*cli_base(args, "extract", engine, item), str(args.data_root / item["image"])]
    record = invoke(argv, args.timeout)
    output = record.pop("output", None)
    if record["status"] == "ok":
        # `extract` nests the document under `result`; `batch` lists documents directly. ~keep
        document = output.get("result")
        content = document.get("content") if isinstance(document, dict) else None
        if isinstance(content, str):
            record["hypothesis"] = content
        else:
            record["status"] = "unparsable"
    return record


def run_line_job(args: argparse.Namespace, engine: Engine, item: dict) -> dict:
    """Recognise every gold line crop of one page in a single batch call."""
    lines = parse_page_xml_lines(args.data_root / item["page_xml"])
    crop_dir = args.out / engine.name / "crops" / item["id"]
    crops = crop_lines(args.data_root / item["image"], lines, crop_dir)
    argv = [*cli_base(args, "batch", engine, item), *map(str, crops)]
    record = invoke(argv, args.timeout)
    envelope = record.pop("output", None)
    if envelope is None or not isinstance(envelope.get("results"), list):
        if record["status"] == "ok":
            record["status"] = "unparsable"
        return record
    results = envelope["results"]
    failed = {error.get("index") for error in envelope.get("errors", [])}
    if not all(isinstance(index, int) and 0 <= index < len(crops) for index in failed):
        record["status"] = "misaligned"
        return record
    record["failed_lines"] = sorted(failed)
    contents = [result.get("content") for result in results]
    if len(contents) != len(crops) - len(failed) or not all(isinstance(c, str) for c in contents):
        record["status"] = "misaligned"
        return record
    successes = iter(contents)
    record["line_hypotheses"] = [None if index in failed else next(successes) for index in range(len(crops))]
    record["status"] = "ok"
    return record


def file_sha256(path: Path) -> str:
    """SHA-256 of a file."""
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def command_run(args: argparse.Namespace) -> None:
    """Run every job and write one JSON record per job plus the run provenance."""
    items = load_manifest(args.manifest, args.data_root)
    engines = select_engines(args.engines, args.vlm_model)
    jobs = jobs_for(items, engines)
    if not args.xberg.is_file():
        fail(f"xberg binary {args.xberg} does not exist")
    if args.out.exists():
        fail(f"{args.out} exists; every run writes a fresh directory")
    args.out.mkdir(parents=True)
    version = subprocess.run([str(args.xberg), "--version"], capture_output=True, text=True, check=False).stdout.strip()
    provenance = {
        "started": datetime.now(UTC).isoformat(),
        "xberg": str(args.xberg),
        "xberg_sha256": file_sha256(args.xberg),
        "xberg_version": version,
        "manifest": str(args.manifest),
        "manifest_sha256": file_sha256(args.manifest),
        "engines": [engine.name for engine in engines],
        "vlm_model": args.vlm_model,
        "jobs": len(jobs),
    }
    (args.out / "provenance.json").write_text(json.dumps(provenance, indent=2) + "\n", encoding="utf-8")
    for engine, item in jobs:
        emit(f"{engine.name} {item['id']}")
        job = run_line_job if engine.mode == "line" else run_page_job
        record = job(args, engine, item)
        target = args.out / engine.name / f"{item['id']}.json"
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(json.dumps(record, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    emit(f"wrote {len(jobs)} job records to {args.out}")


def gold_page_text(args: argparse.Namespace, item: dict) -> str:
    """Page-mode reference: the gold lines joined, or the plain-text ground truth."""
    if "page_xml" in item:
        return " ".join(line["text"] for line in parse_page_xml_lines(args.data_root / item["page_xml"]))
    return normalize_for_error_rate((args.data_root / item["text"]).read_text(encoding="utf-8"))


def finite_or_none(value: float) -> float | None:
    """NaN metrics are reported as absent, as in the harness."""
    return None if math.isnan(value) else value


def score_record(args: argparse.Namespace, engine: Engine, item: dict, record: dict) -> dict:
    """Metrics for one job record, or only its status when it produced no usable output."""
    row = {"engine": engine.name, "item": item["id"], "dataset": item["dataset"], "status": record["status"]}
    if record["status"] != "ok":
        return row
    if engine.mode == "page":
        reference = gold_page_text(args, item)
        hypothesis = normalize_for_error_rate(record["hypothesis"])
        row["cer"] = finite_or_none(char_error_rate(reference, hypothesis))
        row["wer"] = finite_or_none(word_error_rate(reference, hypothesis))
        row["length_ratio"] = len(hypothesis) / len(reference) if reference else None
        return row
    hypotheses = record["line_hypotheses"]
    row["failed_lines"] = len(record["failed_lines"])
    if row["failed_lines"]:
        row["status"] = "incomplete"
        return row
    report = score_lines(parse_page_xml_lines(args.data_root / item["page_xml"]), hypotheses)
    row["line_median_cer"] = report["median_cer"]
    row["line_micro_cer"] = report["micro_cer"]
    return row


def command_score(args: argparse.Namespace) -> None:
    """Score every job record of a run directory."""
    items = load_manifest(args.manifest, args.data_root)
    provenance = load_json(args.out / "provenance.json")
    engines = [ENGINES[name] for name in provenance["engines"]]
    jobs = jobs_for(items, engines)
    if len(jobs) != provenance["jobs"]:
        fail(f"manifest yields {len(jobs)} jobs but the run recorded {provenance['jobs']}")
    rows = []
    for engine, item in jobs:
        record_path = args.out / engine.name / f"{item['id']}.json"
        if not record_path.is_file():
            fail(f"missing job record {record_path}")
        rows.append(score_record(args, engine, item, load_json(record_path)))
    (args.out / "scores.json").write_text(json.dumps(rows, indent=2) + "\n", encoding="utf-8")
    for row in rows:
        metrics = " ".join(f"{key}={value}" for key, value in row.items() if key not in {"engine", "item", "dataset"})
        emit(f"{row['engine']:<38} {row['item']:<28} {metrics}")
    emit(f"scored {len(rows)} job records")


def build_parser() -> argparse.ArgumentParser:
    """Command-line interface."""
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    for name, handler in (("plan", command_plan), ("run", command_run), ("score", command_score)):
        command = sub.add_parser(name)
        command.set_defaults(handler=handler)
        command.add_argument("--manifest", type=Path, required=True)
        command.add_argument("--data-root", type=Path, required=True)
        if name in {"plan", "run"}:
            command.add_argument("--engines", default=",".join(DEFAULT_ENGINES))
            command.add_argument("--vlm-model", default=None)
        if name in {"run", "score"}:
            command.add_argument("--out", type=Path, required=True)
        if name == "run":
            command.add_argument("--xberg", type=Path, required=True)
            command.add_argument("--timeout", type=int, default=DEFAULT_TIMEOUT_SECS)
    return parser


def main() -> None:
    """Entry point."""
    args = build_parser().parse_args()
    args.handler(args)


if __name__ == "__main__":
    main()

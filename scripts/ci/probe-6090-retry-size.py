"""Private paired extraction receipt for the USGS report and the #4259 photo."""

import argparse
import hashlib
import json
import os
import re
import subprocess
import tempfile
import unicodedata
from collections import Counter
from pathlib import Path

PINS = {
    "report": "d374cdf6d8624d0a668c5fae809d7cb73f26c7111792ce0b49bca4dc5e5588a8",
    "photo": "3aa1f3b12bf59ad2fb8f78e1a4b518a830af46e1b904d72e3d461fe8f45c4544",
    "checks": "ca06fa153c63c705a12838216b1f0ec56a07d008791715da31bdc969c8fc58d4",
    "english": "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2",
}
RETRY = re.compile(
    r"^proof6090 retry page=(\d+) tesseract=(true|false) above_quality_floor=(true|false)"
    r" blank_skip=(true|false) deferred=(true|false) accepted=(true|false)$",
    re.MULTILINE,
)
AMOUNT = re.compile(r"\d+[.,]\d{2,4}(?!\d)")


class ProofError(ValueError):
    """An allowlisted fixture or route receipt failure."""


def verify(path: Path, identity: str) -> None:
    if hashlib.sha256(path.read_bytes()).hexdigest() != PINS[identity]:
        raise ProofError(f"{identity}_pin")


def normalize(text: str) -> str:
    text = unicodedata.normalize("NFKC", text)
    text = re.sub(r"(?m)^[\s|:\-]+$", "", text)
    text = text.translate(str.maketrans("\u2018\u2019\u201c\u201d", "''\"\""))
    return " ".join(re.sub(r"[|*#_`]", " ", text).split())


def row_matches(text: str, words: list[str]) -> bool:
    starts = [match.end() for match in re.finditer(re.escape(words[0]), text)]
    for word in words[1:]:
        next_starts = []
        for end in starts:
            for match in re.finditer(re.escape(word), text[end : end + 80 + len(word)]):
                if match.start() <= 80 and not AMOUNT.search(text[end : end + match.start()]):
                    next_starts.append(end + match.end())
        starts = sorted(set(next_starts))
    return bool(starts)


def score_photo(checks: dict, raw: bytes) -> list[int]:
    text = normalize(raw.decode("utf-8"))
    contains = checks["contains"]
    rows = checks["rows"]
    if len(contains) + len(rows) != 11 or any(not isinstance(row, list) or not row for row in rows):
        raise ProofError("unexpected_photo_checks")
    return [int(normalize(witness) in text) for witness in contains] + [
        int(row_matches(text, list(map(normalize, row)))) for row in rows
    ]


def build_config(photo: bool, cap: int) -> dict:
    if photo:
        settings = {
            "language": "en",
            "model_version": "pp-ocrv6",
            "model_tier": "small",
            "inference_backend": "ort",
            "use_angle_cls": False,
            "det_limit_side_len": cap,
        }
        stage = {"backend": "paddle-ocr", "language": ["eng"], "paddle_ocr_settings": settings}
        config = {"ocr": {"backend": "paddle-ocr", "language": ["eng"], "pipeline": {"stages": [stage]}}}
    else:
        config = {"ocr": {"backend": "tesseract", "language": ["eng"]}}
        if cap == 1024:
            config["ocr"]["paddle_ocr_settings"] = {"det_limit_side_len": cap}

    return config


def measure(
    cli: Path,
    fixture: Path,
    tessdata: Path,
    photo: bool,
    cap: int,
) -> tuple[dict, bytes, Counter[str], Counter[tuple[str, ...]]]:
    config = build_config(photo, cap)
    with tempfile.TemporaryDirectory(prefix="xberg-6090-retry-") as directory:
        root = Path(directory)
        timing = root / "time"
        env = {
            **os.environ,
            "XBERG_CACHE_DIR": str(root / "cache"),
            "TESSDATA_PREFIX": str(tessdata),
            "HF_HUB_OFFLINE": "1",
            "XBERG_ORT_EP": "cpu",
            "NO_COLOR": "1",
            "XBERG_PROOF_6090_RETRY_ATTRIBUTION": "1",
            "RUST_LOG": (
                "warn,xberg::paddle_ocr::backend=debug,xberg::paddle::confidence=debug,"
                "xberg::extractors::pdf::ocr::pipeline::stages=debug,xberg_paddle_ocr::ocr_lite=debug"
            ),
        }
        command = [
            "/usr/bin/time",
            "-f",
            "%M %e",
            "-o",
            str(timing),
            str(cli),
            "extract",
            str(fixture),
            "--no-config-discovery",
            "--no-cache",
            "--content-format",
            "plain",
            "--format",
            "text",
            "--config-json",
            json.dumps(config, separators=(",", ":")),
        ]
        if photo:
            command.append("--force-ocr")
        done = subprocess.run(command, cwd=root, env=env, capture_output=True, check=False, timeout=900)
        if done.returncode or not done.stdout:
            raise ProofError(f"{'photo' if photo else 'report'}_{cap}_extract_exit_{done.returncode}")
        trace = re.sub(r"\x1b\[[0-9;]*m", "", done.stderr.decode("utf-8", errors="replace"))
        lines = trace.splitlines()
        starts = [line for line in lines if "PaddleOCR: starting detection" in line]
        limits = re.findall(r"\bmax_side_len=(\d+)\b", "\n".join(starts))
        hashes = re.findall(
            r'\bpage_hash="?([0-9a-f]{16})\b',
            "\n".join(line for line in lines if "PaddleOCR drop_score discard stats" in line),
        )
        engines = [line for line in lines if "Initializing PaddleOCR engine" in line]
        if (
            not engines
            or not all("model_key=v6:small" in line and "backend=Ort" in line for line in engines)
            or not len(starts) == len(limits) == len(hashes) == trace.count("PaddleOCR detection completed") > 0
            or set(limits) != {str(cap)}
        ):
            raise ProofError(f"{'photo' if photo else 'report'}_{cap}_paddle_route")
        if not photo and re.findall(r"(?m)^mime type: application/pdf\npages: (\d+)$", trace) != ["31"]:
            raise ProofError("report_page_coverage")
        rss, seconds = timing.read_text().split()
        geometry = re.findall(r"\bresize_width=(\d+)\s+resize_height=(\d+)\b", trace)
        if len(geometry) != len(starts):
            raise ProofError("resize_geometry_coverage")
        receipt = {
            "fixture": "photo" if photo else "report",
            "cap": cap,
            "detector_reads": len(starts),
            "geometry_counts": sorted(Counter(geometry).items()),
            "rss_kib": int(rss),
            "seconds": float(seconds),
            "plain_sha256": hashlib.sha256(done.stdout).hexdigest(),
        }
        return receipt, done.stdout, Counter(hashes), Counter(RETRY.findall(trace))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("cli", "report", "photo", "checks", "tessdata"):
        parser.add_argument(f"--{key}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    for fixture in ("report", "photo", "checks"):
        verify(getattr(args, fixture), fixture)
    verify(args.tessdata / "eng.traineddata", "english")
    checks = json.loads(args.checks.read_bytes())["documents"]["evalmatch_danfe_brazil_nfe_photo"]
    qualified = []
    for photo, fixture in ((False, args.report), (True, args.photo)):
        runs = [measure(args.cli, fixture, args.tessdata, photo, cap) for cap in (4096, 1024)]
        receipts = [row for row, *_ in runs]
        same_rasters = runs[0][2] == runs[1][2]
        same_plain = runs[0][1] == runs[1][1]
        if photo:
            scores = [score_photo(checks, raw) for _, raw, _, _ in runs]
            for receipt, flags in zip(receipts, scores, strict=True):
                receipt["checks"] = flags
            observed = same_rasters and sum(scores[0]) > sum(scores[1])
        else:
            decisions = []
            for receipt, _, _, events in runs:
                tesseract = Counter({event: count for event, count in events.items() if event[1] == "true"})
                paddle_pages = Counter(event[0] for event in events.elements() if event[1] == "false")
                deferred = Counter(
                    event[0] for event in tesseract.elements() if event[2:] == ("false", "false", "false", "false")
                )
                receipt["pipeline_trace_count"] = events.total()
                receipt["tesseract_calls"] = tesseract.total()
                receipt["below_floor_then_paddle"] = sum((paddle_pages & deferred).values())
                decisions.append((tesseract, paddle_pages, deferred))
            observed = (
                same_rasters
                and same_plain
                and decisions[0] == decisions[1]
                and all(paddle and paddle == deferred for _, paddle, deferred in decisions)
            )
        print(
            json.dumps(
                {"same_rasters": same_rasters, "same_plain": same_plain, "qualified": bool(observed), "reads": receipts}
            ),
            flush=True,
        )
        qualified.append(bool(observed))
    if qualified != [True, True]:
        raise SystemExit("Required report attribution and #4259 scale-positive witness did not both qualify")


if __name__ == "__main__":
    try:
        main()
    except (OSError, KeyError, TypeError, ValueError, subprocess.TimeoutExpired) as error:
        # Keep exception data private. Several standard exceptions contain paths or input text.
        if isinstance(error, ProofError):
            print(json.dumps({"failure": str(error)}), flush=True)
        raise SystemExit("Pinned attribution read did not complete") from None

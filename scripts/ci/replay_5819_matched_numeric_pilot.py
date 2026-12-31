"""Run the bounded #5819 public before/after OCR pilot without retaining OCR text."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from decimal import Decimal
from pathlib import Path
from typing import Any

BEFORE_REVISION = "10b87610eed86c1578ae22e637bb3bd52552084b"
AFTER_REVISION = "935085d0f951300649a79ce0e075fe73c8137ad8"
FIRST_FIXTURE = "crates/xberg/tests/fixtures/pdf/regressions/scan_detect/gh1793-control-image-75pct-no-text.pdf"
ROTATED_FIXTURE = "crates/xberg/tests/fixtures/ocr/rotated_financial_table.pdf"
CONFIG_AUTO = (
    '{"use_cache":false,"output_format":"plain","pages":{"extract_pages":true,'
    '"insert_page_markers":false},"concurrency":{"max_threads":1},'
    '"ocr":{"enabled":true,"backend":"tesseract","language":["eng"]},'
    '"ocr_strategy":{"mode":"auto"}}'
)
CONFIG_ROTATED = (
    '{"use_cache":false,"output_format":"markdown","pages":{"extract_pages":true,'
    '"insert_page_markers":false},"concurrency":{"max_threads":1},'
    '"ocr":{"enabled":true,"backend":"tesseract","language":["eng"],'
    '"tesseract_config":{"psm":1}}}'
)
OLD_TOTAL = ("85782800", "89782800", "88302100", "90772900", "93317300", "95936500", "9936500")
NEW_TOTAL = ("85782800", "88302100", "90772900", "93317300", "95936500", "9936500")
EXPECTED_FIXED_ROTATED = {
    "rent_true_read_present": "78173",
    "rent_false_read_absent": "18173",
    "legal_true_read_present": "75067",
    "legal_false_read_absent": "15067",
    "reverse_pair_first": "17350",
    "reverse_pair_second": "77350",
}


class PilotError(RuntimeError):
    """The public pilot could not produce a safe aggregate receipt."""


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def file_sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def tool_version(name: str) -> str:
    completed = subprocess.run(
        [name, "-v"], capture_output=True, check=False, text=True, encoding="utf-8", errors="replace", timeout=30
    )
    lines = (completed.stdout + "\n" + completed.stderr).splitlines()
    version = next((line.strip() for line in lines if "version" in line.lower()), "")
    if not version:
        raise PilotError(f"could not identify {name} version")
    return version


def command_version(name: str) -> str:
    completed = subprocess.run([name, "--version"], capture_output=True, check=False, text=True, timeout=30)
    if completed.returncode != 0:
        raise PilotError(f"could not identify {name} version")
    return completed.stdout.strip().splitlines()[0]


def source_revision(source: Path) -> str:
    completed = subprocess.run(
        ["git", "-C", str(source), "rev-parse", "HEAD"], capture_output=True, check=False, text=True, timeout=30
    )
    if completed.returncode != 0:
        raise PilotError("could not identify a source checkout revision")
    return completed.stdout.strip()


def digit_tokens(text: str) -> list[str]:
    tokens = []
    for word in text.split():
        digits = "".join(character for character in word if character.isdigit())
        if sum(character.isdigit() for character in word) >= 2:
            tokens.append(digits)
    return tokens


def numeric_lines(text: str) -> list[tuple[str, ...]]:
    return [tuple(digit_tokens(line)) for line in text.splitlines()]


def first_line_with(lines: list[tuple[str, ...]], first: str, second: str) -> tuple[str, ...] | None:
    return next((line for line in lines if first in line and second in line), None)


def run_cli(cli: Path, source: Path, config: str, *, force_ocr: bool = False) -> dict[str, Any]:
    command = [str(cli), "extract", str(source), "--no-config-discovery", "--format", "json", "--config-json", config]
    if force_ocr:
        command.append("--force-ocr")
    environment = os.environ.copy()
    environment["OMP_THREAD_LIMIT"] = "1"
    environment.pop("XBERG_OCR_TESSDATA_MODEL", None)
    environment.pop("XBERG_ORT_EP", None)
    try:
        completed = subprocess.run(command, capture_output=True, check=False, env=environment, timeout=180)
        if completed.returncode != 0:
            raise PilotError(f"CLI failed for public fixture with exit status {completed.returncode}")
        envelope = json.loads(completed.stdout)
    except (OSError, subprocess.TimeoutExpired, json.JSONDecodeError) as exc:
        raise PilotError("CLI output could not be parsed for a public fixture") from exc
    result = envelope.get("result")
    if not isinstance(result, dict) or not isinstance(result.get("content"), str):
        raise PilotError("CLI JSON envelope has no extracted result content")
    metadata = result.get("metadata")
    pages = result.get("pages", [])
    page_text = "\n".join(page.get("content", "") for page in pages if isinstance(page, dict))
    content = page_text or result["content"]
    return {
        "ocr_used": bool(metadata.get("ocr_used")) if isinstance(metadata, dict) else False,
        "numeric_word_count": len(digit_tokens(content)),
        "numeric_lines": numeric_lines(content),
    }


def direct_controls(cli_before: Path, cli_after: Path, repo_root: Path) -> tuple[dict[str, Any], list[str]]:
    failures: list[str] = []
    first = repo_root / FIRST_FIXTURE
    rotated = repo_root / ROTATED_FIXTURE
    before_first = run_cli(cli_before, first, CONFIG_AUTO)
    after_first = run_cli(cli_after, first, CONFIG_AUTO)
    old_row_seen = OLD_TOTAL in before_first["numeric_lines"]
    new_row_seen = NEW_TOTAL in after_first["numeric_lines"]
    old_row_removed = OLD_TOTAL not in after_first["numeric_lines"]
    if not before_first["ocr_used"] or not old_row_seen:
        failures.append("before revision did not reproduce the public numeric row")
    if not after_first["ocr_used"] or not new_row_seen or not old_row_removed:
        failures.append("fix revision did not produce the expected public numeric row")

    before_rotated = run_cli(cli_before, rotated, CONFIG_ROTATED, force_ocr=True)
    after_rotated = run_cli(cli_after, rotated, CONFIG_ROTATED, force_ocr=True)
    before_tokens = [token for line in before_rotated["numeric_lines"] for token in line]
    expected = EXPECTED_FIXED_ROTATED
    rent_pair = first_line_with(
        after_rotated["numeric_lines"], expected["rent_true_read_present"], expected["rent_false_read_absent"]
    )
    legal_pair = first_line_with(
        after_rotated["numeric_lines"], expected["legal_true_read_present"], expected["legal_false_read_absent"]
    )
    reverse_pair = first_line_with(
        after_rotated["numeric_lines"], expected["reverse_pair_first"], expected["reverse_pair_second"]
    )
    rent_true_line = next((line for line in after_rotated["numeric_lines"] if "78173" in line), None)
    legal_true_line = next((line for line in after_rotated["numeric_lines"] if "75067" in line), None)
    rotated_checks = {
        "before_wrong_rent_read_present": "18173" in before_tokens,
        "before_wrong_legal_read_present": "15067" in before_tokens,
        "fixed_rent_true_present_false_absent": rent_true_line is not None and "18173" not in rent_true_line,
        "fixed_legal_true_present_false_absent": legal_true_line is not None and "15067" not in legal_true_line,
        "fixed_reverse_pair_preserved_in_order": reverse_pair is not None
        and reverse_pair.index("17350") < reverse_pair.index("77350"),
        "fixed_rotated_ocr_used": after_rotated["ocr_used"],
    }
    if not rotated_checks["before_wrong_rent_read_present"] or not rotated_checks["before_wrong_legal_read_present"]:
        failures.append("before revision did not reproduce both public directional numeric alternatives")
    if not before_rotated["ocr_used"]:
        failures.append("before revision did not route the rotated public fixture through OCR")
    if not all(
        rotated_checks[key]
        for key in (
            "fixed_rent_true_present_false_absent",
            "fixed_legal_true_present_false_absent",
            "fixed_reverse_pair_preserved_in_order",
            "fixed_rotated_ocr_used",
        )
    ):
        failures.append("fix revision did not satisfy the public directional and opposite-direction controls")
    return (
        {
            "first_fixture": {
                "sha256": file_sha256(first),
                "before_ocr_used": before_first["ocr_used"],
                "after_ocr_used": after_first["ocr_used"],
                "before_old_row_seen": old_row_seen,
                "after_new_row_seen": new_row_seen,
                "after_old_row_absent": old_row_removed,
            },
            "rotated_fixture": {
                "sha256": file_sha256(rotated),
                **rotated_checks,
                "after_rent_false_read_cooccurs": rent_pair is not None,
                "after_legal_false_read_cooccurs": legal_pair is not None,
            },
        },
        failures,
    )


def jpeg_dimensions(data: bytes) -> tuple[int, int]:
    if not data.startswith(b"\xff\xd8"):
        raise PilotError("pdftoppm did not produce a JPEG image")
    position = 2
    frame_markers = {0xC0, 0xC1, 0xC2, 0xC3, 0xC5, 0xC6, 0xC7, 0xC9, 0xCA, 0xCB, 0xCD, 0xCE, 0xCF}
    while position + 4 <= len(data):
        if data[position] != 0xFF:
            position += 1
            continue
        while position < len(data) and data[position] == 0xFF:
            position += 1
        if position >= len(data):
            break
        marker = data[position]
        position += 1
        if marker in {0xD8, 0xD9} or 0xD0 <= marker <= 0xD7 or marker == 0x01:
            continue
        if position + 2 > len(data):
            break
        length = int.from_bytes(data[position : position + 2], "big")
        if length < 2 or position + length > len(data):
            break
        if marker in frame_markers and length >= 7:
            height = int.from_bytes(data[position + 3 : position + 5], "big")
            width = int.from_bytes(data[position + 5 : position + 7], "big")
            if width > 0 and height > 0:
                return width, height
        position += length
    raise PilotError("JPEG frame dimensions could not be read")


def write_jpeg_pdf(path: Path, jpeg: bytes, dpi: int) -> None:
    width_px, height_px = jpeg_dimensions(jpeg)
    width_pt = format(Decimal(width_px * 72) / Decimal(dpi), "f")
    height_pt = format(Decimal(height_px * 72) / Decimal(dpi), "f")
    content = f"q {width_pt} 0 0 {height_pt} 0 0 cm /Scan Do Q\n".encode()
    image = (
        b"<< /Type /XObject /Subtype /Image /ColorSpace /DeviceGray /BitsPerComponent 8 "
        + f"/Width {width_px} /Height {height_px} /Filter /DCTDecode /Length {len(jpeg)} >>\nstream\n".encode()
        + jpeg
        + b"\nendstream"
    )
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width_pt} {height_pt}] /Resources << /XObject << /Scan 5 0 R >> >> /Contents 4 0 R >>".encode(),
        f"<< /Length {len(content)} >>\nstream\n".encode() + content + b"endstream",
        image,
    ]
    output = bytearray(b"%PDF-1.4\n")
    offsets = []
    for number, body in enumerate(objects, 1):
        offsets.append(len(output))
        output.extend(f"{number} 0 obj\n".encode() + body + b"\nendobj\n")
    xref_offset = len(output)
    output.extend(f"xref\n0 {len(objects) + 1}\n0000000000 65535 f \n".encode())
    output.extend(b"".join(f"{offset:010d} 00000 n \n".encode() for offset in offsets))
    output.extend(f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n".encode())
    path.write_bytes(output)


def raster_smoke(cli_before: Path, cli_after: Path, repo_root: Path) -> dict[str, Any]:
    if shutil.which("pdftoppm") is None:
        return {"status": "unverified-tool-unavailable", "runs": []}
    rows = []
    cases = (
        ("scan-detect", FIRST_FIXTURE, CONFIG_AUTO, False),
        ("rotated-table", ROTATED_FIXTURE, CONFIG_ROTATED, True),
    )
    with tempfile.TemporaryDirectory(prefix="xberg-5819-raster-pilot-") as temporary:
        scratch = Path(temporary)
        for case_name, relative, config, force_ocr in cases:
            source = repo_root / relative
            for dpi in (150, 200):
                prefix = scratch / f"{case_name}-{dpi}"
                command = [
                    "pdftoppm",
                    "-gray",
                    "-jpeg",
                    "-jpegopt",
                    "quality=60",
                    "-r",
                    str(dpi),
                    "-f",
                    "1",
                    "-l",
                    "1",
                    str(source),
                    str(prefix),
                ]
                raster = subprocess.run(command, capture_output=True, check=False, timeout=120)
                jpg_path = Path(f"{prefix}-1.jpg")
                if raster.returncode != 0 or not jpg_path.is_file():
                    rows.append({"case": case_name, "dpi": dpi, "status": "raster-failed"})
                    continue
                wrapper = scratch / f"{case_name}-{dpi}.pdf"
                write_jpeg_pdf(wrapper, jpg_path.read_bytes(), dpi)
                input_sha256 = file_sha256(wrapper)
                try:
                    before_result = run_cli(cli_before, wrapper, config, force_ocr=force_ocr)
                    after_result = run_cli(cli_after, wrapper, config, force_ocr=force_ocr)
                except PilotError:
                    rows.append({"case": case_name, "dpi": dpi, "input_sha256": input_sha256, "status": "ocr-failed"})
                    continue
                rows.append(
                    {
                        "case": case_name,
                        "dpi": dpi,
                        "input_sha256": input_sha256,
                        "status": "completed" if before_result["ocr_used"] and after_result["ocr_used"] else "not-ocr",
                        "before_ocr_used": before_result["ocr_used"],
                        "after_ocr_used": after_result["ocr_used"],
                        "before_numeric_word_count": before_result["numeric_word_count"],
                        "after_numeric_word_count": after_result["numeric_word_count"],
                        "semantic_score": "not_compared; JPEG resampling can change OCR",
                    }
                )
    status = "completed" if len(rows) == 4 and all(row["status"] == "completed" for row in rows) else "incomplete"
    return {"status": status, "runs": rows}


def write_receipt(output: Path, payload: dict[str, Any]) -> None:
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(payload, sort_keys=True, indent=2) + "\n", encoding="utf-8")
    print(
        "5819 matched pilot: "
        f"status={payload['status']} direct_controls={len(payload['direct_fixture_controls'])} "
        f"raster_runs={len(payload['matched_raster_smoke']['runs'])} "
        f"raster_status={payload['matched_raster_smoke']['status']} digest={payload['aggregate_sha256']}"
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before-cli", type=Path, required=True)
    parser.add_argument("--after-cli", type=Path, required=True)
    parser.add_argument("--before-source", type=Path, required=True)
    parser.add_argument("--after-source", type=Path, required=True)
    parser.add_argument("--repo-root", type=Path, required=True)
    parser.add_argument("--tessdata", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        tessdata = args.tessdata.resolve(strict=True)
        model_sha = file_sha256(tessdata / "eng.traineddata")
        osd_sha = file_sha256(tessdata / "osd.traineddata")
        if model_sha != "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2":
            raise PilotError("English Tesseract model does not match the repository pin")
        if osd_sha != "9cf5d576fcc47564f11265841e5ca839001e7e6f38ff7f7aacf46d15a96b00ff":
            raise PilotError("OSD Tesseract model does not match the repository pin")
        before_source = args.before_source.resolve(strict=True)
        after_source = args.after_source.resolve(strict=True)
        if source_revision(before_source) != BEFORE_REVISION or source_revision(after_source) != AFTER_REVISION:
            raise PilotError("the source checkouts do not match the pinned before and after revisions")
        environment = os.environ.copy()
        environment["TESSDATA_PREFIX"] = str(tessdata)
        environment["XBERG_OSD_TEST_MODEL"] = str(tessdata / "osd.traineddata")
        os.environ.update(environment)
        direct, failures = direct_controls(
            args.before_cli.resolve(strict=True),
            args.after_cli.resolve(strict=True),
            args.repo_root.resolve(strict=True),
        )
        raster_receipt = raster_smoke(
            args.before_cli.resolve(strict=True),
            args.after_cli.resolve(strict=True),
            args.repo_root.resolve(strict=True),
        )
        raster_status = raster_receipt["status"]
        payload: dict[str, Any] = {
            "schema": "xberg-5819-matched-numeric-pilot/v1",
            "before_revision": BEFORE_REVISION,
            "after_revision": AFTER_REVISION,
            "cargo_lock_sha256": {
                "before": file_sha256(before_source / "Cargo.lock"),
                "after": file_sha256(after_source / "Cargo.lock"),
            },
            "binary_sha256": {"before": file_sha256(args.before_cli), "after": file_sha256(args.after_cli)},
            "models": {"eng_sha256": model_sha, "osd_sha256": osd_sha},
            "tools": {
                "pdftoppm": tool_version("pdftoppm") if shutil.which("pdftoppm") is not None else None,
                "rustc": command_version("rustc"),
                "cargo": command_version("cargo"),
            },
            "direct_fixture_controls": direct,
            "matched_raster_smoke": {
                **raster_receipt,
                "semantic_score": "not_compared; JPEG resampling can change OCR",
            },
            "limitations": [
                "The matched raster smoke covers two public fixtures, not the 990-page cohort.",
                "The cohort selector measured 586 text drops and 47 large-image drops at Poppler 26.12.0, versus historical 587 and 46; preserve this difference without forcing counts.",
                "One public cohort input was unreadable by pdfinfo; it remains a qualification caveat.",
                "Only scalar OCR counts and assertion booleans are written; extracted text stays in memory.",
            ],
            "failures": failures,
        }
        raster_satisfied = raster_status in {"completed", "unverified-tool-unavailable"}
        payload["status"] = "passed" if not failures and raster_satisfied else "failed"
        payload["aggregate_sha256"] = sha256(json.dumps(payload, sort_keys=True, separators=(",", ":")).encode("utf-8"))
        write_receipt(args.output, payload)
        return 0 if payload["status"] == "passed" else 1
    except (OSError, PilotError, subprocess.SubprocessError) as exc:
        print(f"::error::{exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())

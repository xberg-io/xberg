"""Exercise the archive member image OCR selector through the public Python API."""

from __future__ import annotations

import io
import zipfile
from pathlib import Path

import xberg

_OCR_TEXT = "archive member OCR callback reached"


class _CountingOcrBackend:
    def __init__(self) -> None:
        self.calls = 0

    def name(self) -> str:
        return "python-archive-member-image-ocr-control"

    def version(self) -> str:
        return "1.0.0"

    def backend_type(self) -> xberg.OcrBackendType:
        return xberg.OcrBackendType.CUSTOM

    def supports_language(self, _language: str) -> bool:
        return True

    def process_image(self, image_bytes: bytes, _config: xberg.OcrConfig) -> xberg.ExtractedDocument:
        assert image_bytes
        self.calls += 1
        return xberg.ExtractedDocument(content=_OCR_TEXT)


def _archive_with_pdf() -> bytes:
    repository = Path(__file__).resolve().parents[3]
    fixture = (
        repository
        / "crates/xberg/tests/fixtures/pdf/regressions/scan_detect/gh1793-control-native-text-with-figure.pdf"
    )
    output = io.BytesIO()
    with zipfile.ZipFile(output, mode="w", compression=zipfile.ZIP_DEFLATED) as archive:
        archive.writestr("scan.pdf", fixture.read_bytes())
    return output.getvalue()


async def test_archive_member_image_ocr_override_controls_public_python_callback() -> None:
    backend = _CountingOcrBackend()
    xberg.register_ocr_backend(backend)
    try:
        archive_bytes = _archive_with_pdf()
        for rule, expected_calls in [(None, True), (False, False), (True, True)]:
            backend.calls = 0
            image_config = xberg.ImageExtractionConfig(run_ocr_on_images=True)
            if rule is not None:
                image_config = xberg.ImageExtractionConfig(
                    run_ocr_on_images=True,
                    archive_member_image_ocr={"application/pdf": rule},
                )
            config = xberg.ExtractionConfig(
                use_cache=False,
                ocr=xberg.OcrConfig(backend=backend.name(), language=["eng"]),
                images=image_config,
                ocr_near_empty_fallback=False,
                ocr_scanned_page_quality_gate=False,
            )
            result = await xberg.extract(
                xberg.ExtractInput(
                    kind="bytes",
                    bytes=archive_bytes,
                    filename="bundle.zip",
                    mime_type="application/zip",
                ),
                config,
            )
            assert len(result.results) == 1
            assert len(result.results[0].children) == 1
            child = result.results[0].children[0]
            assert child.path == "scan.pdf"
            assert (backend.calls > 0) is expected_calls
            assert (_OCR_TEXT in child.result.content) is expected_calls
    finally:
        xberg.unregister_ocr_backend(backend.name())

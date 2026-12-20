"""Exercise the public Python options-to-native conversion for PDF limits."""

from pathlib import Path

import pytest
from xberg import ExtractInput, ExtractInputWithOptions, ExtractionConfig, extract_batch_with_input_options


@pytest.mark.asyncio
async def test_pdf_page_limit_reaches_native_extraction() -> None:
    pdf = Path(__file__).resolve().parents[3] / "fixtures/repros/blank-page-coverage/empty-middle.pdf"
    source = ExtractInput(kind="uri", uri=str(pdf))
    result = await extract_batch_with_input_options(
        [
            ExtractInputWithOptions(input=source, pdf_page_limit=2),
            ExtractInputWithOptions(input=source),
        ],
        ExtractionConfig(ocr_mode={"mode": "disabled"}, use_cache=False),
    )
    assert not result.errors
    preview, full = result.results
    assert "First page body" in preview.content
    assert "Last page body" not in preview.content
    assert preview.counts.pages == 3
    assert "Last page body" in full.content

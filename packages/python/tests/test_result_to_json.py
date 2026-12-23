"""Round-trip Python extraction results through to_json and from_json."""

import unittest

import xberg

PLAIN_TEXT = "Some text."


def _plain_input() -> xberg.ExtractInput:
    return xberg.ExtractInput(
        kind="bytes", bytes=PLAIN_TEXT.encode(), mime_type="text/plain"
    )


class ResultJsonRoundTripTests(unittest.IsolatedAsyncioTestCase):
    """ExtractedDocument and ExtractionResult expose to_json beside from_json."""

    async def test_extracted_document_and_result_round_trip_through_to_json(
        self,
    ) -> None:
        """Both result types serialize and parse back without losing content."""
        result = await xberg.extract_batch(
            [_plain_input()], xberg.ExtractionConfig(use_cache=False)
        )
        assert isinstance(result, xberg.ExtractionResult)
        document = result.results[0]
        assert isinstance(document, xberg.ExtractedDocument)
        assert PLAIN_TEXT in document.content

        document_json = document.to_json()
        assert isinstance(document_json, str)
        reloaded_document = xberg.ExtractedDocument.from_json(document_json)
        assert reloaded_document.content == document.content
        assert reloaded_document.mime_type == document.mime_type

        result_json = result.to_json()
        assert isinstance(result_json, str)
        reloaded_result = xberg.ExtractionResult.from_json(result_json)
        assert len(reloaded_result.results) == 1
        assert reloaded_result.results[0].content == document.content
        assert reloaded_result.results[0].mime_type == document.mime_type

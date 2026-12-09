"""Asynchronous test suite for XbergLoader."""

from pathlib import Path
from unittest.mock import AsyncMock, patch

import pytest
from xberg import ExtractionConfig, PageConfig, XbergError

from langchain_xberg import XbergLoader
from tests.conftest import make_document, make_error, make_page, make_result


@patch("langchain_xberg.loader.extract", new_callable=AsyncMock)
async def test_alazy_load_single_file(mock_extract: AsyncMock) -> None:
    mock_extract.return_value = make_result([make_document(content="Async content")])

    loader = XbergLoader(file_path="doc.txt")
    docs = [doc async for doc in loader.alazy_load()]

    assert len(docs) == 1
    assert docs[0].page_content == "Async content"
    assert docs[0].metadata["source"] == "doc.txt"
    mock_extract.assert_called_once()


@patch("langchain_xberg.loader.extract", new_callable=AsyncMock)
async def test_alazy_load_bytes_mode(mock_extract: AsyncMock) -> None:
    mock_extract.return_value = make_result([make_document(content="Bytes async content")])

    loader = XbergLoader(data=b"raw data", mime_type="text/plain")
    docs = [doc async for doc in loader.alazy_load()]

    assert len(docs) == 1
    assert docs[0].page_content == "Bytes async content"
    assert docs[0].metadata["source"] == "bytes://text/plain"
    mock_extract.assert_called_once()


@patch("langchain_xberg.loader.extract_batch", new_callable=AsyncMock)
async def test_alazy_load_multiple_files(mock_batch: AsyncMock) -> None:
    mock_batch.return_value = make_result([make_document(), make_document(), make_document()])

    loader = XbergLoader(file_path=["a.txt", "b.txt", "c.txt"])
    docs = [doc async for doc in loader.alazy_load()]

    assert len(docs) == 3
    mock_batch.assert_called_once()


@patch("langchain_xberg.loader.extract_batch", new_callable=AsyncMock)
async def test_alazy_load_directory(mock_batch: AsyncMock, tmp_dir_with_files: Path) -> None:
    mock_batch.return_value = make_result([make_document(), make_document()])

    loader = XbergLoader(file_path=str(tmp_dir_with_files), glob="*.txt")
    docs = [doc async for doc in loader.alazy_load()]

    assert len(docs) == 2
    mock_batch.assert_called_once()


async def test_alazy_load_empty_directory(tmp_path: Path) -> None:
    loader = XbergLoader(file_path=str(tmp_path))
    docs = [doc async for doc in loader.alazy_load()]

    assert len(docs) == 0


@patch("langchain_xberg.loader.extract", new_callable=AsyncMock)
async def test_alazy_load_per_page(mock_extract: AsyncMock) -> None:
    mock_extract.return_value = make_result(
        [
            make_document(
                pages=[make_page(1, "Page 1", is_blank=False), make_page(2, "Page 2", is_blank=False)],
                page_count=2,
            )
        ]
    )

    config = ExtractionConfig(pages=PageConfig(extract_pages=True))
    loader = XbergLoader(file_path="doc.pdf", config=config)
    docs = [doc async for doc in loader.alazy_load()]

    assert len(docs) == 2
    assert docs[0].page_content == "Page 1"
    assert docs[0].metadata["page"] == 0
    assert docs[1].page_content == "Page 2"
    assert docs[1].metadata["page"] == 1


@patch("langchain_xberg.loader.extract", new_callable=AsyncMock)
async def test_aload_convenience(mock_extract: AsyncMock) -> None:
    mock_extract.return_value = make_result([make_document(content="Async doc")])

    loader = XbergLoader(file_path="doc.txt")
    docs = await loader.aload()

    assert isinstance(docs, list)
    assert len(docs) == 1
    assert docs[0].page_content == "Async doc"


@patch("langchain_xberg.loader.extract", new_callable=AsyncMock)
async def test_alazy_load_error_propagation(mock_extract: AsyncMock) -> None:
    mock_extract.side_effect = XbergError("Async extraction failed")

    loader = XbergLoader(file_path="bad.pdf")

    with pytest.raises(XbergError, match=r"Failed to extract 'bad\.pdf'"):
        async for _doc in loader.alazy_load():
            pass


@patch("langchain_xberg.loader.extract_batch", new_callable=AsyncMock)
async def test_alazy_load_batch_error_propagation(mock_batch: AsyncMock) -> None:
    mock_batch.return_value = make_result(
        documents=[make_document()],
        errors=[make_error(index=1, source="bad.xyz", message="unsupported format")],
    )

    loader = XbergLoader(file_path=["good.txt", "bad.xyz"])

    with pytest.raises(XbergError, match=r"Failed to extract 'bad\.xyz'"):
        async for _doc in loader.alazy_load():
            pass


@patch("langchain_xberg.loader.extract_batch", new_callable=AsyncMock)
async def test_alazy_load_extracts_large_batches_in_groups(mock_batch: AsyncMock) -> None:
    paths = [f"doc-{index}.txt" for index in range(70)]
    mock_batch.side_effect = lambda inputs, **_: make_result([make_document() for _ in inputs])

    loader = XbergLoader(file_path=paths)
    docs = [doc async for doc in loader.alazy_load()]

    assert [len(call.args[0]) for call in mock_batch.call_args_list] == [32, 32, 6]
    assert [d.metadata["source"] for d in docs] == paths

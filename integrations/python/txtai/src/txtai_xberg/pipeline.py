"""Xberg-backed document extraction pipeline."""

from __future__ import annotations

import asyncio
from concurrent.futures import ThreadPoolExecutor
from typing import TYPE_CHECKING, Any, TypedDict, TypeVar

from xberg import ExtractInput, ExtractionErrorItem, extract_batch

if TYPE_CHECKING:
    from collections.abc import Callable, Coroutine

    from xberg import (
        Chunk,
        ExtractedDocument,
        ExtractionConfig,
        ExtractionResult,
    )

# Inputs per ``extract_batch`` call, bounding how many native results are held at once.
_BATCH_CHUNK_SIZE = 32

_T = TypeVar("_T")


def _run_sync(coroutine: Coroutine[Any, Any, _T]) -> _T:
    """Run ``coroutine`` to completion, in a worker thread when a loop is already running."""
    try:
        asyncio.get_running_loop()
    except RuntimeError:
        return asyncio.run(coroutine)

    with ThreadPoolExecutor(max_workers=1) as pool:
        return pool.submit(asyncio.run, coroutine).result()


class ExtractionFailedError(RuntimeError):
    """Raised when Xberg reports one or more per-input extraction errors.

    The ``errors`` attribute holds the raw ``ExtractionErrorItem`` objects
    returned by Xberg, each carrying an ``index`` into the caller's full input list, the
    ``source`` that failed, a numeric ``code``, and a ``message``.
    """

    def __init__(self, errors: list[ExtractionErrorItem]) -> None:
        self.errors = errors
        detail = "; ".join(
            f"input[{error.index}] {error.source}: {error.message} (code {error.code})" for error in errors
        )
        super().__init__(f"Xberg extraction failed for {len(errors)} input(s): {detail}")


class DocumentMetadata(TypedDict):
    """Metadata extracted from a single document."""

    source: str
    mime_type: str
    title: str | None
    authors: list[str] | None
    languages: list[str] | None
    page_count: int


class ExtractionDocument(TypedDict):
    """A single document extraction result."""

    content: str
    metadata: DocumentMetadata


# A txtai ``Embeddings.index`` document: ``(id, data, tags)``. txtai takes field
# data as a mapping in ``data`` (``text`` is what gets indexed; with
# ``content=True`` every key is queryable through SQL), while ``tags`` is an
# optional string that a mapping cannot be bound to, so it stays ``None``. ~keep
IndexDocument = tuple[str, dict[str, Any], None]


class XbergPipeline:
    """Xberg-backed document extraction pipeline.

    A plain callable class that accepts one or more document paths and
    returns structured extraction results suitable for any downstream
    pipeline framework — txtai workflows, LangChain loaders, or direct
    use with embeddings indices.

    Following txtai pipeline conventions, a single string input returns a
    single :class:`ExtractionDocument`, while a list input returns a list of
    them in input order. Extraction runs through Xberg's asynchronous
    ``extract_batch`` in groups of 32 inputs; each group fans out across
    Xberg's internal worker pool (bounded by ``max_concurrent_extractions``),
    which is substantially faster than extracting each file on its own. Each
    group is converted before the next is extracted, so only one group's native
    results are held at a time. The first failing group stops extraction.

    To index into a ``txtai.Embeddings``, use :meth:`to_documents`. When the
    configured ``ExtractionConfig`` enables ``chunking``, it emits one
    ``(id, data, tags)`` document per Xberg chunk — segments sized for
    embedding — instead of one document per file.
    """

    def __init__(self, config: ExtractionConfig | None = None) -> None:
        """Initialize the pipeline.

        Args:
            config: A Xberg ``ExtractionConfig``. Pass one to control
                ``output_format``, ``ocr_mode``, the nested ``ocr`` and
                ``chunking`` configuration, ``max_concurrent_extractions``, and
                every other Xberg knob. When omitted, Xberg's defaults apply.

                Example::

                    from xberg import ChunkingConfig, ExtractionConfig, OcrConfig

                    config = ExtractionConfig(
                        output_format="markdown",
                        ocr=OcrConfig(language=["eng"]),
                        ocr_mode="force",
                        chunking=ChunkingConfig(max_size=1000, overlap=200),
                        max_concurrent_extractions=8,
                    )
                    pipeline = XbergPipeline(config=config)

        """
        self._config = config

    def __call__(self, documents: str | list[str]) -> ExtractionDocument | list[ExtractionDocument]:
        """Extract text and metadata from one or more documents (synchronous).

        Bridges Xberg's async API to a synchronous call. Inside a running event
        loop it blocks that loop, so prefer :meth:`acall` from async code.

        Args:
            documents: A single file path, or a list of file paths.

        Returns:
            A single :class:`ExtractionDocument` when ``documents`` is a string,
            or a list of them (in input order) when ``documents`` is a list.

        Raises:
            ExtractionFailedError: If Xberg reports any per-input errors.

        """
        return _run_sync(self.acall(documents))

    async def acall(self, documents: str | list[str]) -> ExtractionDocument | list[ExtractionDocument]:
        """Extract text and metadata from one or more documents (asynchronous).

        The async counterpart to :meth:`__call__`, for callers already running
        inside an event loop.

        Args:
            documents: A single file path, or a list of file paths.

        Returns:
            A single :class:`ExtractionDocument` when ``documents`` is a string,
            or a list of them (in input order) when ``documents`` is a list.

        Raises:
            ExtractionFailedError: If Xberg reports any per-input errors.

        """
        if isinstance(documents, str):
            return (await self._extract_converted([documents], self._to_document))[0]
        return await self._extract_converted(list(documents), self._to_document)

    def to_documents(self, documents: str | list[str]) -> list[IndexDocument]:
        """Extract and flatten into ``txtai.Embeddings.index``-ready documents.

        Synchronous wrapper around :meth:`ato_documents`.

        Args:
            documents: A single file path, or a list of file paths.

        Returns:
            A flat list of ``(id, data, tags)`` tuples ready to hand straight to
            ``Embeddings.index``. When the configured ``ExtractionConfig`` enables
            chunking, each Xberg chunk becomes one document; otherwise each file
            becomes a single document.

        Raises:
            ExtractionFailedError: If Xberg reports any per-input errors.

        """
        return _run_sync(self.ato_documents(documents))

    async def ato_documents(self, documents: str | list[str]) -> list[IndexDocument]:
        """Extract and flatten into ``txtai.Embeddings.index``-ready documents.

        The async counterpart to :meth:`to_documents`. Prefer Xberg's native
        chunking (``ExtractionConfig(chunking=...)``) so segments arrive sized
        for the embedding model, with heading and page context preserved in each
        document's ``data``.

        Args:
            documents: A single file path, or a list of file paths.

        Returns:
            A flat list of ``(id, data, tags)`` tuples across every input.

        Raises:
            ExtractionFailedError: If Xberg reports any per-input errors.

        """
        paths = [documents] if isinstance(documents, str) else list(documents)
        per_input = await self._extract_converted(paths, self._to_index_documents)
        return [index_document for group in per_input for index_document in group]

    async def _extract_converted(self, paths: list[str], convert: Callable[[str, ExtractedDocument], _T]) -> list[_T]:
        converted: list[_T] = []
        for start in range(0, len(paths), _BATCH_CHUNK_SIZE):
            group = paths[start : start + _BATCH_CHUNK_SIZE]
            result = await self._extract(group, start)
            converted.extend(convert(path, document) for path, document in zip(group, result.results, strict=True))
        return converted

    async def _extract(self, paths: list[str], offset: int = 0) -> ExtractionResult:
        inputs = [ExtractInput(uri=path) for path in paths]
        result: ExtractionResult = await extract_batch(inputs, self._config)
        if result.errors:
            # ``result.results`` only holds successful extractions, so zipping it
            # against ``paths`` would silently misalign. Fail loudly instead. ~keep
            # Items are immutable and indexed within the group; rebuild them
            # against the caller's full input list. ~keep
            raise ExtractionFailedError(
                [
                    ExtractionErrorItem(
                        index=error.index + offset,
                        code=error.code,
                        error_type=error.error_type,
                        source=error.source,
                        message=error.message,
                    )
                    for error in result.errors
                ]
            )
        return result

    @staticmethod
    def _to_document(source: str, document: ExtractedDocument) -> ExtractionDocument:
        return ExtractionDocument(
            content=document.content,
            metadata=DocumentMetadata(
                source=source,
                mime_type=document.mime_type,
                title=document.metadata.title,
                authors=document.metadata.authors,
                languages=document.detected_languages,
                page_count=document.counts.pages,
            ),
        )

    @classmethod
    def _to_index_documents(cls, source: str, document: ExtractedDocument) -> list[IndexDocument]:
        chunks = document.chunks
        if not chunks:
            data: dict[str, Any] = {
                "text": document.content,
                "source": source,
                "mime_type": document.mime_type,
                "title": document.metadata.title,
                "page_count": document.counts.pages,
            }
            return [(source, data, None)]
        return [cls._chunk_to_index_document(source, document, chunk) for chunk in chunks]

    @staticmethod
    def _chunk_to_index_document(source: str, document: ExtractedDocument, chunk: Chunk) -> IndexDocument:
        meta = chunk.metadata
        data: dict[str, Any] = {
            "text": chunk.content,
            "source": source,
            "mime_type": document.mime_type,
            "title": document.metadata.title,
            "chunk_index": meta.chunk_index,
            "total_chunks": meta.total_chunks,
            "heading_path": meta.heading_path,
            "first_page": meta.first_page,
            "last_page": meta.last_page,
            "token_count": meta.token_count,
        }
        return (f"{source}#{meta.chunk_index}", data, None)

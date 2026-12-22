"""Docling extraction wrapper for benchmark harness.

Supports four modes:
- sync: DocumentConverter.convert() - synchronous single-file extraction
- batch: docling-jobkit DoclingConverterManager - one cold in-process batch extraction
- server: persistent single-file server, one request per stdin line
- server-batch: persistent batch server reusing one DoclingConverterManager
"""

from __future__ import annotations

import json
import platform
import resource
import sys
import time
from functools import cache
from typing import TYPE_CHECKING, Any

from docling.document_converter import DocumentConverter

if TYPE_CHECKING:
    from collections.abc import Callable


def _get_peak_memory_bytes() -> int:
    """Get peak memory usage in bytes using resource module."""
    usage = resource.getrusage(resource.RUSAGE_SELF)
    if platform.system() == "Linux":
        return usage.ru_maxrss * 1024
    return usage.ru_maxrss


def _tesseract_to_easyocr_langs(ocr_language: str | None) -> list[str]:
    """Map a canonical Tesseract language string (``eng+kor``, ``jpn_vert``) to the
    EasyOCR language list Docling's default OCR engine expects. EasyOCR uses ISO-639-1
    codes and combines one non-Latin script with English at a time, which matches how
    the fixtures pin a single script. An unset value returns an empty list so EasyOCR's
    default is left untouched.
    """
    if not ocr_language:
        return []
    mapping = {"eng": "en", "kor": "ko", "jpn": "ja", "jpn_vert": "ja", "chi_sim": "ch_sim", "chi_tra": "ch_tra"}
    langs: list[str] = []
    for raw in ocr_language.split("+"):
        mapped = mapping.get(raw.strip().lower())
        if mapped and mapped not in langs:
            langs.append(mapped)
    return langs


def create_converter(
    ocr_enabled: bool, ocr_language: str | None = None, force_full_page_ocr: bool = False
) -> DocumentConverter:
    """Create a DocumentConverter with OCR explicitly toggled.

    In docling 2.x, ``DocumentConverter`` does not accept a ``pipeline_options``
    kwarg; per-format pipeline options must be passed via ``format_options``.
    Passing ``pipeline_options`` is silently wrong: the converter falls back to
    its default PDF pipeline, which pulls an incompatible PP-OCRv6 torch model
    and fails every PDF/image extraction. We build explicit PDF and image
    format options with ``do_ocr`` set from ``ocr_enabled``.

    The OCR engine is pinned to EasyOCR. Docling's default is ``OcrAutoOptions``, which picks
    whichever engine imports first (ocrmac on macOS, then nemotron/rapidocr/easyocr on Linux)
    and only logs a warning when none loads, so a scanned page can convert to an empty document
    on one host and succeed on another. EasyOCR is what the benchmark workflow prefetches.
    ``force_full_page_ocr`` OCRs every page regardless of its text layer or bitmap coverage.
    """
    try:
        from docling.datamodel.base_models import InputFormat
        from docling.datamodel.pipeline_options import EasyOcrOptions, PdfPipelineOptions
        from docling.document_converter import ImageFormatOption, PdfFormatOption

        pdf_options = PdfPipelineOptions()
        pdf_options.do_ocr = ocr_enabled
        if ocr_enabled:
            ocr_options = EasyOcrOptions(force_full_page_ocr=force_full_page_ocr)
            easyocr_langs = _tesseract_to_easyocr_langs(ocr_language)
            if easyocr_langs:
                # Override EasyOCR's default language list so the fixture's script
                # (Korean/Japanese) is recognized instead of the default.
                ocr_options.lang = easyocr_langs
            pdf_options.ocr_options = ocr_options
        return DocumentConverter(
            format_options={
                InputFormat.PDF: PdfFormatOption(pipeline_options=pdf_options),
                InputFormat.IMAGE: ImageFormatOption(pipeline_options=pdf_options),
            }
        )
    except (ImportError, TypeError) as exc:
        state = "enabled" if ocr_enabled else "disabled"
        raise RuntimeError(f"failed to configure Docling with OCR explicitly {state}") from exc


def full_page_fallback(ocr_enabled: bool, ocr_language: str | None) -> Callable[[], DocumentConverter] | None:
    """Lazily built full-page-OCR converter for ``extract_sync``'s empty-result retry, if OCR is on."""
    if not ocr_enabled:
        return None
    return cache(lambda: create_converter(True, ocr_language, force_full_page_ocr=True))


def _render(document: Any, output_format: str) -> str:
    if output_format == "plaintext":
        return document.export_to_text(traverse_pictures=True)
    return document.export_to_markdown(traverse_pictures=True)


def extract_sync(
    file_path: str,
    converter: DocumentConverter,
    output_format: str = "markdown",
    fallback_converter: Callable[[], DocumentConverter] | None = None,
) -> dict[str, Any]:
    """Extract using synchronous single-file API.

    When ``fallback_converter`` is given and the first pass renders nothing, the document is
    converted once more with it (full-page OCR) before being reported empty: a scanned page whose
    image the default pass did not treat as OCR-worthy then still yields text. ~keep
    """
    start = time.perf_counter()
    result = converter.convert(file_path)
    content = _render(result.document, output_format)
    if not content.strip() and fallback_converter is not None:
        print(f"docling returned empty content for {file_path}; retrying with full-page OCR", file=sys.stderr)
        result = fallback_converter().convert(file_path)
        content = _render(result.document, output_format)
    duration_ms = (time.perf_counter() - start) * 1000.0

    metadata: dict[str, Any] = {"framework": "docling", "output_format": output_format}
    if not content.strip():
        # An empty render is otherwise indistinguishable from a conversion that never ran OCR;
        # record docling's own verdict so the failed row says why. ~keep
        metadata["status"] = result.status.name
        if result.errors:
            metadata["partial_errors"] = str(result.errors)
        print(
            f"docling returned empty content for {file_path}: status={result.status.name} errors={result.errors}",
            file=sys.stderr,
        )

    return {
        "content": content,
        "metadata": metadata,
        "_extraction_time_ms": duration_ms,
        "_peak_memory_bytes": _get_peak_memory_bytes(),
    }


def _build_batch_convert_options(ocr_enabled: bool, ocr_language: str | None) -> Any:
    """Build jobkit's ConvertDocumentsOptions for a batch run, mirroring the single-file OCR flag."""
    from docling.datamodel.base_models import OutputFormat
    from docling_jobkit.datamodel.convert import ConvertDocumentsOptions

    # ``to_formats`` drives jobkit's own writer, which we bypass (we render from the
    # DoclingDocument ourselves), so it only needs to be a valid default. ``do_ocr`` mirrors the
    # harness OCR flag; ``abort_on_error`` stays False so one bad document does not sink the batch.
    option_kwargs: dict[str, Any] = {
        "to_formats": [OutputFormat.MARKDOWN],
        "do_ocr": ocr_enabled,
        "abort_on_error": False,
    }
    if ocr_enabled:
        # jobkit defaults to the auto OCR preset, whose host-dependent engine selection is what
        # returned empty content on OCR cohorts; pin EasyOCR like the single-file converter. ~keep
        option_kwargs["ocr_preset"] = "easyocr"
        easyocr_langs = _tesseract_to_easyocr_langs(ocr_language)
        if easyocr_langs:
            # jobkit's ConvertDocumentsOptions forwards ocr_lang to the same EasyOCR engine
            # as the single-file path; only set it when the fixture pins a language.
            option_kwargs["ocr_lang"] = easyocr_langs
    return ConvertDocumentsOptions(**option_kwargs)


def _render_batch_result(result: Any, output_format: str) -> dict[str, Any]:
    """Render one jobkit conversion result into the harness's per-file output shape."""
    from docling.datamodel.base_models import ConversionStatus

    # PARTIAL_SUCCESS means docling converted the document but hit recoverable problems on
    # some pages; the DoclingDocument still carries real content. Rendering only SUCCESS
    # scored those documents as empty, which understated docling in batch mode while the
    # single-file path (``extract_sync``) renders them unconditionally. Render whenever a
    # document is present and carry the degraded status through as metadata. ~keep
    if result.document is not None and result.status in (
        ConversionStatus.SUCCESS,
        ConversionStatus.PARTIAL_SUCCESS,
    ):
        content = _render(result.document, output_format)
        metadata: dict[str, Any] = {"framework": "docling", "output_format": output_format}
        if result.status != ConversionStatus.SUCCESS:
            metadata["status"] = result.status.name
            if result.errors:
                metadata["partial_errors"] = str(result.errors)
        return {
            "content": content,
            "metadata": metadata,
            "_peak_memory_bytes": _get_peak_memory_bytes(),
        }

    error = str(result.errors) if result.errors else "Unknown error"
    return {
        "content": "",
        "error": error,
        "metadata": {
            "framework": "docling",
            "error": error,
            "status": result.status.name,
        },
        "_peak_memory_bytes": _get_peak_memory_bytes(),
    }


def _convert_batch(manager: Any, file_paths: list[str], options: Any, output_format: str) -> dict[str, Any]:
    """Convert and render one batch request with a retained converter manager.

    The timer spans only the conversion/render pass; manager construction and model loading are
    outside it in every mode, so a warm request reports the same work a cold batch does once the
    process is already initialized.
    """
    start = time.perf_counter()
    outputs: list[dict[str, Any]] = []
    # Consume the conversion stream lazily in a single pass: render each document as it arrives
    # (``convert_all`` under the hood preserves input order and count, so ``outputs`` stays 1:1
    # with ``file_paths``). ~keep
    for result in manager.convert_documents(sources=list(file_paths), options=options):
        outputs.append(_render_batch_result(result, output_format))

    total_duration_ms = (time.perf_counter() - start) * 1000.0
    return {
        "results": outputs,
        "total_ms": total_duration_ms,
        "per_file_ms": [None] * len(outputs),
    }


def extract_batch(
    file_paths: list[str], ocr_enabled: bool, output_format: str = "markdown", ocr_language: str | None = None
) -> dict[str, Any]:
    """Extract multiple files using docling-jobkit's in-process converter manager.

    docling-jobkit's ``DoclingConverterManager`` is the batch engine (it wraps docling's
    ``convert_all`` with jobkit's option handling and the docling-slim pipeline). It is driven
    in-process and single-process here: the harness times this whole subprocess as one cold batch,
    so jobkit's own multiprocessing is intentionally not used. Unlike a fixed-partition batch it
    accepts any number of eligible documents. Rendering is done locally (``_render``) so batch
    output matches the single-file path exactly. ``convert_all`` preserves input order and count,
    so ``results`` stays 1:1 with ``file_paths``.
    """
    from docling_jobkit.convert.manager import (
        DoclingConverterManager,
        DoclingConverterManagerConfig,
    )

    manager = DoclingConverterManager(config=DoclingConverterManagerConfig(options_cache_size=1))
    options = _build_batch_convert_options(ocr_enabled, ocr_language)
    payload = _convert_batch(manager, file_paths, options, output_format)
    payload["metadata"] = {
        "framework": "docling",
        "batch_api": "docling_jobkit.DoclingConverterManager.convert_documents",
        "reported_total_timing_scope": "jobkit_convert_documents_iteration_and_render",
        "benchmark_timing_scope": "cold_end_to_end_subprocess",
        "per_item_timing": "unavailable",
    }
    return payload


def _parse_request(line: str) -> dict[str, Any] | None:
    """Parse one request line: a JSON object, a JSON string path, or a plain file path."""
    stripped = line.strip()
    if not stripped:
        return None
    try:
        parsed = json.loads(stripped)
    except (json.JSONDecodeError, ValueError):
        return {"path": stripped}
    if isinstance(parsed, dict):
        return parsed
    if isinstance(parsed, str):
        return {"path": parsed}
    return None


def _echo_request_id(payload: dict[str, Any], request: dict[str, Any]) -> dict[str, Any]:
    """Stamp the reply with the harness request id so a stray stdout line can never be read as
    the answer to a different request.
    """
    request_id = request.get("_request_id")
    if request_id is not None:
        payload["_request_id"] = request_id
    return payload


def _protocol_stdout() -> Any:
    """Reserve the original stdout for protocol lines; library prints go to stderr instead."""
    protocol_out = sys.stdout
    sys.stdout = sys.stderr
    return protocol_out


def run_server(
    converter: DocumentConverter,
    output_format: str,
    fallback_converter: Callable[[], DocumentConverter] | None = None,
) -> None:
    """Persistent single-file server: read one request per stdin line, write one JSON line.

    Requests are ``{"path": ..., "format": ...}`` (a plain path line still works). Extraction runs
    directly on the retained converter: the harness owns the per-request timeout and kills the
    server on expiry, so forking here would add copy cost to the measured round trip without
    protecting anything the parent does not already protect.
    """
    protocol_out = _protocol_stdout()
    print("READY", file=protocol_out, flush=True)
    for line in sys.stdin:
        request = _parse_request(line)
        if not request:
            continue
        file_path = request.get("path") or ""
        if not file_path:
            continue
        request_format = request.get("format") or output_format
        try:
            result = extract_sync(file_path, converter, request_format, fallback_converter)
        except Exception as e:
            result = {"error": str(e), "_extraction_time_ms": 0}
        _echo_request_id(result, request)
        print(json.dumps(result), file=protocol_out, flush=True)


def _batch_error_payload(file_paths: list[str], message: str) -> dict[str, Any]:
    """Per-file error envelope so one failed warm request stays accountable for every input."""
    return {
        "results": [{"content": "", "error": message} for _ in file_paths],
        "total_ms": 0.0,
        "per_file_ms": [None] * len(file_paths),
        "metadata": {
            "framework": "docling",
            "benchmark_timing_scope": "warm_server_request",
            "error": message,
        },
    }


def run_server_batch(ocr_enabled: bool, output_format: str, ocr_language: str | None = None) -> None:
    """Persistent batch server reusing one DoclingConverterManager for the process lifetime.

    Requests are ``{"paths": [...], "ocr": bool, "format": "...", "ocr_language": "..."}`` and each
    answer is the same envelope ``extract_batch`` produces, so the harness parses both identically.
    Models load on the first request; the harness treats that request as a discarded warmup and
    records it as the separate cold-start metric. A request's own ``ocr_language`` overrides the
    CLI default.
    """
    from docling_jobkit.convert.manager import (
        DoclingConverterManager,
        DoclingConverterManagerConfig,
    )

    protocol_out = _protocol_stdout()
    manager = DoclingConverterManager(config=DoclingConverterManagerConfig(options_cache_size=1))
    print("READY", file=protocol_out, flush=True)
    for line in sys.stdin:
        request = _parse_request(line)
        if not request:
            continue
        file_paths = request.get("paths") or []
        if not file_paths:
            # A tagged request must still get a reply, so a direct client can tell invalid input
            # from a stalled conversion. ~keep
            if request.get("_request_id") is not None:
                payload = _batch_error_payload([], "batch request contained no paths")
                _echo_request_id(payload, request)
                print(json.dumps(payload), file=protocol_out, flush=True)
            continue
        request_format = request.get("format") or output_format
        try:
            options = _build_batch_convert_options(
                bool(request.get("ocr", ocr_enabled)),
                request.get("ocr_language") or ocr_language,
            )
            payload = _convert_batch(manager, file_paths, options, request_format)
            payload["metadata"] = {
                "framework": "docling",
                "batch_api": "docling_jobkit.DoclingConverterManager.convert_documents",
                "reported_total_timing_scope": "jobkit_convert_documents_iteration_and_render",
                "benchmark_timing_scope": "warm_server_request",
                "per_item_timing": "unavailable",
            }
        except Exception as e:
            payload = _batch_error_payload(file_paths, str(e))
        _echo_request_id(payload, request)
        print(json.dumps(payload), file=protocol_out, flush=True)


def _take_format_flag(args: list[str], output_format: str) -> tuple[list[str], str]:
    """Remove a two-token ``--format value`` pair and return the cleaned args plus its value."""
    cleaned: list[str] = []
    index = 0
    while index < len(args):
        if args[index] == "--format" and index + 1 < len(args):
            output_format = args[index + 1]
            index += 2
            continue
        cleaned.append(args[index])
        index += 1
    return cleaned, output_format


def _reject_unsupervised_timeout(mode: str, timeout: int | None) -> None:
    """A standalone server cannot enforce --timeout; fail loudly instead of ignoring it."""
    if mode not in ("server", "server-batch") or timeout is None:
        return
    print(
        f"{sys.argv[0]} {mode} is externally supervised and no longer enforces --timeout; "
        "enforce the deadline in the client (the benchmark harness kills an overdue server)",
        file=sys.stderr,
    )
    sys.exit(64)


def main() -> None:
    ocr_enabled = False
    output_format = "markdown"
    ocr_language = None
    timeout = None
    args = []
    for arg in sys.argv[1:]:
        if arg == "--ocr":
            ocr_enabled = True
        elif arg == "--no-ocr":
            ocr_enabled = False
        elif arg.startswith("--timeout="):
            timeout = int(arg.split("=", 1)[1])
        elif arg.startswith("--format="):
            output_format = arg.split("=", 1)[1]
        elif arg.startswith("--ocr-lang="):
            ocr_language = arg.split("=", 1)[1]
        elif arg == "--format":
            args.append(arg)
        else:
            args.append(arg)

    args, output_format = _take_format_flag(args, output_format)

    if output_format not in ("markdown", "plaintext"):
        print(f"Error: --format must be 'markdown' or 'plaintext'; got '{output_format}'", file=sys.stderr)
        sys.exit(64)

    if len(args) < 1:
        print(
            "Usage: docling_extract.py [--ocr|--no-ocr] [--timeout=SECS] [--format markdown|plaintext] <mode> <file_path> [additional_files...]",
            file=sys.stderr,
        )
        print("Modes: sync, batch, server, server-batch", file=sys.stderr)
        sys.exit(1)

    mode = args[0]
    file_paths = args[1:]
    _reject_unsupervised_timeout(mode, timeout)

    try:
        if mode == "server":
            converter = create_converter(ocr_enabled, ocr_language)
            run_server(converter, output_format, full_page_fallback(ocr_enabled, ocr_language))

        elif mode == "server-batch":
            run_server_batch(ocr_enabled, output_format, ocr_language)

        elif mode == "sync":
            if len(file_paths) != 1:
                print("Error: sync mode requires exactly one file", file=sys.stderr)
                sys.exit(1)
            converter = create_converter(ocr_enabled, ocr_language)
            payload = extract_sync(
                file_paths[0], converter, output_format, full_page_fallback(ocr_enabled, ocr_language)
            )
            print(json.dumps(payload), end="")

        elif mode == "batch":
            if len(file_paths) < 1:
                print("Error: batch mode requires at least one file", file=sys.stderr)
                sys.exit(1)

            # Batch uses docling-jobkit's converter manager, not the single-file DocumentConverter.
            payload = extract_batch(file_paths, ocr_enabled, output_format, ocr_language)
            print(json.dumps(payload), end="")

        else:
            print(f"Error: Unknown mode '{mode}'. Use sync, batch, server, or server-batch", file=sys.stderr)
            sys.exit(1)

    except Exception as e:
        print(f"Error extracting with Docling: {e}", file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()

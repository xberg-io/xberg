"""Conformance tests for the isolated Docling benchmark wrapper.

The batch path is driven by docling-jobkit's ``DoclingConverterManager``; the sync path still
uses docling's ``DocumentConverter``. These tests validate the wrapper's contract without
importing the real docling or docling-jobkit packages, so they run under a plain ``cargo test``.
"""

from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import sys
import types
import unittest
from pathlib import Path
from typing import ClassVar
from unittest import mock


def _load_wrapper() -> types.ModuleType:
    docling = types.ModuleType("docling")
    converter_module = types.ModuleType("docling.document_converter")
    converter_module.DocumentConverter = object
    script = Path(__file__).parents[1] / "scripts" / "docling_extract.py"
    spec = importlib.util.spec_from_file_location("docling_extract_under_test", script)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    with mock.patch.dict(
        sys.modules,
        {"docling": docling, "docling.document_converter": converter_module},
    ):
        spec.loader.exec_module(module)
    return module


class _Status:
    def __init__(self, name: str) -> None:
        self.name = name


# The wrapper compares by identity against ConversionStatus.SUCCESS / PARTIAL_SUCCESS.
_SUCCESS = _Status("SUCCESS")
_PARTIAL_SUCCESS = _Status("PARTIAL_SUCCESS")
_FAILURE = _Status("FAILURE")


class _Document:
    def __init__(self, path: str, events: list[str]) -> None:
        self.path = path
        self.events = events

    def export_to_markdown(self, *, traverse_pictures: bool) -> str:
        assert traverse_pictures is True
        self.events.append(f"render:{self.path}")
        return f"markdown:{self.path}"

    def export_to_text(self, *, traverse_pictures: bool) -> str:
        assert traverse_pictures is True
        self.events.append(f"render_text:{self.path}")
        return f"text:{self.path}"


class _Result:
    def __init__(self, path: str, events: list[str], *, success: bool, partial: bool = False) -> None:
        if partial:
            self.status = _PARTIAL_SUCCESS
        else:
            self.status = _SUCCESS if success else _FAILURE
        self.document = _Document(path, events)
        # A partially converted document still carries content, but docling also reports the
        # recoverable problems it hit.
        self.errors = [f"page-warning:{path}"] if partial else ([] if success else [f"failed:{path}"])


class _Manager:
    """Stand-in for docling-jobkit's ``DoclingConverterManager``."""

    last: _Manager | None = None
    created: ClassVar[int] = 0
    # Sources listed here yield PARTIAL_SUCCESS instead of the index-based default.
    partial_sources: ClassVar[set[str]] = set()

    def __init__(self, events: list[str], config: object) -> None:
        self.events = events
        self.config = config
        self.calls = 0
        self.sources: list[str] = []
        self.option_history: list[object] = []
        _Manager.last = self
        _Manager.created += 1

    def convert_documents(self, *, sources, options):
        self.calls += 1
        self.sources = list(sources)
        self.options = options
        self.option_history.append(options)

        def stream():
            self.events.append("convert_documents")
            for index, path in enumerate(self.sources):
                self.events.append(f"yield:{path}")
                if path in _Manager.partial_sources:
                    yield _Result(path, self.events, success=False, partial=True)
                else:
                    yield _Result(path, self.events, success=index == 0)

        return stream()


def _jobkit_modules(events: list[str]) -> dict[str, types.ModuleType]:
    """Build the fake docling / docling-jobkit module tree the batch path imports lazily."""
    base_models = types.ModuleType("docling.datamodel.base_models")
    base_models.ConversionStatus = types.SimpleNamespace(SUCCESS=_SUCCESS, PARTIAL_SUCCESS=_PARTIAL_SUCCESS)
    base_models.OutputFormat = types.SimpleNamespace(MARKDOWN="md", TEXT="text")

    manager_mod = types.ModuleType("docling_jobkit.convert.manager")
    manager_mod.DoclingConverterManager = lambda config: _Manager(events, config)
    manager_mod.DoclingConverterManagerConfig = types.SimpleNamespace

    convert_mod = types.ModuleType("docling_jobkit.datamodel.convert")
    convert_mod.ConvertDocumentsOptions = types.SimpleNamespace

    return {
        "docling.datamodel": types.ModuleType("docling.datamodel"),
        "docling.datamodel.base_models": base_models,
        "docling_jobkit": types.ModuleType("docling_jobkit"),
        "docling_jobkit.convert": types.ModuleType("docling_jobkit.convert"),
        "docling_jobkit.convert.manager": manager_mod,
        "docling_jobkit.datamodel": types.ModuleType("docling_jobkit.datamodel"),
        "docling_jobkit.datamodel.convert": convert_mod,
    }


class DoclingBatchConformanceTest(unittest.TestCase):
    """Validate the wrapper contract without importing the real packages."""

    def test_render_includes_text_nested_under_pictures(self) -> None:
        """Both serializers must retain text that Docling nests under picture items."""
        wrapper = _load_wrapper()
        document = mock.Mock()
        document.export_to_text.return_value = "plain"
        document.export_to_markdown.return_value = "markdown"

        assert wrapper._render(document, "plaintext") == "plain"
        assert wrapper._render(document, "markdown") == "markdown"

        document.export_to_text.assert_called_once_with(traverse_pictures=True)
        document.export_to_markdown.assert_called_once_with(traverse_pictures=True)

    def test_converter_configuration_fails_closed(self) -> None:
        """Reject a sync run when the requested OCR mode cannot be configured."""
        wrapper = _load_wrapper()
        error: RuntimeError | None = None

        try:
            wrapper.create_converter(ocr_enabled=True)
        except RuntimeError as caught:
            error = caught
        else:
            self.fail("converter configuration unexpectedly succeeded")

        assert error is not None
        assert str(error) == "failed to configure Docling with OCR explicitly enabled"
        assert isinstance(error.__cause__, ImportError)

    def test_empty_first_pass_retries_with_the_full_page_converter(self) -> None:
        """An empty render is retried once with the fallback converter before being reported."""
        wrapper = _load_wrapper()
        primary = mock.Mock()
        primary.convert.return_value = types.SimpleNamespace(
            document=mock.Mock(**{"export_to_markdown.return_value": " "})
        )
        retry = mock.Mock()
        retry.convert.return_value = types.SimpleNamespace(
            document=mock.Mock(**{"export_to_markdown.return_value": "scanned text"})
        )

        with mock.patch.object(wrapper, "_get_peak_memory_bytes", return_value=1):
            payload = wrapper.extract_sync("scan.pdf", primary, "markdown", lambda: retry)

        assert payload["content"] == "scanned text"
        retry.convert.assert_called_once_with("scan.pdf")

    def test_non_empty_first_pass_never_builds_the_fallback(self) -> None:
        """A successful first pass must not pay for the full-page retry."""
        wrapper = _load_wrapper()
        primary = mock.Mock()
        primary.convert.return_value = types.SimpleNamespace(
            document=mock.Mock(**{"export_to_markdown.return_value": "text"})
        )
        fallback = mock.Mock()

        with mock.patch.object(wrapper, "_get_peak_memory_bytes", return_value=1):
            wrapper.extract_sync("doc.pdf", primary, "markdown", fallback)

        fallback.assert_not_called()

    def test_still_empty_after_retry_reports_docling_status_and_errors(self) -> None:
        """The failed row keeps docling's own verdict when the retry is empty too."""
        wrapper = _load_wrapper()
        failed = types.SimpleNamespace(
            document=mock.Mock(**{"export_to_markdown.return_value": ""}),
            status=_FAILURE,
            errors=["ocr engine missing"],
        )
        primary = mock.Mock()
        primary.convert.return_value = failed
        retry = mock.Mock()
        retry.convert.return_value = failed

        with (
            mock.patch.object(wrapper, "_get_peak_memory_bytes", return_value=1),
            contextlib.redirect_stderr(io.StringIO()),
        ):
            payload = wrapper.extract_sync("scan.pdf", primary, "markdown", lambda: retry)

        assert payload["content"] == ""
        assert payload["metadata"]["status"] == "FAILURE"
        assert "ocr engine missing" in payload["metadata"]["partial_errors"]

    def test_batch_uses_jobkit_single_lazy_ordered_timed(self) -> None:
        """The jobkit stream is consumed once, in order, inside the timer."""
        wrapper = _load_wrapper()
        events: list[str] = []

        def perf_counter() -> float:
            events.append("clock")
            return 10.0 if events.count("clock") == 1 else 12.0

        with (
            mock.patch.dict(sys.modules, _jobkit_modules(events)),
            mock.patch.object(wrapper.time, "perf_counter", side_effect=perf_counter),
            mock.patch.object(wrapper, "_get_peak_memory_bytes", return_value=123),
        ):
            payload = wrapper.extract_batch(["first.pdf", "second.pdf"], ocr_enabled=False)

        manager = _Manager.last
        assert manager is not None
        assert manager.calls == 1
        assert manager.sources == ["first.pdf", "second.pdf"]
        assert manager.options.do_ocr is False
        assert manager.options.abort_on_error is False
        # Timed around a single lazy pass: clock, then the batch call, ..., clock.
        assert events[0:2] == ["clock", "convert_documents"]
        assert events[-1] == "clock"
        # Lazy and ordered: each result is rendered before the next is pulled.
        assert events.index("yield:first.pdf") < events.index("render:first.pdf")
        assert events.index("render:first.pdf") < events.index("yield:second.pdf")
        # Output contract, unchanged from the previous batch engine.
        assert len(payload["results"]) == 2
        assert payload["results"][0]["content"] == "markdown:first.pdf"
        assert payload["results"][1]["error"] == "['failed:second.pdf']"
        assert payload["total_ms"] == 2000.0
        assert payload["per_file_ms"] == [None, None]
        assert payload["metadata"]["batch_api"] == "docling_jobkit.DoclingConverterManager.convert_documents"
        assert payload["metadata"]["benchmark_timing_scope"] == "cold_end_to_end_subprocess"

    def test_batch_pins_easyocr_and_maps_ocr_languages(self) -> None:
        """The jobkit batch path must use EasyOCR, not Docling's host-dependent auto selection."""
        wrapper = _load_wrapper()
        events: list[str] = []

        with (
            mock.patch.dict(sys.modules, _jobkit_modules(events)),
            mock.patch.object(wrapper, "_get_peak_memory_bytes", return_value=1),
        ):
            wrapper.extract_batch(["scan.pdf"], ocr_enabled=True, ocr_language="chi_sim+eng")

        manager = _Manager.last
        assert manager is not None
        assert manager.options.do_ocr is True
        assert manager.options.ocr_preset == "easyocr"
        assert manager.options.ocr_lang == ["ch_sim", "en"]

    def test_batch_pinned_easyocr_keeps_its_default_languages_for_unmapped_chinese_tags(self) -> None:
        """An unmapped language leaves EasyOCR's default list alone, matching the single-file path."""
        wrapper = _load_wrapper()
        events: list[str] = []

        with (
            mock.patch.dict(sys.modules, _jobkit_modules(events)),
            mock.patch.object(wrapper, "_get_peak_memory_bytes", return_value=1),
        ):
            wrapper.extract_batch(["document.pdf"], ocr_enabled=True, ocr_language="deu")

        manager = _Manager.last
        assert manager is not None
        assert manager.options.ocr_preset == "easyocr"
        assert not hasattr(manager.options, "ocr_lang")

    def test_batch_plaintext_renders_export_to_text(self) -> None:
        """Plaintext output must render via ``export_to_text``, not markdown."""
        wrapper = _load_wrapper()
        events: list[str] = []

        with (
            mock.patch.dict(sys.modules, _jobkit_modules(events)),
            mock.patch.object(wrapper, "_get_peak_memory_bytes", return_value=1),
        ):
            payload = wrapper.extract_batch(["only.pdf"], ocr_enabled=False, output_format="plaintext")

        assert payload["results"][0]["content"] == "text:only.pdf"
        assert "render_text:only.pdf" in events

    def test_batch_renders_partial_success_content(self) -> None:
        """PARTIAL_SUCCESS documents must be rendered, not scored as empty.

        Docling reports PARTIAL_SUCCESS when a document converted but hit recoverable problems on
        some pages; the DoclingDocument still carries real content. Discarding it scored those
        documents as empty in batch mode while the single-file path rendered them normally, which
        understated docling. The degraded status is carried through as metadata instead.
        """
        wrapper = _load_wrapper()
        events: list[str] = []
        _Manager.partial_sources = {"partial.pdf"}
        try:
            with (
                mock.patch.dict(sys.modules, _jobkit_modules(events)),
                mock.patch.object(wrapper, "_get_peak_memory_bytes", return_value=7),
            ):
                payload = wrapper.extract_batch(["partial.pdf"], ocr_enabled=False)
        finally:
            _Manager.partial_sources = set()

        result = payload["results"][0]
        assert result["content"] == "markdown:partial.pdf"
        assert "error" not in result
        assert result["metadata"]["status"] == "PARTIAL_SUCCESS"
        assert result["metadata"]["partial_errors"] == "['page-warning:partial.pdf']"
        assert result["metadata"]["output_format"] == "markdown"

    def test_server_answers_requests_on_the_retained_converter(self) -> None:
        """Each request line is answered once, in order, on the one loaded converter."""
        wrapper = _load_wrapper()
        events: list[str] = []
        requests = io.StringIO(json.dumps({"path": "first.pdf", "format": "plaintext"}) + "\n" + "second.pdf\n")
        converter = mock.Mock()
        converter.convert.side_effect = lambda path: types.SimpleNamespace(document=_Document(path, events))
        out = io.StringIO()

        with (
            mock.patch.object(wrapper.sys, "stdin", requests),
            contextlib.redirect_stdout(out),
            mock.patch.object(wrapper, "_get_peak_memory_bytes", return_value=3),
        ):
            wrapper.run_server(converter, "markdown")

        lines = out.getvalue().splitlines()
        assert lines[0] == "READY"
        assert len(lines) == 3
        first = json.loads(lines[1])
        second = json.loads(lines[2])
        # A per-request format wins over the server default; a plain path uses the default.
        assert first["content"] == "text:first.pdf"
        assert first["metadata"]["output_format"] == "plaintext"
        assert second["content"] == "markdown:second.pdf"
        assert converter.convert.call_count == 2

    def test_server_echoes_the_request_id_and_keeps_library_prints_off_the_protocol(self) -> None:
        """A reply carries its request id, and a library print to stdout never reaches the
        protocol stream.
        """
        wrapper = _load_wrapper()
        events: list[str] = []

        def convert(path: str) -> types.SimpleNamespace:
            print("library noise on stdout", flush=True)
            return types.SimpleNamespace(document=_Document(path, events))

        requests = io.StringIO(json.dumps({"path": "first.pdf", "_request_id": 41}) + "\n")
        converter = mock.Mock()
        converter.convert.side_effect = convert
        out = io.StringIO()
        err = io.StringIO()

        with (
            mock.patch.object(wrapper.sys, "stdin", requests),
            contextlib.redirect_stdout(out),
            contextlib.redirect_stderr(err),
            mock.patch.object(wrapper, "_get_peak_memory_bytes", return_value=3),
        ):
            wrapper.run_server(converter, "markdown")

        lines = out.getvalue().splitlines()
        assert lines[0] == "READY"
        assert len(lines) == 2, f"only protocol lines belong on stdout: {lines!r}"
        reply = json.loads(lines[1])
        assert reply["_request_id"] == 41
        assert reply["content"] == "markdown:first.pdf"
        assert "library noise on stdout" in err.getvalue()

    def test_server_batch_echoes_each_request_id(self) -> None:
        """server-batch replies are matchable to their request even when replies are streamed."""
        wrapper = _load_wrapper()
        events: list[str] = []
        _Manager.created = 0
        requests = io.StringIO(
            "\n".join(
                [
                    json.dumps({"paths": ["a.pdf"], "format": "markdown", "_request_id": 11}),
                    json.dumps({"paths": ["b.pdf"], "format": "markdown", "_request_id": 12}),
                ]
            )
            + "\n"
        )
        out = io.StringIO()

        with (
            mock.patch.dict(sys.modules, _jobkit_modules(events)),
            mock.patch.object(wrapper.sys, "stdin", requests),
            contextlib.redirect_stdout(out),
            mock.patch.object(wrapper, "_get_peak_memory_bytes", return_value=1),
        ):
            wrapper.run_server_batch(False, "markdown")

        lines = out.getvalue().splitlines()
        assert [json.loads(line)["_request_id"] for line in lines[1:]] == [11, 12]

    def test_server_batch_reuses_one_manager_for_every_request(self) -> None:
        """server-batch constructs one manager and applies each request's own OCR settings."""
        wrapper = _load_wrapper()
        events: list[str] = []
        _Manager.created = 0
        requests = io.StringIO(
            "\n".join(
                [
                    json.dumps(
                        {
                            "paths": ["a.pdf", "b.pdf"],
                            "ocr": True,
                            "format": "markdown",
                            "ocr_language": "kor",
                        }
                    ),
                    json.dumps({"paths": ["c.pdf"], "format": "plaintext"}),
                ]
            )
            + "\n"
        )
        out = io.StringIO()

        with (
            mock.patch.dict(sys.modules, _jobkit_modules(events)),
            mock.patch.object(wrapper.sys, "stdin", requests),
            contextlib.redirect_stdout(out),
            mock.patch.object(wrapper, "_get_peak_memory_bytes", return_value=1),
        ):
            wrapper.run_server_batch(False, "markdown")

        lines = out.getvalue().splitlines()
        assert lines[0] == "READY"
        assert len(lines) == 3
        first = json.loads(lines[1])
        second = json.loads(lines[2])
        # One manager across both requests, two conversions.
        assert _Manager.created == 1
        manager = _Manager.last
        assert manager is not None
        assert manager.calls == 2
        assert manager.option_history[0].do_ocr is True
        assert manager.option_history[0].ocr_lang == ["ko"]
        assert manager.option_history[1].do_ocr is False
        assert first["results"][0]["content"] == "markdown:a.pdf"
        assert first["results"][1]["error"] == "['failed:b.pdf']"
        assert second["results"][0]["content"] == "text:c.pdf"
        assert first["metadata"]["benchmark_timing_scope"] == "warm_server_request"
        assert second["metadata"]["benchmark_timing_scope"] == "warm_server_request"


class DoclingServerProtocolTest(unittest.TestCase):
    """Warm-server protocol behavior for direct clients and the CLI."""

    def test_server_batch_replies_to_a_tagged_request_without_paths(self) -> None:
        """A tagged batch request with no paths gets an error reply, not silence."""
        wrapper = _load_wrapper()
        _Manager.created = 0
        requests = io.StringIO(json.dumps({"_request_id": 7, "paths": []}) + "\n")
        out = io.StringIO()

        with (
            mock.patch.dict(sys.modules, _jobkit_modules([])),
            mock.patch.object(wrapper.sys, "stdin", requests),
            contextlib.redirect_stdout(out),
        ):
            wrapper.run_server_batch(False, "markdown")

        lines = out.getvalue().splitlines()
        assert lines[0] == "READY"
        assert len(lines) == 2
        reply = json.loads(lines[1])
        assert reply["_request_id"] == 7
        assert reply["results"] == []
        assert "no paths" in reply["metadata"]["error"]

    def test_server_batch_uses_the_cli_ocr_language_as_default(self) -> None:
        """The CLI language applies when a request omits one; a request language wins."""
        wrapper = _load_wrapper()
        _Manager.created = 0
        requests = io.StringIO(
            "\n".join(
                [
                    json.dumps({"paths": ["a.pdf"], "ocr": True}),
                    json.dumps({"paths": ["b.pdf"], "ocr": True, "ocr_language": "jpn"}),
                ]
            )
            + "\n"
        )
        out = io.StringIO()

        with (
            mock.patch.dict(sys.modules, _jobkit_modules([])),
            mock.patch.object(wrapper.sys, "stdin", requests),
            contextlib.redirect_stdout(out),
            mock.patch.object(wrapper, "_get_peak_memory_bytes", return_value=1),
        ):
            wrapper.run_server_batch(False, "markdown", "kor")

        manager = _Manager.last
        assert manager is not None
        assert manager.option_history[0].ocr_lang == ["ko"]
        assert manager.option_history[1].ocr_lang == ["ja"]

    def test_server_modes_reject_the_unsupervised_timeout_flag(self) -> None:
        """A standalone server cannot enforce --timeout, so it must not silently ignore it."""
        wrapper = _load_wrapper()
        err = io.StringIO()

        with (
            mock.patch.object(wrapper.sys, "argv", ["docling_extract.py", "--timeout=1", "server"]),
            contextlib.redirect_stderr(err),
            self.assertRaises(SystemExit) as raised,
        ):
            wrapper.main()

        assert raised.exception.code == 64
        assert "externally supervised" in err.getvalue()


if __name__ == "__main__":
    unittest.main()

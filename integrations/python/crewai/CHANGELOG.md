# Changelog

All notable changes to crewai-xberg will be documented in this file.

## [Unreleased]

### Added

- Both extraction tools accept `ocr_mode` to select automatic OCR, force OCR, or disable OCR.

### Changed

- Python 3.11 is now the minimum supported version; Python 3.10 reached end of life.

## [0.1.0] — 2026-03-21

Initial release.

### Added

- `XbergExtractTool` — extract text content from 88+ document formats with configurable output format (plain, markdown, html)
- `XbergExtractMetadataTool` — extract document metadata (title, authors, dates, page count, format-specific details)

---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Read one OCR language table for every backend

## Context and Problem Statement

Each backend had its own language table, so one code was valid on one backend, read as English on another and an
error on a third. Which names does xberg accept?

## Considered Options

* A table for each backend, with fallbacks
* One table with ISO 639-3 codes as canonical names
* One table with Tesseract model names as canonical names

## Decision Outcome

Chosen option: "One table with Tesseract model names as canonical names", because existing configurations name
Tesseract models, and other spellings can be aliases of them.

* ISO 639 codes and English names are aliases.
* A name the table does not know is accepted for Tesseract only when the caller supplies the models.
* A backend that is not built in accepts every language of the table.

### Consequences

* Good, because a language a backend cannot read is a validation error instead of a silent read in another language.
* Good, because validation gives the same answer in every build.
* Bad, because a configuration that relied on a fallback language now fails.
* Bad, because a new language means a new table row.

### Confirmation

* The tests in `crates/xberg/src/ocr_language.rs`.

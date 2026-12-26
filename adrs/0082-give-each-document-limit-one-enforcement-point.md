---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Give each document limit one enforcement point

## Context and Problem Statement

`security_limits` was applied by each format on its own. Some formats did not apply `max_table_cells`, and several
ZIP-based readers used private size constants and cut an oversized part short. Where is each limit enforced, and
what does the caller get?

## Considered Options

* Keep a check in each extractor
* Make the document builder's table pushes fallible
* Check table cells on the finished document and read ZIP parts through one bounded package

## Decision Outcome

Chosen option: "Check table cells on the finished document and read ZIP parts through one bounded package", because
both sit on a path that the formats share. Fallible builder pushes were rejected: they do not bound allocation, a
parser can bypass them, and they break the builder's API.

* The registry counts the grid of every table in a built-in extractor's document against `max_table_cells`. A parser
  that sizes a grid from declared dimensions still charges before it allocates.
* An extractor that bounds its tables another way returns `false` from `enforces_table_cell_limit`: spreadsheets,
  AsciiDoc and shapefile bundles among them, which leave out what does not fit with a warning. PDF and image tables
  are not counted by the registry; ruled and tagged PDF tables are checked while they are converted, and one that
  does not fit is skipped with a warning.
* Spreadsheets skip a sheet that does not fit, AsciiDoc stops the table and a shapefile bundle stops listing rows,
  HWP skips a table that does not fit, RST and Org stop it at the limit, and email leaves out an attachment whose
  tables no longer fit, each with a warning. Other formats return a security error. CSV, XML and structured data still
  fall back to plain text unless `strict_parse` is set.
* ZIP-based packages read their parts through `extraction::package::Package`: `max_content_size` for a part and
  `max_archive_size` in total. An over-limit part is a security error, never a truncated buffer. A format ceiling
  applies only where it is tighter than the configured limit: EPUB members and iWork metadata keep a ceiling of
  16 MiB, and an iWork IWA part one of 64 MiB, before and after decompression.
* Spreadsheet workbooks and HWPX validate the archive and then let a third-party parser read the parts. KMZ,
  shapefile bundles and the archive extractor bound their own reads. The spreadsheet reader scans sheet and string
  parts against the limits first.

### Consequences

* Good, because a new format is held to the table limit unless it opts out.
* Good, because a document is not silently shortened by a private size cap.
* Bad, because inputs that used to succeed with truncated content now fail.
* Bad, because the finished-document check limits the result, not the parser's memory.
* Bad, because a part that only a third-party parser reads is not held to `max_content_size`, and extractors a
  caller registers are not checked.

### Confirmation

* The over-limit table tests in `crates/xberg/src/plugins/registry/extractor/tests.rs`, which also check which
  extractors opt out (`only_the_listed_extractors_opt_out_of_the_table_cell_limit`).
* `extracted_tables_follow_the_configured_limits_and_token` in `crates/xberg/src/pdf/native/table.rs`.
* The tests in `crates/xberg/src/extraction/package.rs` for the per-part limit, the total and the tighter ceiling.

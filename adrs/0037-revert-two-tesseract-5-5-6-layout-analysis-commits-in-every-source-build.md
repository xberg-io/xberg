---
status: proposed
date: 2026-12-24
decision-makers: ["Na'aman Hirschfeld"]
consulted: []
informed: []
---

# Revert two Tesseract 5.5.6 layout analysis commits in every source build

## Context and Problem Statement

Tesseract 5.5.6 reads some pages that 5.5.5 read correctly wrongly. Bisection
names upstream `846d5542` (numbers changed in a shaded table, a Japanese page
lost) and `e0734441` (dot-leader tables split into columns). Neither change has
a configuration parameter. How does xberg get the 5.5.6 fixes without them?

## Decision Drivers

* Do not lose or alter text that 5.5.5 read correctly.
* Keep the 5.5.6 crash, memory and run-time fixes.
* Every build of the upstream source reads the same page the same way.

## Considered Options

* Build 5.5.6 with one shared patch that reverts both commits.
* Build unmodified 5.5.6.
* Stay on 5.5.5.

## Decision Outcome

Chosen option: "Build 5.5.6 with one shared patch that reverts both commits",
because it keeps the fixes and drops the two regressions.

`crates/xberg-tesseract/patches/layout-regressions.diff` is applied by
`build.rs`, `build-ocr-linux.sh` (Docker and Linux CI) and
`ensure-tesseract-windows.ps1`, and each fails the build when it does not apply.

### Consequences

* Good, because the two regressions are gone from source builds.
* Bad, because the patch must be checked, and dropped or redone, on every
  Tesseract release.
* Bad, because the upstream fixes in the two commits are lost: faint text is
  again taken for an image, and leader partitions keep unset medians.
* Bad, because Homebrew and distribution packages stay unpatched, so those
  builds can read a page differently.

### Confirmation

Each build path fails when a hunk does not match. `source_patch_test.rs`,
`linux_ocr_stack.bats` and `TesseractProvisioning.Tests.ps1` cover the
failure.

## Pros and Cons of the Options

### Revert with a shared patch

* Good, because one file holds the change.
* Bad, because xberg ships a modified Tesseract.

### Build unmodified 5.5.6

* Good, because there is no patch to carry.
* Bad, because text that 5.5.5 read is lost or wrong.

### Stay on 5.5.5

* Good, because reading does not change.
* Bad, because the crash, memory and run-time fixes are missing.

## More Information

* [ADR 0036](0036-build-native-tesseract-with-c-exceptions-and-catch-them-at-the-c-abi.md)
  governs the exception handling of the same build.
* [MADR](https://adr.github.io/madr/)

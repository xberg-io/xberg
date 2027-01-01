---
status: proposed
date: 2027-01-01
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Allow CPU PaddleOCR detectors to skip ORT memory patterns

## Context and Problem Statement

The CPU PaddleOCR detector reads different tensor shapes as PDF page dimensions change. The
pinned #6090 trial with unchanged detector inputs and output reduced peak process RSS by
roughly one fifth when only the detector skipped ORT memory patterns. Lowering the detector's
size limit changes its inputs and needs separate recognition evidence.

## Considered Options

* Keep the existing process-wide ORT session options as the only controls.
* Disable memory patterns by default for PaddleOCR sessions.
* Add an opt-in deployment override for PaddleOCR detectors built with an explicitly selected CPU provider.

## Decision Outcome

Chosen option: "Add an opt-in deployment override for PaddleOCR detectors built with an explicitly selected CPU provider",
because deployments can apply the measured change to PaddleOCR's detector while keeping the global session policy,
detector resolution and default behavior.

`XBERG_PADDLE_DETECTOR_MEMORY_PATTERN=off` applies to the detector when CPU was explicitly selected
by the resolved provider configuration and ORT builds the engine. A process-wide opt-out still applies to
every covered ORT session. The engine pool distinguishes an effective detector override from the stock
session recipe. The classifier, recognizer, CPU arena and Tract engine retain their existing settings.

### Consequences

* Good, because the operator can opt into the measured memory reduction in both direct and automatic Paddle reads.
* Bad, because disabling the detector's memory planner can change latency and leaves other process allocations in place.

### Confirmation

The `detector_memory_pattern_override_separates_only_the_explicit_cpu_detector` unit test checks the
provider gate, separate engine key and per-model builder selection. Qualify the product on the pinned
31-page USGS report from #6090 using fresh Linux CPU processes and ORT 1.32.0. Compare stock and opt-out
at the same 4096 limit and require the same backend route, source raster hashes, resized detector geometry
and Plain hash. Require a real opt-out detector build and report peak RSS and elapsed time.

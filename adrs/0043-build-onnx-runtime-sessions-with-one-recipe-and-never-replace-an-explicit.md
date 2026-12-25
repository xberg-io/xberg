---
status: proposed
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
amends: ["0005"]
---

# Build ONNX Runtime sessions with one recipe and never replace an explicit provider

## Context and Problem Statement

ADR-0005 put the ONNX session recipe behind the inference seam, but other model families kept copies of it. Some
copies ignored `AccelerationConfig` or the process-wide memory options, and some retried on CPU after the caller had
named a provider. Which settings must every session take, and when may xberg replace a provider?

## Considered Options

* One recipe of shared helpers, with a session hook for the helper crates
* A builder for each model family

## Decision Outcome

Chosen option: "One recipe of shared helpers, with a session hook for the helper crates", because a copied recipe is
where an explicit provider or a memory option gets lost.

* A session xberg builds takes its execution providers from `apply_execution_providers` and applies the process-wide
  memory options. `ort_session::session_builder` assembles both for the inference seam, layout models and Whisper,
  which adds only all-graph optimization, prepacked weights and shared initializers. The retrieval builder assembles
  its own builder from the same helpers.
* PaddleOCR sessions are built by `xberg-paddle-ocr` with a hook: it registers providers only when acceleration is
  configured, and repeats the memory options.
* A named provider, from the configuration or `XBERG_ORT_EP`, is never replaced. A CPU retry, where one exists,
  applies only under `auto`. An unrecognised `XBERG_ORT_EP` is an error.
* Under `auto`, GLiNER registers no execution provider and runs on ONNX Runtime's default CPU provider, because it
  has no CPU retry for a graph that a platform GPU provider cannot compile. It also keeps the thread settings of
  `xberg-gliner`.
* Sceptre OCR builds its own sessions: it takes neither the memory options nor `XBERG_ORT_EP`.

### Consequences

* Good, because a named provider behaves the same in every family that takes one.
* Bad, because a host that relied on a silent CPU fallback now sees an error or a warning.
* Bad, because `auto` does not put GLiNER on a GPU: the caller has to name the provider.
* Bad, because the retrieval builder and PaddleOCR still assemble their own sessions, and PaddleOCR
  does not read `XBERG_ORT_EP` without an acceleration configuration.

### Confirmation

* `an_explicit_provider_that_cannot_build_is_not_retried_on_cpu` (TATR and SLANet) and
  `an_explicit_provider_this_build_lacks_fails_the_model_load` (GLiNER) assert that a named provider is not replaced.
* `only_a_named_provider_is_registered` asserts the GLiNER rule.
* `rg 'Session::builder' crates/xberg/src` shows, outside tests, only `ort_session.rs`, `onnx/mod.rs`,
  `fork_safety.rs` and `inference/ort_optimized/measure_sessions.rs`.

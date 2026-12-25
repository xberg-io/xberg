---
status: proposed
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# The embed API takes the role of its input

## Context and Problem Statement

Asymmetric retrieval presets expect queries and documents in different forms, such as a `query:` or `passage:`
prefix. The public embed functions sent text verbatim while extraction added the document prefix to chunks, so a caller
could silently build vectors that do not match. How does a caller say what a text is?

## Considered Options

* A role argument on the embed calls
* Separate query and document functions
* A prefix accessor the caller applies

## Decision Outcome

Chosen option: "A role argument on the embed calls", because a required argument cannot be forgotten, and the other two
options leave the verbatim call as the easy mistake.

* The dense and late-interaction calls take a required `EmbedRole`: `Query`, `Document` or `Raw`.
* A dense preset prepends its prefix for the role. Custom, hosted and plugin models receive the text unchanged.
* Extraction embeds chunks as `Document`. Semantic topic detection embeds its segments as `Raw`.

### Consequences

* Good, because extraction and direct callers send a preset the same model input for the same role.
* Bad, because every caller of these functions has to change once.
* Bad, because `embedding_query_prefix` is removed.

### Confirmation

The tests `each_role_gives_a_prefixed_preset_its_own_model_input` and
`should_hand_the_model_the_input_of_the_requested_role` in `embeddings/mod.rs`, `each_role_builds_its_own_model_input`
in `late_interaction/engine.rs`, and the signature checks in `tests/supported_paths.rs`.

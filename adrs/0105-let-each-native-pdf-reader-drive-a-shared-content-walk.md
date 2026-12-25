---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
amends: ["0047"]
---

# Let each native PDF reader drive a shared content walk

## Context and Problem Statement

ADR-0047 chose one driver that parses a content stream, owns the `q`/`Q` stack, Form recursion and the budgets, and
calls a `ContentVisitor` with `enter_form` and `leave_form` hooks and a shared `&GraphicsState`. The readers that move
to it parse in different modes, keep different state, stop for different reasons and resolve Forms in different ways.
What does the shared part hold?

## Considered Options

* Share the state stack and the set of open Forms, and leave the loop with each reader
* The driver of ADR-0047, which owns parsing, Form recursion and budgets

## Decision Outcome

Chosen option: "Share the state stack and the set of open Forms, and leave the loop with each reader", because it
removes the duplicated save, restore and nesting rules without forcing one parse mode, state type or budget on readers
whose output must not change.

`crates/xberg-native-pdf/src/content/walk.rs` has this shape:

```rust
pub(crate) trait ContentVisitor {
    type State: Clone;
    const UNMATCHED_RESTORE: UnmatchedRestore; // Ignore or Stop

    fn operator(&mut self, state: &mut Self::State, depth: usize, operator: Operator) -> bool;
}
```

* A reader parses its stream and passes each operator to `ContentWalk::step`, which applies `q` and `Q` and then calls
  the visitor. `false` stops the walk.
* There are no Form hooks. A reader that follows Forms asks `OpenForms::entry` whether it may `Enter`, or the Form is
  already `Open` or `TooDeep`.
* A reader keeps its parse mode, its budgets and its state type.

This replaces the visitor shape of ADR-0047 and its statement that the driver owns Form recursion and the operator and
interrupt budgets. Its aim that walkers share one stack rule, and the order in which they move, stand.

### Consequences

* Good, because `q`/`Q` handling is written once for the readers that use the walk.
* Bad, because a new reader has to bring its own budgets and can leave one out.
* Bad, because Form recursion is still written in each reader that follows Forms.

### Confirmation

* `crates/xberg-native-pdf/src/content/walk_tests.rs`.
* `rg 'ContentVisitor for' crates/xberg-native-pdf/src` lists the readers that have moved.

## Pros and Cons of the Options

### Share the state stack and the set of open Forms

* Good, because each reader moves in a small step with unchanged output.
* Bad, because budgets and recursion can still differ between readers.

### The driver of ADR-0047

* Good, because a reader could not omit or redefine a limit.
* Bad, because one loop would have to serve cheap scans and every reader's stopping rules.

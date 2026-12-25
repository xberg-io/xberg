//! `xberg-paddle-ocr` and `xberg-gliner` each carry their own copy of the fork guard.

/// The sibling crate is only present in the workspace, never in a published package, and
/// `tests/` is not part of one either.
#[test]
fn the_two_fork_safety_copies_are_identical() {
    assert_eq!(
        include_str!("../src/fork_safety.rs"),
        include_str!("../../xberg-gliner/src/fork_safety.rs"),
    );
}

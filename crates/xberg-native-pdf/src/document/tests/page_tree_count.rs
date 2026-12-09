//! The page count of a tree whose `/Count` disagrees with the leaves it holds (#3969).

use super::page_tree_recovery::{every_page_once, tree_with_orphans};

/// #3969 review: a root with as many kids as its `/Count` is not a flat tree when a kid is a
/// `Pages` node, so the leaves it holds are counted instead of the root's `/Count 1`.
#[test]
fn root_with_one_pages_kid_per_declared_page_counts_every_leaf() {
    let doc = tree_with_orphans(
        "<< /Type /Pages /Kids [10 0 R] /Count 1 >>",
        Some("<< /Type /Pages /Parent 2 0 R /Kids [3 0 R 5 0 R 6 0 R] /Count 3 >>"),
        0,
    );
    assert_eq!(every_page_once(&doc), [3, 5, 6]);
}

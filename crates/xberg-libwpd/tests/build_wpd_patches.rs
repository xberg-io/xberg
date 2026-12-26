#[path = "../build_wpd_patches.rs"]
mod build_wpd_patches;

use build_wpd_patches::{DETECTION_PATCHES, NESTING_PATCHES, apply_source_patch, patch_wpx_table_header};

#[test]
fn should_add_cstddef_before_vector_include() {
    let source = "#ifndef _WPXTABLE_H\n#define _WPXTABLE_H\n\n#include <vector>\n";

    let patched = patch_wpx_table_header(source).expect("patch WPXTable header");

    assert_eq!(
        patched,
        "#ifndef _WPXTABLE_H\n#define _WPXTABLE_H\n\n#include <cstddef>\n#include <vector>\n"
    );
}

#[test]
fn should_leave_patched_header_unchanged() {
    let source = "#include <cstddef>\n#include <vector>\n";

    assert_eq!(
        patch_wpx_table_header(source).expect("accept patched WPXTable header"),
        source
    );
}

#[test]
fn should_reject_header_without_vector_anchor() {
    let error = patch_wpx_table_header("#include <string>\n").expect_err("missing anchor must fail closed");

    assert_eq!(error, "WPXTable.h is missing its vector include anchor");
}

#[test]
fn should_apply_each_source_patch_to_its_anchor() {
    for patch in DETECTION_PATCHES.iter().chain(NESTING_PATCHES) {
        let source = format!("before\n{}after\n", patch.anchor);

        let patched = apply_source_patch(&source, patch).expect("anchor present once");

        assert_eq!(
            patched,
            format!("before\n{}after\n", patch.replacement),
            "{}",
            patch.file
        );
    }
}

#[test]
fn should_reject_a_source_without_exactly_one_anchor() {
    for patch in DETECTION_PATCHES.iter().chain(NESTING_PATCHES) {
        let twice = patch.anchor.repeat(2);
        for source in ["", twice.as_str()] {
            let error = apply_source_patch(source, patch).expect_err("must fail closed");
            assert!(error.starts_with(patch.file), "{error}");
        }
    }
}

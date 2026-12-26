//! The quick start of the Rust README compiles with the features the README names.
//!
//! `support/readme_quick_start.rs.in` is compiled here and compared with `templates/readme/rust.md`, the source of
//! `crates/xberg/README.md`. Its extension keeps rustfmt from reordering it away from the template.
#![cfg(all(feature = "pdf", feature = "tokio-runtime"))]

#[allow(dead_code, clippy::print_stdout)]
mod quick_start {
    include!("support/readme_quick_start.rs.in");
}

const COMPILED_QUICK_START: &str = include_str!("support/readme_quick_start.rs.in");
const TEMPLATE: &str = include_str!("../../../templates/readme/rust.md");

/// The first `language` code block under the `## heading` of the template.
fn template_block(heading: &str, language: &str) -> String {
    let template = TEMPLATE.replace("\r\n", "\n");
    let (_, section) = template
        .split_once(&format!("\n## {heading}\n"))
        .unwrap_or_else(|| panic!("the template has no `## {heading}` section"));
    let section = section.split("\n## ").next().unwrap_or(section);
    let (_, block) = section
        .split_once(&format!("\n```{language}\n"))
        .unwrap_or_else(|| panic!("`## {heading}` has no {language} block"));
    let (code, _) = block.split_once("\n```\n").expect("the code block is closed");
    format!("{code}\n")
}

#[test]
fn readme_quick_start_is_the_compiled_code() {
    assert_eq!(
        template_block("Quick Start", "rust"),
        COMPILED_QUICK_START.replace("\r\n", "\n")
    );
}

#[test]
fn readme_installation_names_the_features_the_quick_start_is_compiled_with() {
    assert_eq!(
        template_block("Installation", "toml"),
        concat!(
            "[dependencies]\n",
            "xberg = { version = \"{{ version }}\", features = [\"pdf\"] }\n",
            "tokio = { version = \"1\", features = [\"rt\", \"macros\"] }\n",
        )
    );
}

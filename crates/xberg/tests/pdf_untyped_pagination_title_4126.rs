//! The IRS Publication 15-T Wage Bracket pages tag the title that names their table, and the payroll period
//! under it, `/Artifact << /Type /Pagination >>` with no subtype, in the top band of the page. The title is the
//! only line that says which tables the page holds, so it is body text; the page footer in the bottom band is
//! still dropped (xberg-io/xberg#4126).

#![cfg(feature = "pdf")]

mod helpers;

use helpers::{extract_uri_document_blocking, get_test_documents_dir};
use xberg::{ExtractionConfig, OutputFormat};

const TITLE: &str = "2025 Wage Bracket Method Tables for Manual Payroll Systems With Forms W-4 From 2019 or Earlier";
const FOOTER: &str = "Publication 15-T (2025)";

#[allow(clippy::print_stderr)]
fn page_markdown(stem: &str) -> Option<String> {
    let page = get_test_documents_dir().join(format!("pdf/regression_pages/{stem}.pdf"));
    if !page.exists() {
        assert!(
            std::env::var_os("CI").is_none(),
            "{page:?} is missing; fetch it with: python3 test_documents/scripts/fetch_corpus.py --include 'pdf/**'"
        );
        eprintln!("skipping {stem}: {page:?} is not fetched");
        return None;
    }
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    let document = extract_uri_document_blocking(&page, Some("application/pdf"), &config)
        .unwrap_or_else(|e| panic!("extract {stem}: {e}"));
    Some(document.content)
}

fn assert_title_kept_and_footer_dropped(stem: &str, period: &str, last_row: &str) {
    let Some(content) = page_markdown(stem) else {
        return;
    };
    assert_eq!(
        content.matches(TITLE).count(),
        1,
        "{stem}: the table title once: {content}"
    );
    assert!(
        content.contains(period),
        "{stem}: the payroll period {period:?}: {content}"
    );
    assert!(
        content.contains(last_row),
        "{stem}: control: the table rows are read: {content}"
    );
    assert!(
        !content.contains(FOOTER),
        "{stem}: the page footer is dropped: {content}"
    );
}

#[test]
fn wage_bracket_table_title_tagged_untyped_pagination_is_kept_on_p32() {
    assert_title_kept_and_footer_dropped("irs-p15t--2025-p32", "WEEKLY Payroll Period", "| $1,540 | $1,555 |");
}

#[test]
fn wage_bracket_table_title_tagged_untyped_pagination_is_kept_on_p44() {
    assert_title_kept_and_footer_dropped(
        "irs-p15t--2025-p44",
        "SEMIMONTHLY Payroll Period",
        "| $3,190 | $3,230 |",
    );
}

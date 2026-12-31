use std::path::PathBuf;

use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::structure::spatial_table_detector::TableDetectionConfig;
use xberg_native_pdf::structure::table_extractor::Table;

use super::bordered_table_config;

fn report_native_candidates(case: &str, tier: &str, tables: &[Table], has_ownership: bool) {
    let rows = tables.iter().flat_map(|table| &table.rows);
    let is_inner_count = |text: &str| text.parse::<u32>().is_ok_and(|value| (101..=110).contains(&value));
    let mut outer_intro = 0;
    let mut outer_nested_tokens = 0;
    let mut inner_headers = 0;
    let mut inner_number_cells = 0;
    let mut inner_terminal_row = 0;
    for row in rows {
        if row
            .cells
            .first()
            .is_some_and(|cell| cell.text.trim() == "Valid answers")
        {
            for cell in &row.cells {
                outer_intro += usize::from(cell.text.contains("100 answers for each age group"));
                outer_nested_tokens += cell.text.split_whitespace().filter(|text| is_inner_count(text)).count();
            }
        }
        let cells = row.cells.iter().map(|cell| cell.text.trim());
        inner_headers += usize::from(cells.clone().eq(["Age", "Men", "Women"]));
        inner_terminal_row += usize::from(cells.clone().eq(["60-", "109", "110"]));
        inner_number_cells += cells.filter(|text| is_inner_count(text)).count();
    }
    let shapes: Vec<_> = tables.iter().map(|table| (table.rows.len(), table.col_count)).collect();
    println!(
        "case={case} tier={tier} shapes={shapes:?} outer_intro={outer_intro} \
         outer_nested_tokens={outer_nested_tokens} inner_headers={inner_headers} \
         inner_number_cells={inner_number_cells} inner_terminal_row={inner_terminal_row} ownership={}",
        usize::from(has_ownership)
    );
}

#[test]
#[ignore = "requires the two hash-checked public synthetic PDFs from issue #6030"]
fn reports_native_candidates_before_xberg_conversion_for_nested_table_spacing() {
    let directory = PathBuf::from(std::env::var_os("XBERG_6030_PUBLIC_DIR").expect("set public synthetic fixture dir"));
    let strict = TableDetectionConfig::strict();
    let bordered = bordered_table_config();
    for case in ["near", "far"] {
        let bytes = std::fs::read(directory.join(format!("{case}.pdf"))).expect("read synthetic PDF");
        let document = PdfDocument::from_bytes(bytes).expect("open synthetic PDF");
        assert_eq!(document.page_count().expect("count synthetic pages"), 1);
        let (paths, tiers) = document
            .extract_tables_with_wide_source_recovery_and_paths(0, [&strict, &bordered])
            .expect("detect native table candidates");
        assert!(!paths.is_empty(), "expected painted rules");
        for (tier, (tables, ownership)) in ["strict", "bordered"].into_iter().zip(tiers) {
            report_native_candidates(case, tier, &tables, ownership.is_some());
        }
    }
}

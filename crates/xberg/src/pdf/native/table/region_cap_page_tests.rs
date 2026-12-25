use super::*;

/// A one-page PDF of `content` on a page 1600 units high, so that a page can hold many bands.
fn tall_page_pdf(content: &str) -> Vec<u8> {
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    let objects = [
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_string(),
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_string(),
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 1600] /Contents 4 0 R \
         /Resources << /Font << /Helvetica 5 0 R >> >> >>\nendobj\n"
            .to_string(),
        format!(
            "4 0 obj\n<< /Length {} >>\nstream\n{content}\nendstream\nendobj\n",
            content.len()
        ),
        "5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>\nendobj\n"
            .to_string(),
    ];
    for object in &objects {
        offsets.push(pdf.len());
        pdf.extend_from_slice(object.as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

fn text_at(content: &mut String, x: u32, y: u32, text: &str) {
    content.push_str(&format!("1 0 0 1 {x} {y} Tm ({text}) Tj\n"));
}

/// Three rows of a label and two values at `x`, the top row at `top`.
fn labelled_block(content: &mut String, x: u32, top: u32, tag: &str) {
    for row in 0..3u32 {
        let y = top - row * 14;
        text_at(content, x, y, &format!("{tag}{row}"));
        text_at(content, x + 60, y, &format!("{}.5", 10 + row));
        text_at(content, x + 120, y, &format!("{}.25", 20 + row));
    }
}

/// A band of two side by side blocks that a corridor splits in two, then `MAX_REGIONS_PER_PAGE`
/// single-block bands below it.
fn page_with_a_split_pair_above_a_full_cap() -> Vec<u8> {
    let mut content = String::from("BT /Helvetica 10 Tf\n");
    labelled_block(&mut content, 40, 1560, "Left");
    labelled_block(&mut content, 340, 1560, "Right");
    for index in 0..MAX_REGIONS_PER_PAGE as u32 {
        labelled_block(&mut content, 40, 1480 - index * 70, &format!("Band{index:02}x"));
    }
    content.push_str("ET\n");
    tall_page_pdf(&content)
}

fn all_cells(tables: &[Table]) -> Vec<String> {
    tables
        .iter()
        .flat_map(|table| table.cells.iter().flatten().cloned())
        .collect()
}

#[test]
fn the_page_loop_counts_a_split_pair_as_one_band_under_the_region_cap() {
    let bytes = page_with_a_split_pair_above_a_full_cap();
    let mut doc = NativeDocument::open_bytes(&bytes).expect("open the tall page");

    let extraction = extract_tables_heuristic(
        &mut doc,
        false,
        &HashSet::new(),
        Default::default(),
        &mut TablePagePaths::default(),
        None,
    )
    .expect("heuristic extraction");

    let cells = all_cells(&extraction.tables);
    let has = |needle: &str| cells.iter().any(|cell| cell.contains(needle));
    assert!(
        has("Left0") && has("Right0"),
        "both halves of the pair are tables, got {cells:?}"
    );
    let last_kept = MAX_REGIONS_PER_PAGE - 2;
    assert!(
        has(&format!("Band{last_kept:02}x0")),
        "the pair is one band, so one more band than a plain truncation keeps survives, got {cells:?}"
    );
    assert!(
        !has(&format!("Band{:02}x0", last_kept + 1)),
        "the cap still drops the bands past it, got {cells:?}"
    );
}

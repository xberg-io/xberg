const PAGE_WIDTH: i32 = 842;
const PAGE_HEIGHT: i32 = 595;
const COPY_OFFSET: i32 = 410;
const FIRST_BODY_Y: i32 = 440;
const LEFT_EDGE: i32 = 40;
const COLUMN_OFFSETS: [i32; 3] = [0, 130, 260];
pub(crate) const HEADER_CELLS: [[&str; 3]; 3] = [
    ["Taxable", "income", "bracket"],
    ["Unmarried filers", "with one or", "more children"],
    ["Joint filers", "with children", "in the home"],
];
pub(crate) const CAPTION: &str = "Eligible households are";
const TAG: &str = "/Artifact << /Type /Pagination >> BDC";

struct Cell {
    x: i32,
    y: i32,
    text: String,
    tagged: bool,
}

/// One copy of the table: the caption over two columns, the three stacked header cells written
/// column by column, then the rows written row by row.
fn copy(left: i32, rows: &[[&str; 3]], tag_header: bool) -> Vec<Cell> {
    let cell = |x: i32, y: i32, text: &str, tagged: bool| Cell {
        x,
        y,
        text: text.to_string(),
        tagged,
    };
    let mut cells = vec![cell(left + COLUMN_OFFSETS[1], 520, CAPTION, tag_header)];
    for (column, texts) in HEADER_CELLS.iter().enumerate() {
        for (line, text) in texts.iter().enumerate() {
            cells.push(cell(
                left + COLUMN_OFFSETS[column],
                500 - 14 * line as i32,
                text,
                tag_header,
            ));
        }
    }
    for (row, values) in rows.iter().enumerate() {
        for (column, value) in values.iter().enumerate() {
            cells.push(cell(
                left + COLUMN_OFFSETS[column],
                FIRST_BODY_Y - 18 * row as i32,
                value,
                false,
            ));
        }
    }
    cells
}

#[derive(Clone, Copy)]
pub(crate) enum Emission {
    Copies,
    Rows,
    SharedHeadings,
    LateFragment,
}

fn page_content(tag_header: bool, emission: Emission) -> String {
    let left_rows = [
        ["1,000", "210", "340"],
        ["1,050", "205", "335"],
        ["1,100", "200", "330"],
    ];
    let right_rows = [
        ["8,000", "880", "990"],
        ["8,050", "875", "985"],
        ["8,100", "870", "980"],
    ];
    let mut cells = copy(LEFT_EDGE, &left_rows, tag_header);
    cells.extend(copy(LEFT_EDGE + COPY_OFFSET, &right_rows, tag_header));
    match emission {
        Emission::Copies | Emission::LateFragment => {}
        Emission::Rows => cells.sort_by_key(|cell| (std::cmp::Reverse(cell.y), cell.x)),
        Emission::SharedHeadings => cells.sort_by_key(|cell| cell.y <= FIRST_BODY_Y),
    }
    let mut content = String::new();
    for cell in &cells {
        let text = if matches!(emission, Emission::LateFragment) && cell.text == "340" {
            "3"
        } else {
            &cell.text
        };
        let show = format!("BT /F1 11 Tf 1 0 0 1 {} {} Tm ({text}) Tj ET\n", cell.x, cell.y);
        if cell.tagged {
            content.push_str(&format!("{TAG}\n{show}EMC\n"));
        } else {
            content.push_str(&show);
        }
    }
    if matches!(emission, Emission::LateFragment) {
        // Helvetica digits advance 556 units at 11 pt. Draw this cell's suffix at the
        // original pen position, after both geometrically identical copies are painted. ~keep
        let x = f64::from(LEFT_EDGE + COLUMN_OFFSETS[2]) + 6.116;
        content.push_str(&format!("BT /F1 11 Tf 1 0 0 1 {x} {FIRST_BODY_Y} Tm (40) Tj ET\n"));
    }
    content
}

pub(crate) fn pdf(pages: &[(bool, Emission)]) -> Vec<u8> {
    let children = (0..pages.len())
        .map(|index| format!("{} 0 R", 4 + 2 * index))
        .collect::<Vec<_>>()
        .join(" ");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [{children}] /Count {} >>", pages.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    for (index, &(tag_header, emission)) in pages.iter().enumerate() {
        let stream = 5 + 2 * index;
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE_WIDTH} {PAGE_HEIGHT}] /Contents {stream} 0 R \
             /Resources << /Font << /F1 3 0 R >> >> >>"
        ));
        let content = page_content(tag_header, emission);
        objects.push(format!("<< /Length {} >>\nstream\n{content}endstream", content.len()));
    }
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let xref = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for offset in offsets {
        out.push_str(&format!("{offset:010} 00000 n \n"));
    }
    out.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    out.into_bytes()
}

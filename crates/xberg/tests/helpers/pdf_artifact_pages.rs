//! Pages of `/Artifact` tagged lines, built from scratch, and the line numbered transcript page made of them.

use super::extract_bytes_document_blocking;
use xberg::{ContentFilterConfig, ExtractionConfig, OutputFormat};

pub const LAYOUT: &str = "/Type /Layout";

/// The settings of the content filter: `(include_headers, include_footers)`.
pub const OFF: (bool, bool) = (false, false);
pub const HEADERS_ONLY: (bool, bool) = (true, false);
pub const FOOTERS_ONLY: (bool, bool) = (false, true);
pub const BOTH: (bool, bool) = (true, true);
pub const MODES: [(bool, bool); 4] = [OFF, HEADERS_ONLY, FOOTERS_ONLY, BOTH];

/// One text line of a page, tagged as an artifact when `tag` is set.
pub struct Line {
    pub tag: Option<&'static str>,
    pub x: i32,
    pub y: i32,
    pub text: String,
    /// A graphics or text state set for this line alone, such as `3 Tr` or `1 g`.
    pub state: &'static str,
}

pub struct Page {
    pub media_box: [i32; 4],
    pub crop_box: Option<[i32; 4]>,
    pub rotate: i32,
    pub pad_bytes: usize,
    pub wrap_cm: bool,
    /// Drawing before the first line.
    pub drawing: String,
    pub lines: Vec<Line>,
}

impl Page {
    pub fn new(lines: Vec<Line>) -> Self {
        Self {
            media_box: [0, 0, 612, 792],
            crop_box: None,
            rotate: 0,
            pad_bytes: 0,
            wrap_cm: false,
            drawing: String::new(),
            lines,
        }
    }

    pub fn content(&self) -> String {
        let mut content = String::new();
        while content.len() < self.pad_bytes {
            content.push_str("q Q\n");
        }
        content.push_str(&self.drawing);
        for line in &self.lines {
            // On a turned page the text is drawn turned back, so it reads upright on the display.
            let place = match self.rotate {
                90 => format!("0 1 -1 0 {} {} Tm", line.x, line.y),
                270 => format!("0 -1 1 0 {} {} Tm", line.x, line.y),
                180 => format!("-1 0 0 -1 {} {} Tm", line.x, line.y),
                _ => format!("1 0 0 1 {} {} Tm", line.x, line.y),
            };
            let show = format!("q {} BT /F1 10 Tf {place} ({}) Tj ET Q\n", line.state, line.text);
            match line.tag {
                // The shape of a `cm` that wraps before the marked-content operator.
                Some(tag) if self.wrap_cm => {
                    content.push_str(&format!("1 0 0 1 0 0 cm /Artifact << {tag} >> BDC\n{show}EMC\n"));
                }
                Some(tag) => content.push_str(&format!("/Artifact << {tag} >> BDC\n{show}EMC\n")),
                None => content.push_str(&show),
            }
        }
        content
    }
}

pub fn pdf(pages: &[Page]) -> Vec<u8> {
    let kids: Vec<String> = (0..pages.len()).map(|index| format!("{} 0 R", 4 + 2 * index)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    for (index, page) in pages.iter().enumerate() {
        let [x0, y0, x1, y1] = page.media_box;
        let crop = page
            .crop_box
            .map_or(String::new(), |[a, b, c, d]| format!("/CropBox [{a} {b} {c} {d}] "));
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [{x0} {y0} {x1} {y1}] {crop}/Rotate {} /Contents {} 0 R \
             /Resources << /Font << /F1 3 0 R >> >> >>",
            page.rotate,
            5 + 2 * index
        ));
        let content = page.content();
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

pub fn extract(pdf: &[u8], (include_headers, include_footers): (bool, bool)) -> String {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Markdown,
        content_filter: Some(ContentFilterConfig {
            include_headers,
            include_footers,
            ..Default::default()
        }),
        ..Default::default()
    };
    extract_bytes_document_blocking(pdf, "application/pdf", &config)
        .unwrap()
        .content
}

/// The displayed distance between two numbered lines of a transcript page.
pub const TRANSCRIPT_STEP: i32 = 26;
/// The width of a Helvetica digit at 10 points, in hundredths of a point.
pub const DIGIT_WIDTH: i32 = 556;

/// The numbers that stand alone as a word, in the order of the output.
pub fn numbers(content: &str) -> Vec<u32> {
    content
        .split_whitespace()
        .filter_map(|word| word.parse().ok())
        .collect()
}

/// A page of layout numbers set flush right, each a display row and a text, beside untagged testimony.
pub fn numbered_page(numbers: &[(i32, String)]) -> Page {
    let media_box = [0, 0, 612, 792];
    let mut lines = Vec::new();
    for (row, number) in numbers {
        let col = 90 - number.trim_end().len() as i32 * DIGIT_WIDTH / 100;
        lines.push(cell_at(media_box, 0, Some(LAYOUT), *row, col, number));
        let words = "the witness tells how the cider press turns";
        lines.push(cell_at(media_box, 0, None, *row, 120, words));
    }
    Page::new(lines)
}

/// `values` from the display row `first`, one step apart.
pub fn stepped(first: i32, step: i32, values: impl IntoIterator<Item = u32>) -> Vec<(i32, String)> {
    values
        .into_iter()
        .enumerate()
        .map(|(n, value)| (first + step * n as i32, value.to_string()))
        .collect()
}

/// A line `rows` points below the displayed top edge of the visible box, on a page turned by `rotate`
/// degrees. The text is drawn turned back, so it reads upright on the display, and it is 10 points high.
pub fn line_at(visible: [i32; 4], rotate: i32, tag: Option<&'static str>, rows: i32, text: &str) -> Line {
    let [x0, y0, x1, y1] = visible;
    let (x, y) = match rotate {
        90 => (x0 + rows + 10, y0 + 100),
        180 => (x1 - 72, y0 + rows + 10),
        270 => (x1 - rows - 10, y1 - 100),
        _ => (x0 + 72, y1 - rows - 10),
    };
    Line {
        tag,
        x,
        y,
        text: text.to_string(),
        state: "",
    }
}

/// A line `rows` points below the displayed top and `col` points right of the displayed left edge.
pub fn cell_at(visible: [i32; 4], rotate: i32, tag: Option<&'static str>, rows: i32, col: i32, text: &str) -> Line {
    let [x0, y0, x1, y1] = visible;
    let mut cell = line_at(visible, rotate, tag, rows, text);
    match rotate {
        90 => cell.y = y0 + col,
        270 => cell.y = y1 - col,
        180 => cell.x = x1 - col,
        _ => cell.x = x0 + col,
    }
    cell
}

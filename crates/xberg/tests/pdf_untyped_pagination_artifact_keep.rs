#![cfg(feature = "pdf")]

//! A line tagged `/Artifact << /Type /Pagination >>` with no subtype names no region, so its position
//! decides. In the top or bottom band of the page it is pagination: it is dropped with both content filter
//! settings off and kept when `include_headers` or `include_footers` is on. In the page body, such as a
//! column header, it is ordinary text in every mode. A `/Type /Layout` tag follows the same rule, except that
//! a run with no letter or digit and a run the page does not paint are decoration and stay dropped.
//! Every page is built from scratch.

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::{ContentFilterConfig, ExtractionConfig, OutputFormat};

const BODY: &str = "Orchard keepers record every harvest before the frost arrives";
const FOOTER: &str = "Lantern society yearbook";
const COLUMN_HEADER: &str = "Harvest Weight Price";
const RUNNING_HEAD: &str = "Orchard Quarterly Review";

const UNTYPED: &str = "/Type /Pagination";
const TYPED_FOOTER: &str = "/Type /Pagination /Subtype /Footer";
const TYPED_HEADER: &str = "/Type /Pagination /Subtype /Header";
const LAYOUT: &str = "/Type /Layout";

/// The settings of the content filter: `(include_headers, include_footers)`.
const OFF: (bool, bool) = (false, false);
const HEADERS_ONLY: (bool, bool) = (true, false);
const FOOTERS_ONLY: (bool, bool) = (false, true);
const BOTH: (bool, bool) = (true, true);
const MODES: [(bool, bool); 4] = [OFF, HEADERS_ONLY, FOOTERS_ONLY, BOTH];

/// One text line of a page, tagged as an artifact when `tag` is set.
struct Line {
    tag: Option<&'static str>,
    x: i32,
    y: i32,
    text: String,
    /// A graphics or text state set for this line alone, such as `3 Tr` or `1 g`.
    state: &'static str,
}

fn line(tag: Option<&'static str>, y: i32, text: &str) -> Line {
    Line {
        tag,
        x: 72,
        y,
        text: text.to_string(),
        state: "",
    }
}

struct Page {
    media_box: [i32; 4],
    crop_box: Option<[i32; 4]>,
    rotate: i32,
    pad_bytes: usize,
    wrap_cm: bool,
    /// Drawing before the first line.
    drawing: String,
    lines: Vec<Line>,
}

impl Page {
    fn new(lines: Vec<Line>) -> Self {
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

    fn content(&self) -> String {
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

fn pdf(pages: &[Page]) -> Vec<u8> {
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

fn extract(pdf: &[u8], (include_headers, include_footers): (bool, bool)) -> String {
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

/// Extract `pages` in each of the four modes and check how often `text` appears: `want(mode)` is the count.
fn assert_count(pages: &[Page], text: &str, what: &str, want: impl Fn((bool, bool)) -> usize) {
    let bytes = pdf(pages);
    for mode in MODES {
        let content = extract(&bytes, mode);
        assert_eq!(
            content.matches(text).count(),
            want(mode),
            "{what}: {text:?} with headers={} footers={}: {content}",
            mode.0,
            mode.1
        );
    }
}

fn footer_page(tag: &'static str) -> Page {
    Page::new(vec![line(None, 700, BODY), line(Some(tag), 28, FOOTER)])
}

fn column_header_page(tag: &'static str) -> Page {
    Page::new(vec![
        line(None, 700, BODY),
        line(Some(tag), 520, COLUMN_HEADER),
        line(None, 500, "Apples 12 40"),
        line(None, 485, "Pears 17 55"),
    ])
}

/// Six pages with a running head, a column header in the body, a footer and a page number each.
fn six_pages(tag: Option<&'static str>) -> Vec<Page> {
    (1..=6)
        .map(|n| {
            let chapter = "ABCDEF".chars().nth(n - 1).unwrap();
            let body = format!("Chapter {chapter} describes the cider press at mill number {}", 40 + n);
            let mut page = Page::new(vec![
                line(tag, 760, RUNNING_HEAD),
                line(None, 680, &body),
                line(tag, 520, COLUMN_HEADER),
                line(None, 500, &format!("Apples {} {}", 10 + n, 30 + n)),
                line(None, 485, &format!("Pears {} {}", 20 + n, 50 + n)),
                line(tag, 40, FOOTER),
            ]);
            page.lines.push(Line {
                tag,
                x: 300,
                y: 28,
                text: format!("Folio {}", 7000 + n),
                state: "",
            });
            page
        })
        .collect()
}

fn kept_with_either_setting((headers, footers): (bool, bool)) -> usize {
    usize::from(headers || footers)
}

#[test]
fn untyped_footer_band_line_is_dropped_with_both_settings_off_and_kept_with_either_on() {
    assert_count(&[footer_page(UNTYPED)], FOOTER, "small page", kept_with_either_setting);
}

#[test]
fn untyped_footer_band_line_follows_the_settings_on_a_page_above_256_kib() {
    let mut page = footer_page(UNTYPED);
    page.pad_bytes = 300 * 1024;
    assert!(page.content().len() > 256 * 1024);
    assert_count(&[page], FOOTER, "large page", kept_with_either_setting);
}

#[test]
fn untyped_footer_band_line_follows_the_settings_behind_a_wrapped_cm() {
    let mut page = footer_page(UNTYPED);
    page.pad_bytes = 300 * 1024;
    page.wrap_cm = true;
    assert_count(&[page], FOOTER, "large page, wrapped cm", kept_with_either_setting);
}

#[test]
fn typed_footer_control_follows_only_the_footer_setting() {
    assert_count(&[footer_page(TYPED_FOOTER)], FOOTER, "typed footer", |(_, footers)| {
        usize::from(footers)
    });
}

/// `page` with eight untagged body lines from `rows` points below the displayed top. A page whose tagged lines
/// outweigh the rest is read another way, so a test of what a tag drops needs a page that is mostly body text.
fn with_body(mut page: Page, rows: i32) -> Page {
    let visible = page.crop_box.unwrap_or(page.media_box);
    for n in 0..8 {
        let body = format!("Line {n} of the body tells how the cider press turns through the long autumn");
        let line = line_at(visible, page.rotate, None, rows + 14 * n, &body);
        page.lines.push(line);
    }
    page
}

/// `page` with every tag changed to `tag`.
fn tagged_as(mut page: Page, tag: &'static str) -> Page {
    for line in &mut page.lines {
        line.tag = line.tag.map(|_| tag);
    }
    page
}

#[test]
fn layout_footer_band_line_is_dropped_with_both_settings_off_and_kept_with_either_on() {
    assert_count(
        &[footer_page(LAYOUT)],
        FOOTER,
        "layout footer",
        kept_with_either_setting,
    );
}

#[test]
fn page_and_background_artifacts_are_dropped_in_every_mode() {
    for tag in ["/Type /Page", "/Type /Background"] {
        assert_count(&[footer_page(tag)], FOOTER, tag, |_| 0);
        assert_count(&[column_header_page(tag)], COLUMN_HEADER, tag, |_| 0);
    }
}

#[test]
fn layout_tags_follow_the_bands_of_upright_and_turned_pages() {
    for rotate in [0, 90, 180, 270] {
        assert_band_page(
            with_body(tagged_as(band_page([100, 200, 712, 992], None, rotate), LAYOUT), 200),
            &format!("layout tags on a page turned {rotate} degrees"),
        );
    }
}

#[test]
fn layout_table_header_in_the_top_band_is_kept_and_the_running_head_above_it_is_not() {
    for (media_box, rotate) in [([0, 0, 842, 595], 0), ([0, 0, 612, 792], 90)] {
        let pages = [with_body(tagged_as(table_page(media_box, rotate), LAYOUT), 300)];
        let what = format!("layout table header on {media_box:?} turned {rotate}");
        assert_count(&pages, TABLE_HEADER, &what, |_| 1);
        assert_count(&pages, RUNNING_HEAD, &what, |(headers, _)| usize::from(headers));
    }
}

/// The displayed distance between two numbered lines of a transcript page.
const TRANSCRIPT_STEP: i32 = 26;
/// The width of a Helvetica digit at 10 points, in hundredths of a point.
const DIGIT_WIDTH: i32 = 556;

/// A transcript page: 25 line numbers under the layout tag, set flush right as `9` over `10`, each beside an untagged
/// line of testimony. The first number stands `first_row` points below the displayed top.
fn transcript_page(media_box: [i32; 4], rotate: i32, first_row: i32) -> Page {
    let mut lines = Vec::new();
    for n in 1..=25 {
        let row = first_row + TRANSCRIPT_STEP * (n - 1);
        let number = n.to_string();
        let col = 90 - number.len() as i32 * DIGIT_WIDTH / 100;
        lines.push(cell_at(media_box, rotate, Some(LAYOUT), row, col, &number));
        let words = "the witness tells how the cider press turns";
        lines.push(cell_at(media_box, rotate, None, row, 120, words));
    }
    let mut page = Page::new(lines);
    page.media_box = media_box;
    page.rotate = rotate;
    page
}

/// The numbers that stand alone as a word, in the order of the output.
fn numbers(content: &str) -> Vec<u32> {
    content
        .split_whitespace()
        .filter_map(|word| word.parse().ok())
        .collect()
}

/// `first_row` 40 puts the numbers 1 and 2 in the top band; 100 puts 25 in the bottom band, and 118 puts 24 and 25.
#[test]
fn layout_line_numbers_that_run_into_a_margin_band_are_kept_in_every_mode() {
    let all: Vec<u32> = (1..=25).collect();
    for (media_box, rotate) in [
        ([0, 0, 612, 792], 0),
        ([0, 0, 612, 792], 180),
        ([0, 0, 792, 612], 90),
        ([0, 0, 792, 612], 270),
    ] {
        for first_row in [40, 100, 118] {
            let bytes = pdf(&[transcript_page(media_box, rotate, first_row)]);
            for mode in MODES {
                let content = extract(&bytes, mode);
                assert_eq!(
                    numbers(&content),
                    all,
                    "page turned {rotate}, first number at {first_row}, mode {mode:?}: {content}"
                );
            }
        }
    }
}

/// Layout words on the row of a kept line number are a running head: they follow the setting, at either side of it.
#[test]
fn layout_words_beside_a_kept_line_number_follow_the_header_setting() {
    for (what, shift, col) in [
        ("words after line number 1", 0, 440),
        ("words before line number 1", 450, 380),
    ] {
        let mut page = transcript_page([0, 0, 612, 792], 0, 60);
        for line in page.lines.iter_mut().filter(|line| line.tag.is_some()) {
            line.x += shift;
        }
        page.lines
            .push(cell_at(page.media_box, 0, Some(LAYOUT), 60, col, "Volume Nine"));
        let bytes = pdf(&[page]);
        for mode in MODES {
            let content = extract(&bytes, mode);
            assert_eq!(
                content.matches("Volume Nine").count(),
                usize::from(mode.0),
                "{what}, mode {mode:?}: {content}"
            );
            assert!(numbers(&content).contains(&1), "{what}, mode {mode:?}: {content}");
        }
    }
}

/// Numbers on every fifth line put `5` over `10`, so only the side that the numbers are set flush to carries the column
/// to it.
#[test]
fn a_layout_number_flush_with_wider_numbers_at_one_side_is_kept_in_every_mode() {
    let media_box = [0, 0, 612, 792];
    let all: Vec<u32> = (1..=10).map(|n| 5 * n).collect();
    for flush_right in [true, false] {
        let mut lines = Vec::new();
        for (row, number) in (60..).step_by(60).zip(&all) {
            let number = number.to_string();
            let width = number.len() as i32 * DIGIT_WIDTH / 100;
            let col = if flush_right { 90 - width } else { 78 };
            lines.push(cell_at(media_box, 0, Some(LAYOUT), row, col, &number));
            lines.push(cell_at(media_box, 0, None, row, 120, "the claim names a turning press"));
        }
        let bytes = pdf(&[Page::new(lines)]);
        for mode in MODES {
            let content = extract(&bytes, mode);
            assert_eq!(
                numbers(&content),
                all,
                "flush right {flush_right}, mode {mode:?}: {content}"
            );
        }
    }
}

/// A page number beside a running head goes with it: on a page with no line numbers, and one step above line number 1
/// at its edge.
#[test]
fn a_layout_page_number_beside_a_running_head_does_not_stay_without_it() {
    let media_box = [0, 0, 612, 792];
    let col = 90 - 2 * DIGIT_WIDTH / 100;
    let mut plain = with_body(Page::new(Vec::new()), 200);
    let mut numbered = transcript_page(media_box, 0, 90);
    for page in [&mut plain, &mut numbered] {
        let row = 90 - TRANSCRIPT_STEP;
        page.lines.push(cell_at(media_box, 0, Some(LAYOUT), row, col, "88"));
        page.lines
            .push(cell_at(media_box, 0, Some(LAYOUT), row, 250, RUNNING_HEAD));
    }
    for (what, page) in [("no line numbers", plain), ("line numbers below", numbered)] {
        let pages = [page];
        for text in ["88", RUNNING_HEAD] {
            assert_count(&pages, text, what, |(headers, _)| usize::from(headers));
        }
    }
}

/// The mark of a layout note in the bottom margin goes with its words, also when it counts on from the marks above, and
/// when the marks are raised.
#[test]
fn a_layout_note_mark_in_the_bottom_margin_does_not_stay_without_its_words() {
    let media_box = [0, 0, 612, 792];
    for rise in [0, 3, 5] {
        let mut page = with_body(Page::new(Vec::new()), 200);
        for (n, words) in ["amber", "barley", "cobalt", "dahlia"].into_iter().enumerate() {
            let row = 620 + 35 * n as i32;
            let mark = (41 + n).to_string();
            page.lines
                .push(cell_at(media_box, 0, Some(LAYOUT), row - rise, 72, &mark));
            let note = format!("see the {words} ledger of the harbour office");
            page.lines.push(cell_at(media_box, 0, Some(LAYOUT), row, 100, &note));
        }
        let pages = [page];
        for text in ["43", "cobalt"] {
            assert_count(
                &pages,
                text,
                &format!("a note between the margins, mark raised {rise}"),
                |_| 1,
            );
        }
        for text in ["44", "dahlia"] {
            assert_count(
                &pages,
                text,
                &format!("a note in the bottom margin, mark raised {rise}"),
                kept_with_either_setting,
            );
        }
    }
}

/// A page of layout numbers set flush right, each a display row and a text, beside untagged testimony.
fn numbered_page(numbers: &[(i32, String)]) -> Page {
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
fn stepped(first: i32, step: i32, values: impl IntoIterator<Item = u32>) -> Vec<(i32, String)> {
    values
        .into_iter()
        .enumerate()
        .map(|(n, value)| (first + step * n as i32, value.to_string()))
        .collect()
}

/// Every number of the page is read in every mode.
fn assert_all_numbers_kept(page: Page, all: &[(i32, String)], what: &str) {
    let want: Vec<u32> = all.iter().map(|(_, number)| number.trim().parse().unwrap()).collect();
    let bytes = pdf(&[page]);
    for mode in MODES {
        let content = extract(&bytes, mode);
        assert_eq!(numbers(&content), want, "{what}, mode {mode:?}: {content}");
    }
}

/// A number in a margin joins a column whose other numbers are not all in order.
#[test]
fn a_layout_line_number_joins_a_column_with_odd_rows() {
    let row_of = |n: u32| 60 + TRANSCRIPT_STEP * (n as i32 - 1);
    let on_own_line =
        |values: &[u32]| -> Vec<(i32, String)> { values.iter().map(|n| (row_of(*n), n.to_string())).collect() };
    let without_3: Vec<u32> = (1..=24).filter(|n| *n != 3).collect();
    let mut misread = stepped(60, TRANSCRIPT_STEP, 1..=24);
    misread[2].1 = "8".to_string();
    let spaced: Vec<(i32, String)> = stepped(60, TRANSCRIPT_STEP, 1..=24)
        .into_iter()
        .map(|(row, number)| (row, number + " "))
        .collect();
    for (what, column) in [
        ("no number 3", on_own_line(&without_3)),
        ("the 3 is read as 8", misread),
        ("1 and every fifth line", on_own_line(&[1, 5, 10, 15, 20])),
        ("every second number", stepped(60, TRANSCRIPT_STEP, (1..=47).step_by(2))),
        ("numbers above 255", stepped(60, TRANSCRIPT_STEP, 998..=1021)),
        ("a space after each number", spaced),
        ("a first step of 1.2", {
            let mut column = stepped(74, TRANSCRIPT_STEP, 1..=22);
            column[0].0 = 69;
            column
        }),
    ] {
        assert_all_numbers_kept(numbered_page(&column), &column, what);
    }
}

/// Two small transcript pages above each other on one sheet: the numbers start again at the same edge.
#[test]
fn the_layout_line_numbers_of_two_small_pages_on_one_sheet_are_kept_in_every_mode() {
    for first in [60, 110] {
        let column = stepped(first, 13, (1..=25).chain(1..=25));
        assert_all_numbers_kept(numbered_page(&column), &column, &format!("first row {first}"));
    }
}

/// A number in the top margin over a column that it does not join follows the header setting.
#[test]
fn a_layout_number_off_the_line_of_the_column_follows_the_header_setting() {
    let under = |number: &str, row: i32, column: Vec<(i32, String)>| {
        let mut all = vec![(row, number.to_string())];
        all.extend(column);
        all
    };
    for (what, column) in [
        ("equal numbers", stepped(60, TRANSCRIPT_STEP, [7; 20])),
        (
            "numbers that grow up the page",
            stepped(60, TRANSCRIPT_STEP, (1..=24).rev()),
        ),
        (
            "the next value at 1.35 steps",
            under("1", 65, stepped(100, TRANSCRIPT_STEP, 2..=22)),
        ),
        (
            "the next value at 1.5 steps",
            under("1", 61, stepped(100, TRANSCRIPT_STEP, 2..=22)),
        ),
        (
            "another value at one step",
            under("88", 60, stepped(86, TRANSCRIPT_STEP, 2..=22)),
        ),
        (
            "most numbers misread",
            under("1", 60, stepped(86, TRANSCRIPT_STEP, [2, 3, 4, 4, 9, 5, 11])),
        ),
    ] {
        let all: Vec<u32> = column.iter().map(|(_, number)| number.parse().unwrap()).collect();
        let bytes = pdf(&[numbered_page(&column)]);
        for mode in MODES {
            let content = extract(&bytes, mode);
            assert_eq!(
                numbers(&content),
                all[usize::from(!mode.0)..],
                "{what}, mode {mode:?}: {content}"
            );
        }
    }
}

/// The name of a reporting firm set vertically beside the line numbers, in the ways a producer draws it.
#[test]
fn a_vertical_firm_name_beside_layout_line_numbers_does_not_drop_the_first() {
    const NAME: &str = "Marlowe Finch Reporting";
    /// Turns the page a quarter turn to the left about its origin, so a line runs up the page.
    const UPWARD: &str = "0 1 -1 0 0 0 cm";
    let turned = |along: i32, text: &str| Line {
        tag: Some(LAYOUT),
        x: along,
        y: -30,
        text: text.to_string(),
        state: UPWARD,
    };
    let letters = || NAME.chars().enumerate().filter(|(_, c)| *c != ' ');
    let upright = |row: i32, text: String| cell_at([0, 0, 612, 792], 0, Some(LAYOUT), row, 30, &text);
    for (what, name) in [
        ("one turned run", vec![turned(560, NAME)]),
        (
            "one turned run for each letter",
            letters()
                .map(|(n, c)| turned(540 + 7 * n as i32, &c.to_string()))
                .collect(),
        ),
        (
            "upright letters under each other",
            letters()
                .map(|(n, c)| upright(90 + 9 * n as i32, c.to_string()))
                .collect(),
        ),
        (
            "upright words under each other",
            NAME.split(' ')
                .enumerate()
                .map(|(n, word)| upright(112 + 11 * n as i32, word.to_string()))
                .collect(),
        ),
    ] {
        let column = stepped(60, TRANSCRIPT_STEP, 1..=24);
        let mut page = numbered_page(&column);
        page.lines.extend(name);
        let bytes = pdf(&[page]);
        for mode in MODES {
            let content = extract(&bytes, mode);
            assert!(numbers(&content).contains(&1), "{what}, mode {mode:?}: {content}");
        }
    }
}

/// Upright layout words beside three of the seven nearest numbers leave the column whole; beside four, it is a list.
/// The words stand in place of the testimony: a third column would make a table of the rows, and a table keeps the line
/// above it.
#[test]
fn layout_words_beside_most_of_the_nearest_numbers_make_them_a_list() {
    for (beside, kept) in [(1, true), (3, true), (4, false)] {
        let column = stepped(60, TRANSCRIPT_STEP, 1..=24);
        let mut page = numbered_page(&column);
        // Each number is followed by its testimony.
        for words in page.lines.iter_mut().skip(3).step_by(2).take(beside) {
            words.tag = Some(LAYOUT);
        }
        let bytes = pdf(&[page]);
        for mode in MODES {
            let content = extract(&bytes, mode);
            assert_eq!(
                numbers(&content).contains(&1),
                kept || mode.0,
                "words beside {beside}, mode {mode:?}: {content}"
            );
        }
    }
}

/// A producer draws a line number twice, at one place or less than a point apart, to make it look bold.
#[test]
fn a_layout_line_number_drawn_twice_is_kept_in_every_mode() {
    let all: Vec<u32> = (1..=25).collect();
    for shift in ["", "1 0 0 1 0.3 0 cm", "1 0 0 1 0.3 0.3 cm", "1 0 0 1 0.8 0 cm"] {
        let mut page = transcript_page([0, 0, 612, 792], 0, 60);
        page.lines = page
            .lines
            .into_iter()
            .flat_map(|line| {
                let again = line.tag.map(|_| Line {
                    text: line.text.clone(),
                    state: shift,
                    ..line
                });
                [Some(line), again].into_iter().flatten()
            })
            .collect();
        let bytes = pdf(&[page]);
        for mode in MODES {
            let content = extract(&bytes, mode);
            let mut read = numbers(&content);
            read.dedup();
            assert_eq!(read, all, "second copy moved by {shift:?}, mode {mode:?}: {content}");
        }
    }
}

/// The running lines of a transcript page follow the settings: a tagged running head, and a page number under the
/// layout tag that stands in the middle, one step below the last number or not, or in the column of line numbers at
/// two steps or another distance.
#[test]
fn running_lines_beside_a_layout_number_column_still_follow_the_settings() {
    for tag in [TYPED_HEADER, UNTYPED, LAYOUT] {
        let mut page = transcript_page([0, 0, 612, 792], 0, 50);
        page.lines
            .push(cell_at(page.media_box, 0, Some(tag), 20, 250, RUNNING_HEAD));
        assert_count(&[page], RUNNING_HEAD, tag, |(headers, _)| usize::from(headers));
    }
    for (row, col) in [
        (740, 300),
        (70 + 25 * TRANSCRIPT_STEP, 300),
        (70 + 26 * TRANSCRIPT_STEP, 90 - 2 * DIGIT_WIDTH / 100),
        (760, 90 - 2 * DIGIT_WIDTH / 100),
    ] {
        let mut page = transcript_page([0, 0, 612, 792], 0, 70);
        page.lines
            .push(cell_at(page.media_box, 0, Some(LAYOUT), row, col, "26"));
        assert_count(
            &[page],
            "26",
            &format!("page number at row {row}, column {col}"),
            kept_with_either_setting,
        );
    }
}

/// A line of `text` in the top band under the layout tag, over `body_lines` numbers at its edge and step.
fn number_column_page(text: &str, body_tag: Option<&'static str>, body_lines: i32) -> [Page; 1] {
    let mut lines = vec![cell_at([0, 0, 612, 792], 0, Some(LAYOUT), 60, 72, text)];
    for n in 1..=body_lines {
        let number = (41 + n).to_string();
        lines.push(cell_at([0, 0, 612, 792], 0, body_tag, 60 + 20 * n, 72, &number));
    }
    [with_body(Page::new(lines), 400)]
}

/// Two numbers between the margins are not a column, nor is a column of untyped pagination or of plain text.
#[test]
fn a_layout_number_in_a_band_with_no_column_of_layout_numbers_follows_the_settings() {
    let with_headers = |(headers, _): (bool, bool)| usize::from(headers);
    for (what, tag, lines) in [
        ("two layout numbers", Some(LAYOUT), 2),
        ("untyped pagination column", Some(UNTYPED), 5),
        ("untagged column", None, 5),
    ] {
        assert_count(&number_column_page("41", tag, lines), "41", what, with_headers);
    }
    assert_count(
        &number_column_page("41", Some(LAYOUT), 3),
        "41",
        "three layout numbers",
        |_| 1,
    );
}

/// Words, or a number that does not count on, that stand where the next line number would stand.
#[test]
fn a_layout_line_that_is_not_a_line_number_follows_the_settings_over_a_number_column() {
    for text in [RUNNING_HEAD, "2024", "4a"] {
        assert_count(
            &number_column_page(text, Some(LAYOUT), 5),
            text,
            "over five layout numbers",
            |(headers, _)| usize::from(headers),
        );
    }
}

/// A running head at the edge and step of a column of layout text: the page's words are not line numbers.
#[test]
fn a_layout_running_head_over_a_column_of_layout_text_follows_the_header_setting() {
    let mut lines = vec![cell_at([0, 0, 612, 792], 0, Some(LAYOUT), 60, 72, RUNNING_HEAD)];
    for n in 1..=5 {
        let text = format!("Entry {n} of the ledger");
        lines.push(cell_at([0, 0, 612, 792], 0, Some(LAYOUT), 60 + 20 * n, 72, &text));
    }
    let pages = [with_body(Page::new(lines), 400)];
    assert_count(&pages, RUNNING_HEAD, "column of layout text", |(headers, _)| {
        usize::from(headers)
    });
}

/// A contents line with its dot leaders under the tag, a ruled line of dashes and single symbols, in the body
/// and in the top band.
#[test]
fn layout_runs_with_no_letter_or_digit_stay_dropped_in_every_mode() {
    let leaders = "..............................";
    let dashes = "------------------------------";
    let page = Page::new(vec![
        line(None, 700, BODY),
        line(None, 600, "Ferry timetable"),
        Line {
            x: 200,
            ..line(Some(LAYOUT), 600, leaders)
        },
        Line {
            x: 500,
            ..line(Some(LAYOUT), 600, "17")
        },
        line(Some(LAYOUT), 560, dashes),
        line(Some(LAYOUT), 520, "*"),
        line(Some(LAYOUT), 480, "|"),
        line(Some(LAYOUT), 760, "++++++++++"),
    ]);
    let pages = [with_body(page, 420)];
    assert_count(&pages, "Ferry timetable", "contents title", |_| 1);
    assert_count(&pages, "17", "contents page number", |_| 1);
    for text in ["....", "----", "*", "|", "++++"] {
        assert_count(&pages, text, "layout decoration", |_| 0);
    }
}

#[test]
fn layout_text_that_is_not_painted_stays_dropped_on_upright_and_turned_pages() {
    for rotate in [0, 90, 180, 270] {
        let media_box = [0, 0, 612, 792];
        let at = |state: &'static str, tag, rows, text| Line {
            state,
            ..line_at(media_box, rotate, tag, rows, text)
        };
        let lit = at("1 g", Some(LAYOUT), 500, "Light label on dark");
        // The fill lies along the reading direction of the turned label.
        let (x, y, width, height) = match rotate {
            90 => (lit.x - 14, lit.y - 12, 22, 300),
            180 => (lit.x - 288, lit.y - 14, 300, 22),
            270 => (lit.x - 8, lit.y - 288, 22, 300),
            _ => (lit.x - 12, lit.y - 8, 300, 22),
        };
        let off_page = Line {
            x: 2000,
            ..at("", Some(LAYOUT), 310, "Offpage layout tulip")
        };
        let mut page = Page::new(vec![
            at("3 Tr", Some(LAYOUT), 230, "Hidden layout marigold"),
            at("7 Tr", Some(LAYOUT), 250, "Clip layout zinnia"),
            at("1 g", Some(LAYOUT), 270, "White layout dahlia"),
            off_page,
            lit,
            at("3 Tr", None, 350, "Hidden untagged aster"),
        ]);
        page.rotate = rotate;
        page.drawing = format!("q 0 g {x} {y} {width} {height} re f Q\n");
        let pages = [with_body(page, 100)];
        for text in [
            "Hidden layout marigold",
            "Clip layout zinnia",
            "White layout dahlia",
            "Offpage layout tulip",
        ] {
            assert_count(&pages, text, &format!("unpainted layout text turned {rotate}"), |_| 0);
        }
        assert_count(
            &pages,
            "Light label on dark",
            &format!("white on a fill turned {rotate}"),
            |_| 1,
        );
        assert_count(
            &pages,
            "Hidden untagged aster",
            &format!("untagged hidden turned {rotate}"),
            |_| 1,
        );
    }
}

/// Native extraction does not track clip paths, so text that a clip path cuts off is printed, tagged or not.
#[test]
fn layout_text_outside_a_clip_path_is_printed_as_untagged_text_is() {
    let clipped = |tag, y, text| Line {
        state: "0 0 1 1 re W n",
        ..line(tag, y, text)
    };
    let page = Page::new(vec![
        line(None, 700, BODY),
        clipped(Some(LAYOUT), 500, "Clipped layout peony"),
        clipped(None, 460, "Clipped untagged poppy"),
    ]);
    let pages = [with_body(page, 420)];
    assert_count(&pages, "Clipped layout peony", "clipped layout text", |_| 1);
    assert_count(&pages, "Clipped untagged poppy", "clipped untagged text", |_| 1);
}

/// Text of another artifact does not print because a layout run stands before it on the line or around it.
#[test]
fn text_of_another_artifact_beside_a_layout_run_stays_dropped() {
    for tag in [
        "/Type /Page",
        "/Type /Background",
        TYPED_HEADER,
        "/Type /Pagination /Subtype /Watermark",
    ] {
        let beside = Page {
            drawing: format!(
                "/Artifact << {LAYOUT} >> BDC\nq BT /F1 10 Tf 72 500 Td (Shownlayout ) Tj ET Q\nEMC\n\
                 /Artifact << {tag} >> BDC\nq BT /F1 10 Tf 133 500 Td (Otherword) Tj ET Q\nEMC\n"
            ),
            ..Page::new(vec![line(None, 700, BODY)])
        };
        let nested = Page {
            drawing: format!(
                "/Artifact << {tag} >> BDC\n/Artifact << {LAYOUT} >> BDC\n\
                 q BT /F1 10 Tf 72 500 Td (Otherword) Tj ET Q\nEMC\nEMC\n"
            ),
            ..Page::new(vec![line(None, 700, BODY)])
        };
        let pages = [with_body(beside, 420)];
        assert_count(&pages, "Shownlayout", &format!("layout run before {tag}"), |_| 1);
        let kept = |(headers, _): (bool, bool)| usize::from(headers && tag == TYPED_HEADER);
        assert_count(
            &[with_body(nested, 420)],
            "Otherword",
            &format!("nested in {tag}"),
            kept,
        );
        assert_count(&pages, "Otherword", &format!("after a layout run, {tag}"), kept);
    }
}

#[test]
fn layout_text_drawn_invisibly_and_then_shown_at_one_place_is_read_once() {
    for (first, second) in [("3 Tr", ""), ("", "3 Tr"), ("7 Tr", "")] {
        let at = |state| Line {
            state,
            ..line(Some(LAYOUT), 500, "Echoed layout marigold")
        };
        let page = Page::new(vec![line(None, 700, BODY), at(first), at(second)]);
        let pages = [with_body(page, 420)];
        assert_count(
            &pages,
            "Echoed layout marigold",
            &format!("copies {first:?} then {second:?}"),
            |_| 1,
        );
    }
}

#[test]
fn a_background_artifact_inside_a_word_leaves_the_word_whole() {
    let page = Page {
        drawing: "q BT /F1 10 Tf 72 500 Td (Marma) Tj /Artifact << /Type /Background >> BDC (lade) Tj EMC \
                  ( jar) Tj ET Q\n"
            .to_string(),
        ..Page::new(vec![line(None, 700, BODY)])
    };
    assert_count(
        &[with_body(page, 420)],
        "Marmalade jar",
        "background inside a word",
        |_| 1,
    );
}

#[test]
fn layout_text_that_the_page_prints_twice_at_one_place_is_read_once() {
    for second in [None, Some(LAYOUT)] {
        let page = Page::new(vec![
            line(None, 700, BODY),
            line(Some(LAYOUT), 500, "Printed twice marigold"),
            line(second, 500, "Printed twice marigold"),
        ]);
        let pages = [with_body(page, 420)];
        assert_count(&pages, "Printed twice marigold", "text printed twice", |_| 1);
    }
}

#[test]
fn untyped_column_header_in_the_page_body_is_kept_in_every_mode() {
    assert_count(
        &[column_header_page(UNTYPED)],
        COLUMN_HEADER,
        "untyped column header",
        |_| 1,
    );
    let mut page = column_header_page(UNTYPED);
    page.pad_bytes = 300 * 1024;
    page.wrap_cm = true;
    assert_count(&[page], COLUMN_HEADER, "untyped column header, wrapped cm", |_| 1);
}

#[test]
fn typed_header_in_the_page_body_control_follows_only_the_header_setting() {
    assert_count(
        &[column_header_page(TYPED_HEADER)],
        COLUMN_HEADER,
        "typed header",
        |(headers, _)| usize::from(headers),
    );
}

#[test]
fn six_pages_drop_untyped_running_lines_by_default_and_keep_every_body_column_header() {
    let pages = six_pages(Some(UNTYPED));
    assert_count(&pages, COLUMN_HEADER, "column header on six pages", |_| 6);
    let bytes = pdf(&pages);
    let off = extract(&bytes, OFF);
    for text in [RUNNING_HEAD, FOOTER, "Folio 7003"] {
        assert!(
            !off.contains(text),
            "{text:?} must be dropped with both settings off: {off}"
        );
    }
    let both = extract(&bytes, BOTH);
    for text in [RUNNING_HEAD, FOOTER, "Folio 7003"] {
        assert!(
            both.contains(text),
            "{text:?} must be kept with both settings on: {both}"
        );
    }
}

#[test]
fn untyped_running_head_on_six_pages_follows_only_the_header_setting() {
    let bytes = pdf(&six_pages(Some(UNTYPED)));
    for mode in MODES {
        let content = extract(&bytes, mode);
        assert_eq!(
            content.contains(RUNNING_HEAD),
            mode.0,
            "running head with headers={} footers={}: {content}",
            mode.0,
            mode.1
        );
    }
}

#[test]
fn untyped_footers_only_drops_the_running_head_as_a_typed_header_is_dropped() {
    let untyped = extract(&pdf(&six_pages(Some(UNTYPED))), FOOTERS_ONLY);
    assert!(
        !untyped.contains(RUNNING_HEAD),
        "untyped running head kept with footers only: {untyped}"
    );
    let head = |tag: &'static str| Page::new(vec![line(None, 700, BODY), line(Some(tag), 760, RUNNING_HEAD)]);
    for tag in [UNTYPED, TYPED_HEADER] {
        assert_count(&[head(tag)], RUNNING_HEAD, "one page head", |(headers, _)| {
            usize::from(headers)
        });
    }
}

#[test]
fn page_box_that_starts_above_zero_puts_the_bands_on_the_page_edges() {
    // The box is 612 by 792 starting at (100, 200): rows 200..992. The footer is in the bottom band
    // (y 228) and the column header (y 720) is in the body. Measured from zero the two would swap.
    let mut page = Page::new(vec![line(None, 900, BODY), line(Some(UNTYPED), 228, FOOTER)]);
    page.media_box = [100, 200, 712, 992];
    for line in &mut page.lines {
        line.x += 100;
    }
    assert_count(&[page], FOOTER, "footer on an offset box", kept_with_either_setting);

    let mut page = Page::new(vec![line(None, 900, BODY), line(Some(UNTYPED), 720, COLUMN_HEADER)]);
    page.media_box = [100, 200, 712, 992];
    for line in &mut page.lines {
        line.x += 100;
    }
    assert_count(&[page], COLUMN_HEADER, "column header on an offset box", |_| 1);
}

#[test]
fn page_turned_a_quarter_turn_puts_the_bands_on_the_displayed_top_and_bottom() {
    // On a turned page the displayed top edge is a side of the page box. A line there is a running head.
    // A line at the box bottom, in the middle of the displayed height, is body text.
    for (rotate, x) in [(90, 40), (270, 580)] {
        let mut head = Page::new(vec![line(None, 400, BODY), line(Some(UNTYPED), 380, RUNNING_HEAD)]);
        head.rotate = rotate;
        head.lines[1].x = x;
        assert_count(
            &[head],
            RUNNING_HEAD,
            "running head on a turned page",
            |(headers, _)| usize::from(headers),
        );

        let mut edge = Page::new(vec![line(None, 400, BODY), line(Some(UNTYPED), 28, "Price")]);
        edge.rotate = rotate;
        edge.lines[1].x = 300;
        assert_count(&[edge], "Price", "body line on a turned page", |_| 1);
    }
}

#[test]
fn page_turned_half_a_turn_puts_the_running_head_at_the_low_edge_of_the_box() {
    // The displayed top of a page turned 180 degrees is the bottom of the page box, so a line at y 28 is a
    // running head, kept only with `include_headers`. Read as a footer it would be kept with `include_footers`.
    let mut head = Page::new(vec![line(None, 400, BODY), line(Some(UNTYPED), 28, RUNNING_HEAD)]);
    head.rotate = 180;
    for line in &mut head.lines {
        line.x = 400;
    }
    assert_count(
        &[head],
        RUNNING_HEAD,
        "running head on a half-turned page",
        |(headers, _)| usize::from(headers),
    );
}

/// Six pages with no tags at all and a line that repeats at the same place on every page, between 10 and
/// 12 percent from the top edge, and another between 10 and 12 percent from the bottom edge.
fn repeated_lines_without_tags() -> Vec<Page> {
    (1..=6)
        .map(|n| {
            let body = format!("Chapter {n} describes the cider press at mill number {}", 40 + n);
            Page::new(vec![
                line(None, 700, &format!("{RUNNING_HEAD} {n}")),
                line(None, 680, &body),
                line(None, 500, &format!("Apples {} {}", 10 + n, 30 + n)),
                line(None, 80, &format!("{FOOTER} {n}")),
            ])
        })
        .collect()
}

#[test]
fn repeated_lines_without_a_tag_stay_in_every_mode() {
    // The lines carry no tag, so the band rule has nothing to resolve: the output equals the base in every
    // mode. A change that reads repeated text as a running head or foot turns this red.
    assert_count(
        &repeated_lines_without_tags(),
        RUNNING_HEAD,
        "untagged repeated head",
        |_| 6,
    );
    assert_count(&repeated_lines_without_tags(), FOOTER, "untagged repeated foot", |_| 6);
}

/// A line `rows` points below the displayed top edge of the visible box, on a page turned by `rotate`
/// degrees. The text is drawn turned back, so it reads upright on the display, and it is 10 points high.
fn line_at(visible: [i32; 4], rotate: i32, tag: Option<&'static str>, rows: i32, text: &str) -> Line {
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

/// The height of the displayed page: the box height, or the box width when the page is turned a quarter.
fn displayed_height([x0, y0, x1, y1]: [i32; 4], rotate: i32) -> i32 {
    if matches!(rotate, 90 | 270) { x1 - x0 } else { y1 - y0 }
}

const TOP_INSIDE: &str = RUNNING_HEAD;
const TOP_STRADDLE: &str = "Straddle Top Zinnia";
const TOP_TWENTY: &str = "Twenty Top Marigold";
const MIDDLE: &str = COLUMN_HEADER;
const BOTTOM_TWENTY: &str = "Twenty Bottom Dahlia";
const BOTTOM_STRADDLE: &str = "Straddle Bottom Zinnia";
const BOTTOM_INSIDE: &str = FOOTER;

/// One page with an untyped tag on seven lines, from the top edge to the bottom edge of the displayed page: one
/// inside the top band, one that crosses the 10 percent line below it, one at 20 percent, one in the middle, and
/// the same three from the bottom edge. The positions follow the visible box, so the page may be turned and its
/// boxes may start away from zero.
fn band_page(media_box: [i32; 4], crop_box: Option<[i32; 4]>, rotate: i32) -> Page {
    let visible = crop_box.unwrap_or(media_box);
    let height = displayed_height(visible, rotate);
    let band = height / 10;
    let at = |rows: i32, text: &str| line_at(visible, rotate, Some(UNTYPED), rows, text);
    let mut page = Page::new(vec![
        at(band / 4, TOP_INSIDE),
        at(band - 5, TOP_STRADDLE),
        at(2 * band - 5, TOP_TWENTY),
        at(height / 2, MIDDLE),
        at(height - 2 * band - 5, BOTTOM_TWENTY),
        at(height - band - 5, BOTTOM_STRADDLE),
        at(height - band / 4 - 10, BOTTOM_INSIDE),
    ]);
    page.media_box = media_box;
    page.crop_box = crop_box;
    page.rotate = rotate;
    page
}

/// A line wholly inside a band follows the band. A line that crosses the 10 percent line, or sits at 20 percent,
/// is body text and stays in every mode.
fn assert_band_page(page: Page, what: &str) {
    let pages = [page];
    assert_count(&pages, TOP_INSIDE, what, |(headers, _)| usize::from(headers));
    assert_count(&pages, BOTTOM_INSIDE, what, kept_with_either_setting);
    for text in [TOP_STRADDLE, TOP_TWENTY, MIDDLE, BOTTOM_TWENTY, BOTTOM_STRADDLE] {
        assert_count(&pages, text, what, |_| 1);
    }
}

#[test]
fn bands_end_at_ten_percent_of_an_upright_page() {
    assert_band_page(band_page([0, 0, 612, 792], None, 0), "upright page");
}

#[test]
fn bands_follow_the_origin_and_rotation_of_the_page_box() {
    for rotate in [0, 90, 180, 270] {
        assert_band_page(
            band_page([100, 200, 712, 992], None, rotate),
            &format!("page turned {rotate} degrees, box starting at (100, 200)"),
        );
    }
}

#[test]
fn bands_follow_the_crop_box_and_not_the_media_box() {
    for rotate in [0, 90] {
        assert_band_page(
            band_page([0, 0, 800, 1000], Some([100, 200, 612, 792]), rotate),
            &format!("page turned {rotate} degrees with a crop box inside the media box"),
        );
    }
}

#[test]
fn a_typed_tag_beside_an_untyped_tag_keeps_its_own_rule() {
    // A typed header in the body and a typed footer in the top band keep the rule of their type, so they
    // follow no band. Only the untyped tag is resolved by its position.
    let visible = [0, 0, 612, 792];
    let pages = [Page::new(vec![
        line_at(visible, 0, Some(UNTYPED), 396, MIDDLE),
        line_at(visible, 0, Some(TYPED_HEADER), 300, "Typed Header Zinnia"),
        line_at(visible, 0, Some(TYPED_FOOTER), 20, "Typed Footer Dahlia"),
    ])];
    assert_count(&pages, MIDDLE, "untyped body tag", |_| 1);
    assert_count(
        &pages,
        "Typed Header Zinnia",
        "typed header in the body",
        |(headers, _)| usize::from(headers),
    );
    assert_count(
        &pages,
        "Typed Footer Dahlia",
        "typed footer in the top band",
        |(_, footers)| usize::from(footers),
    );
}

/// Three lines at the left edge of a page box, the first untagged and the other two untyped tags. The native
/// extractor keeps a line that touches the edge of a box with no extent, so these lines survive on it.
fn edge_page(media_box: [i32; 4], rotate: i32) -> [Page; 1] {
    let at_edge = |tag: Option<&'static str>, y: i32, text: &str| Line {
        x: 0,
        ..line(tag, y, text)
    };
    let mut page = Page::new(vec![
        at_edge(None, 0, "Flat Edge Marigold"),
        at_edge(Some(UNTYPED), 1, "Flat Edge Zinnia"),
        at_edge(Some(UNTYPED), 2, "Flat Edge Dahlia"),
    ]);
    page.media_box = media_box;
    page.rotate = rotate;
    [page]
}

/// A page whose displayed height is zero has no band to measure a tag against, so its tag stays unresolved.
/// An unresolved tag is never confirmed bottom-band text: it is dropped in every mode, as it was before position
/// decided. The untagged line shows that the page itself is still read.
#[test]
fn untyped_tag_on_a_page_box_with_no_displayed_height_is_dropped_in_every_mode() {
    for (what, media_box, rotate) in [
        ("no height", [0, 0, 612, 0], 0),
        ("no width, turned 90 degrees", [0, 0, 0, 792], 90),
        ("no width, turned 270 degrees", [0, 0, 0, 792], 270),
    ] {
        let pages = edge_page(media_box, rotate);
        let what = format!("page box with {what}");
        assert_count(&pages, "Flat Edge Marigold", &what, |_| 1);
        assert_count(&pages, "Flat Edge Zinnia", &what, |_| 0);
        assert_count(&pages, "Flat Edge Dahlia", &what, |_| 0);
    }
}

/// A box with no width but a height has a band, so the lines near its bottom edge follow the band rule.
#[test]
fn untyped_tag_on_an_upright_page_box_with_no_width_follows_the_bottom_band() {
    let pages = edge_page([0, 0, 0, 792], 0);
    assert_count(&pages, "Flat Edge Marigold", "page box with no width", |_| 1);
    assert_count(
        &pages,
        "Flat Edge Zinnia",
        "page box with no width",
        kept_with_either_setting,
    );
    assert_count(
        &pages,
        "Flat Edge Dahlia",
        "page box with no width",
        kept_with_either_setting,
    );
}

/// One page whose body holds `RP`, a raised prime and `)` drawn as three runs. The prime font maps its
/// code to U+2032 with a ToUnicode map, which is what makes the three runs a literal prime. When `tag` is
/// set, the three runs sit in one marked-content block with that artifact tag.
fn prime_page(tag: Option<&str>, right_x: f32) -> Vec<u8> {
    prime_page_tagging(tag, right_x, false)
}

/// `prime_page`, where `left_only` ends the tag after the left operand.
fn prime_page_tagging(tag: Option<&str>, right_x: f32, left_only: bool) -> Vec<u8> {
    let (open, close) = tag.map_or((String::new(), ""), |tag| {
        (format!("/Artifact << {tag} >> BDC\n"), "EMC\n")
    });
    let step = right_x - 117.2;
    let (early, close) = if left_only { (close, "") } else { ("", close) };
    let content = format!(
        "BT /F1 10 Tf 1 0 0 1 72 600 Tm ({BODY}) Tj ET\n{open}BT /F1 12 Tf 1 0 0 1 100 500 Tm (RP) Tj \
         {early}/F2 8 Tf 17.2 4.5 Td <01> Tj /F1 12 Tf {step} -4.5 Td (\\)) Tj ET\n{close}"
    );
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /Adobe-Identity-UCS def \
                /CMapType 2 def 1 begincodespacerange <00> <FF> endcodespacerange 1 beginbfchar <01> <2032> \
                endbfchar endcmap CMapName currentdict /CMap defineresource pop end end\n";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [6 0 R] /Count 1 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /FirstChar 1 /LastChar 1 /Widths [250] \
         /ToUnicode 5 0 R >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{cmap}endstream", cmap.len()),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 7 0 R \
         /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
    ];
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

/// A tag typed by its place is body text in the body, so a prime inside it is a prime between two
/// operands like any other. The reading-order passes see the tag as extracted, and the prime capture
/// sees the tag typed by its position.
#[test]
fn a_prime_inside_a_tag_typed_by_place_in_the_body_stays_with_its_operands() {
    let plain = extract(&prime_page(None, 119.7), OFF);
    let apart = extract(&prime_page(None, 160.0), OFF);
    assert!(plain.contains("RP"), "the page keeps its operand: {plain}");
    assert_ne!(
        plain, apart,
        "control: a right operand that is not adjacent leaves no prime witness, and the page reads differently"
    );
    let tags = [(UNTYPED, false), (UNTYPED, true), (LAYOUT, true)];
    for (mode, (tag, left_only)) in MODES.into_iter().flat_map(|mode| tags.map(|tag| (mode, tag))) {
        let tagged = extract(&prime_page_tagging(Some(tag), 119.7, left_only), mode);
        let plain = extract(&prime_page(None, 119.7), mode);
        assert_eq!(
            tagged, plain,
            "headers={} footers={}: {tag} (left operand only: {left_only}) must not change how the prime reads",
            mode.0, mode.1
        );
    }
}

const TABLE_HEADER: &str = "And your filing status is";
const TABLE_COLUMNS: [i32; 4] = [72, 200, 330, 460];

/// A line `rows` points below the displayed top and `col` points right of the displayed left edge.
fn cell_at(visible: [i32; 4], rotate: i32, tag: Option<&'static str>, rows: i32, col: i32, text: &str) -> Line {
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

/// A table of untyped cells on a page that is not letter portrait: a spanning header above its first row inside
/// the top band, five rows of four numbers, and a running head high above the header in the same band.
fn table_page(media_box: [i32; 4], rotate: i32) -> Page {
    let at = |rows: i32, col: i32, text: &str| cell_at(media_box, rotate, Some(UNTYPED), rows, col, text);
    let mut lines = vec![
        at(5, TABLE_COLUMNS[0], RUNNING_HEAD),
        at(40, TABLE_COLUMNS[1], TABLE_HEADER),
    ];
    for row in 0..5 {
        for (index, col) in TABLE_COLUMNS.into_iter().enumerate() {
            lines.push(at(75 + 12 * row, col, &format!("{}", 1000 + 100 * row + index as i32)));
        }
    }
    let mut page = Page::new(lines);
    page.media_box = media_box;
    page.rotate = rotate;
    page
}

#[test]
fn untyped_table_header_in_the_top_band_is_kept_and_the_running_head_above_it_is_not_gh3982() {
    for (media_box, rotate) in [([0, 0, 842, 595], 0), ([0, 0, 612, 792], 90), ([0, 0, 612, 792], 270)] {
        let pages = [table_page(media_box, rotate)];
        let what = format!("table header on {media_box:?} turned {rotate}");
        assert_count(&pages, TABLE_HEADER, &what, |_| 1);
        for mode in MODES {
            let content = extract(&pdf(&pages), mode);
            assert!(content.contains("1203"), "{what}: table cell kept: {content}");
        }
        assert_count(&pages, RUNNING_HEAD, &what, |(headers, _)| usize::from(headers));
    }
}

#[test]
fn untyped_header_with_no_table_under_it_is_still_dropped_gh3982() {
    let mut page = table_page([0, 0, 842, 595], 0);
    page.lines.retain(|line| !line.text.chars().all(|c| c.is_ascii_digit()));
    page.lines
        .push(cell_at(page.media_box, 0, None, 300, TABLE_COLUMNS[0], BODY));
    assert_count(&[page], TABLE_HEADER, "header with no table", |(headers, _)| {
        usize::from(headers)
    });
}

const TABLE_TITLE: &str = "Rebate schedule continued";
/// Helvetica 10 sets "Table 2024" 48.03 points wide, so the title ends where the last column's figures end.
const TABLE_TITLE_TAIL: &str = "Table 2024";
const TABLE_TITLE_TAIL_COL: i32 = 434;

/// `table_page` with a title above the header, at the table's left edge and, when `across`, running on to
/// its right edge: the caption across a table, further above the first row than three of its own heights.
fn titled_table_page(across: bool) -> Page {
    let mut page = table_page([0, 0, 842, 595], 0);
    let title_rows = 18;
    page.lines.push(cell_at(
        page.media_box,
        0,
        Some(UNTYPED),
        title_rows,
        TABLE_COLUMNS[0],
        TABLE_TITLE,
    ));
    if across {
        page.lines.push(cell_at(
            page.media_box,
            0,
            Some(UNTYPED),
            title_rows,
            TABLE_TITLE_TAIL_COL,
            TABLE_TITLE_TAIL,
        ));
    }
    page
}

#[test]
fn untyped_title_across_the_whole_table_is_kept_with_the_header_it_stands_over() {
    let pages = [titled_table_page(true)];
    assert_count(&pages, TABLE_TITLE, "title across the table", |_| 1);
    assert_count(&pages, TABLE_TITLE_TAIL, "end of the title across the table", |_| 1);
    assert_count(&pages, RUNNING_HEAD, "running head above the title", |(headers, _)| {
        usize::from(headers)
    });
}

#[test]
fn untyped_title_that_stops_short_of_the_table_edge_is_still_a_running_line() {
    assert_count(
        &[titled_table_page(false)],
        TABLE_TITLE,
        "short title",
        |(headers, _)| usize::from(headers),
    );
}

const CENTRED_TITLE: &str = "Weekly payroll tables";
/// Helvetica 10 sets `CENTRED_TITLE` 94.47 points wide and the table spans 72 to 482.24, so a title starting at
/// 230 is centred on the table to within a tenth of a point.
const CENTRED_TITLE_COL: i32 = 230;

/// A page set like the IRS wage bracket tables (#4126): a title centred on the table in the top band, two lines
/// of column heads below the band, then the rows. The title carries the untyped tag; the column heads carry it
/// when `tagged_heads`, as a producer that repeats a table's header rows on every page tags them; the rows do not.
fn stacked_header_page(tagged_heads: bool) -> Page {
    let heads = tagged_heads.then_some(UNTYPED);
    let at = |tag, rows, col, text: &str| cell_at([0, 0, 612, 792], 0, tag, rows, col, text);
    let mut lines = vec![
        at(Some(UNTYPED), 5, TABLE_COLUMNS[0], RUNNING_HEAD),
        at(Some(UNTYPED), 50, CENTRED_TITLE_COL, CENTRED_TITLE),
        at(heads, 85, TABLE_COLUMNS[0], "Wage"),
        at(heads, 85, TABLE_COLUMNS[2], "Allowances"),
        at(heads, 100, TABLE_COLUMNS[0], "At least"),
    ];
    for row in 0..5 {
        for (index, col) in TABLE_COLUMNS.into_iter().enumerate() {
            lines.push(at(
                None,
                120 + 12 * row,
                col,
                &format!("{}", 1000 + 100 * row + index as i32),
            ));
        }
    }
    Page::new(lines)
}

#[test]
fn untyped_title_centred_on_tagged_header_rows_of_a_table_is_kept_gh4126() {
    let pages = [stacked_header_page(true)];
    assert_count(&pages, CENTRED_TITLE, "centred title over tagged heads", |_| 1);
    assert_count(&pages, "Allowances", "tagged column head below the band", |_| 1);
    assert_count(
        &pages,
        RUNNING_HEAD,
        "flush running head above the title",
        |(headers, _)| usize::from(headers),
    );
}

#[test]
fn untyped_centred_title_over_untagged_text_far_from_the_rows_is_still_a_running_line_gh4126() {
    let pages = [stacked_header_page(false)];
    assert_count(&pages, "Allowances", "untagged column head", |_| 1);
    assert_count(
        &pages,
        CENTRED_TITLE,
        "centred title over untagged heads",
        |(headers, _)| usize::from(headers),
    );
}

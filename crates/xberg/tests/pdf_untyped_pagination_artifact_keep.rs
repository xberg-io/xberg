#![cfg(feature = "pdf")]

//! A line tagged `/Artifact << /Type /Pagination >>` with no subtype names no region, so its position
//! decides. In the top or bottom band of the page it is pagination: it is dropped with both content filter
//! settings off and kept when `include_headers` or `include_footers` is on. In the page body, such as a
//! column header, it is ordinary text in every mode. Every page is built from scratch.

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
}

fn line(tag: Option<&'static str>, y: i32, text: &str) -> Line {
    Line {
        tag,
        x: 72,
        y,
        text: text.to_string(),
    }
}

struct Page {
    media_box: [i32; 4],
    crop_box: Option<[i32; 4]>,
    rotate: i32,
    pad_bytes: usize,
    wrap_cm: bool,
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
            lines,
        }
    }

    fn content(&self) -> String {
        let mut content = String::new();
        while content.len() < self.pad_bytes {
            content.push_str("q Q\n");
        }
        for line in &self.lines {
            // On a turned page the text is drawn turned back, so it reads upright on the display.
            let place = match self.rotate {
                90 => format!("0 1 -1 0 {} {} Tm", line.x, line.y),
                270 => format!("0 -1 1 0 {} {} Tm", line.x, line.y),
                180 => format!("-1 0 0 -1 {} {} Tm", line.x, line.y),
                _ => format!("1 0 0 1 {} {} Tm", line.x, line.y),
            };
            let show = format!("BT /F1 10 Tf {place} ({}) Tj ET\n", line.text);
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
        disable_ocr: true,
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

#[test]
fn layout_artifact_is_dropped_even_with_both_settings_on() {
    assert_count(&[footer_page(LAYOUT)], FOOTER, "layout artifact", |_| 0);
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
    let (open, close) = tag.map_or((String::new(), ""), |tag| {
        (format!("/Artifact << {tag} >> BDC\n"), "EMC\n")
    });
    let step = right_x - 117.2;
    let content = format!(
        "BT /F1 10 Tf 1 0 0 1 72 600 Tm ({BODY}) Tj ET\n{open}BT /F1 12 Tf 1 0 0 1 100 500 Tm (RP) Tj \
         /F2 8 Tf 17.2 4.5 Td <01> Tj /F1 12 Tf {step} -4.5 Td (\\)) Tj ET\n{close}"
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

/// An untyped pagination tag in the body is body text, so a prime inside it is a prime between two
/// operands like any other. The reading-order passes see the tag as extracted, and the prime capture
/// sees the tag typed by its position.
#[test]
fn a_prime_inside_an_untyped_tag_in_the_body_stays_with_its_operands() {
    let plain = extract(&prime_page(None, 119.7), OFF);
    let apart = extract(&prime_page(None, 160.0), OFF);
    assert!(plain.contains("RP"), "the page keeps its operand: {plain}");
    assert_ne!(
        plain, apart,
        "control: a right operand that is not adjacent leaves no prime witness, and the page reads differently"
    );
    for mode in MODES {
        let tagged = extract(&prime_page(Some(UNTYPED), 119.7), mode);
        let plain = extract(&prime_page(None, 119.7), mode);
        assert_eq!(
            tagged, plain,
            "headers={} footers={}: the tag must not change how the prime reads",
            mode.0, mode.1
        );
    }
}

const TABLE_HEADER: &str = "And your filing status is-";
const TABLE_PAGE_NUMBER: &str = "(Continued)";
const TABLE_RUNNING_HEAD: &str = "Harbor Ledger Annual Digest";
/// The top of a spanning line that the table takes in as a cell of its first row.
const NEAR_TOP: f32 = 60.0;
/// The top of a spanning line that sits above the table text and outside the table box, so that the line
/// stays a paragraph of its own and is not a table cell.
const ABOVE_TOP: f32 = 58.0;

/// Draws one line of text `top` points below the top edge of a 612 by 792 page. A line with a `tag` is wrapped in
/// that artifact tag.
fn table_line(content: &mut String, tag: Option<&str>, bold: bool, x: f32, top: f32, size: f32, text: &str) {
    let font = if bold { "F2" } else { "F1" };
    let show = format!("BT /{font} {size} Tf {x:.2} {:.2} Td ({text}) Tj ET\n", 792.0 - top);
    match tag {
        Some(tag) => content.push_str(&format!("/Artifact << {tag} >> BDC {show}EMC\n")),
        None => content.push_str(&show),
    }
}

/// One panel of a printed credit table: a spanning header line 2 points above the first label row, three
/// label rows, a row of group numbers and thirty rows of amounts. The table text carries the untyped tag.
fn table_panel(content: &mut String, x0: f32, first_amount: i32, header: Option<(&str, f32)>) {
    if let Some((tag, top)) = header {
        table_line(content, Some(tag), false, x0 + 120.0, top, 9.0, TABLE_HEADER);
    }
    for (top, left, middle, right) in [
        (
            71.0,
            "If the amount you",
            "Single, head of household,",
            "Married filing jointly",
        ),
        (78.0, "are looking up from", "or qualifying surviving", "and you have-"),
        (85.0, "the worksheet is-", "spouse and you have-", ""),
    ] {
        table_line(content, None, false, x0, top, 6.5, left);
        table_line(content, None, true, x0 + 75.0, top, 6.5, middle);
        if !right.is_empty() {
            table_line(content, None, true, x0 + 175.0, top, 6.5, right);
        }
    }
    for group_x in [x0 + 80.0, x0 + 175.0] {
        for index in 0..4 {
            table_line(
                content,
                Some(UNTYPED),
                false,
                group_x + 22.0 * index as f32,
                95.0,
                6.5,
                &index.to_string(),
            );
        }
    }
    table_line(content, Some(UNTYPED), false, x0, 107.0, 6.5, "At least But less");
    table_line(content, Some(UNTYPED), false, x0 + 120.0, 107.0, 6.5, "Your credit is-");
    table_line(content, Some(UNTYPED), false, x0 + 215.0, 107.0, 6.5, "Your credit is-");
    table_line(content, Some(UNTYPED), false, x0 + 40.0, 114.0, 6.5, "than");
    for row in 0..30 {
        let top = 125.0 + 7.0 * row as f32;
        let amount = first_amount + 50 * row;
        table_line(content, Some(UNTYPED), false, x0, top, 6.5, &format!("{amount}"));
        table_line(
            content,
            Some(UNTYPED),
            false,
            x0 + 40.0,
            top,
            6.5,
            &format!("{}", amount + 50),
        );
        for index in 0..4 {
            let left = (900 - 8 * row - 700 * i32::from(index == 0)).max(0);
            let right = 1900 + 8 * row + 1000 * index;
            table_line(
                content,
                Some(UNTYPED),
                false,
                x0 + 80.0 + 22.0 * index as f32,
                top,
                6.5,
                &left.to_string(),
            );
            table_line(
                content,
                Some(UNTYPED),
                false,
                x0 + 175.0 + 22.0 * index as f32,
                top,
                6.5,
                &right.to_string(),
            );
        }
    }
}

/// A page with two table panels, a title, a bottom band that holds the untyped words `(Continued)` and a page
/// number, and optionally a running head far above the table. `header` is the tag and the top of the
/// spanning line of each panel, or `None` for no such line.
fn table_pdf(header: Option<(&str, f32)>, running_head: bool) -> Vec<u8> {
    let mut content = String::new();
    table_line(
        &mut content,
        None,
        true,
        42.0,
        31.0,
        9.0,
        "Earned Income Credit (EIC) Table - Continued",
    );
    if running_head {
        table_line(&mut content, Some(UNTYPED), false, 400.0, 18.0, 8.0, TABLE_RUNNING_HEAD);
    }
    table_panel(&mut content, 42.0, 44000, header);
    table_panel(&mut content, 310.0, 47200, header);
    table_line(&mut content, Some(UNTYPED), false, 280.0, 760.0, 6.5, TABLE_PAGE_NUMBER);
    table_line(&mut content, Some(UNTYPED), false, 300.0, 774.0, 6.5, "23");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [5 0 R] /Count 1 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 6 0 R \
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

/// How often `text` occurs in the Markdown of `pdf` in each of the four modes.
fn table_counts(pdf: &[u8], text: &str) -> [usize; 4] {
    MODES.map(|mode| extract(pdf, mode).matches(text).count())
}

#[test]
fn a_header_line_that_a_table_claims_is_kept_in_every_mode() {
    // Both spanning lines sit 3 points above the table box, less than one line height, and carry the untyped
    // tag in the top band. The table claims them, so they are table text and not page furniture.
    let bytes = table_pdf(Some((UNTYPED, NEAR_TOP)), false);
    assert_eq!(table_counts(&bytes, "filing status"), [2, 2, 2, 2]);
}

#[test]
fn a_typed_header_line_above_a_table_follows_only_the_header_setting() {
    let bytes = table_pdf(Some((TYPED_HEADER, NEAR_TOP)), false);
    assert_eq!(table_counts(&bytes, "filing status"), [0, 2, 0, 2]);
}

#[test]
fn a_running_head_far_above_a_table_follows_only_the_header_setting() {
    let bytes = table_pdf(None, true);
    assert_eq!(table_counts(&bytes, TABLE_RUNNING_HEAD), [0, 1, 0, 1]);
}

#[test]
fn a_page_number_in_the_bottom_band_below_a_table_follows_the_band_rule() {
    let bytes = table_pdf(Some((UNTYPED, NEAR_TOP)), false);
    assert_eq!(table_counts(&bytes, TABLE_PAGE_NUMBER), [0, 1, 1, 1]);
}

#[test]
fn a_kept_header_line_above_a_table_box_is_not_added_a_second_time() {
    // The line is a paragraph above the table box. With the headers shown, the content filter already keeps it,
    // so the table must not claim it again: each of the two lines shows once in every mode.
    let bytes = table_pdf(Some((UNTYPED, ABOVE_TOP)), false);
    assert_eq!(table_counts(&bytes, "filing status"), [2, 2, 2, 2]);
}

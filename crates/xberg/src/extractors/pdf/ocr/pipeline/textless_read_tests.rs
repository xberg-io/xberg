//! A page sent to OCR for its uncovered text is read without its native glyphs, and keeps its native
//! lines beside the read.

use super::*;
use crate::core::config::OcrConfig;
use crate::plugins::set::PluginSet;
use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use crate::types::ocr_elements::OcrElementLevel;
use std::sync::Arc;

const BACKEND: &str = "textless-read-backend";
const NATIVE: &str = "Admission $4 at the door";
const READ: &str = "Scanned notice about the library\nThe committee met on Tuesday to discuss the budget.";
const PICTURE_LINE: &str = "Posters say Admission $4 at the door every Sunday.";
/// The top of the native line, in points from the top of the page.
const NATIVE_TOP: f64 = 42.0;

/// What the backend reads.
#[derive(Clone, Copy)]
enum Read {
    /// `READ`. Ink where the native line stands adds that line, with its sign misread.
    Ink,
    /// These lines, with no position.
    Plain(&'static [&'static str]),
    /// These lines, each with its top in points from the top of the page.
    Placed(&'static [(&'static str, f64)]),
    /// Tables alone: the first cell of each, with its top in points from the top of the page.
    Tables(&'static [(&'static str, f64)]),
    /// One table alone, with its first cell and no position.
    TableWithoutPlace(&'static str),
}

impl Plugin for Read {
    fn name(&self) -> &str {
        BACKEND
    }
    fn version(&self) -> String {
        "1.0.0".to_owned()
    }
    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

/// A table of two rows of a backend for a `width` by `height` raster of the 200 by 100 page.
fn placed_table((head, top): (&str, f64), width: f64, height: f64) -> crate::types::Table {
    let (sx, sy) = (width / 200.0, height / 100.0);
    let row = |cells: [&str; 2]| cells.map(str::to_owned).to_vec();
    let cells = vec![row([head, "Count"]), row(["Total", "137"])];
    crate::types::Table {
        cells,
        page_number: 1,
        bounding_box: Some(crate::types::BoundingBox {
            x0: 20.0 * sx,
            y0: top * sy,
            x1: 180.0 * sx,
            y1: (top + 20.0) * sy,
        }),
        ..Default::default()
    }
}

/// The document of a line-level backend for a `width` by `height` raster of the 200 by 100 page.
fn placed_document(lines: &[(&str, f64)], width: f64, height: f64) -> InternalDocument {
    let (sx, sy) = (width / 200.0, height / 100.0);
    let mut document = InternalDocument::new("pdf");
    for &(line, top) in lines {
        let level = OcrElementLevel::Line;
        let mut element = InternalElement::text(ElementKind::OcrText { level }, line, 0);
        element.bbox = Some(crate::types::BoundingBox {
            x0: 20.0 * sx,
            y0: top * sy,
            x1: 180.0 * sx,
            y1: (top + 12.0) * sy,
        });
        document.push_element(element);
    }
    document
}

#[async_trait::async_trait]
impl OcrBackend for Read {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, bytes: &[u8], _: &OcrConfig) -> crate::Result<crate::ExtractedDocument> {
        let image = image::load_from_memory(bytes).expect("a page image").to_luma8();
        let (width, height) = image.dimensions();
        let text = |lines: &[&str]| crate::ExtractedDocument {
            content: lines.join("\n"),
            ..Default::default()
        };
        Ok(match *self {
            Self::Plain(lines) => text(lines),
            Self::Placed(lines) => {
                let content: Vec<&str> = lines.iter().map(|&(line, _)| line).collect();
                crate::ExtractedDocument {
                    ocr_internal_document: Some(placed_document(lines, width.into(), height.into())),
                    ..text(&content)
                }
            }
            Self::Tables(heads) => {
                let table = |&head| placed_table(head, width.into(), height.into());
                let tables: Vec<_> = heads.iter().map(table).map(Arc::new).collect();
                let content: Vec<String> = tables
                    .iter()
                    .map(|table| crate::types::table_to_markdown(table))
                    .collect();
                crate::ExtractedDocument {
                    content: content.join("\n\n"),
                    tables,
                    ..Default::default()
                }
            }
            Self::TableWithoutPlace(head) => {
                let table = crate::types::Table {
                    bounding_box: None,
                    ..placed_table((head, 0.0), width.into(), height.into())
                };
                crate::ExtractedDocument {
                    content: crate::types::table_to_markdown(&table),
                    tables: vec![Arc::new(table)],
                    ..Default::default()
                }
            }
            Self::Ink => {
                // The native line stands in the middle band of the page; the picture stands below it. ~keep
                let rows = height * 3 / 10..height * 7 / 10;
                let inked = rows
                    .into_iter()
                    .any(|y| (0..width).any(|x| image.get_pixel(x, y)[0] < 128));
                let misread = inked.then_some("Admission S4 at the door");
                text(&std::iter::once(READ).chain(misread).collect::<Vec<_>>())
            }
        })
    }
}

/// A page of 200 by 100 points as it is shown.
#[derive(Clone, Copy, Debug, Default)]
struct Page {
    /// The lower left corner of its MediaBox.
    corner: (i32, i32),
    /// Its `/Rotate`. The page shows the same whatever the turn.
    rotate: i32,
    /// The native line does not paint.
    hidden: bool,
}

/// `page` with `NATIVE` as native text in its middle and a filled block, the picture, at its foot.
fn pdf(page: Page) -> bytes::Bytes {
    let (x, y) = page.corner;
    let rotate = page.rotate;
    let (width, height, matrix) = match rotate {
        90 => (100, 200, format!("0 1 -1 0 {} {y}", x + 100)),
        180 => (200, 100, format!("-1 0 0 -1 {} {}", x + 200, y + 100)),
        270 => (100, 200, format!("0 -1 1 0 {x} {}", y + 200)),
        _ => (200, 100, format!("1 0 0 1 {x} {y}")),
    };
    let mode = if page.hidden { 3 } else { 0 };
    let media_box = format!("{x} {y} {} {}", x + width, y + height);
    let content = format!("{matrix} cm BT {mode} Tr /F1 12 Tf 20 48 Td ({NATIVE}) Tj ET 20 6 120 14 re f");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [{media_box}] /Rotate {rotate} \
             /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>"
        ),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for offset in &offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    let trailer = format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        offsets.len() + 1
    );
    bytes.extend_from_slice(trailer.as_bytes());
    bytes::Bytes::from(bytes)
}

/// The page listed as a sparse body, then as margin-only: `(preserve_native, band_kept)`.
const LISTS: [(&[u32], &[u32]); 2] = [(&[1], &[]), (&[], &[1])];

/// The selected-page route of the page: its text, and the lines of its page document.
async fn read_page(read: Read, list: (&[u32], &[u32])) -> (String, Vec<String>) {
    read_page_with_script(read, list, &[]).await
}

/// [`read_page`] with the pages whose native script the read keeps.
async fn read_page_with_script(read: Read, list: (&[u32], &[u32]), native_script: &[u32]) -> (String, Vec<String>) {
    read_page_with(
        Page::default(),
        read,
        list,
        native_script,
        #[cfg(feature = "layout-detection")]
        MixedLayoutInputs::Resolve(None),
    )
    .await
}

async fn read_page_with(
    page: Page,
    read: Read,
    (preserve, band): (&[u32], &[u32]),
    native_script: &[u32],
    #[cfg(feature = "layout-detection")] layout: MixedLayoutInputs<'_>,
) -> (String, Vec<String>) {
    let boundaries = [crate::types::PageBoundary {
        byte_start: 0,
        byte_end: NATIVE.len(),
        page_number: 1,
    }];
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND.to_owned(),
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    }
    .with_plugin_set(PluginSet::with_only_ocr_backend(Arc::new(read)));
    let run = extract_mixed_ocr_native_with_layout_inputs(
        NATIVE,
        &boundaries,
        MixedOcrPageSelection {
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            probe_reads: None,
            ocr: &[1],
            single_block: &[],
            preserve_native: preserve,
            native_script,
            band_kept: band,
            textless: &[1],
            refused_layer: &[],
            native_layers: Some(NativeLayerSelection {
                text: Arc::new(ahash::AHashMap::from([(1, NATIVE.to_owned())])),
                visible_margins: Vec::new(),
            }),
            hidden_layer_backend: None,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            single_native_type0_page: None,
            raster_dpis: None,
        },
        &pdf(page),
        &config,
        AllPagesFailedPolicy::PreserveNative,
        #[cfg(feature = "layout-detection")]
        layout,
    )
    .await
    .unwrap_or_else(|failed| panic!("the page reads: {:?}", failed.error));
    let lines = run.pages.structured_pages.get(&1).map_or_else(Vec::new, |document| {
        document.elements.iter().map(|element| element.text.clone()).collect()
    });
    (run.pages.text, lines)
}

#[tokio::test]
async fn native_glyphs_are_not_in_the_ocr_raster_of_a_sent_page() {
    for list in LISTS {
        let (text, _) = read_page(Read::Ink, list).await;
        assert!(text.contains("committee met"), "{text:?}");
        assert!(!text.contains("S4"), "the read saw native ink: {text:?}");
        assert_eq!(text.matches(NATIVE).count(), 1, "the native line stays once: {text:?}");
    }
}

/// The raster of the layout stage has ink where the native line stands. The page is rendered anew for its read.
#[cfg(feature = "layout-detection")]
#[tokio::test]
async fn a_layout_raster_with_native_glyphs_is_not_read() {
    let raster = image::GrayImage::from_fn(400, 200, |_, y| {
        image::Luma([if (90..110).contains(&y) { 0 } else { 255 }])
    });
    let layout = (
        vec![image::DynamicImage::ImageLuma8(raster)],
        vec![crate::layout::DetectionResult::new(400, 200, Vec::new())],
    );
    for list in LISTS {
        let layout = MixedLayoutInputs::Prepared(Some(&layout), None);
        let (text, _) = read_page_with(Page::default(), Read::Ink, list, &[], layout).await;
        assert!(text.contains("committee met"), "{text:?}");
        assert!(!text.contains("S4"), "the read saw the layout raster: {text:?}");
    }
}

#[tokio::test]
async fn a_read_line_that_lacks_a_loose_mark_of_the_native_line_stays_in_its_place() {
    const LINES: &[(&str, f64)] = &[
        ("Notice of the library", 2.0),
        ("Admission $4 at the door.", NATIVE_TOP),
        ("The committee met on Tuesday.", 75.0),
    ];
    for list in LISTS {
        let (text, document) = read_page(Read::Placed(LINES), list).await;
        for text in [text, document.join("\n")] {
            assert_eq!(text.matches("Admission").count(), 1, "{text:?}");
            let place = |part: &str| text.find(part).unwrap_or_else(|| panic!("no {part:?} in {text:?}"));
            assert!(place("Notice") < place("Admission"), "{text:?}");
            assert!(place("Admission") < place("committee"), "{text:?}");
        }
    }
}

#[tokio::test]
async fn a_native_line_with_a_misread_sign_is_printed_once() {
    for list in LISTS {
        let (text, _) = read_page(Read::Ink, list).await;
        assert_eq!(text.matches("Admission").count(), 1, "{text:?}");
    }
}

#[tokio::test]
async fn a_native_line_is_kept_when_a_read_without_positions_holds_its_words() {
    for list in LISTS {
        let (text, _) = read_page(Read::Plain(&[PICTURE_LINE]), list).await;
        assert_eq!(text.matches(NATIVE).count(), 2, "{text:?}");
    }
}

#[tokio::test]
async fn a_native_line_is_kept_when_the_read_holds_its_words_in_another_place() {
    for list in LISTS {
        let (text, _) = read_page(Read::Placed(&[(PICTURE_LINE, 75.0)]), list).await;
        assert_eq!(text.matches(NATIVE).count(), 2, "{text:?}");
    }
}

#[tokio::test]
async fn a_native_line_that_the_read_holds_in_its_place_is_printed_once() {
    const LINES: &[(&str, f64)] = &[(NATIVE, NATIVE_TOP), ("The committee met on Tuesday.", 75.0)];
    for list in LISTS {
        let (text, document) = read_page(Read::Placed(LINES), list).await;
        assert_eq!(text.matches(NATIVE).count(), 1, "{text:?}");
        assert_eq!(document.join("\n").matches(NATIVE).count(), 1, "{document:?}");
    }
}

#[tokio::test]
async fn a_native_line_that_follows_the_whole_read_enters_the_page_document_once() {
    const LINES: &[(&str, f64)] = &[("Notice of the library", 2.0), ("The committee met on Tuesday.", 20.0)];
    for list in LISTS {
        let (text, document) = read_page(Read::Placed(LINES), list).await;
        assert!(
            text.trim_end().ends_with(NATIVE),
            "the line stands below the read: {text:?}"
        );
        assert_eq!(text.matches(NATIVE).count(), 1, "{text:?}");
        assert_eq!(document.join("\n").matches(NATIVE).count(), 1, "{document:?}");
    }
}

#[tokio::test]
async fn a_page_whose_native_script_the_read_keeps_takes_no_native_line() {
    for list in LISTS {
        let (text, _) = read_page_with_script(Read::Plain(&[PICTURE_LINE]), list, &[1]).await;
        assert_eq!(text.matches(NATIVE).count(), 1, "{text:?}");
    }
}

/// The pages that show the same as the page with its corner at zero and no turn.
fn turned_pages(hidden: bool) -> Vec<Page> {
    let mut pages = Vec::new();
    for corner in [(0, 0), (30, -60)] {
        pages.extend([0, 90, 180, 270].map(|rotate| Page { corner, rotate, hidden }));
    }
    pages
}

async fn text_of(page: Page, read: Read) -> String {
    let (text, _) = read_page_with(
        page,
        read,
        LISTS[0],
        &[],
        #[cfg(feature = "layout-detection")]
        MixedLayoutInputs::Resolve(None),
    )
    .await;
    text
}

/// The second line of the read moves past the native line in small steps. At each step a page with a corner and
/// a turn gives the text of the page without them.
#[tokio::test]
async fn a_native_line_goes_to_its_place_on_a_page_with_a_corner_and_a_turn() {
    const BELOW: Read = Read::Placed(&[("Notice of the library", 2.0), ("The committee met on Tuesday.", 75.0)]);
    const READS: [Read; 9] = [
        BELOW,
        Read::Placed(&[("Notice of the library", 2.0), ("The committee met on Tuesday.", 46.0)]),
        Read::Placed(&[("Notice of the library", 2.0), ("The committee met on Tuesday.", 43.0)]),
        Read::Placed(&[("Notice of the library", 2.0), ("The committee met on Tuesday.", 36.0)]),
        Read::Placed(&[(NATIVE, 45.0), ("The committee met on Tuesday.", 75.0)]),
        Read::Placed(&[(NATIVE, 55.0), ("The committee met on Tuesday.", 75.0)]),
        Read::Tables(&[("Notice", 2.0), ("committee", 75.0)]),
        Read::Tables(&[("Notice", 2.0), ("committee", 49.0)]),
        Read::Tables(&[("Notice", 2.0), ("committee", 43.0)]),
    ];
    let between = text_of(Page::default(), BELOW).await;
    let places = ["Notice", NATIVE, "committee"].map(|part| between.find(part));
    assert!(!places.contains(&None) && places.is_sorted(), "{between:?}");

    let mut faults = Vec::new();
    for (step, read) in READS.into_iter().enumerate() {
        let expected = text_of(Page::default(), read).await;
        for page in turned_pages(false) {
            let text = text_of(page, read).await;
            if text != expected {
                faults.push(format!("read {step} {page:?}: {text:?}, not {expected:?}"));
            }
        }
    }
    assert!(faults.is_empty(), "{faults:#?}");
}

/// A native line that does not paint goes when a cell of the read prints it, and a painted one stays.
#[tokio::test]
async fn a_hidden_line_in_a_table_goes_on_a_page_with_a_corner_and_a_turn() {
    const TABLES: Read = Read::Tables(&[("Notice", 2.0), (NATIVE, 75.0)]);
    let mut faults = Vec::new();
    for (hidden, count) in [(false, 2), (true, 1)] {
        for page in turned_pages(hidden) {
            let text = text_of(page, TABLES).await;
            if text.matches(NATIVE).count() != count {
                faults.push(format!("{page:?}: {text:?}"));
            }
        }
    }
    assert!(faults.is_empty(), "{faults:#?}");
}

/// A table without a position still prints its cells, so a line of the text layer that does not paint goes.
#[tokio::test]
async fn a_hidden_line_goes_when_a_table_without_a_position_prints_it() {
    let hidden = Page {
        hidden: true,
        ..Page::default()
    };
    for (page, count) in [(hidden, 1), (Page::default(), 2)] {
        let text = text_of(page, Read::TableWithoutPlace(NATIVE)).await;
        assert_eq!(text.matches(NATIVE).count(), count, "{page:?}: {text:?}");
        assert_eq!(text.matches("137").count(), 1, "{page:?}: {text:?}");
    }
}

/// Without a position for any part of the read, a line that does not paint stays when no cell prints it.
#[tokio::test]
async fn a_hidden_line_stays_when_no_table_of_a_read_without_positions_prints_it() {
    let page = Page {
        hidden: true,
        ..Page::default()
    };
    for (read, count) in [
        (Read::Plain(&["Scanned notice about the library"]), 1),
        (Read::Plain(&["Scanned notice about the library", PICTURE_LINE]), 2),
        (Read::TableWithoutPlace("Notice of the library"), 1),
    ] {
        let text = text_of(page, read).await;
        assert_eq!(text.matches(NATIVE).count(), count, "{text:?}");
    }
}

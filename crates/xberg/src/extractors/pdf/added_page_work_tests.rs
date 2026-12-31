//! Whole reads of pages that only the measure of uncovered marks adds to OCR, with less render work than they need.

use crate::core::config::{ExtractionConfig, OcrMode, OutputFormat, PageConfig};
use crate::pdf::native::added_page_work::testing::{Event, limit_next};
use crate::pdf::native::added_page_work::{AddedPageWork, MAX_PAGE_WORK};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

/// The result of an automatic read of `pdf` whose added pages may use `limit` units each.
async fn read_within(pdf: &[u8], format: &OutputFormat, limit: u64) -> (Value, Arc<AddedPageWork>) {
    read_with(pdf, format, limit_next(limit, limit), None).await
}

/// The result of an automatic read of `pdf` that takes `threads` pages at a time.
async fn read_with(
    pdf: &[u8],
    format: &OutputFormat,
    work: Arc<AddedPageWork>,
    threads: Option<usize>,
) -> (Value, Arc<AddedPageWork>) {
    (read_in(pdf, format, OcrMode::Auto, threads).await, work)
}

/// The result of a read of `pdf` whose pages `read` alone go to OCR, by the page list of the user.
async fn read_only(pdf: &[u8], format: &OutputFormat, read: &[usize]) -> Value {
    let pages = read.iter().map(|&page| page as u32 + 1).collect();
    read_in(pdf, format, OcrMode::ForcePages { pages }, None).await
}

async fn read_in(pdf: &[u8], format: &OutputFormat, ocr_mode: OcrMode, threads: Option<usize>) -> Value {
    let mut config = config_of(format, ocr_mode);
    config.runtime.max_threads = threads;
    read_by(pdf, &config).await
}

fn config_of(format: &OutputFormat, ocr_mode: OcrMode) -> ExtractionConfig {
    ExtractionConfig {
        ocr_mode,
        ocr: Some(Default::default()),
        use_cache: false,
        include_document_structure: true,
        output_format: format.clone(),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    }
}

async fn read_by(pdf: &[u8], config: &ExtractionConfig) -> Value {
    // The public entry points extract on another thread, where the limit of `work` is not set. ~keep
    let result = crate::core::extractor::extract_bytes(pdf, "application/pdf", config)
        .await
        .expect("extract the file");
    let mut result = serde_json::to_value(result).unwrap();
    // The time that a read takes differs from read to read. ~keep
    result["metadata"]["extraction_duration_ms"] = Value::Null;
    result
}

fn text(result: &Value) -> &str {
    result["content"].as_str().expect("the text")
}

/// How often `result` prints each word.
fn words(result: &Value) -> BTreeMap<String, usize> {
    words_of(text(result))
}

fn words_of(text: &str) -> BTreeMap<String, usize> {
    let mut words = BTreeMap::new();
    for word in text.split_whitespace() {
        *words.entry(word.to_owned()).or_default() += 1;
    }
    words
}

/// Cuts each render of a read in the middle of its work. A page cut in the check or in the render that OCR reads has
/// the result of a page that is not added: the text, tables, pages, warnings, failures and method. A page cut in a
/// later render keeps its read, loses no word of the native text and prints none more often.
async fn cut_each_render(pdf: &[u8]) {
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let (native, work) = read_within(pdf, &format, 0).await;
        assert_eq!(work.events(), [], "{format:?}: a page without work is not rendered");
        let (full, work) = read_within(pdf, &format, MAX_PAGE_WORK).await;
        assert_ne!(text(&native), text(&full), "{format:?}: the page is read");
        let events = work.events();
        let settled = events
            .iter()
            .position(|event| *event == Event::Settled)
            .expect("a batch");
        let mut used = 0;
        for (at, event) in events.iter().enumerate() {
            let Event::Render(page, units) = *event else { continue };
            assert_eq!(page, 0, "the file has one page");
            let case = format!("{format:?}: render {at} of {events:?}");
            let (cut, _) = read_within(pdf, &format, used + units / 2).await;
            used += units;
            if at < settled {
                assert_eq!(cut, native, "{case}");
                continue;
            }
            let (native, full, cut) = (words(&native), words(&full), words(&cut));
            for (word, count) in &native {
                let printed = cut.get(word).copied().unwrap_or(0);
                assert!(printed >= *count, "{case}: {word:?} is lost");
                let without_the_cut = full.get(word).copied().unwrap_or(0);
                assert!(
                    printed <= without_the_cut,
                    "{case}: {word:?} is printed {printed} times"
                );
            }
        }
        assert!(used <= MAX_PAGE_WORK);
    }
}

#[tokio::test]
async fn drawn_letters_cut_in_any_render_keep_the_native_text() {
    cut_each_render(include_bytes!(
        "../../../tests/fixtures/ocr/drawn_letters_4790/two_lines.pdf"
    ))
    .await;
}

#[tokio::test]
async fn a_scan_between_typed_lines_cut_in_any_render_keeps_the_native_text() {
    cut_each_render(include_bytes!(
        "../../../tests/fixtures/ocr/drawn_letters_4790/issue_scan.pdf"
    ))
    .await;
}

#[tokio::test]
async fn a_typed_table_without_rules_cut_in_any_render_keeps_the_native_text() {
    cut_each_render(include_bytes!(
        "../../../tests/fixtures/ocr/typed_table_over_scan_4836/typed_table_without_rules.pdf"
    ))
    .await;
}

/// `two_lines.pdf` with one page for each of `added`: the content that the page paints before its own.
fn pages_of_drawn_letters(added: &[&str]) -> Vec<u8> {
    use lopdf::{Object, Stream, dictionary};
    let mut pdf = lopdf::Document::load_mem(include_bytes!(
        "../../../tests/fixtures/ocr/drawn_letters_4790/two_lines.pdf"
    ))
    .unwrap();
    let first = pdf.get_pages()[&1];
    let own = pdf.get_page_content(first);
    // A render that loads this font has a warning and loses no ink.
    let font = pdf.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type3", "FontBBox" => vec![0.into(), 0.into(), 1.into(), 1.into()],
        "FontMatrix" => vec![1.into(), 0.into(), 0.into(), 1.into(), 0.into(), 0.into()],
        "CharProcs" => dictionary! {}, "FirstChar" => 32, "LastChar" => 32, "Widths" => vec![0.into()],
        "Encoding" => dictionary! { "Type" => "Encoding", "Differences" => Vec::<Object>::new() },
    });
    let page = pdf.get_object(first).unwrap().as_dict().unwrap().clone();
    let parent = page.get(b"Parent").unwrap().as_reference().unwrap();
    let mut resources = match page.get(b"Resources").unwrap() {
        Object::Reference(id) => pdf.get_object(*id).unwrap().as_dict().unwrap().clone(),
        resources => resources.as_dict().unwrap().clone(),
    };
    let mut fonts = match resources.get(b"Font").unwrap() {
        Object::Reference(id) => pdf.get_object(*id).unwrap().as_dict().unwrap().clone(),
        fonts => fonts.as_dict().unwrap().clone(),
    };
    fonts.set("Notice", font);
    resources.set("Font", fonts);
    let kids: Vec<Object> = added
        .iter()
        .map(|before| {
            let content = [format!("q {before} Q ").as_bytes(), &own].concat();
            let content = pdf.add_object(Stream::new(dictionary! {}, content));
            let mut page = page.clone();
            page.set("Contents", content);
            // The engine warns of a font once in a document, for the page that loads it first.
            if before.contains("/Notice") {
                page.set("Resources", resources.clone());
            }
            pdf.add_object(page).into()
        })
        .collect();
    let pages = pdf.get_object_mut(parent).unwrap().as_dict_mut().unwrap();
    pages.set("Count", kids.len() as i64);
    pages.set("Kids", kids);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    bytes
}

fn page(result: &Value, index: usize) -> &Value {
    &result["pages"][index]
}

#[tokio::test]
async fn a_page_cut_in_any_render_leaves_no_warning_of_its_render() {
    let pdf = pages_of_drawn_letters(&["BT /Notice 9 Tf ( ) Tj ET"]);
    let (full, _) = read_within(&pdf, &OutputFormat::Plain, MAX_PAGE_WORK).await;
    let warnings = full["processing_warnings"].to_string();
    assert!(
        warnings.contains("rendering logged a warning"),
        "the read has a warning: {warnings}"
    );
    cut_each_render(&pdf).await;
}

#[tokio::test]
async fn a_page_over_its_limit_leaves_the_page_beside_it_read() {
    let background = "1 g 0 0 612 792 re f ".repeat(200);
    for pages in [["", &background], [&background, ""]] {
        let dear = usize::from(pages[0].is_empty());
        let pdf = pages_of_drawn_letters(&pages);
        for format in [OutputFormat::Plain, OutputFormat::Markdown] {
            let alone = read_only(&pdf, &format, &[1 - dear]).await;
            let (full, work) = read_within(&pdf, &format, MAX_PAGE_WORK).await;
            let renders = |of: usize| {
                work.events()
                    .into_iter()
                    .filter_map(|event| match event {
                        Event::Render(page, units) if page == of => Some(units),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            let (used, beside) = (renders(dear), renders(1 - dear).iter().sum::<u64>());
            assert_ne!(page(&full, dear), page(&alone, dear), "{format:?}: both pages are read");
            assert!(used[0] > 4 * beside, "{used:?} beside {beside}");
            // The first limit ends in the check of the page, the second in its read.
            let (refused, _) = read_within(&pdf, &format, used[0] / 2).await;
            let (stopped, _) = read_within(&pdf, &format, used[0] + used[1] / 2).await;
            assert_eq!(page(&refused, dear), page(&alone, dear), "{format:?}: page {dear}");
            assert_eq!(stopped, refused, "{format:?}: page {dear} of {used:?}");
            // The page beside it is read. Its line breaks follow the other pages of the file.
            let words = |of: &Value| words_of(page(of, 1 - dear)["content"].as_str().expect("the page text"));
            assert_eq!(words(&refused), words(&full), "{format:?}: page {}", 1 - dear);
        }
    }
}

#[tokio::test]
async fn the_pages_after_the_work_of_the_document_keep_the_native_text_with_any_number_of_threads() {
    let one = pages_of_drawn_letters(&[""]);
    let pdf = pages_of_drawn_letters(&[""; 5]);
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let (_, work) = read_within(&one, &format, MAX_PAGE_WORK).await;
        let events = work.events();
        let settled = events
            .iter()
            .position(|event| *event == Event::Settled)
            .expect("a batch");
        let Event::Render(0, read) = events[settled - 1] else {
            panic!("the batch renders the page: {events:?}");
        };
        let check = work.spent() - read;
        let (native, _) = read_within(&pdf, &format, 0).await;
        let (full, _) = read_within(&pdf, &format, MAX_PAGE_WORK).await;
        // The checks take at most half of the sum. The second one leaves room for three whole checks, the third for none.
        assert!(
            9 * read >= 10 * check && 3 * read < 4 * check,
            "check {check}, read {read}"
        );
        for (reads, limit) in [(4, 5 * check + 9 * read / 2), (3, 8 * check - 2), (0, check)] {
            let some = match reads {
                0 => native.clone(),
                _ => read_only(&pdf, &format, &(0..reads).collect::<Vec<_>>()).await,
            };
            for threads in [1, 2, 5] {
                let case = format!("{format:?}: {reads} reads, {threads} threads");
                // The limit of one page is the work of the document here: only the sum of the pages is over it.
                let (cut, _) = read_with(&pdf, &format, limit_next(limit, 0), Some(threads)).await;
                for index in 0..5 {
                    let expected = if index < reads { &full } else { &some };
                    assert_eq!(page(&cut, index), page(expected, index), "{case}: page {index}");
                }
                if reads == 0 {
                    assert_eq!(cut, native, "{case}");
                }
            }
        }
    }
}

const PROSE: [&str; 6] = [
    "The coastal archive opened its wooden shutters before sunrise.",
    "Volunteers carried maps into the reading room and recorded each label.",
    "Beyond the courtyard, a pathway led toward the lighthouse.",
    "The keeper inspected a brass compass and repaired a cracked window.",
    "Across the quiet harbor, fishing boats arrived with silver baskets.",
    "Neighbors delivered warm bread to the dock and counted lamps.",
];

/// Too few rows for a picture of prose, and enough words for the probe to judge the layer.
const TWO_ROWS: [&str; 2] = [
    "The old clerk of the port put all of his maps in a box",
    "and then he went home to eat some warm bread with his son",
];

fn hidden_text(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'a'..='z' => char::from(b'a' + (c as u8 - b'a' + 13) % 26),
            _ => c,
        })
        .collect()
}

/// `rows` as text operators; hidden rows hold other letters than the visible ones.
fn text_rows(rows: &[&str], hidden: bool) -> String {
    let mode = if hidden { 3 } else { 0 };
    let row = |(at, text): (usize, &&str)| {
        let text = if hidden { hidden_text(text) } else { (*text).to_owned() };
        format!("BT /F1 13 Tf {mode} Tr 60 {} Td ({text}) Tj ET\n", 700 - 40 * at)
    };
    rows.iter().enumerate().map(row).collect()
}

/// `pdf` with a last page of `content`, which can use the font `F1` and paint `picture` as `Scan`.
fn with_page(pdf: &[u8], content: String, picture: Option<image::RgbImage>) -> Vec<u8> {
    use lopdf::{Object, Stream, dictionary};
    let mut pdf = lopdf::Document::load_mem(pdf).unwrap();
    let first = pdf.get_object(pdf.get_pages()[&1]).unwrap().as_dict().unwrap();
    let parent = first.get(b"Parent").unwrap().as_reference().unwrap();
    let font = pdf.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
    });
    let mut resources = dictionary! { "Font" => dictionary! { "F1" => font } };
    if let Some(picture) = picture {
        let dict = dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8,
            "Width" => i64::from(picture.width()), "Height" => i64::from(picture.height()),
        };
        // The check for a picture of prose reads only a compressed picture. ~keep
        let mut scan = Stream::new(dict, picture.into_raw());
        scan.compress().unwrap();
        let scan = pdf.add_object(scan);
        resources.set("XObject", dictionary! { "Scan" => scan });
    }
    let content = pdf.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let page = pdf.add_object(dictionary! {
        "Type" => "Page", "Parent" => parent, "Contents" => content, "Resources" => resources,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });
    let pages = pdf.get_object_mut(parent).unwrap().as_dict_mut().unwrap();
    let mut kids = pages.get(b"Kids").unwrap().as_array().unwrap().clone();
    kids.push(Object::Reference(page));
    pages.set("Count", kids.len() as i64);
    pages.set("Kids", kids);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    bytes
}

pub(super) fn hidden_scan_pair() -> (Vec<u8>, String, &'static str) {
    use xberg_native_pdf::rendering::{RenderOptions, render_page};

    let drawn = pages_of_drawn_letters(&[""]);
    let source = with_page(&drawn, text_rows(&PROSE, false), None);
    let source = xberg_native_pdf::PdfDocument::from_bytes(source).unwrap();
    let picture = render_page(&source, 1, &RenderOptions::with_dpi(150)).unwrap();
    let picture = image::load_from_memory(&picture.data).unwrap().into_rgb8();
    let scan = format!("q 612 0 0 792 0 0 cm /Scan Do Q\n{}", text_rows(&PROSE, true));
    let pdf = with_page(&drawn, scan.clone(), Some(picture.clone()));
    let pdf = with_page(&pdf, scan, Some(picture));
    (pdf, hidden_text(&PROSE.join("\n")), PROSE[0].trim_end_matches('.'))
}

/// Reads a page of drawn letters with a scan of `rows` under a hidden layer behind it, with no OCR options: in full, with
/// the drawn page refused by its check, and with the drawn page stopped in its read.
async fn read_beside_a_scan(rows: &[&str], format: &OutputFormat) -> [Value; 3] {
    use xberg_native_pdf::rendering::{RenderOptions, render_page};
    let drawn = pages_of_drawn_letters(&[""]);
    let source = with_page(&drawn, text_rows(rows, false), None);
    let source = xberg_native_pdf::PdfDocument::from_bytes(source).unwrap();
    let picture = render_page(&source, 1, &RenderOptions::with_dpi(150)).unwrap();
    let picture = image::load_from_memory(&picture.data).unwrap().into_rgb8();
    let scan = format!("q 612 0 0 792 0 0 cm /Scan Do Q\n{}", text_rows(rows, true));
    let pdf = with_page(&drawn, scan, Some(picture));
    // The probe of hidden layers does not run when the caller asks for the document structure. ~keep
    let config = ExtractionConfig {
        ocr: None,
        include_document_structure: false,
        ..config_of(format, OcrMode::Auto)
    };
    let work = limit_next(MAX_PAGE_WORK, MAX_PAGE_WORK);
    let full = read_by(&pdf, &config).await;
    let used: Vec<u64> = work
        .events()
        .into_iter()
        .filter_map(|event| match event {
            Event::Render(0, units) => Some(units),
            _ => None,
        })
        .collect();
    assert!(
        used.len() > 1,
        "{format:?}: the first page is checked and read: {used:?}"
    );
    let _work = limit_next(used[0] / 2, used[0] / 2);
    let refused = read_by(&pdf, &config).await;
    let limit = used[0] + used[1] / 2;
    let _work = limit_next(limit, limit);
    let stopped = read_by(&pdf, &config).await;
    assert_ne!(page(&full, 0), page(&refused, 0), "{format:?}: the drawn page is read");
    [full, refused, stopped]
}

/// Whether the page after the drawn one prints the words of each of `rows`. OCR can miss a full stop at a line end.
fn scan_is_read(result: &Value, rows: &[&str]) -> bool {
    let printed = page(result, 1)["content"].as_str().expect("the page text");
    rows.iter().all(|row| printed.contains(row.trim_end_matches('.')))
}

#[tokio::test]
async fn a_long_hidden_layer_is_replaced_beside_a_page_stopped_in_its_read() {
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let [full, refused, stopped] = read_beside_a_scan(&PROSE, &format).await;
        assert!(scan_is_read(&full, &PROSE), "{format:?}: {}", page(&full, 1));
        assert!(scan_is_read(&stopped, &PROSE), "{format:?}: {}", page(&stopped, 1));
        assert_eq!(stopped, refused, "{format:?}");
    }
}

#[tokio::test]
async fn a_scan_that_no_check_flags_keeps_its_layer_when_every_flagged_page_is_stopped() {
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let [full, refused, stopped] = read_beside_a_scan(&TWO_ROWS, &format).await;
        assert!(scan_is_read(&full, &TWO_ROWS), "{format:?}: {}", page(&full, 1));
        assert!(!scan_is_read(&stopped, &TWO_ROWS), "{format:?}: {}", page(&stopped, 1));
        assert_eq!(stopped, refused, "{format:?}");
    }
}

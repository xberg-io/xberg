//! Placed text from another PDF that the page shows and that the read of the page leaves out goes
//! after the text of that page. No other line changes (#4791).

#![cfg(all(feature = "pdf", feature = "tokio-runtime"))]

use xberg::core::config::{ExtractInput, OutputFormat};
use xberg::{ExtractionConfig, extract};

const PAGE_LINE: &str = "The river survey records the depth at each station";
const LABEL: &str = "Quartz marker north";

fn line(x: f32, y: f32, text: &str) -> String {
    format!("BT /F1 10 Tf 1 0 0 1 {x} {y} Tm ({text}) Tj ET\n")
}

fn body() -> String {
    (0..12)
        .map(|row| line(60.0, 720.0 - 16.0 * row as f32, &format!("{PAGE_LINE} {row:02}")))
        .collect()
}

fn placed(content: &str) -> String {
    format!("/PlacedPDF /MC0 BDC\n{content}EMC\n")
}

/// A document of `pages`, with one optional content group that is off and that `/Off` names.
fn pdf(pages: &[String]) -> Vec<u8> {
    pdf_with(pages, "")
}

/// As [`pdf`], with `entries` in every page dictionary.
fn pdf_with(pages: &[String], entries: &str) -> Vec<u8> {
    let kids: String = (0..pages.len()).map(|page| format!("{} 0 R ", 5 + 2 * page)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [4 0 R] /D << /OFF [4 0 R] >> >> >>".to_string(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        "<< /Type /OCG /Name (Off) >>".to_string(),
    ];
    for (page, content) in pages.iter().enumerate() {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] {entries} /Contents {} 0 R \
             /Resources << /Font << /F1 3 0 R /F2 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold \
             /Encoding /WinAnsiEncoding >> >> /ExtGState << /Half << /ca 0.2 >> >> \
             /Properties << /Off 4 0 R >> >> >>",
            6 + 2 * page
        ));
        objects.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
    }
    let mut data = b"%PDF-1.6\n".to_vec();
    let mut offsets = Vec::new();
    for (number, body) in objects.iter().enumerate() {
        offsets.push(data.len());
        data.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", number + 1).as_bytes());
    }
    let xref = data.len();
    let size = objects.len() + 1;
    data.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        data.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    data.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    data
}

async fn read(pages: &[String], format: OutputFormat) -> String {
    let config = ExtractionConfig {
        use_cache: false,
        output_format: format,
        ..Default::default()
    };
    let result = extract(ExtractInput::from_bytes(pdf(pages), "application/pdf", None), &config)
        .await
        .expect("extraction must succeed");
    result.results[0].content.trim_end().to_string()
}

/// The text of one page that holds `content`, and of the same page without it, in both formats.
async fn with_and_without(content: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        out.push((
            read(&[format!("{}{content}", body())], format.clone()).await,
            read(&[body()], format).await,
        ));
    }
    out
}

#[tokio::test]
async fn a_shown_placed_label_goes_after_the_unchanged_page_text() {
    for (with, without) in with_and_without(&placed(&line(300.0, 750.0, LABEL))).await {
        assert_eq!(with, format!("{without}\n\n{LABEL}"));
    }
}

/// Added text is chosen by what the page shows, so an artifact tag inside its region does not drop it.
#[tokio::test]
async fn a_shown_placed_label_with_an_artifact_tag_is_added() {
    let tagged = format!("/Artifact << /Type /Layout >> BDC\n{}EMC\n", line(300.0, 750.0, LABEL));
    for (with, without) in with_and_without(&placed(&tagged)).await {
        assert_eq!(with, format!("{without}\n\n{LABEL}"));
    }
}

/// A line of the page on a layer that is off shows nothing, so a placed copy at its place is new text.
#[tokio::test]
async fn a_placed_copy_over_a_line_of_an_off_layer_is_added() {
    let page = format!("{}/OC /Off BDC\n{}EMC\n", body(), line(300.0, 750.0, LABEL));
    let with = read(
        &[format!("{page}{}", placed(&line(300.0, 750.0, LABEL)))],
        OutputFormat::Plain,
    )
    .await;
    let without = read(&[page], OutputFormat::Plain).await;
    assert_eq!(with, format!("{without}\n\n{LABEL}"));
}

#[tokio::test]
async fn the_added_line_stands_between_its_page_and_the_next() {
    let first = format!("{}{}", body(), placed(&line(300.0, 750.0, LABEL)));
    let second = line(60.0, 720.0, "Second page opens here");
    let text = read(&[first, second], OutputFormat::Plain).await;
    let label = text.find(LABEL).expect("the label");
    assert!(
        text.find(&format!("{PAGE_LINE} 11")).expect("last line of page 1") < label,
        "{text}"
    );
    assert!(label < text.find("Second page").expect("page 2"), "{text}");
}

#[tokio::test]
async fn text_that_the_page_hides_is_not_added() {
    let shown = line(300.0, 750.0, LABEL);
    let hidden = [
        ("invisible", format!("3 Tr\n{shown}0 Tr\n")),
        ("clipped", format!("q 0 0 612 100 re W n\n{shown}Q\n")),
        ("layer off", format!("/OC /Off BDC\n{shown}EMC\n")),
        ("covered", format!("{shown}1 g 290 740 200 30 re f 0 g\n")),
        ("off the page", line(700.0, 750.0, LABEL)),
    ];
    for (case, content) in hidden {
        for (with, without) in with_and_without(&placed(&content)).await {
            assert_eq!(with, without, "{case}");
        }
    }
}

#[tokio::test]
async fn text_that_the_page_already_gives_is_not_added() {
    // Words drawn in parts, a ligature, wide word gaps, and a second copy at the same place.
    let parts = "BT /F1 10 Tf 1 0 0 1 60 400 Tm [(Sta) -20 (tion) -900 (of) 15 (\\014ce)] TJ ET\n";
    let block: String = (0..30)
        .map(|row| {
            line(
                60.0,
                380.0 - 12.0 * row as f32,
                &format!("Placed row {row:02} of the long block"),
            )
        })
        .collect();
    let content = placed(&format!("{parts}{block}"));
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let text = read(std::slice::from_ref(&content), format.clone()).await;
        assert_eq!(text.matches("Placed row 07").count(), 1, "{text}");
        assert_eq!(text.matches("Sta").count(), 1, "{text}");
        let copy = format!("{}{}", body(), placed(&line(60.0, 720.0, &format!("{PAGE_LINE} 00"))));
        assert_eq!(read(&[copy], format.clone()).await, read(&[body()], format).await);
    }
}

/// Placed text draws words of a line again, at their place on the page. The read of the page holds
/// their glyphs, though not as a run of their own.
#[tokio::test]
async fn words_drawn_again_at_their_place_are_not_added() {
    // "The " is 20.01 wide in Helvetica at 10 points.
    let content = placed(&line(80.01, 720.0, "river survey records"));
    for (with, without) in with_and_without(&content).await {
        assert_eq!(with, without);
    }
}

/// Words of a line drawn again less than a point above it are that line. Words that stand farther from
/// it are added. They are part of the line, so no filter for a repeated run takes them first.
#[tokio::test]
async fn words_off_the_baseline_of_their_line_by_more_than_a_point_are_added() {
    let words = "river survey records";
    for (with, without) in with_and_without(&placed(&line(80.01, 720.8, words))).await {
        assert_eq!(with, without);
    }
    for (with, without) in with_and_without(&placed(&line(80.01, 721.2, words))).await {
        assert_eq!(with, format!("{without}\n\n{words}"));
    }
}

/// A placed word of which half the letters stand at their place on the page adds nothing. One of which
/// more than half are new is added.
#[tokio::test]
async fn a_placed_word_is_added_when_more_than_half_of_its_letters_are_new() {
    let own = line(300.0, 400.0, "Sa");
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let without = read(&[format!("{}{own}", body())], format.clone()).await;
        let half = format!("{}{own}{}", body(), placed(&line(300.0, 400.0, "Sand")));
        assert_eq!(read(&[half], format.clone()).await, without);
        let most = format!("{}{own}{}", body(), placed(&line(300.0, 400.0, "Sandy")));
        assert_eq!(read(&[most], format).await, format!("{without}\n\nSandy"));
    }
}

/// A smaller copy of a line of the page at another place is page content, and so is each of two equal
/// labels that stand close to each other.
#[tokio::test]
async fn visible_copies_at_other_places_are_added() {
    let copy = format!("{PAGE_LINE} 00");
    assert_adds(&format!("BT /F1 6 Tf 300 400 Td ({copy}) Tj ET\n"), &copy).await;
    let labels = format!("{}{}", line(300.0, 750.0, LABEL), line(300.0, 738.0, LABEL));
    for (with, _) in with_and_without(&placed(&labels)).await {
        assert_eq!(with.matches(LABEL).count(), 2, "{with}");
    }
}

/// The page text moves the lines beside a very large figure to the baseline of that figure. They are
/// the same lines still, and no line is added for them.
#[tokio::test]
async fn lines_that_a_large_figure_moves_are_not_added_again() {
    let in_parts = |words: &str| -> String {
        let parts: String = words
            .split_inclusive(' ')
            .map(|word| {
                let (head, tail) = word.split_at((word.trim_end().len() / 2).max(1));
                format!("({head}) ({tail}) ")
            })
            .collect();
        format!("[{parts}] TJ")
    };
    let words = [
        "Copper kettles arrive early from the northern valley",
        "Seven lanterns hang beside every painted wooden door",
        "Patient gardeners water young cedar trees before noon",
        "Quiet rivers carry smooth grey pebbles toward harbour",
    ];
    let rows: Vec<String> = words
        .iter()
        .map(|row| row.to_string())
        .chain((600..614).map(|row| format!("Orchard ledger entry row{row} records apples and pears")))
        .collect();
    let region: String = rows.iter().map(|row| format!("{} T*\n", in_parts(row))).collect();
    let content = format!(
        "{}{}{}",
        "BT /F1 10 Tf 60 760 Td 12 TL (Page heading 0) ' (Page heading 1) ' ET\n",
        placed(&format!("BT /F1 1 Tf 1.5 TL 9 0 0 9 200 600 Tm\n{region}ET\n")),
        "BT /F1 100 Tf 140 560 Td (7) Tj ET\n"
    );
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let text = read(std::slice::from_ref(&content), format).await;
        for row in &rows {
            assert_eq!(text.matches(row.as_str()).count(), 1, "{row}: {text}");
        }
    }
}

/// A page whose content draws the form `Fig`, which can draw the form `Dim` of a layer that is off.
fn pdf_with_forms(page: &str, figure: &str, dim: &str) -> Vec<u8> {
    let form = |entries: &str, content: &str| {
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 612 792] {entries} \
             /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        )
    };
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [4 0 R] /D << /OFF [4 0 R] >> >> >>".to_string(),
        "<< /Type /Pages /Kids [5 0 R] /Count 1 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        "<< /Type /OCG /Name (Off) >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 6 0 R \
         /Resources << /Font << /F1 3 0 R >> /XObject << /Fig 7 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{page}\nendstream", page.len()),
        form(
            "/Resources << /Font << /F1 3 0 R >> /XObject << /Dim 8 0 R >> >>",
            figure,
        ),
        form("/OC 4 0 R /Resources << /Font << /F1 3 0 R >> >>", dim),
    ];
    let mut data = b"%PDF-1.6\n".to_vec();
    let mut offsets = Vec::new();
    for (number, body) in objects.iter().enumerate() {
        offsets.push(data.len());
        data.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", number + 1).as_bytes());
    }
    let xref = data.len();
    let size = objects.len() + 1;
    data.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        data.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    data.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    data
}

/// The page text keeps a placed group of a form. The read of shown text must judge that group by the
/// same glyphs: a group that it rejects only because a part is cut off or unpainted would add lines
/// that the page text holds, which a very large figure moves to its baseline.
#[tokio::test]
async fn a_placed_group_that_the_page_text_keeps_adds_no_line() {
    let rows: Vec<String> = (600..618)
        .map(|row| format!("Orchard ledger entry row{row} records apples and pears"))
        .collect();
    let show = |rows: &[String]| -> String { rows.iter().map(|row| format!("({row}) Tj T*\n")).collect() };
    let block = |inner: &str| format!("BT /F1 1 Tf 1.5 TL 9 0 0 9 200 600 Tm\n{inner}ET\n");
    let page = "BT /F1 10 Tf 60 760 Td 12 TL (Page heading 0) ' (Page heading 1) ' ET\n/Fig Do\n\
                BT /F1 100 Tf 140 560 Td (7) Tj ET\n";
    let clipped = format!("q 0 566 612 46 re W n\n{}Q\n", block(&show(&rows)));
    let unpainted = block(&format!("{}3 Tr\n{}", show(&rows[..3]), show(&rows[3..])));
    let layered = format!("{}/Dim Do\n", block(&show(&rows[..3])));
    let dim = format!("BT /F1 1 Tf 1.5 TL 9 0 0 9 200 559.5 Tm\n{}ET\n", show(&rows[3..]));
    let mut twice = Vec::new();
    for (what, figure, dim) in [
        ("a clip", clipped, String::new()),
        ("unpainted text", unpainted, String::new()),
        ("a form of a layer that is off", layered, dim),
    ] {
        let config = ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };
        let input = ExtractInput::from_bytes(pdf_with_forms(page, &placed(&figure), &dim), "application/pdf", None);
        let result = extract(input, &config).await.expect("extraction must succeed");
        let text = &result.results[0].content;
        if rows.iter().any(|row| text.matches(row.as_str()).count() > 1) {
            twice.push(what);
        }
    }
    assert!(twice.is_empty(), "lines added a second time with: {twice:?}");
}

/// Page 1 of 2 holds only the label. The page is not blank, and the chunk with the label names page 1.
#[cfg(feature = "chunking")]
#[tokio::test]
async fn a_page_of_placed_text_alone_is_not_blank_and_its_chunk_names_it() {
    let config = ExtractionConfig {
        use_cache: false,
        pages: Some(xberg::core::config::PageConfig {
            extract_pages: true,
            insert_page_markers: false,
            marker_format: String::new(),
            keep_native_content: false,
        }),
        chunking: Some(xberg::core::config::ChunkingConfig {
            max_size: 60,
            overlap: 0,
            ..Default::default()
        }),
        ..Default::default()
    };
    let data = pdf(&[placed(&line(300.0, 750.0, LABEL)), body()]);
    let result = extract(ExtractInput::from_bytes(data, "application/pdf", None), &config)
        .await
        .expect("extraction must succeed");
    let document = &result.results[0];
    let pages = &document.pages;
    assert_eq!(pages[0].content.trim(), LABEL);
    assert_eq!(pages[0].is_blank, Some(false));
    let chunks = &document.chunks;
    let chunk = chunks
        .iter()
        .find(|chunk| chunk.content.contains(LABEL))
        .expect("a chunk with the label");
    assert_eq!(
        (chunk.metadata.first_page, chunk.metadata.last_page),
        (Some(1), Some(1)),
        "{chunk:?}"
    );
}

/// The two pages of the issue: a short table, and a long table whose words the body repeats.
#[tokio::test]
async fn the_tables_of_the_issue_are_printed_once() {
    let clinic = [
        "Marker          Adults    Children",
        "Haemoglobin     14.2      12.6",
        "Ferritin        96        41",
        "Potassium       4.3       4.1",
        "Creatinine      0.9       0.5",
    ];
    let side = ["north", "south", "east", "west"];
    let gates: Vec<String> = (0..40)
        .map(|i| format!("gate {} open hour {} close hour {}", side[i % 4], i + 100, i + 500))
        .collect();
    let rows = |rows: &[&str], x: f32, y: f32| -> String {
        rows.iter()
            .enumerate()
            .map(|(i, row)| line(x, y - 12.0 * i as f32, row))
            .collect()
    };
    let first = format!(
        "{}{}",
        rows(
            &[
                "The clinic measured the blood values of all patients in spring.",
                "The table below shows the median value for each group.",
            ],
            60.0,
            740.0
        ),
        placed(&rows(&clinic, 60.0, 690.0))
    );
    let above = [
        "The north, south, east and west gate of the harbour open and close at a fixed hour.",
        "A gate is open or it is closed; the hour for each gate is in the table below.",
    ]
    .repeat(4);
    let gate_rows: Vec<&str> = gates.iter().map(String::as_str).collect();
    let second = format!(
        "{}{}",
        rows(&above, 60.0, 760.0),
        placed(&rows(&gate_rows, 60.0, 640.0))
    );
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let text = read(&[first.clone(), second.clone()], format).await;
        let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for row in clinic.iter().copied().chain(gate_rows.iter().copied()) {
            let row = row.split_whitespace().collect::<Vec<_>>().join(" ");
            assert_eq!(words.matches(&row).count(), 1, "{row}: {text}");
        }
    }
}

#[tokio::test]
async fn a_turned_page_takes_its_shown_placed_line() {
    let content = format!("{}{}", body(), placed(&line(300.0, 750.0, LABEL)));
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    let data = pdf_with(&[content], "/Rotate 90");
    let result = extract(ExtractInput::from_bytes(data, "application/pdf", None), &config)
        .await
        .expect("extraction must succeed");
    let text = &result.results[0].content;
    assert_eq!(text.matches(LABEL).count(), 1, "{text}");
}

/// The page text after `placed_content` is the page text without it, then `added`.
async fn assert_adds(placed_content: &str, added: &str) {
    for (with, without) in with_and_without(&placed(placed_content)).await {
        assert_eq!(with, format!("{without}\n\n{added}"), "{placed_content}");
    }
}

/// The added text is built into lines and words as the page text is.
#[tokio::test]
async fn an_added_word_in_two_fonts_is_one_word() {
    assert_adds(
        "BT /F1 10 Tf 300 750 Td (Alpha) Tj /F2 10 Tf (word) Tj ET\n",
        "Alphaword",
    )
    .await;
}

/// The box of the paint holds the label; its ink does not. ~keep
#[tokio::test]
async fn a_later_paint_that_has_no_ink_on_the_label_hides_nothing() {
    for paint in ["1 g 340 700 m 440 700 l 440 770 l f", "0.5 w 340 700 m 440 770 l S"] {
        assert_adds(&format!("{}{paint}\n", line(300.0, 750.0, LABEL)), LABEL).await;
    }
}

#[tokio::test]
async fn a_see_through_paint_hides_nothing() {
    let content = format!("{}/Half gs 1 0 0 rg 340 745 100 16 re f\n", line(300.0, 750.0, LABEL));
    assert_adds(&content, LABEL).await;
}

/// A box over most of the last word takes the whole word out, and a box over less than half of it
/// leaves the whole word. No part of a word is added. ~keep
#[tokio::test]
async fn a_word_under_a_later_paint_is_added_whole_or_not_at_all() {
    for (left, added) in [(372.5, "Quartz marker"), (381.2, LABEL)] {
        let content = format!("{}1 g {left} 740 100 30 re f\n", line(300.0, 750.0, LABEL));
        assert_adds(&content, added).await;
    }
}

/// Placed text draws a word of the page again, one show for each letter. ~keep
#[tokio::test]
async fn a_second_drawing_of_a_page_word_letter_by_letter_adds_nothing() {
    const WORD: [(&str, f32); 10] = [
        ("L", 5.56),
        ("I", 2.78),
        ("G", 7.78),
        ("H", 7.22),
        ("T", 6.11),
        ("H", 7.22),
        ("O", 7.78),
        ("U", 7.22),
        ("S", 6.67),
        ("E", 6.67),
    ];
    for (spacing, shift) in [(0.0, 0.0), (0.0, 0.3), (1.0, 0.0)] {
        let page = format!("BT /F1 10 Tf {spacing} Tc 60 400 Td (LIGHTHOUSE) Tj 0 Tc ET\n");
        let mut x = 60.0 + shift;
        let mut letters = String::new();
        for (letter, width) in WORD {
            letters.push_str(&line(x, 400.0, letter));
            x += width + spacing;
        }
        for format in [OutputFormat::Plain, OutputFormat::Markdown] {
            let with = read(&[format!("{}{page}{}", body(), placed(&letters))], format.clone()).await;
            let without = read(&[format!("{}{page}", body())], format).await;
            assert_eq!(with, without, "spacing {spacing}, shift {shift}");
        }
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
mod with_ocr {
    use super::*;
    use async_trait::async_trait;
    use std::borrow::Cow;
    use std::sync::Arc;
    use xberg::core::config::OcrConfig;
    use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};

    const OCR_LINE: &str = "recognised from the rendered page";

    /// An OCR backend that returns one text for every page.
    struct PageReader(String);

    impl Plugin for PageReader {
        fn name(&self) -> &str {
            "tesseract"
        }

        fn version(&self) -> String {
            "test".to_string()
        }

        fn initialize(&self) -> xberg::Result<()> {
            Ok(())
        }

        fn shutdown(&self) -> xberg::Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl OcrBackend for PageReader {
        async fn process_image(
            &self,
            _image_bytes: &[u8],
            _config: &OcrConfig,
        ) -> xberg::Result<xberg::ExtractedDocument> {
            let mut document = xberg::ExtractedDocument::default();
            document.content = self.0.clone();
            document.mime_type = Cow::Borrowed("text/plain");
            Ok(document)
        }

        fn supports_language(&self, _language: &str) -> bool {
            true
        }

        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
    }

    async fn read_with_ocr(pages: &[String], ocr_text: &str, config: ExtractionConfig) -> String {
        let _ = unregister_ocr_backend("tesseract");
        register_ocr_backend(Arc::new(PageReader(ocr_text.to_string()))).expect("the test OCR backend must register");
        let config = ExtractionConfig {
            use_cache: false,
            ocr: Some(OcrConfig {
                enabled: true,
                backend: "tesseract".to_string(),
                ..Default::default()
            }),
            ..config
        };
        let result = extract(ExtractInput::from_bytes(pdf(pages), "application/pdf", None), &config).await;
        unregister_ocr_backend("tesseract").expect("the test OCR backend must unregister");
        result.expect("extraction must succeed").results[0].content.clone()
    }

    /// A page with no text of its own goes to OCR. The label on it does not keep it from OCR, and
    /// the OCR text, which holds the label, is not followed by a second copy.
    #[tokio::test]
    #[serial_test::serial]
    async fn a_page_that_goes_to_ocr_takes_no_added_line() {
        let page = placed(&line(300.0, 750.0, LABEL));
        let ocr_text = format!("{OCR_LINE}\n{LABEL}");
        let text = read_with_ocr(&[page], &ocr_text, ExtractionConfig::default()).await;
        assert_eq!(text.matches(OCR_LINE).count(), 1, "{text}");
        assert_eq!(text.matches(LABEL).count(), 1, "{text}");
    }

    /// One page keeps its native text and one is replaced by OCR. Only the native page takes the
    /// line, also when the result holds no per-page content.
    #[tokio::test]
    #[serial_test::serial]
    async fn only_the_native_page_of_a_mixed_document_takes_the_line() {
        let native = format!("{}{}", body(), placed(&line(300.0, 750.0, LABEL)));
        let replaced = placed(&line(300.0, 750.0, LABEL));
        let ocr_text = format!("{OCR_LINE}\n{LABEL}");
        for pages in [None, Some(Default::default())] {
            let config = ExtractionConfig {
                pages,
                ..Default::default()
            };
            let text = read_with_ocr(&[native.clone(), replaced.clone()], &ocr_text, config).await;
            assert_eq!(text.matches(OCR_LINE).count(), 1, "{text}");
            assert_eq!(text.matches(LABEL).count(), 2, "{text}");
        }
    }

    /// OCR reads every page of the document, so no page takes a line, although each page shows one.
    #[tokio::test]
    #[serial_test::serial]
    async fn a_document_that_ocr_read_as_a_whole_takes_no_added_line() {
        let page = format!("{}{}", body(), placed(&line(300.0, 750.0, LABEL)));
        let config = ExtractionConfig {
            ocr_mode: xberg::OcrMode::Force,
            ..Default::default()
        };
        let text = read_with_ocr(&[page.clone(), page], OCR_LINE, config).await;
        assert!(text.contains(OCR_LINE), "{text}");
        assert!(!text.contains(LABEL), "{text}");
    }

    /// OCR reads nothing, so the page gets its native text back, and with it the placed line.
    #[tokio::test]
    #[serial_test::serial]
    async fn a_page_restored_after_a_blank_ocr_read_takes_its_line() {
        let page = format!("{}{}", body(), placed(&line(300.0, 750.0, LABEL)));
        let config = ExtractionConfig {
            ocr_mode: xberg::OcrMode::Force,
            ..Default::default()
        };
        let text = read_with_ocr(&[page], "", config).await;
        assert!(text.contains(PAGE_LINE), "{text}");
        assert_eq!(text.matches(LABEL).count(), 1, "{text}");
    }
}

/// A turned or a spaced line of the page, drawn again at its place inside a placed region, adds nothing.
#[tokio::test]
async fn a_turned_or_spaced_line_drawn_again_at_its_place_adds_nothing() {
    let turned = |matrix: &str| format!("BT /F1 10 Tf {matrix} 200 300 Tm (LIGHTHOUSE KEEPERS) Tj ET\n");
    // Helvetica advances in thousandths of the size, then the added space of the array. ~keep
    let mut x = 80.0_f32;
    let letters: String = [('L', 556.0), ('I', 278.0), ('G', 778.0), ('H', 722.0), ('T', 611.0)]
        .iter()
        .map(|&(letter, advance)| {
            let show = line(x, 300.0, &letter.to_string());
            x += advance / 100.0 + 3.0;
            show
        })
        .collect();
    let spaced = "BT /F1 10 Tf 1 0 0 1 80 300 Tm [(L) -300 (I) -300 (G) -300 (H) -300 (T)] TJ ET\n".to_string();
    let turned_30 = turned("0.866 0.5 -0.5 0.866");
    let turned_5 = turned("0.9962 0.0872 -0.0872 0.9962");
    // Three letters of the second word, far apart, at their places along the turned line. ~keep
    let turned_letters: String = [('K', 67.79_f32), ('P', 87.80), ('S', 108.36)]
        .iter()
        .map(|&(letter, at)| {
            let (x, y) = (200.0 + at * 0.9962, 300.0 + at * 0.0872);
            format!("BT /F1 10 Tf 0.9962 0.0872 -0.0872 0.9962 {x} {y} Tm ({letter}) Tj ET\n")
        })
        .collect();
    let mut added = Vec::new();
    for (what, page, copy) in [
        ("turned by 30 degrees", turned_30.clone(), turned_30),
        ("turned by 5 degrees", turned_5.clone(), turned_5.clone()),
        ("turned by 5 degrees, letter by letter", turned_5, turned_letters),
        ("spaced by the array", spaced, letters),
    ] {
        let page = format!("{}{page}", body());
        let with = read(&[format!("{page}{}", placed(&copy))], OutputFormat::Plain).await;
        let without = read(&[page], OutputFormat::Plain).await;
        if with != without {
            added.push(format!("{what}: {with}"));
        }
    }
    assert!(added.is_empty(), "{added:#?}");
}

/// A placed copy a little above the start of a page line comes first in the judged read, so the read
/// for repeated runs drops the run of the page, not the copy. The copy goes too. The page line is drawn
/// in two shows, so no later comparison of whole runs finds it.
#[tokio::test]
async fn a_copy_that_takes_the_place_of_a_page_run_is_not_added() {
    // "river survey" is 51.67 wide in Helvetica at 10 points.
    let own = format!(
        "{}{}",
        line(60.0, 300.0, "river survey"),
        line(111.67, 300.0, " records")
    );
    let page = format!("{}{own}", body());
    let with = read(
        &[format!("{page}{}", placed(&line(60.0, 301.5, "river survey")))],
        OutputFormat::Plain,
    )
    .await;
    let without = read(&[page], OutputFormat::Plain).await;
    assert_eq!(with, without);
}

/// A placed word that touches a word of the page is not joined to it.
#[tokio::test]
async fn a_placed_word_that_touches_a_page_word_is_added() {
    // "Alpha" is 25.57 wide in Helvetica at 10 points.
    let page = format!("{}{}", body(), line(300.0, 400.0, "Alpha"));
    let with = read(
        &[format!("{page}{}", placed(&line(325.57, 400.0, "beta")))],
        OutputFormat::Plain,
    )
    .await;
    let without = read(&[page], OutputFormat::Plain).await;
    assert_eq!(with, format!("{without}\n\nbeta"));
}

/// A short run turned by a quarter and its placed copy under a point further along the line add nothing.
/// The page run comes second in the judged read, so the copy takes its place there. ~keep
#[tokio::test]
async fn a_copy_of_a_quarter_turned_run_adds_nothing() {
    let turned = |y: f32, word: &str| format!("BT /F1 10 Tf 0 1 -1 0 500 {y} Tm ({word}) Tj ET\n");
    for word in ["Ho", "Norm"] {
        for (own, copy) in [(299.6, 300.4), (300.0, 300.8)] {
            let page = format!("{}{}", body(), turned(own, word));
            let with = read(&[format!("{page}{}", placed(&turned(copy, word)))], OutputFormat::Plain).await;
            let without = read(&[page], OutputFormat::Plain).await;
            assert_eq!(with, without, "{word} {own} {copy}");
        }
    }
}

/// A placed copy of a page word that holds a space has its second part one space further along.
#[tokio::test]
async fn a_copy_with_a_space_of_a_page_word_adds_nothing() {
    let page = format!("{}{}", body(), line(60.0, 300.0, "LIGHTHOUSEKEEPERS"));
    let with = read(
        &[format!("{page}{}", placed(&line(60.0, 300.0, "LIGHTHOUSE KEEPERS")))],
        OutputFormat::Plain,
    )
    .await;
    let without = read(&[page], OutputFormat::Plain).await;
    assert_eq!(with, without);
}

/// A large placed letter just before the same small letter of the page is another glyph.
#[tokio::test]
async fn a_large_letter_beside_the_same_small_letter_is_added() {
    let large = "BT /F1 30 Tf 1 0 0 1 60 300 Tm (W) Tj ET\n";
    let page = format!("{}{}", body(), line(70.0, 300.0, "Word"));
    let with = read(&[format!("{page}{}", placed(large))], OutputFormat::Plain).await;
    assert_eq!(with.matches('W').count(), 2, "{with}");
}

/// A line-end hyphen in placed text stays when the document prints the compound unbroken elsewhere.
#[tokio::test]
async fn a_compound_broken_in_placed_text_keeps_its_hyphen() {
    let label = format!(
        "{}{}",
        line(300.0, 750.0, "Isokinetic suspended-"),
        line(300.0, 738.0, "sediment sampler")
    );
    let page = format!(
        "{}{}{}",
        body(),
        line(60.0, 500.0, "The gauge records suspended-sediment load"),
        placed(&label)
    );
    let content = read(&[page], OutputFormat::Plain).await;
    assert!(
        content.ends_with("Isokinetic suspended-sediment sampler"),
        "{content:?}"
    );
}

/// The same holds when only the added text of an earlier page prints the compound unbroken.
#[tokio::test]
async fn a_compound_that_only_placed_text_prints_unbroken_keeps_its_hyphen() {
    let first = format!(
        "{}{}",
        body(),
        placed(&line(300.0, 750.0, "The suspended-sediment load"))
    );
    let broken = format!(
        "{}{}",
        line(300.0, 750.0, "Isokinetic suspended-"),
        line(300.0, 738.0, "sediment sampler")
    );
    let second = format!("{}{}", body(), placed(&broken));
    let content = read(&[first, second], OutputFormat::Plain).await;
    assert!(
        content.ends_with("Isokinetic suspended-sediment sampler"),
        "{content:?}"
    );
}

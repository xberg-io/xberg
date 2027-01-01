//! Every word of the generated samples of `test_documents` and of `fixtures/known_text` (#5763).
//!
//! Each sample holds an invented title, sentence, list and table of its own, so a word can only come
//! from the file under test. The expected words are its ground truth in `test_documents`.

use std::path::{Path, PathBuf};

use xberg::core::config::OutputFormat;
use xberg::{ExtractedDocument, ExtractionConfig};

use crate::helpers::{extract_uri_document, get_test_file_path, skip_if_missing};

/// How the plain text of a sample relates to its ground truth.
#[derive(Clone, Copy)]
enum Holds {
    /// The words of this label, then the words of the ground truth, and nothing else.
    Only(&'static str),
    /// Each line of the ground truth unbroken and in order, between labels of the format.
    Lines,
    /// As `Lines`, but a letter may have the other case.
    LinesInAnyCase,
    /// Each line unbroken, in an order the format does not take from the ground truth.
    LinesInAnyOrder,
    /// Every word in order; the format puts labels between the cells of a table row.
    Words,
}

use Holds::{Lines, LinesInAnyCase, LinesInAnyOrder, Only, Words};

const TEXT_SAMPLES: &[(&str, Holds)] = &[
    ("data_formats/sample_srt.srt", Only("")),
    ("data_formats/sample_ass.ass", Only("")),
    ("data_formats/sample_ics.ics", Lines),
    ("data_formats/sample_vcf.vcf", Lines),
    ("data_formats/sample_enw.enw", Lines),
    ("markup/sample_dj.dj", Only("")),
    ("markup/sample_doctags.doctags", Only("")),
    ("html/sample_xht.xht", Only("")),
    ("html/sample_xhtml.xhtml", Only("")),
    ("html/sample_mht.mht", Only("")),
    ("html/sample_mhtml.mhtml", Only("")),
    ("jsonl/sample_ndjson.ndjson", Words),
];

const OFFICE_SAMPLES: &[(&str, Holds)] = &[
    ("docx/sample_docm.docm", Only("")),
    ("docx/sample_dotx.dotx", Only("")),
    ("docx/sample_dotm.dotm", Only("")),
    ("odt/sample_fodt.fodt", Only("")),
    ("odt/sample_ott.ott", Only("")),
    ("data_formats/sample_fods.fods", Only("")),
    ("odp/sample_odg.odg", Only("")),
    ("pptx/sample_potx.potx", Only("")),
    ("pptx/sample_potm.potm", Only("")),
    ("ppt/sample_ppt_2.ppt", Only("")),
    ("ppt/sample_ppt_3.ppt", Only("")),
    ("ppt/sample_pot.pot", Only("")),
    ("ppt/sample_pps.pps", Only("")),
    // ~keep The label is the name of the sheet.
    ("xlsx/sample_xlsm.xlsm", Only("Sample")),
    ("xlsx/sample_xlsm_2.xlsm", Only("Sample")),
    ("xlsx/sample_xltm.xltm", Only("Sample")),
    ("xlsx/sample_xltx.xltx", Only("Sample")),
    ("xls/sample_xlt.xlt", Only("Sample")),
    ("wordperfect/sample_wp5.wp5", Only("")),
    ("wordperfect/sample_wp6.wp6", Only("")),
];

const DATA_SAMPLES: &[(&str, Holds)] = &[
    // ~keep The tables of a database are read by name, so the item counts come before the notes.
    ("data_formats/sample_sqlite.sqlite", LinesInAnyOrder),
    ("data_formats/sample_sqlite3.sqlite3", LinesInAnyOrder),
    ("data_formats/sample_db.db", LinesInAnyOrder),
    ("data_formats/sample_gml.gml", Lines),
    ("data_formats/sample_gpx.gpx", Lines),
    ("data_formats/sample_kml.kml", Lines),
    ("data_formats/sample_kmz.kmz", Lines),
    ("data_formats/sample_gpkg.gpkg", Lines),
    ("data_formats/sample_gpkx.gpkx", Lines),
    ("data_formats/sample_shz.shz", Lines),
    ("data_formats/sample_dxf.dxf", Words),
    ("data_formats/sample_ifc.ifc", Lines),
    ("data_formats/sample_step.step", Lines),
    ("data_formats/sample_stp.stp", Lines),
    ("data_formats/sample_iges.iges", Lines),
    ("data_formats/sample_igs.igs", Lines),
    ("archives/sample_tbz2.tbz2", Lines),
    ("archives/sample_txz.txz", Lines),
    ("archives/sample_tzst.tzst", Lines),
];

/// OCR reads the bullets of the list as letters, so these hold more than the ground truth.
const IMAGE_SAMPLES: &[(&str, Holds)] = &[
    ("images_extra/sample_avif.avif", Lines),
    ("images_extra/sample_j2c.j2c", Lines),
    ("images_extra/sample_jpc.jpc", Lines),
    ("images_extra/sample_jpg2.jpg2", Lines),
    ("images_extra/sample_hif.hif", Lines),
    ("images_extra/sample_heics.heics", Lines),
    ("images_extra/sample_heifs.heifs", Lines),
    ("images_extra/sample_jb2.jb2", Lines),
    // ~keep OCR reads the last "sponges" as "Sponges": the two letters differ only in size.
    ("images_extra/sample_jbig2.jbig2", LinesInAnyCase),
];

/// The samples read at every markup output format: a document, a sheet, a deck, a web page, markup.
const RENDERED_SAMPLES: &[(&str, &str)] = &[
    ("docx/sample_docm.docm", ""),
    ("xlsx/sample_xlsm.xlsm", "Sample"),
    ("pptx/sample_potx.potx", ""),
    ("html/sample_xhtml.xhtml", ""),
    ("markup/sample_dj.dj", ""),
];

fn config(output_format: OutputFormat) -> ExtractionConfig {
    let ocr = serde_json::json!({"backend": "tesseract", "language": ["eng"]});
    ExtractionConfig {
        output_format,
        use_cache: false,
        ocr: Some(serde_json::from_value(ocr).expect("a valid OCR configuration")),
        ..Default::default()
    }
}

/// The ground truth of a corpus sample: `ground_truth/<extension>/<stem>.txt`.
fn ground_truth(sample: &str) -> String {
    let path = Path::new(sample);
    let extension = path.extension().and_then(|part| part.to_str()).expect("an extension");
    let stem = path.file_stem().and_then(|part| part.to_str()).expect("a file name");
    let truth = get_test_file_path(&format!("ground_truth/{extension}/{stem}.txt"));
    std::fs::read_to_string(&truth).unwrap_or_else(|error| panic!("read {}: {error}", truth.display()))
}

async fn extract(path: &Path, config: &ExtractionConfig) -> Result<ExtractedDocument, String> {
    extract_uri_document(path, None, config)
        .await
        .map_err(|error| format!("extraction failed: {error}"))
}

fn words(text: &str) -> Vec<&str> {
    text.split_whitespace().collect()
}

/// The words after the first unbroken run of `line` in `text`.
fn after_line<'a>(text: &'a [&'a str], line: &str) -> Option<&'a [&'a str]> {
    let line = words(line);
    let at = text.windows(line.len()).position(|run| run == line)?;
    Some(&text[at + line.len()..])
}

fn check(content: &str, truth: &str, holds: Holds) -> Result<(), String> {
    let found = words(content);
    let fault = match holds {
        Only(label) => {
            let expected: Vec<_> = label.split_whitespace().chain(truth.split_whitespace()).collect();
            (found != expected).then(|| "the words differ".to_string())
        }
        Lines => {
            let mut rest = found.as_slice();
            truth.lines().find_map(|line| match after_line(rest, line) {
                Some(after) => {
                    rest = after;
                    None
                }
                None => Some(format!("no line {line:?} in its place")),
            })
        }
        LinesInAnyCase => return check(&content.to_lowercase(), &truth.to_lowercase(), Lines),
        LinesInAnyOrder => truth
            .lines()
            .find(|line| after_line(&found, line).is_none())
            .map(|line| format!("no line {line:?}")),
        Words => {
            let mut rest = found.iter();
            truth
                .split_whitespace()
                .find(|word| !rest.any(|other| other == word))
                .map(|word| format!("no word {word:?} in its place"))
        }
    };
    fault.map_or(Ok(()), |fault| {
        Err(format!("{fault}\n--- expected\n{truth}\n--- found\n{content}"))
    })
}

fn assert_no_faults(faults: Vec<String>) {
    assert!(faults.is_empty(), "{} faults:\n\n{}", faults.len(), faults.join("\n\n"));
}

/// Read every sample before failing, so that one broken format does not hide the next.
async fn assert_samples(samples: &[(&str, Holds)]) {
    let config = config(OutputFormat::Plain);
    let mut faults = Vec::new();
    for &(sample, holds) in samples {
        if skip_if_missing(sample) {
            continue;
        }
        let checked = match extract(&get_test_file_path(sample), &config).await {
            Ok(document) => check(&document.content, &ground_truth(sample), holds),
            Err(error) => Err(error),
        };
        if let Err(fault) = checked {
            faults.push(format!("{sample}: {fault}"));
        }
    }
    assert_no_faults(faults);
}

#[tokio::test]
async fn text_samples_keep_every_word() {
    assert_samples(TEXT_SAMPLES).await;
}

#[tokio::test]
async fn office_samples_keep_every_word() {
    assert_samples(OFFICE_SAMPLES).await;
}

#[tokio::test]
async fn data_and_archive_samples_keep_every_word() {
    assert_samples(DATA_SAMPLES).await;
}

#[tokio::test]
async fn image_samples_keep_every_word() {
    assert_samples(IMAGE_SAMPLES).await;
}

#[tokio::test]
#[ignore = "#5851: AVC image sequences are not read yet"]
async fn avc_sequence_sample_keeps_every_word() {
    assert_samples(&[("images_extra/sample_avcs.avcs", Lines)]).await;
}

/// GeoJSON is summarized by default; its property values come with the full document.
#[tokio::test]
async fn geojson_sample_keeps_every_word_of_the_full_document() {
    let sample = "data_formats/sample_geojson.geojson";
    if skip_if_missing(sample) {
        return;
    }
    let mut config = config(OutputFormat::Plain);
    config.geojson = serde_json::from_value(serde_json::json!({"include_full_coordinates": true}))
        .expect("a valid GeoJSON configuration");

    let document = extract(&get_test_file_path(sample), &config).await.unwrap();
    check(&document.content, &ground_truth(sample), Lines).unwrap();
}

/// A shapefile keeps its shapes in the `.shp` and its text in the `.dbf` next to it.
#[tokio::test]
async fn shapefile_sample_keeps_its_shapes_and_its_text() {
    let (shapes, text) = ("data_formats/sample_shp.shp", "data_formats/sample_shp.dbf");
    if skip_if_missing(shapes) || skip_if_missing(text) {
        return;
    }
    let config = config(OutputFormat::Plain);

    let document = extract(&get_test_file_path(shapes), &config).await.unwrap();
    let expected =
        "Geometry type: Point\nFeatures: 9\n1 Point 1 0.001 0.002\n4 Point 1 0.004 0.008\n8 Point 1 0.008 0.016";
    check(&document.content, expected, Lines).unwrap();

    let document = extract(&get_test_file_path(text), &config).await.unwrap();
    check(&document.content, &ground_truth(shapes), Lines).unwrap();
}

/// The text between the tags of HTML or DocTags output.
fn without_tags(markup: &str) -> String {
    let mut text = String::new();
    let mut in_tag = false;
    for character in markup.chars() {
        match character {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                text.push(' ');
            }
            _ if !in_tag => text.push(character),
            _ => {}
        }
    }
    text
}

/// The text without the front matter and the heading, list and table marks of Djot.
fn without_djot_marks(markup: &str) -> String {
    let front_matter = markup.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---\n"));
    front_matter
        .map_or(markup, |(_, body)| body)
        .split_whitespace()
        .filter(|word| !word.chars().all(|character| matches!(character, '#' | '-' | '|')))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The strings of the JSON tree in document order, without the node types.
fn json_text(node: &serde_json::Value) -> String {
    match node {
        serde_json::Value::String(text) => format!("{text} "),
        serde_json::Value::Array(nodes) => nodes.iter().map(json_text).collect(),
        // ~keep Named here because the key order of a parsed map depends on a serde_json feature.
        serde_json::Value::Object(fields) => ["heading", "text", "items", "headers", "rows", "body"]
            .iter()
            .filter_map(|name| fields.get(*name))
            .map(json_text)
            .collect(),
        _ => String::new(),
    }
}

/// `table_mark` is how the format writes a table, which plain text does not hold.
async fn assert_rendered(format: OutputFormat, table_mark: &str, text_of: impl Fn(&str) -> String) {
    let config = config(format);
    let mut faults = Vec::new();
    for &(sample, label) in RENDERED_SAMPLES {
        if skip_if_missing(sample) {
            continue;
        }
        let checked = match extract(&get_test_file_path(sample), &config).await {
            Ok(document) if !document.content.contains(table_mark) => {
                Err(format!("no table in the output:\n{}", document.content))
            }
            Ok(document) => check(&text_of(&document.content), &ground_truth(sample), Only(label)),
            Err(error) => Err(error),
        };
        if let Err(fault) = checked {
            faults.push(format!("{sample}: {fault}"));
        }
    }
    assert_no_faults(faults);
}

#[tokio::test]
async fn html_output_keeps_every_word() {
    assert_rendered(OutputFormat::Html, "<table>", without_tags).await;
}

#[tokio::test]
async fn doctags_output_keeps_every_word() {
    assert_rendered(OutputFormat::DocTags, "<otsl>", without_tags).await;
}

#[tokio::test]
async fn djot_output_keeps_every_word() {
    assert_rendered(OutputFormat::Djot, "| ---", without_djot_marks).await;
}

#[tokio::test]
async fn json_output_keeps_every_word() {
    let text_of = |output: &str| json_text(&serde_json::from_str(output).expect("valid JSON output"));
    assert_rendered(OutputFormat::Json, r#""type":"table""#, text_of).await;
}

fn local_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/known_text")
        .join(name)
}

async fn assert_local_words(name: &str, mime_type: &str, expected: &str) {
    let document = extract(&local_fixture(name), &config(OutputFormat::Plain))
        .await
        .unwrap();
    assert_eq!(document.mime_type, mime_type);
    let warnings = &document.processing_warnings;
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(words(&document.content), words(expected), "{}", document.content);
}

const FIRST_MESSAGE: &str = "Top of Personal Folders/Inbox
    Subject: ferry gangway repair
    From: office@ferry.example
    To: crew@ferry.example
    Date: 2026-01-01T09:00:00Z
    The alert crew measured 6.8 metres at the ferry before sunrise.
    Check the gangways
    Label the winches
    Store the lifebuoys";

#[tokio::test]
async fn outlook_mailbox_keeps_every_word_of_a_message() {
    assert_local_words("mailbox.pst", "application/vnd.ms-outlook-pst", FIRST_MESSAGE).await;
}

/// Two messages of one folder, the second with an HTML body and a table, and one in a nested folder.
#[tokio::test]
async fn outlook_mailbox_keeps_every_word_of_nested_folders() {
    let expected = format!(
        "{FIRST_MESSAGE}
        Subject: winter timetable
        From: office@ferry.example
        To: tickets@ferry.example
        Date: 2026-01-01T09:00:00Z
        Print the winter timetable on Tuesday.
        Route Sailings
        island 14
        lagoon 23
        Top of Personal Folders/Inbox/Archive
        Subject: lantern inventory
        From: stores@ferry.example
        To: office@ferry.example
        Date: 2026-01-01T09:00:00Z
        Zażółć nine lanterns and a déjà-vu barometer remain in the cupboard."
    );
    assert_local_words("mailbox-folders.pst", "application/vnd.ms-outlook-pst", &expected).await;
}

#[tokio::test]
async fn pages_document_keeps_every_word() {
    let expected = "cannery labelling report
        The cheery crew measured 29.5 tins at the cannery before sunrise.
        Check the lids
        Label the cartons
        Store the pallets";
    assert_local_words("report.pages", "application/x-iwork-pages-sffpages", expected).await;
}

/// Slide text and presenter notes, with each object behind its archive header as Keynote writes it.
#[tokio::test]
async fn keynote_deck_keeps_every_word() {
    let document = extract(&local_fixture("deck.key"), &config(OutputFormat::Plain))
        .await
        .unwrap();
    let expected = "planetarium projector report
        The curious crew measured 9.3 lumens at the planetarium before sunrise.
        Check the lenses
        Dim the dome before the visitors enter.
        evening programme
        Label the comets
        Store the telescopes
        Thank the volunteers by name.";
    check(&document.content, expected, Lines).unwrap();
    assert!(
        !document.content.contains("Additional Content"),
        "framed structural members with no text must stay empty"
    );
}

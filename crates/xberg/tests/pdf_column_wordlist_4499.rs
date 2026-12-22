#![cfg(feature = "pdf")]
//! A word list beside another list stays apart, and running text joins across the column break (#4499).

mod helpers;

use helpers::extract_bytes_document_blocking;
use lopdf::{Document, Object, Stream, dictionary};
use xberg::{ExtractionConfig, OutputFormat};

const LEFT_X: f64 = 60.0;
const RIGHT_X: f64 = 317.5;
const TOP: f64 = 701.5;
const PITCH: f64 = 13.5;
const BODY_SIZE: f64 = 10.5;
const HEADING_SIZE: f64 = 14.0;

const LEFT_LIST: [&str; 11] = [
    "Nouns",
    "harbor meadow lantern",
    "orchard compass thimble",
    "granite willow ferry",
    "quarry timber anchor",
    "bridge cellar dune",
    "fjord glacier hollow",
    "island juniper kettle",
    "lagoon mast nectar",
    "oasis pebble pasture",
    "beacon cobble saddle",
];
const RIGHT_LIST: [&str; 10] = [
    "marble embers harbor",
    "meadow lantern orchard",
    "compass thimble granite",
    "willow ferry quarry",
    "timber anchor bridge",
    "cellar dune fjord",
    "glacier hollow island",
    "juniper kettle lagoon",
    "mast nectar oasis",
    "pebble pasture beacon",
];
/// Each line ends where the first word of the next line has no room left. ~keep
const LEFT_PROSE: [&str; 7] = [
    "The keeper checks every lamp of the harbour",
    "on the first day of the month, and a lamp that",
    "fails is replaced within the week. The date of",
    "each change is written in the log. The keeper",
    "of the harbour lights also replaces any lamp",
    "that has failed within the same week and",
    "writes the date of each change in the log that",
];
const RIGHT_PROSE: [&str; 2] = [
    "is kept in the office beside the store on the old",
    "quay. Spare lamps are kept in the store.",
];
/// The right column goes on with a section of its own, so the page reads as two columns.
const RIGHT_TAIL: [&str; 3] = [
    "We are looking for helpers who sort",
    "the archive photographs on Thursday",
    "evenings. Coffee and cake are served.",
];

fn show(font: &str, size: f64, x: f64, y: f64, text: &str) -> String {
    format!("BT /{font} {size} Tf 1 0 0 1 {x:.2} {y:.2} Tm ({text}) Tj ET")
}

/// The show operators of one column, a line each.
fn column(x: f64, lines: &[&str]) -> Vec<String> {
    lines
        .iter()
        .zip(0u32..)
        .map(|(text, row)| show("F1", BODY_SIZE, x, TOP - PITCH * f64::from(row), text))
        .collect()
}

/// The show operators of the right column: `lines`, then a heading and a paragraph of their own.
fn right_column(lines: &[&str]) -> Vec<String> {
    let mut operators = column(RIGHT_X, lines);
    let mut y = TOP - PITCH * lines.len() as f64 - PITCH;
    operators.push(show("F2", HEADING_SIZE, RIGHT_X, y, "Volunteers wanted"));
    for text in RIGHT_TAIL {
        y -= PITCH;
        operators.push(show("F1", BODY_SIZE, RIGHT_X, y, text));
    }
    operators
}

/// A document with one page for each list of show operators, each under the same title.
fn pdf(pages_of_operators: &[Vec<String>]) -> Vec<u8> {
    let mut pdf = Document::with_version("1.4");
    let pages = pdf.new_object_id();
    let regular = pdf.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    let bold = pdf.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica-Bold" });
    let mut kids: Vec<Object> = Vec::new();
    for operators in pages_of_operators {
        let title = show("F2", 20.0, LEFT_X, 732.0, "Town Newsletter");
        let stream = format!("{title}\n{}", operators.join("\n"));
        let content = pdf.add_object(Stream::new(dictionary! {}, stream.into_bytes()));
        let page = pdf.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => content,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => regular, "F2" => bold } },
        });
        kids.push(page.into());
    }
    let count = i64::try_from(kids.len()).expect("a page count");
    pdf.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => count }),
    );
    let catalog = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    pdf.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).expect("serialize the page");
    bytes
}

/// The Markdown blocks of the document, read with the default configuration.
fn blocks(pages_of_operators: &[Vec<String>]) -> Vec<String> {
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        use_cache: false,
        ..Default::default()
    };
    let document = extract_bytes_document_blocking(&pdf(pages_of_operators), "application/pdf", &config)
        .expect("extract the page");
    document
        .content
        .split("\n\n")
        .map(|block| block.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|block| !block.is_empty())
        .collect()
}

fn count_of(blocks: &[String], text: &str) -> usize {
    blocks.iter().filter(|block| *block == text).count()
}

fn left_list() -> Vec<String> {
    column(LEFT_X, &LEFT_LIST)
}

/// The left list with the word `saddle` of its last line shown in two runs that touch.
fn left_list_with_a_word_in_two_runs() -> Vec<String> {
    let mut operators = left_list();
    operators.pop();
    let y = TOP - PITCH * (LEFT_LIST.len() - 1) as f64;
    operators.push(show("F1", BODY_SIZE, LEFT_X, y, "beacon cobble sad"));
    // The Helvetica advances of `beacon cobble sad` sum to 8394 units. ~keep
    let advance = 8394.0 * BODY_SIZE / 1000.0;
    operators.push(show("F1", BODY_SIZE, LEFT_X + advance, y, "dle"));
    operators
}

fn assert_the_lists_stay_apart(pages: &[Vec<String>]) {
    let blocks = blocks(pages);
    assert_eq!(count_of(&blocks, &LEFT_LIST.join(" ")), pages.len(), "{blocks:#?}");
    assert_eq!(count_of(&blocks, &RIGHT_LIST.join(" ")), pages.len(), "{blocks:#?}");
}

fn assert_the_text_joins(pages: &[Vec<String>]) {
    let blocks = blocks(pages);
    let paragraph = format!("{} {}", LEFT_PROSE.join(" "), RIGHT_PROSE.join(" "));
    assert_eq!(count_of(&blocks, &paragraph), pages.len(), "{blocks:#?}");
}

#[test]
fn a_word_list_is_not_joined_to_the_list_beside_it() {
    assert_the_lists_stay_apart(&[[left_list(), right_column(&RIGHT_LIST)].concat()]);
}

#[test]
fn a_word_list_painted_after_the_list_beside_it_is_not_joined_to_it() {
    assert_the_lists_stay_apart(&[[right_column(&RIGHT_LIST), left_list()].concat()]);
}

#[test]
fn the_same_word_lists_on_two_pages_stay_apart_on_both() {
    let page = [left_list(), right_column(&RIGHT_LIST)].concat();
    assert_the_lists_stay_apart(&[page.clone(), page]);
}

#[test]
fn a_word_list_whose_last_word_is_shown_in_two_runs_is_not_joined_to_the_list_beside_it() {
    assert_the_lists_stay_apart(&[[left_list_with_a_word_in_two_runs(), right_column(&RIGHT_LIST)].concat()]);
}

#[test]
fn running_text_still_joins_across_the_column_break() {
    assert_the_text_joins(&[[column(LEFT_X, &LEFT_PROSE), right_column(&RIGHT_PROSE)].concat()]);
}

#[test]
fn running_text_painted_right_column_first_still_joins_across_the_column_break() {
    assert_the_text_joins(&[[right_column(&RIGHT_PROSE), column(LEFT_X, &LEFT_PROSE)].concat()]);
}

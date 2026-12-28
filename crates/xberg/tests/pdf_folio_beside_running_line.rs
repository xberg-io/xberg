//! A page number on the baseline of a running line (#5118).
//!
//! The number and the line stand a wide gap apart. The removal of repeated lines takes the
//! running line and leaves the number to the rules that apply to a number on its own.
#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;
use xberg::core::config::{ContentFilterConfig, ExtractionConfig, OutputFormat};

const PDF_MIME: &str = "application/pdf";
const PAGES: usize = 8;
const LINE: &str = "Orchard committee report";

fn artifact(size: f32, x: f32, y: f32, text: &str) -> String {
    format!("/Artifact <</O /Layout>> BDC\nBT /F1 {size} Tf {x} {y} Td ({text}) Tj ET\nEMC\n")
}

/// Page `number` (from 1): the page number first, then the running line, then body text.
fn page(number: usize, folio: Option<(f32, String)>, line: Option<(f32, &str)>) -> String {
    let mut content = String::new();
    if let Some((x, folio)) = folio {
        content.push_str(&artifact(10.0, x, 15.36, &folio));
    }
    if let Some((x, line)) = line {
        content.push_str(&artifact(9.5, x, 15.54, line));
    }
    for row in 0..12 {
        content.push_str(&format!(
            "BT /F1 10 Tf 54 {} Td (Line {} of the orchard notes on page {number}.) Tj ET\n",
            700 - 14 * row,
            row + 1
        ));
    }
    content
}

fn build_pdf(pages: &[String]) -> Vec<u8> {
    let kids: Vec<String> = (0..pages.len()).map(|index| format!("{} 0 R", 4 + 2 * index)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Count {} /Kids [{}] >>", pages.len(), kids.join(" ")),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    for (index, content) in pages.iter().enumerate() {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
            5 + 2 * index
        ));
        objects.push(format!("<< /Length {} >>\nstream\n{content}endstream", content.len()));
    }
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    let size = objects.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    pdf
}

fn extract(pages: &[String], include_footers: bool) -> String {
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        content_filter: include_footers.then(|| ContentFilterConfig {
            include_footers: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };
    let result = extract_bytes_document_blocking(&build_pdf(pages), PDF_MIME, &config).expect("fixture must extract");
    assert!(result.content.contains("orchard notes on page 5"), "{}", result.content);
    result.content
}

/// The running line on pages 1 to 5, and one number on page 5 only.
fn one_number_beside_the_line(folio_x: f32) -> Vec<String> {
    (1..=PAGES)
        .map(|number| {
            page(
                number,
                (number == 5).then(|| (folio_x, "417".to_string())),
                (number <= 5).then_some((243.0, LINE)),
            )
        })
        .collect()
}

#[test]
fn should_keep_a_number_far_right_of_a_running_line() {
    let content = extract(&one_number_beside_the_line(568.0), false);
    assert_eq!(content.matches(LINE).count(), 1, "{content}");
    assert!(content.contains("417"), "{content}");
    assert!(!content.contains("Orchard committee report 417"), "{content}");
}

#[test]
fn should_keep_a_number_far_left_of_a_running_line() {
    let content = extract(&one_number_beside_the_line(27.0), false);
    assert_eq!(content.matches(LINE).count(), 1, "{content}");
    assert!(content.contains("417"), "{content}");
    assert!(!content.contains("417 Orchard committee report"), "{content}");
}

#[test]
fn should_remove_a_number_one_word_space_after_a_running_line() {
    let content = extract(&one_number_beside_the_line(354.0), false);
    assert!(!content.contains("417"), "{content}");
}

#[test]
fn should_remove_a_running_line_that_ends_in_its_own_number() {
    // The year is a run of its own, one word space after the line. ~keep
    let pages: Vec<String> = (1..=PAGES)
        .map(|number| {
            let mut content = page(number, None, Some((243.0, LINE)));
            content.push_str(&artifact(9.5, 354.0, 15.54, "2026"));
            content
        })
        .collect();
    let content = extract(&pages, false);
    assert!(!content.contains("2026"), "{content}");
    assert!(!content.contains(LINE), "{content}");
}

#[test]
fn should_treat_a_sequence_number_the_same_with_and_without_a_running_line() {
    let kept = |with_line: bool| -> Vec<usize> {
        let pages: Vec<String> = (1..=PAGES)
            .map(|number| {
                page(
                    number,
                    Some((568.0, (100 + number).to_string())),
                    with_line.then_some((243.0, LINE)),
                )
            })
            .collect();
        let content = extract(&pages, false);
        (101..=100 + PAGES)
            .filter(|folio| content.contains(&folio.to_string()))
            .collect()
    };
    assert_eq!(kept(true), kept(false));
}

#[test]
fn should_leave_a_line_whole_when_no_running_line_is_removed() {
    // Two pages of eight do not make a running line.
    let pages: Vec<String> = (1..=PAGES)
        .map(|number| {
            page(
                number,
                (number == 5).then(|| (568.0, "417".to_string())),
                (4..=5).contains(&number).then_some((243.0, LINE)),
            )
        })
        .collect();
    let content = extract(&pages, false);
    assert!(content.contains("Orchard committee report 417"), "{content}");
}

#[test]
fn should_keep_the_page_numbers_when_the_line_is_not_on_every_page() {
    let pages: Vec<String> = (1..=6)
        .map(|number| {
            let footer = ![1, 4].contains(&number);
            page(
                number,
                footer.then(|| (560.0, number.to_string())),
                footer.then_some((130.0, LINE)),
            )
        })
        .collect();
    let content = extract(&pages, false);
    let alone: Vec<&str> = content
        .lines()
        .filter(|line| !line.is_empty() && line.chars().all(|c| c.is_ascii_digit()))
        .collect();
    assert_eq!(alone, ["3", "5", "6"], "{content}");
}

#[test]
fn should_print_a_running_heading_once_when_a_page_count_shares_its_line() {
    // The first page keeps its whole line. A later page must not print the heading again. ~keep
    let pages: Vec<String> = (1..=PAGES)
        .map(|number| {
            let mut content = page(number, None, None);
            content.push_str(&artifact(14.0, 54.0, 760.0, "Reporting tool"));
            content.push_str(&artifact(14.0, 480.0, 760.0, &format!("Page {number} of {PAGES}")));
            content
        })
        .collect();
    let content = extract(&pages, false);
    assert_eq!(content.matches("Reporting tool").count(), 1, "{content}");
}

#[test]
fn should_not_remove_a_lone_number_because_of_the_numbers_beside_the_line() {
    // Page 5 holds its number on its own. The numbers beside the line add nothing to its count. ~keep
    let pages: Vec<String> = (1..=PAGES)
        .map(|number| {
            page(
                number,
                Some((568.0, (100 + number).to_string())),
                (number != 5).then_some((243.0, LINE)),
            )
        })
        .collect();
    let content = extract(&pages, false);
    assert_eq!(content.matches(LINE).count(), 1, "{content}");
    assert!(content.contains("105"), "{content}");
}

#[test]
fn should_print_each_figure_with_its_label_when_the_figures_do_not_follow_the_pages() {
    let figures = [139, 512, 207, 860, 333, 478, 261, 905];
    let pages: Vec<String> = (1..=PAGES)
        .map(|number| {
            page(
                number,
                Some((568.0, figures[number - 1].to_string())),
                Some((243.0, "Households counted")),
            )
        })
        .collect();
    let content = extract(&pages, false);
    for figure in figures {
        let printed = content.matches(&figure.to_string()).count();
        let with_label = content.matches(&format!("Households counted {figure}")).count();
        assert_eq!(with_label, 1, "{content}");
        assert_eq!(printed, with_label, "{content}");
    }
}

#[test]
fn should_leave_a_line_whole_on_a_page_too_short_to_lose_it() {
    // With its number, the line is too large a share of this page to remove, so it stays as one line. ~keep
    let pages: Vec<String> = (1..=PAGES)
        .map(|number| {
            // Roman numerals, so only the page-number rules can mark them: digits mask alike. ~keep
            let folio = ["i", "ii", "iii", "iv", "v", "vi", "vii", "viii"][number - 1].to_string();
            if number == 6 {
                format!("BT /F1 10 Tf 568 15.36 Td ({folio}) Tj ET\nBT /F1 9.5 Tf 243 15.54 Td ({LINE}) Tj ET\n")
                    + "BT /F1 10 Tf 54 700 Td (The committee met once and set the next date for the spring visit.) Tj ET\n"
            } else {
                page(number, Some((568.0, folio)), (number < 6).then_some((243.0, LINE)))
            }
        })
        .collect();
    let content = extract(&pages, false);
    assert_eq!(content.matches(LINE).count(), 2, "{content}");
    assert!(content.contains(&format!("{LINE} vi")), "{content}");
}

#[test]
fn should_print_both_pieces_when_footers_are_included() {
    let content = extract(&one_number_beside_the_line(568.0), true);
    assert_eq!(content.matches(LINE).count(), 5, "{content}");
    assert!(content.contains("417"), "{content}");
    assert!(content.contains(LINE), "{content}");
}

/// A band line of two runs far apart, on pages 4 and 5 only: too few pages for a running line.
fn on_two_pages(left: (f32, &str), right: impl Fn(usize) -> (f32, String)) -> Vec<String> {
    (1..=PAGES)
        .map(|number| {
            let pair = (4..=5).contains(&number);
            page(number, pair.then(|| right(number)), pair.then_some(left))
        })
        .collect()
}

#[test]
fn should_print_every_copy_of_the_line_when_every_split_line_stays() {
    // Pages 1 to 4 hold the line alone. Pages 6 to 9 hold it with a number, and little else, so
    // the line stays there. With no line split, the four lines alone are too few to repeat. ~keep
    let pages: Vec<String> = (1..=10)
        .map(|number| {
            let line = artifact(9.5, 243.0, 15.54, LINE);
            match number {
                1..=4 => page(number, None, None) + &line,
                6..=9 => {
                    let folio = ["vi", "vii", "viii", "ix"][number - 6];
                    artifact(10.0, 568.0, 15.36, folio)
                        + &line
                        + "BT /F1 10 Tf 54 700 Td (The committee met once.) Tj ET\n"
                }
                _ => page(number, None, None),
            }
        })
        .collect();
    let content = extract(&pages, false);
    assert_eq!(content.matches(LINE).count(), 8, "{content}");
}

#[test]
fn should_not_break_a_row_of_bit_numbers_apart() {
    let content = extract(
        &on_two_pages((250.0, "6 5 4 3 2 1"), |_| (60.0, "7".to_string())),
        false,
    );
    assert!(content.contains("7 6 5 4 3 2 1"), "{content}");
}

#[test]
fn should_not_break_a_page_count_off_a_line_that_stays() {
    let content = extract(
        &on_two_pages((54.0, "Reporting tool"), |n| (480.0, format!("Page {n} of 8"))),
        false,
    );
    assert!(content.contains("Reporting tool Page 4 of 8"), "{content}");
}

#[test]
fn should_not_print_the_page_numbers_of_a_running_header_as_headings() {
    let pages: Vec<String> = (1..=PAGES)
        .map(|number| {
            let mut content = page(number, None, None);
            content.push_str(&artifact(14.0, 54.0, 760.0, &(42399 + number).to_string()));
            content.push_str(&artifact(14.0, 250.0, 760.0, "Orchard Register of Notes"));
            content
        })
        .collect();
    let content = extract(&pages, false);
    assert_eq!(content.matches("Orchard Register of Notes").count(), 1, "{content}");
    assert!(!content.contains("42403"), "{content}");
}

/// The line on the pages of `line_pages`, and one number beside it on page 5, in the header or the
/// footer.
fn one_number_at_the_edge(line_pages: std::ops::RangeInclusive<usize>, header: bool) -> Vec<String> {
    let (folio_y, line_y) = if header { (760.0, 760.18) } else { (15.36, 15.54) };
    (1..=PAGES)
        .map(|number| {
            let mut content = page(number, None, None);
            if number == 5 {
                content.push_str(&artifact(10.0, 568.0, folio_y, "417"));
            }
            if line_pages.contains(&number) {
                content.push_str(&artifact(9.5, 243.0, line_y, LINE));
            }
            content
        })
        .collect()
}

/// How often the running line and the number beside it print.
fn printed(pages: &[String]) -> (usize, usize) {
    let content = extract(pages, false);
    (content.matches(LINE).count(), content.matches("417").count())
}

#[test]
fn should_print_the_running_footer_as_often_as_without_the_number() {
    assert_eq!(printed(&one_number_at_the_edge(1..=5, false)), (1, 1));
}

#[test]
fn should_print_the_running_header_as_often_as_without_the_number() {
    assert_eq!(printed(&one_number_at_the_edge(1..=5, true)), (1, 1));
}

#[test]
fn should_print_every_copy_of_a_line_one_page_short_of_running() {
    // Four pages of eight do not make a running line.
    assert_eq!(printed(&one_number_at_the_edge(2..=5, false)), (4, 1));
    assert_eq!(printed(&one_number_at_the_edge(2..=5, true)), (4, 1));
}

#[test]
fn should_print_a_running_line_once_one_page_past_the_share() {
    assert_eq!(printed(&one_number_at_the_edge(1..=6, false)), (1, 1));
    assert_eq!(printed(&one_number_at_the_edge(1..=6, true)), (1, 1));
}

#[test]
fn should_not_count_a_number_beside_the_line_with_the_same_number_on_its_own() {
    // Three pages of ten hold "12" on its own: too few to repeat, whatever stands beside the line.
    let lone = |with_number_beside_the_line: bool| {
        let pages: Vec<String> = (1..=10)
            .map(|number| {
                let mut content = page(number, None, None);
                if number <= 6 {
                    if with_number_beside_the_line {
                        content.push_str(&artifact(10.0, 568.0, 15.36, "12"));
                    }
                    content.push_str(&artifact(9.5, 243.0, 15.54, LINE));
                } else if number <= 9 {
                    content.push_str(&artifact(10.0, 300.0, 15.36, "12"));
                }
                content
            })
            .collect();
        extract(&pages, false)
            .lines()
            .filter(|line| line.trim() == "12")
            .count()
    };
    assert_eq!(lone(false), 3);
    assert_eq!(lone(true), 3);
}

#[test]
fn should_still_lose_a_number_beside_a_line_of_more_than_eighty_letters_and_digits() {
    // A known limit: this long line leaves the page with its number on it. ~keep
    let long = "The committee of the orchard society records each visit and each vote of every member in this register";
    let pages: Vec<String> = (1..=PAGES)
        .map(|number| {
            page(
                number,
                (number == 5).then(|| (568.0, "417".to_string())),
                (number <= 5).then_some((60.0, long)),
            )
        })
        .collect();
    let content = extract(&pages, false);
    assert!(!content.contains("417"), "{content}");
}

/// The running line on every page, and a number beside it on page 6, which holds little else.
fn short_page_under_a_running_line(header: bool) -> Vec<String> {
    let (folio_y, line_y) = if header { (760.0, 760.18) } else { (15.36, 15.54) };
    (1..=PAGES)
        .map(|number| {
            let line = artifact(9.5, 243.0, line_y, LINE);
            if number == 6 {
                artifact(10.0, 568.0, folio_y, "417")
                    + &line
                    + "BT /F1 10 Tf 54 700 Td (The committee met once.) Tj ET\n"
            } else {
                page(number, None, None) + &line
            }
        })
        .collect()
}

// On page 6 the line is too large a share of the text to remove, so only the header or footer
// layer that the caller did not ask for hides it. The number must not go to that layer. ~keep

#[test]
fn should_keep_a_number_on_a_short_page_whose_running_footer_is_hidden() {
    assert_eq!(printed(&short_page_under_a_running_line(false)), (0, 1));
}

#[test]
fn should_keep_a_number_on_a_short_page_whose_running_header_is_hidden() {
    assert_eq!(printed(&short_page_under_a_running_line(true)), (0, 1));
}

/// Pages with `label` and one number far right of it, high in the bottom tenth: above the band of
/// the footer rule, so only the removal of repeated lines can take the line.
fn raised_line(label: &str, numbers: &[usize]) -> Vec<String> {
    numbers
        .iter()
        .enumerate()
        .map(|(index, number)| {
            let mut content = page(index + 1, None, None);
            content.push_str(&artifact(10.0, 500.0, 72.0, &number.to_string()));
            content.push_str(&artifact(9.5, 72.0, 72.0, label));
            content
        })
        .collect()
}

fn bare_numbers(content: &str) -> Vec<&str> {
    content
        .lines()
        .filter(|line| line.trim().parse::<u32>().is_ok())
        .collect()
}

#[test]
fn should_print_no_figure_without_its_label_when_the_figures_do_not_follow_the_pages() {
    let pages = raised_line("Households counted", &[139, 512, 207, 860, 333, 478, 261, 905]);
    let content = extract(&pages, false);
    assert_eq!(bare_numbers(&content), Vec::<&str>::new(), "{content}");
}

#[test]
fn should_print_no_bare_number_from_a_running_line_whose_numbering_starts_again() {
    let pages = raised_line(LINE, &[1, 2, 3, 1, 2, 3, 1, 2]);
    let content = extract(&pages, false);
    assert_eq!(content.matches(LINE).count(), 1, "{content}");
    assert_eq!(bare_numbers(&content), Vec::<&str>::new(), "{content}");
}

#[test]
fn should_keep_a_roman_numbered_line_whole_when_its_numbering_starts_again() {
    let romans = ["i", "ii", "iii", "i", "ii", "iii", "i", "ii"];
    let pages: Vec<String> = (1..=PAGES)
        .map(|number| {
            page(
                number,
                Some((568.0, romans[number - 1].to_string())),
                Some((243.0, LINE)),
            )
        })
        .collect();
    let content = extract(&pages, false);
    assert_eq!(content.matches(LINE).count(), 8, "{content}");
    for roman in ["i", "ii", "iii"] {
        assert!(content.contains(&format!("{LINE} {roman}")), "{content}");
    }
    let bare: Vec<&str> = content.lines().filter(|line| romans.contains(&line.trim())).collect();
    assert_eq!(bare, Vec::<&str>::new(), "{content}");
}

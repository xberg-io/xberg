use super::tests::outline_para;
use super::*;
use crate::pdf::structure::types::PdfParagraph;

/// The body line of a dense packet page: well over the 80 characters a body page needs.
const PACKET_BODY: &str = "The board reviewed the annual report and confirmed that every regional office met \
                           its sustainability targets this year.";

/// A packet of `page_count` pages. A page in `line_on` is dense and starts with "Attachment B" in
/// its top band; every other page holds four short form lines and no top line.
fn packet_pages(line_on: &[usize], page_count: usize) -> Vec<Vec<PdfParagraph>> {
    (0..page_count)
        .map(|index| {
            if line_on.contains(&index) {
                let mut header = outline_para("Attachment B");
                header.block_bbox = Some((50.0, 740.0, 400.0, 760.0));
                let mut body = outline_para(PACKET_BODY);
                body.block_bbox = Some((50.0, 400.0, 500.0, 420.0));
                vec![header, body]
            } else {
                (0..4)
                    .map(|row| {
                        let mut line = outline_para(&format!("Field {}: ____", row + 1));
                        let y = 600.0 - 30.0 * row as f32;
                        line.block_bbox = Some((50.0, y, 200.0, y + 12.0));
                        line
                    })
                    .collect()
            }
        })
        .collect()
}

/// The pages whose "Attachment B" line the classifier marked as a running header.
fn packet_header_pages(pages: &[Vec<PdfParagraph>]) -> Vec<usize> {
    pages
        .iter()
        .enumerate()
        .filter(|(_, page)| {
            page.iter().any(|paragraph| {
                paragraph_text_whitespace_collapsed(paragraph) == "Attachment B"
                    && paragraph.layout_class == Some(LayoutHintClass::PageHeader)
                    && paragraph.is_page_furniture
            })
        })
        .map(|(index, _)| index)
        .collect()
}

fn classify_packet(line_on: &[usize], page_count: usize) -> Vec<usize> {
    let mut pages = packet_pages(line_on, page_count);
    let frames = vec![PageBandFrame::from_height(792.0); page_count];
    classify_running_margin_regions(&mut pages, &frames, false, false, None);
    packet_header_pages(&pages)
}

/// A line on 3 of 12 pages, all dense, is a section label. The nine sparse pages must still
/// count against it: the share is taken over every page that holds text.
#[test]
fn a_line_on_a_quarter_of_the_pages_is_not_running_margin() {
    assert_eq!(classify_packet(&[1, 4, 8], 12), Vec::<usize>::new());
}

#[test]
fn a_line_on_three_quarters_of_the_pages_is_running_margin() {
    let line_on: Vec<usize> = (1..10).collect();
    assert_eq!(classify_packet(&line_on, 12), line_on);
}

/// The share is "at least half": 6 of 12 qualifies and 5 of 12 does not.
#[test]
fn a_line_on_exactly_half_of_the_pages_is_running_margin() {
    let half: Vec<usize> = (0..6).collect();
    assert_eq!(classify_packet(&half, 12), half);
    assert_eq!(classify_packet(&half[..5], 12), Vec::<usize>::new());
}

/// A line on every dense page is still kept when the short form pages that hold no such line
/// are the majority: 4 of 10 pages is under half, 5 of 10 is half.
#[test]
fn a_head_on_every_dense_page_is_kept_when_short_pages_are_the_majority() {
    assert_eq!(classify_packet(&[0, 1, 2, 3], 10), Vec::<usize>::new());
    let half: Vec<usize> = (0..5).collect();
    assert_eq!(classify_packet(&half, 10), half);
}

/// A page with no text does not count against a running line: the share is taken over the
/// pages that hold text.
#[test]
fn pages_without_text_do_not_count_against_a_running_margin() {
    let mut pages = packet_pages(&[0, 1, 2], 3);
    pages.extend((0..4).map(|_| Vec::new()));
    let frames = vec![PageBandFrame::from_height(792.0); 7];
    classify_running_margin_regions(&mut pages, &frames, false, false, None);
    assert_eq!(packet_header_pages(&pages), vec![0, 1, 2]);
}

/// Two dense pages are too few evidence, even when a third page repeats the line on a
/// sparse page of its own.
#[test]
fn two_body_pages_do_not_establish_a_running_margin() {
    let build = |dense_pages: usize| -> Vec<Vec<PdfParagraph>> {
        let mut pages = packet_pages(&(0..dense_pages).collect::<Vec<_>>(), dense_pages);
        while pages.len() < 3 {
            let mut header = outline_para("Attachment B");
            header.block_bbox = Some((50.0, 740.0, 400.0, 760.0));
            let mut note = outline_para("See the cover note.");
            note.block_bbox = Some((50.0, 400.0, 300.0, 412.0));
            pages.push(vec![header, note]);
        }
        pages
    };
    let frames = vec![PageBandFrame::from_height(792.0); 3];
    let mut two = build(2);
    classify_running_margin_regions(&mut two, &frames, false, false, None);
    assert_eq!(packet_header_pages(&two), Vec::<usize>::new(), "two dense pages");
    let mut three = build(3);
    classify_running_margin_regions(&mut three, &frames, false, false, None);
    assert_eq!(
        packet_header_pages(&three),
        vec![0, 1, 2],
        "three dense pages (control)"
    );
}

/// The same running head on every page of a packet, whatever the page: the dense pages in
/// `dense` carry body text, every other page holds four short form lines.
fn running_head_packet(dense: &[usize], page_count: usize) -> Vec<Vec<PdfParagraph>> {
    let mut pages = packet_pages(dense, page_count);
    for (index, page) in pages.iter_mut().enumerate() {
        if !dense.contains(&index) {
            let mut header = outline_para("Attachment B");
            header.block_bbox = Some((50.0, 740.0, 400.0, 760.0));
            page.insert(0, header);
        }
    }
    pages
}

/// A running head that sits on every page is furniture even when most pages are sparse: the
/// share counts the pages that carry the line, not only the dense pages that carry it.
#[test]
fn a_running_head_on_every_page_is_removed_when_most_pages_are_sparse() {
    for dense in [vec![0, 1, 2], vec![0, 1, 2, 3, 4], vec![2, 5, 9]] {
        let mut pages = running_head_packet(&dense, 12);
        let frames = vec![PageBandFrame::from_height(792.0); 12];
        classify_running_margin_regions(&mut pages, &frames, false, false, None);
        assert_eq!(
            packet_header_pages(&pages),
            (0..12).collect::<Vec<_>>(),
            "head on 12 of 12 pages, {} dense",
            dense.len()
        );
    }
}

/// The head must still sit on every dense page: a head that is missing from one dense page is
/// not running furniture, however many sparse pages carry it.
#[test]
fn a_head_missing_from_a_dense_page_is_not_removed() {
    let mut pages = running_head_packet(&[0, 1, 2, 3], 12);
    pages[3].remove(0);
    let frames = vec![PageBandFrame::from_height(792.0); 12];
    classify_running_margin_regions(&mut pages, &frames, false, false, None);
    assert_eq!(packet_header_pages(&pages), Vec::<usize>::new());
}

/// A short page whose paragraph grouper joined the margin line to the form lines below it: one
/// paragraph of the line at `line_y` and four form rows, with the full text of the paragraph.
/// The line is its first line when `line_y` is above the rows and its last line when `line_y`
/// is below them.
fn joined_form_page(line_y: f32) -> Vec<PdfParagraph> {
    let mut joined = outline_para("Attachment B");
    let template = joined.lines[0].clone();
    let at = |text: &str, y: f32| {
        let mut line = template.clone();
        line.segments[0].text = text.to_string();
        line.segments[0].y = y;
        line.segments[0].baseline_y = y;
        line
    };
    let rows: Vec<_> = (0..4)
        .map(|row| at(&format!("Field {}: ____", row + 1), 600.0 - 30.0 * row as f32))
        .collect();
    joined.lines = if line_y > 600.0 {
        std::iter::once(at("Attachment B", line_y)).chain(rows).collect()
    } else {
        rows.into_iter()
            .chain(std::iter::once(at("Attachment B", line_y)))
            .collect()
    };
    let words: Vec<&str> = joined
        .lines
        .iter()
        .flat_map(|line| line.segments.iter().map(|segment| segment.text.as_str()))
        .collect();
    joined.text = words.join(" ");
    joined.word_count = PdfParagraph::compute_word_count(&joined.text, &joined.lines);
    vec![joined]
}

/// Three dense pages (1, 4 and 8) that carry the line as a paragraph of its own, in the top band
/// or, with `footer`, in the bottom band, and nine short pages that hold `joined_page`.
fn joined_packet(footer: bool, joined_page: impl Fn() -> Vec<PdfParagraph>) -> Vec<Vec<PdfParagraph>> {
    let dense = [1, 4, 8];
    let mut pages = packet_pages(&dense, 12);
    for (index, page) in pages.iter_mut().enumerate() {
        if dense.contains(&index) {
            let (bottom, top) = if footer { (30.0, 42.0) } else { (740.0, 760.0) };
            page[0].block_bbox = Some((50.0, bottom, 400.0, top));
        } else {
            *page = joined_page();
        }
    }
    pages
}

/// The pages whose paragraph "Attachment B" is marked as running furniture, and the pages whose
/// joined paragraph carries a mark.
fn marked_pages(pages: &[Vec<PdfParagraph>]) -> (Vec<usize>, Vec<usize>) {
    let marked = |joined: bool| -> Vec<usize> {
        pages
            .iter()
            .enumerate()
            .filter(|(_, page)| {
                page.iter().any(|paragraph| {
                    (paragraph.lines.len() > 1) == joined
                        && paragraph.layout_class.is_some()
                        && paragraph_text_whitespace_collapsed(paragraph).contains("Attachment B")
                })
            })
            .map(|(index, _)| index)
            .collect()
    };
    (marked(false), marked(true))
}

fn classify_marked(mut pages: Vec<Vec<PdfParagraph>>) -> (Vec<usize>, Vec<usize>) {
    let frames = vec![PageBandFrame::from_height(792.0); pages.len()];
    classify_running_margin_regions(&mut pages, &frames, false, false, None);
    marked_pages(&pages)
}

/// A page whose paragraph starts with the line counts toward the share: the line is on 12 of 12
/// pages, so it leaves the three dense pages. The joined paragraph keeps its words.
#[test]
fn a_line_joined_to_the_text_below_it_counts_toward_the_share() {
    let (lines, joined) = classify_marked(joined_packet(false, || joined_form_page(752.0)));
    assert_eq!(lines, vec![1, 4, 8]);
    assert_eq!(joined, Vec::<usize>::new(), "a joined copy stays in the text");
}

/// A page whose paragraph ends with the line counts too: the same rule for the bottom band.
#[test]
fn a_line_joined_to_the_text_above_it_counts_toward_the_share() {
    let (lines, joined) = classify_marked(joined_packet(true, || joined_form_page(40.0)));
    assert_eq!(lines, vec![1, 4, 8]);
    assert_eq!(joined, Vec::<usize>::new());
}

/// Negative control: a first line that sits below the band is body text, not a carrier. Three
/// of 12 pages carry the line, so it stays.
#[test]
fn a_first_line_below_the_band_does_not_count_toward_the_share() {
    let (lines, joined) = classify_marked(joined_packet(false, || joined_form_page(660.0)));
    assert_eq!(lines, Vec::<usize>::new());
    assert_eq!(joined, Vec::<usize>::new());
}

/// Only the first and last line of a paragraph carry the line: a copy in the middle of a
/// paragraph is not a margin line.
#[test]
fn a_line_in_the_middle_of_a_joined_paragraph_does_not_count_toward_the_share() {
    let middle = || {
        let mut page = joined_form_page(752.0);
        let lines = &mut page[0].lines;
        let first = lines.remove(0);
        lines.insert(2, first);
        page
    };
    let (lines, _) = classify_marked(joined_packet(false, middle));
    assert_eq!(lines, Vec::<usize>::new());
}

/// The recorded box of a paragraph that reaches into the band does not stand for its first line:
/// the line is read where it sits.
#[test]
fn a_joined_paragraph_counts_by_its_line_and_not_by_its_recorded_box() {
    let boxed = || {
        let mut page = joined_form_page(752.0);
        page[0].block_bbox = Some((50.0, 510.0, 500.0, 764.0));
        page
    };
    let (lines, joined) = classify_marked(joined_packet(false, boxed));
    assert_eq!(lines, vec![1, 4, 8]);
    assert_eq!(joined, Vec::<usize>::new());
}

/// Negative control: a paragraph whose recorded box lies below the band cannot carry the line,
/// whatever its line geometry says.
#[test]
fn a_joined_paragraph_whose_recorded_box_is_below_the_band_does_not_count_toward_the_share() {
    let boxed = || {
        let mut page = joined_form_page(752.0);
        page[0].block_bbox = Some((50.0, 400.0, 500.0, 420.0));
        page
    };
    let (lines, _) = classify_marked(joined_packet(false, boxed));
    assert_eq!(lines, Vec::<usize>::new());
}

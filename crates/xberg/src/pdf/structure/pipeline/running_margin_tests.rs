use super::tests::outline_para;
use super::*;
use crate::pdf::structure::types::PdfParagraph;

/// The body line of a dense packet page: well over the 80 characters a body page needs.
const PACKET_BODY: &str = "The board reviewed the annual report and confirmed that every regional office met its sustainability targets this year.";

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

#[cfg(feature = "layout-detection")]
use super::tests::issue_3650_config;
use super::tests::{
    issue_3650_document, issue_3650_page_box_with_crop, line, outline_para, para, positioned_para, seg_at,
};
use super::*;
use crate::pdf::hierarchy::SegmentData;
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

#[test]
fn dense_running_footers_leave_confirmed_folios_after_removal() {
    check_dense_running_footers(&[]);
}

#[test]
fn dense_running_footers_survive_bookmarked_body_content() {
    let outline = [crate::pdf::bookmarks::PdfOutlineEntry::test_entry("Board report", 0, 1)];
    check_dense_running_footers(&outline);
}

fn check_dense_running_footers(outline_entries: &[crate::pdf::bookmarks::PdfOutlineEntry]) {
    let mut pages: Vec<_> = (1..=8)
        .map(|number| {
            let body = positioned_para(PACKET_BODY, 50.0, 400.0);
            let mut footer = positioned_para(&number.to_string(), 300.0, 30.0);
            footer.block_bbox = Some((300.0, 30.0, 306.0, 42.0));
            vec![body, footer]
        })
        .collect();
    if !outline_entries.is_empty() {
        pages[0].insert(0, positioned_para("Board report", 50.0, 600.0));
    }
    let frames = vec![PageBandFrame::from_height(792.0); pages.len()];
    let mut classified = pages.clone();
    classify_running_margin_regions(&mut classified, &frames, false, false, None);
    assert!(classified.iter().all(|page| {
        let footer = page.last().unwrap();
        footer.is_page_furniture && footer.layout_class == Some(LayoutHintClass::PageFooter)
    }));

    let actual = finalize_test_folios(&mut pages, outline_entries);
    let expected: Vec<_> = (1..=8).map(|page| (page, page.to_string())).collect();
    assert_eq!(actual, expected);
    if !outline_entries.is_empty() {
        assert!(pages[0][0].heading_level.is_some());
    }
    assert!(pages.iter().all(|page| page.last().unwrap().text == PACKET_BODY));
}

#[test]
fn captures_committed_split_footer_numbers_and_leaves_rejected_lines_intact() {
    let mut pages: Vec<_> = (1..=8)
        .map(|number| {
            let (body, footer_label) = if number == 8 {
                ("Short note.", "Exceptional closing note")
            } else {
                (PACKET_BODY, "Board report footer")
            };
            let mut label = seg_at(footer_label, 72.0, 30.0, 10.0, false);
            label.width = 120.0;
            let mut folio = seg_at(&number.to_string(), 500.0, 30.0, 10.0, false);
            folio.width = 6.0;
            let mut footer = para(vec![line(vec![label, folio])]);
            footer.block_bbox = Some((72.0, 30.0, 506.0, 42.0));
            vec![
                positioned_para(body, 50.0, 400.0),
                positioned_para("46", 300.0, 300.0),
                footer,
            ]
        })
        .collect();

    let actual = finalize_test_folios(&mut pages, &[]);
    let expected: Vec<_> = (1..=7).map(|page| (page, page.to_string())).collect();
    assert_eq!(actual, expected);
    assert!(pages.iter().all(|page| page[1].text == "46"));
    assert!(pages[..7].iter().all(|page| page.len() == 2));
    assert_eq!(pages[7].len(), 3);
    assert_eq!(pages[7][2].lines[0].segments.len(), 2);
}

fn finalize_test_folios(
    pages: &mut [Vec<PdfParagraph>],
    outline_entries: &[crate::pdf::bookmarks::PdfOutlineEntry],
) -> Vec<(u32, String)> {
    let frames = vec![PageBandFrame::from_height(792.0); pages.len()];
    let heights = vec![792.0; pages.len()];
    finalize_native_paragraphs(
        pages,
        NativeParagraphFinalization {
            used_structure_tree: false,
            outline_entries,
            layout_hints: None,
            page_band_frames: &frames,
            page_heights: &heights,
            include_headers: false,
            include_footers: false,
            include_watermarks: true,
            strip_repeating_text: false,
            ocr_text: false,
            bold_heading_body_font_size: Some(12.0),
        },
    )
    .into_iter()
    .map(|folio| (folio.page, folio.text))
    .collect()
}

/// A box with no usable vertical extent is not a page: the frame falls back to the inferred
/// page. Each input is one the box filter alone decides.
#[test]
fn a_box_with_no_usable_extent_falls_back_to_the_inferred_page() {
    for (label, visible_box) in [
        ("negative height", (0.0, 500.0, 612.0, 300.0)),
        ("zero height", (0.0, 300.0, 612.0, 300.0)),
        ("NaN edge", (0.0, f32::NAN, 612.0, 792.0)),
        ("infinite edge", (0.0, 0.0, 612.0, f32::INFINITY)),
    ] {
        let frame = page_band_frame(Some(visible_box), 700.0);
        assert_eq!((frame.top, frame.bottom), (792.0, 0.0), "{label}");
    }
    let frame = page_band_frame(Some((0.0, 0.0, 612.0, f32::NAN)), 850.0);
    assert_eq!(
        (frame.top, frame.bottom),
        (850.0, 0.0),
        "no box: the inferred top lifts the Letter floor"
    );
}

/// The visible box sets the page height. Inferring it from the topmost text reads an A4
/// page whose header starts 40pt below the edge as 813pt, and a landscape page as 792pt.
#[test]
fn the_box_and_not_the_topmost_text_sets_the_page_height() {
    let a4 = page_band_frame(Some((0.0, 0.0, 595.0, 842.0)), 813.0);
    assert_eq!((a4.top, a4.bottom, a4.height()), (842.0, 0.0, 842.0), "A4");
    let landscape = page_band_frame(Some((0.0, 0.0, 842.0, 595.0)), 555.0);
    assert_eq!(landscape.height(), 595.0, "landscape");
    let cropped = page_band_frame(Some((0.0, 100.0, 612.0, 892.0)), 880.0);
    assert_eq!(
        (cropped.top, cropped.bottom, cropped.height()),
        (892.0, 100.0, 792.0),
        "crop box above zero"
    );
    let unboxed = page_band_frame(None, 813.0);
    assert_eq!((unboxed.top, unboxed.bottom), (813.0, 0.0), "no box: the inferred top");
    let short = page_band_frame(None, 500.0);
    assert_eq!((short.top, short.bottom), (792.0, 0.0), "no box: the Letter floor");
}

/// Four pages whose MediaBox reaches below zero and whose CropBox lies wholly below it, so the
/// visible box is `(0, -900, 612, -100)`.
fn crop_box_below_zero_document() -> xberg_native_pdf::PdfDocument {
    page_box_document(4, (-1000, 0), Some((-900, -100)))
}

/// `pages` blank pages, 612 wide, with a MediaBox from `media.0` to `media.1` and, when given, a
/// CropBox from `crop.0` to `crop.1`.
fn page_box_document(pages: usize, media: (i64, i64), crop: Option<(i64, i64)>) -> xberg_native_pdf::PdfDocument {
    use lopdf::{Document, Object, dictionary};

    let rectangle = |(bottom, top): (i64, i64)| -> Vec<Object> {
        vec![
            Object::Integer(0),
            Object::Integer(bottom),
            Object::Integer(612),
            Object::Integer(top),
        ]
    };
    let mut document = Document::with_version("1.4");
    let page_tree = document.new_object_id();
    let kids: Vec<Object> = (0..pages)
        .map(|_| {
            let mut page = dictionary! {
                "Type" => "Page",
                "Parent" => page_tree,
                "MediaBox" => rectangle(media),
            };
            if let Some(crop) = crop {
                page.set("CropBox", rectangle(crop));
            }
            Object::Reference(document.add_object(page))
        })
        .collect();
    document.objects.insert(
        page_tree,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => pages as i64 }),
    );
    let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => page_tree });
    document.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("write synthetic page boxes");
    xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("open synthetic page boxes")
}

/// A box wholly below zero keeps its own top edge. The top of the text on a page is not
/// compared with zero: text at -470 sits inside the box, and a page with no text has none.
/// The third page is the control: text above the box top still lifts the edge. The fourth page
/// holds a coordinate that is not finite beside text inside the box: it reads as no text.
#[test]
fn a_crop_box_wholly_below_zero_keeps_its_top_edge() {
    let document = crop_box_below_zero_document();
    let pages = vec![
        vec![seg_at("Text inside the box", 60.0, -500.0, 30.0, false)],
        Vec::new(),
        vec![seg_at("Text above the box", 60.0, -95.0, 10.0, false)],
        vec![
            seg_at("Text inside the box", 60.0, -500.0, 30.0, false),
            seg_at("Text at infinity", 60.0, f32::INFINITY, 10.0, false),
            seg_at("Text at nan", 60.0, f32::NAN, 10.0, false),
        ],
    ];
    let frames = document_page_band_frames(Some(&document), &pages);
    let edges: Vec<(f32, f32)> = frames.iter().map(|frame| (frame.top, frame.bottom)).collect();
    assert_eq!(
        edges,
        vec![(-100.0, -900.0), (-100.0, -900.0), (-85.0, -900.0), (-100.0, -900.0)]
    );
}

/// Text that reaches above its box lifts the top edge, so the frame still contains it.
#[test]
fn text_above_the_box_lifts_the_top_edge_of_the_frame() {
    let frame = page_band_frame(Some((0.0, 0.0, 612.0, 792.0)), 850.0);
    assert_eq!((frame.top, frame.bottom), (850.0, 0.0));
}

#[cfg(feature = "ocr-pipeline")]
fn ocr_header_pages(header_y: f32, page_count: usize) -> Vec<Vec<PdfParagraph>> {
    (0..page_count)
        .map(|_| {
            let mut header = outline_para("Annual Review");
            header.block_bbox = Some((50.0, header_y, 300.0, header_y + 20.0));
            let mut body = outline_para(PACKET_BODY);
            body.block_bbox = Some((50.0, 300.0, 500.0, 320.0));
            vec![header, body]
        })
        .collect()
}

/// An OCR page shorter than Letter keeps its own band: a header 40pt below the top of a
/// 595pt page sits in the top band of that page, and in no band of a 792pt page.
#[cfg(feature = "ocr-pipeline")]
#[test]
fn an_ocr_page_shorter_than_letter_keeps_its_own_running_margin_band() {
    let survivors = |height: f32| -> Vec<usize> {
        let mut pages = ocr_header_pages(545.0, 5);
        strip_repeating_text_from_pages(&mut pages, &[height; 5], false, false);
        pages
            .iter()
            .map(|page| {
                page.iter()
                    .filter(|paragraph| paragraph_text_whitespace_collapsed(paragraph) == "Annual Review")
                    .count()
            })
            .collect()
    };
    assert_eq!(survivors(595.0), vec![0; 5], "the 595pt page's band holds the header");
    assert_eq!(
        survivors(792.0),
        vec![1; 5],
        "a 792pt page has no band at that row (control)"
    );
}

fn isolated_folio_test_page(dy: f32) -> Vec<PdfParagraph> {
    let mut folio = seg_at("1116", 60.0, 691.0 + dy, 11.0, false);
    folio.width = 23.0;
    let mut title = seg_at("A. B. Author and C. D. Writer", 106.0, 691.0 + dy, 11.0, false);
    title.is_italic = true;
    let header = para(vec![line(vec![folio]), line(vec![title])]);
    let body = positioned_para(
        "ation. The previous section continues here and develops the same argument with more examples and observations.",
        60.0,
        660.0 + dy,
    );
    vec![header, body]
}

/// The isolated-folio check reads the page's frame, not only its height: the same page
/// content is a header in a box that starts at 200 and a body row in a box that starts at 0.
#[test]
fn the_isolated_folio_header_reads_the_page_frame_and_not_its_height() {
    let frame = PageBandFrame::new(938.0, 200.0);

    let mut shifted = isolated_folio_test_page(200.0);
    assert!(
        classify_isolated_folio_header(&mut shifted, frame).is_some(),
        "header inside the shifted frame"
    );
    assert_eq!(shifted[0].layout_class, Some(LayoutHintClass::PageHeader));

    let mut unshifted = isolated_folio_test_page(0.0);
    assert!(
        classify_isolated_folio_header(&mut unshifted, frame).is_none(),
        "row below the shifted band"
    );
    assert_eq!(unshifted[0].layout_class, None);

    let mut zero_origin = isolated_folio_test_page(0.0);
    assert!(
        classify_isolated_folio_header(&mut zero_origin, PageBandFrame::from_height(738.0)).is_some(),
        "the same row is the header band of a box that starts at zero (control)"
    );
}

/// A box that runs from 100 to 892 is 792 points tall. The OCR strip reads the heights it is given
/// as zero-origin page heights, so the box height is the number a cropped page hands it, not the top
/// of its box: a header whose bottom is at 717 is in the top band of a 792pt page and in no band of
/// an 892pt page.
#[cfg(feature = "ocr-pipeline")]
#[test]
fn the_ocr_strip_reads_the_height_of_a_box_with_a_positive_bottom() {
    let pdf = page_box_document(5, (0, 892), Some((100, 892)));
    let frames = document_page_band_frames(Some(&pdf), &vec![Vec::new(); 5]);
    let heights: Vec<f32> = frames.iter().map(|frame| frame.height()).collect();
    assert_eq!(heights, vec![792.0; 5], "the height of the box, not its top");
    let survivors = |heights: &[f32]| -> Vec<usize> {
        let mut pages = ocr_header_pages(717.0, 5);
        strip_repeating_text_from_pages(&mut pages, heights, false, false);
        pages
            .iter()
            .map(|page| {
                page.iter()
                    .filter(|paragraph| paragraph_text_whitespace_collapsed(paragraph) == "Annual Review")
                    .count()
            })
            .collect()
    };
    assert_eq!(
        survivors(&heights),
        vec![0; 5],
        "the header is in the band of the cropped page"
    );
    assert_eq!(
        survivors(&[892.0; 5]),
        vec![1; 5],
        "the box top as a height has no band at that row (control)"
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

/// The margin band is 10 percent of the page: a line whose box starts 79pt below the top of
/// a 792pt page is in the band, and a line at 11 percent is body text.
#[test]
fn the_running_margin_band_is_ten_percent_of_the_page() {
    let classify = |bottom: f32| -> Vec<usize> {
        let mut pages: Vec<Vec<PdfParagraph>> = (0..6)
            .map(|_| {
                let mut header = outline_para("Attachment B");
                header.block_bbox = Some((50.0, bottom, 400.0, bottom + 12.0));
                let mut body = outline_para(PACKET_BODY);
                body.block_bbox = Some((50.0, 400.0, 500.0, 420.0));
                vec![header, body]
            })
            .collect();
        let frames = vec![PageBandFrame::from_height(792.0); 6];
        classify_running_margin_regions(&mut pages, &frames, false, false, None);
        packet_header_pages(&pages)
    };
    assert_eq!(classify(714.0), (0..6).collect::<Vec<_>>(), "9.8 percent from the top");
    assert_eq!(classify(700.0), Vec::<usize>::new(), "11.6 percent from the top");
}

/// The extent of a page's text is its highest `y` plus the height of that text.
#[test]
fn the_text_extent_of_a_page_includes_the_height_of_its_text() {
    let frames = document_page_band_frames(None, &[vec![seg_at("Tall line", 60.0, 790.0, 30.0, false)]]);
    assert_eq!(frames[0].top, 820.0);
}

/// Six pages in a document whose page boxes start above zero: the segments of each page are
/// given in the user space of its box.
fn shifted_box_document(
    bottom: f32,
    top: f32,
    pages: Vec<Vec<SegmentData>>,
) -> crate::types::internal::InternalDocument {
    let pdf = issue_3650_page_box_with_crop(612.0, bottom, top);
    issue_3650_document(&pdf, pages, false, false)
}

fn body_row(page: usize, y: f32) -> SegmentData {
    seg_at(
        &format!("Section {page}: the committee examined the budget for the coming year and recorded its findings."),
        60.0,
        y,
        10.0,
        false,
    )
}

fn kept_as_body(document: &crate::types::internal::InternalDocument, text: &str) -> usize {
    document
        .elements
        .iter()
        .filter(|element| element.text.contains(text) && element.layer == crate::types::ContentLayer::Body)
        .count()
}

/// The cross-page marking pass reads the page frames: a footer on four of six pages sits in
/// the bottom band of a box that starts at 100, and in no band of a box that starts at zero.
#[test]
fn the_cross_page_pass_marks_a_footer_in_the_band_of_a_box_above_zero() {
    let pages: Vec<Vec<SegmentData>> = (0..6)
        .map(|page| {
            let mut segments = vec![body_row(page, 500.0)];
            if page < 4 {
                segments.push(seg_at("Quarterly Digest Review", 60.0, 120.0, 10.0, false));
            }
            segments
        })
        .collect();
    let document = shifted_box_document(100.0, 892.0, pages);
    assert_eq!(
        kept_as_body(&document, "Quarterly Digest Review"),
        1,
        "first page keeps its copy"
    );
}

/// Page heights come from the page frames: a page whose box starts at 20 and is 500 tall has
/// its folio 50pt below the top edge, in the top 12 percent of that height. Read as a page of
/// 520, of 792 or of the Letter floor, the same folio is body text.
#[test]
fn page_heights_come_from_the_frames_of_a_box_with_a_nonzero_bottom() {
    let pages: Vec<Vec<SegmentData>> = (0..6)
        .map(|page| {
            let mut folio = seg_at(&format!("Page {}", page + 1), 300.0, 445.0, 10.0, false);
            folio.width = 40.0;
            vec![folio, body_row(page, 250.0)]
        })
        .collect();
    let document = shifted_box_document(20.0, 520.0, pages);
    for page in 1..=6 {
        assert_eq!(
            kept_as_body(&document, &format!("Page {page}")),
            0,
            "folio of page {page}"
        );
    }
}

#[cfg(feature = "layout-detection")]
static FOLIO_LAYOUT: [super::super::types::PageLayoutResult; 1] = [super::super::types::PageLayoutResult {
    page_width_pts: 612.0,
    page_height_pts: 792.0,
    page_origin_pts: (0.0, 0.0),
}];

/// The media box is 100 points taller than the crop box, so the layout height (892) is not the
/// top of the page box (792).
#[cfg(feature = "layout-detection")]
static FOLIO_LAYOUT_TALL: [super::super::types::PageLayoutResult; 1] = [super::super::types::PageLayoutResult {
    page_width_pts: 612.0,
    page_height_pts: 892.0,
    page_origin_pts: (0.0, 0.0),
}];

/// With layout detection on, the isolated-folio frame comes from the page box alone. A box
/// that starts at 100 and ends at the media top of 792 holds the header at y 780; pairing
/// the box bottom with the media height put the frame top at 892 and rejected it. A layout
/// taller than the box (a media box above the crop box) gives the same result: the frame
/// is the box, not the layout height.
#[cfg(feature = "layout-detection")]
#[test]
fn the_isolated_folio_frame_comes_from_one_page_box() {
    let title = "A. B. Author and C. D. Writer";
    let body = "ation. The previous section continues here and develops the same argument with more examples and observations.";
    for (include_headers, layout) in [
        (false, &FOLIO_LAYOUT[..]),
        (true, &FOLIO_LAYOUT[..]),
        (false, &FOLIO_LAYOUT_TALL[..]),
        (true, &FOLIO_LAYOUT_TALL[..]),
    ] {
        let mut folio = seg_at("1116", 60.0, 780.0, 11.0, false);
        folio.width = 23.0;
        let mut author = seg_at(title, 106.0, 780.0, 11.0, false);
        author.width = 164.0;
        author.is_italic = true;
        let pdf = issue_3650_page_box_with_crop(612.0, 100.0, 792.0);
        let mut config = issue_3650_config(include_headers, false);
        config.strip_repeating_text = false;
        config.k_clusters = 1;
        config.layout_results = Some(layout);
        let (document, _) = build_document_structure_with_native(
            vec![vec![folio, author, seg_at(body, 60.0, 745.0, 10.0, false)]],
            None,
            Some(&pdf),
            NativeTableInputs::default(),
            config,
            TABLE_MODEL_LOADERS,
        )
        .expect("structure extraction succeeds");
        let markdown = crate::rendering::render_markdown(&document);
        assert_eq!(
            markdown.matches(title).count(),
            usize::from(include_headers),
            "include_headers {include_headers}: {markdown}"
        );
        assert_eq!(markdown.matches(body).count(), 1, "{markdown}");
    }
}

/// The media box is 595 points tall and the layout agrees. A document whose page box has no height
/// gives the frame no box to read, so the layout height stands in: the header at y 540 is in the
/// top band of a 595pt page, and in no band of the 792pt floor.
#[cfg(feature = "layout-detection")]
static FOLIO_LAYOUT_SHORT: [super::super::types::PageLayoutResult; 1] = [super::super::types::PageLayoutResult {
    page_width_pts: 612.0,
    page_height_pts: 595.0,
    page_origin_pts: (0.0, 0.0),
}];

/// The isolated-folio frame falls back to the layout height, not the Letter floor, when the
/// document backs the page and its visible box has no height. A usable box of the same height
/// gives the same result (control).
#[cfg(feature = "layout-detection")]
#[test]
fn the_isolated_folio_frame_uses_the_layout_height_when_the_page_box_is_unusable() {
    let title = "A. B. Author and C. D. Writer";
    let body = "ation. The previous section continues here and develops the same argument with more examples and observations.";
    for (label, pdf) in [
        ("no box height", page_box_document(1, (0, 0), None)),
        ("usable box (control)", page_box_document(1, (0, 595), None)),
    ] {
        for include_headers in [false, true] {
            let mut folio = seg_at("1116", 60.0, 540.0, 11.0, false);
            folio.width = 23.0;
            let mut author = seg_at(title, 106.0, 540.0, 11.0, false);
            author.width = 164.0;
            author.is_italic = true;
            let mut config = issue_3650_config(include_headers, false);
            config.strip_repeating_text = false;
            config.k_clusters = 1;
            config.layout_results = Some(&FOLIO_LAYOUT_SHORT);
            let (document, _) = build_document_structure_with_native(
                vec![vec![folio, author, seg_at(body, 60.0, 505.0, 10.0, false)]],
                None,
                Some(&pdf),
                NativeTableInputs::default(),
                config,
                TABLE_MODEL_LOADERS,
            )
            .expect("structure extraction succeeds");
            let markdown = crate::rendering::render_markdown(&document);
            assert_eq!(
                markdown.matches(title).count(),
                usize::from(include_headers),
                "{label}, include_headers {include_headers}: {markdown}"
            );
            assert_eq!(markdown.matches(body).count(), 1, "{label}: {markdown}");
        }
    }
}

/// A document that has a structure tree takes its headers from the tree, so the isolated-folio
/// check does not run on its one page: the author line stays when headers are off.
#[cfg(feature = "layout-detection")]
#[test]
fn a_structure_tree_page_is_not_judged_as_an_isolated_folio() {
    let title = "A. B. Author and C. D. Writer";
    let body = "ation. The previous section continues here and develops the same argument with more examples and observations.";
    let mut folio = seg_at("1116", 60.0, 780.0, 11.0, false);
    folio.width = 23.0;
    let mut author = seg_at(title, 106.0, 780.0, 11.0, false);
    author.width = 164.0;
    author.is_italic = true;
    let pdf = issue_3650_page_box_with_crop(612.0, 100.0, 792.0);
    let mut config = issue_3650_config(false, false);
    config.strip_repeating_text = false;
    config.k_clusters = 1;
    config.used_structure_tree = true;
    config.layout_results = Some(&FOLIO_LAYOUT);
    let (document, _) = build_document_structure_with_native(
        vec![vec![folio, author, seg_at(body, 60.0, 745.0, 10.0, false)]],
        None,
        Some(&pdf),
        NativeTableInputs::default(),
        config,
        TABLE_MODEL_LOADERS,
    )
    .expect("structure extraction succeeds");
    let markdown = crate::rendering::render_markdown(&document);
    assert_eq!(markdown.matches(title).count(), 1, "{markdown}");
}

/// Three dense pages that each end with `foot_of(page)` in the bottom band; returns the pages
/// whose line was marked as a running footer.
fn marked_footers(foot_of: impl Fn(usize) -> String) -> Vec<usize> {
    let mut pages: Vec<Vec<PdfParagraph>> = (0..3)
        .map(|index| {
            let mut body = outline_para(PACKET_BODY);
            body.block_bbox = Some((50.0, 400.0, 500.0, 420.0));
            let mut foot = outline_para(&foot_of(index));
            foot.block_bbox = Some((50.0, 30.0, 400.0, 42.0));
            vec![body, foot]
        })
        .collect();
    classify_running_margin_regions(&mut pages, &[PageBandFrame::from_height(792.0); 3], false, false, None);
    pages
        .iter()
        .enumerate()
        .filter(|(_, page)| page[1].is_page_furniture)
        .map(|(index, _)| index)
        .collect()
}

#[test]
fn a_margin_line_whose_figures_are_not_page_counters_is_content() {
    for figures in [
        ["1,234.56", "2,981.10", "3,400.00"],
        ["$4,210.00", "$4,305.00", "$4,400.00"],
        ["1234", "2981", "3400"],
        ["$1", "$2", "$3"],
    ] {
        let marked = marked_footers(|page| format!("Balance carried forward: {}", figures[page]));
        assert_eq!(marked, Vec::<usize>::new(), "{figures:?}");
    }
}

#[test]
fn a_figure_after_the_word_page_is_content_unless_it_is_that_pages_counter() {
    let amounts = ["1,234.56", "2,981.10", "3,400.00"];
    let marked = marked_footers(|page| format!("Total carried from this page {}", amounts[page]));
    assert_eq!(marked, Vec::<usize>::new());

    let counts = [500, 700, 900];
    let marked = marked_footers(|page| format!("Page {} lists a total of {}", page + 1, counts[page]));
    assert_eq!(marked, Vec::<usize>::new());
}

#[test]
fn a_margin_line_with_a_page_counter_is_still_running_margin() {
    assert_eq!(marked_footers(|page| format!("Annual report {}", 17 + page)), [0, 1, 2]);
    assert_eq!(
        marked_footers(|page| format!("Annual report, page {} of 9", page + 4)),
        [0, 1, 2]
    );
    assert_eq!(
        marked_footers(|page| format!("Manual 2024, section {}-{}", [3, 3, 4][page], [11, 12, 1][page])),
        [0, 1, 2]
    );
}

#[test]
fn unclassed_furniture_takes_its_layer_from_its_page_half() {
    let furniture = |text: &str, bottom: f32| {
        let mut paragraph = outline_para(text);
        paragraph.block_bbox = Some((50.0, bottom, 400.0, bottom + 12.0));
        paragraph.is_page_furniture = true;
        paragraph
    };
    let mut unmarked = furniture("Body", 230.0);
    unmarked.is_page_furniture = false;
    let mut pages = vec![vec![furniture("Foot", 230.0), furniture("Head", 960.0), unmarked]];

    label_furniture_by_page_half(&mut pages, &[PageBandFrame::new(992.0, 200.0)]);

    assert_eq!(
        pages[0]
            .iter()
            .map(|paragraph| paragraph.layout_class)
            .collect::<Vec<_>>(),
        [
            Some(LayoutHintClass::PageFooter),
            Some(LayoutHintClass::PageHeader),
            None
        ]
    );
}

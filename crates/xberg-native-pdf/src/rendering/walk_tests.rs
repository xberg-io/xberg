//! Exact values of the plate walk and the page walk on the same pages: nested Forms, unbalanced
//! `q`/`Q`, nested marked content and `q` past the graphics-state cap. Black is `0 0 0 1 k` for the
//! plates, which take no ink from RGB, and `0 0 0 rg` for the page.

use super::{RenderOptions, render_page, render_separation};
use crate::{Error, PdfDocument, ResourceLimits};

const PLATE: Paints = Paints {
    black: "0 0 0 1 k",
    white: "0 0 0 0 k",
};
const PAGE: Paints = Paints {
    black: "0 0 0 rg",
    white: "1 1 1 rg",
};

#[derive(Clone, Copy)]
struct Paints {
    black: &'static str,
    white: &'static str,
}

/// A 100 by 100 point page painting `content`. `extras` are numbered from 5.
fn page(catalog: &str, resources: &str, content: &str, extras: &[String]) -> PdfDocument {
    PdfDocument::from_bytes(page_bytes(catalog, resources, content, extras)).unwrap()
}

fn page_bytes(catalog: &str, resources: &str, content: &str, extras: &[String]) -> Vec<u8> {
    let mut objects = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>"),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << {resources} >> >>"),
        stream("", content),
    ];
    objects.extend_from_slice(extras);
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f\r\n", objects.len() + 1).as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n\r\n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

fn stream(entries: &str, body: &str) -> String {
    format!("<< {entries} /Length {} >>\nstream\n{body}\nendstream", body.len())
}

fn form(resources: &str, body: &str) -> String {
    stream(
        &format!("/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << {resources} >>"),
        body,
    )
}

/// The black plate's values at the given columns of its middle row.
fn plate_at<const N: usize>(doc: &PdfDocument, columns: [usize; N]) -> [u8; N] {
    let plate = render_separation(doc, 0, "Black", 72).unwrap();
    assert_eq!((plate.width, plate.height), (100, 100));
    columns.map(|x| plate.data[50 * 100 + x])
}

/// The rendered page's RGBA pixels at the given columns of its middle row.
fn page_at<const N: usize>(doc: &PdfDocument, columns: [usize; N]) -> [[u8; 4]; N] {
    let image = render_page(doc, 0, &RenderOptions::with_dpi(72).as_raw()).unwrap();
    assert_eq!((image.width, image.height), (100, 100));
    columns.map(|x| {
        let start = (50 * 100 + x) * 4;
        [0, 1, 2, 3].map(|channel| image.data[start + channel])
    })
}

const INK: [u8; 4] = [0, 0, 0, 255];
const PAPER: [u8; 4] = [255, 255, 255, 255];

fn nested_forms(Paints { black, white }: Paints) -> PdfDocument {
    page(
        "",
        "/XObject << /Outer 5 0 R >>",
        &format!("{black} /Outer Do 60 0 20 100 re f"),
        &[
            form("/XObject << /Inner 6 0 R >>", &format!("q {white} Q /Inner Do")),
            form("", &format!("0 0 20 100 re f Q Q {white}")),
        ],
    )
}

#[test]
fn a_nested_form_inherits_the_colour_and_leaks_none_of_its_own() {
    assert_eq!(plate_at(&nested_forms(PLATE), [10, 40, 70]), [255, 0, 255]);
    assert_eq!(page_at(&nested_forms(PAGE), [10, 40, 70]), [INK, PAPER, INK]);
}

fn unbalanced(Paints { black, white }: Paints) -> PdfDocument {
    let content = format!("Q {black} q {white} 0 0 50 100 re W n Q Q Q 0 0 100 100 re f q");
    page("", "", &content, &[])
}

#[test]
fn unbalanced_save_and_restore_keep_the_colour_and_clip_of_their_level() {
    assert_eq!(plate_at(&unbalanced(PLATE), [25, 75]), [255, 255]);
    assert_eq!(page_at(&unbalanced(PAGE), [25, 75]), [INK, INK]);
}

fn hidden_layer(Paints { black, .. }: Paints) -> PdfDocument {
    let content =
        format!("{black} /OC /Hidden BDC q /Span BMC 0 0 50 100 re f EMC Q 0 0 50 100 re f EMC 50 0 50 100 re f");
    page(
        "/OCProperties << /OCGs [5 0 R] /D << /OFF [5 0 R] >> >>",
        "/Properties << /Hidden 5 0 R >>",
        &content,
        &["<< /Type /OCG /Name (Hidden) >>".to_string()],
    )
}

#[test]
fn a_hidden_layer_stays_hidden_through_nested_marked_content() {
    assert_eq!(plate_at(&hidden_layer(PLATE), [25, 75]), [0, 255]);
    assert_eq!(page_at(&hidden_layer(PAGE), [25, 75]), [PAPER, INK]);
}

fn clip_past_the_cap(Paints { black, .. }: Paints) -> PdfDocument {
    let content = format!("{black} {}q 0 0 50 100 re W n Q 0 0 100 100 re f", "q ".repeat(255));
    page("", "", &content, &[])
}

#[test]
fn a_clip_is_restored_past_the_graphics_state_cap() {
    assert_eq!(plate_at(&clip_past_the_cap(PLATE), [25, 75]), [255, 255]);
    assert_eq!(page_at(&clip_past_the_cap(PAGE), [25, 75]), [INK, INK]);
}

fn clipped_form(Paints { black, .. }: Paints) -> PdfDocument {
    page(
        "",
        "/XObject << /Fm 5 0 R >>",
        &format!("{black} 0 0 60 100 re W n /Fm Do"),
        &[stream(
            "/Type /XObject /Subtype /Form /BBox [20 0 100 100] /Resources << >>",
            "0 0 100 100 re f",
        )],
    )
}

#[test]
fn a_form_inks_the_plate_where_it_paints_the_page() {
    assert_eq!(plate_at(&clipped_form(PLATE), [10, 40, 70]), [0, 255, 0]);
    assert_eq!(page_at(&clipped_form(PAGE), [10, 40, 70]), [PAPER, INK, PAPER]);

    let plate = render_separation(&clipped_form(PLATE), 0, "Black", 72).unwrap();
    let image = render_page(&clipped_form(PAGE), 0, &RenderOptions::with_dpi(72).as_raw()).unwrap();
    for (index, (&ink, pixel)) in plate.data.iter().zip(image.data.as_chunks::<4>().0).enumerate() {
        let covered = u16::from(ink) + u16::from(pixel[0]);
        assert!(
            covered.abs_diff(255) <= 2,
            "pixel {index}: plate {ink}, page {}",
            pixel[0]
        );
    }
}

/// The bytes of one clip mask of the 100 by 100 point page at 72 dpi.
const MASK: usize = 100 * 100;

/// The page of [`page`], whose saved clips may hold `masks` masks.
fn page_holding(masks: usize, resources: &str, content: &str, extras: &[String]) -> PdfDocument {
    let limits = ResourceLimits::default().with_max_saved_clip_bytes(masks * MASK);
    PdfDocument::from_bytes_with_limits(page_bytes("", resources, content, extras), limits).unwrap()
}

/// Both renderers refuse the page once its saved clips reach `masks + 1` masks.
fn assert_saved_clips_refused(masks: usize, plate: &PdfDocument, painted: &PdfDocument) {
    let errors = [
        render_separation(plate, 0, "Black", 72).map(drop),
        render_page(painted, 0, &RenderOptions::with_dpi(72).as_raw()).map(drop),
    ];
    for result in errors {
        match result {
            Err(Error::LimitExceeded {
                limit: "saved_clip_bytes",
                value,
                max,
                ..
            }) => assert_eq!((value, max), (((masks + 1) * MASK) as u64, (masks * MASK) as u64)),
            other => panic!("expected the saved clip limit, got {other:?}"),
        }
    }
}

/// `levels` nested `q` levels, each saving a narrower clip than the one before, around a fill.
fn narrowing_clips(masks: usize, levels: usize, Paints { black, .. }: Paints) -> PdfDocument {
    let narrow: String = (0..levels)
        .map(|level| format!("q 0 0 {} 100 re W n ", 70 - 10 * level))
        .collect();
    let content = format!(
        "{black} 0 0 80 100 re W n {narrow}0 0 100 100 re f {}",
        "Q ".repeat(levels)
    );
    page_holding(masks, "", &content, &[])
}

#[test]
fn saved_clips_stay_within_the_render_budget() {
    // Two levels save the masks of x < 80 and x < 70; the third would save that of x < 60 too.
    assert_eq!(plate_at(&narrowing_clips(2, 2, PLATE), [55, 65]), [255, 0]);
    assert_eq!(page_at(&narrowing_clips(2, 2, PAGE), [55, 65]), [INK, PAPER]);
    assert_saved_clips_refused(2, &narrowing_clips(2, 3, PLATE), &narrowing_clips(2, 3, PAGE));
}

#[test]
fn levels_sharing_a_clip_are_charged_once() {
    let shared = |Paints { black, .. }: Paints| {
        let content = format!("{black} 0 0 50 100 re W n {}0 0 100 100 re f", "q ".repeat(8));
        page_holding(1, "", &content, &[])
    };
    assert_eq!(plate_at(&shared(PLATE), [25, 75]), [255, 0]);
    assert_eq!(page_at(&shared(PAGE), [25, 75]), [INK, PAPER]);
}

#[test]
fn a_restored_level_gives_its_clip_back_to_the_budget() {
    let repeated = |Paints { black, .. }: Paints| {
        let content = format!(
            "{black} 0 0 80 100 re W n {}0 0 100 100 re f",
            "q 0 0 60 100 re W n q Q Q ".repeat(8)
        );
        page_holding(2, "", &content, &[])
    };
    assert_eq!(plate_at(&repeated(PLATE), [70, 90]), [255, 0]);
    assert_eq!(page_at(&repeated(PAGE), [70, 90]), [INK, PAPER]);
}

#[test]
fn a_form_gives_back_the_clips_of_the_levels_it_leaves_open() {
    let twice = |Paints { black, .. }: Paints| {
        page_holding(
            1,
            "/XObject << /Fm 5 0 R >>",
            &format!("{black} /Fm Do /Fm Do"),
            &[form("", "0 0 50 100 re W n q 0 0 100 100 re f")],
        )
    };
    assert_eq!(plate_at(&twice(PLATE), [25, 75]), [255, 0]);
    assert_eq!(page_at(&twice(PAGE), [25, 75]), [INK, PAPER]);
}

#[test]
fn a_form_shares_the_budget_of_the_stream_that_draws_it() {
    let nested = |Paints { black, .. }: Paints| {
        page_holding(
            1,
            "/XObject << /Fm 5 0 R >>",
            &format!("{black} 0 0 80 100 re W n q /Fm Do Q"),
            &[form("", "q 0 0 100 100 re f Q")],
        )
    };
    assert_saved_clips_refused(1, &nested(PLATE), &nested(PAGE));
}

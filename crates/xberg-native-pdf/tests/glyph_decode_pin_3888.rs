//! Pins the extracted text, spans and characters of a page that exercises every glyph decode path
//! (Type1 and TrueType simple fonts, a ToUnicode ligature and U+FFFD, a symbol font, a Type0 font
//! with ToUnicode, TJ kerning, marked content). The decode path is refactored to stop allocating
//! per glyph (#3888); this output must not move.

#[path = "common/glyph_pin_pdf.rs"]
mod glyph_pin_pdf;

use glyph_pin_pdf::{GLYPH_PIN_CONTENT, glyph_pin_pdf};
use xberg_native_pdf::document::PdfDocument;

fn open() -> PdfDocument {
    PdfDocument::from_bytes(glyph_pin_pdf(GLYPH_PIN_CONTENT)).expect("open fixture")
}

fn r(v: f32) -> f32 {
    (v * 100.0).round() / 100.0
}

#[test]
fn page_text_is_pinned() {
    let text = open().extract_text(0).expect("extract_text");
    assert_eq!(text, EXPECTED_TEXT);
}

#[test]
fn spans_are_pinned() {
    let spans = open().extract_spans(0).expect("extract_spans");
    let dump: Vec<String> = spans
        .iter()
        .map(|s| {
            format!(
                "{:?} x={} y={} w={} size={} font={} mcid={:?}",
                s.text,
                r(s.bbox.x),
                r(s.bbox.y),
                r(s.bbox.width),
                r(s.font_size),
                s.font_name.as_str(),
                s.mcid
            )
        })
        .collect();
    assert_eq!(dump.join("\n"), EXPECTED_SPANS);
}

#[test]
fn chars_are_pinned() {
    let chars = open().extract_chars(0).expect("extract_chars");
    let dump: Vec<String> = chars
        .iter()
        .map(|c| {
            format!(
                "{:?} x={} y={} adv={} rend={} font={} mcid={:?}",
                c.char,
                r(c.origin_x),
                r(c.origin_y),
                r(c.advance_width),
                r(c.rendered_advance),
                c.font_name.as_str(),
                c.mcid
            )
        })
        .collect();
    assert_eq!(dump.join("\n"), EXPECTED_CHARS);
}

const EXPECTED_TEXT: &str = "Hello Type1 World\nHel loW orldkern\nafibc—dspaced\nword space\nReplaced\nαβγδ\nABCffléD\nA fflBé\nscaled\n' \nfirst\nsecond\n\n\nPage 1";
const EXPECTED_SPANS: &str = "\"Hello Type1 World\" x=72 y=700 w=102 size=12 font=Helvetica mcid=Some(0)\n\"Hel loW orldkern\" x=72 y=680 w=89.4 size=12 font=Helvetica mcid=Some(1)\n\"afibc—dspaced\" x=72 y=660 w=139.8 size=12 font=ABCDEF+Subset mcid=Some(2)\n\"word space\" x=72 y=640 w=60 size=11 font=ABCDEF+Subset mcid=Some(3)\n\"Replaced\" x=72 y=620 w=48 size=12 font=Helvetica mcid=Some(4)\n\"αβγδ\" x=72 y=600 w=24 size=12 font=Symbol mcid=None\n\"ABCffléD\" x=72 y=580 w=43.2 size=12 font=CIDF mcid=None\n\"A \" x=72 y=560 w=15.2 size=12 font=CIDF mcid=None\n\"fflBé\" x=82.8 y=560 w=21 size=12 font=CIDF mcid=None\n\"scaled\" x=72 y=540 w=40.5 size=12 font=Helvetica mcid=None\n\"' \" x=72 y=540 w=17 size=12 font=Helvetica mcid=None\n\"first\" x=72 y=520 w=30 size=12 font=ABCDEF+Subset mcid=None\n\"second\" x=72 y=506 w=36 size=12 font=ABCDEF+Subset mcid=None\n\"Page 1\" x=72 y=40 w=29 size=8 font=Helvetica mcid=None";
const EXPECTED_CHARS: &str = "'H' x=72 y=700 adv=6 rend=6 font=Helvetica mcid=Some(0)\n'e' x=78 y=700 adv=6 rend=6 font=Helvetica mcid=Some(0)\n'l' x=84 y=700 adv=6 rend=6 font=Helvetica mcid=Some(0)\n'l' x=90 y=700 adv=6 rend=6 font=Helvetica mcid=Some(0)\n'o' x=96 y=700 adv=6 rend=6 font=Helvetica mcid=Some(0)\n' ' x=102 y=700 adv=6 rend=6 font=Helvetica mcid=Some(0)\n'T' x=108 y=700 adv=6 rend=6 font=Helvetica mcid=Some(0)\n'y' x=114 y=700 adv=6 rend=6 font=Helvetica mcid=Some(0)\n'p' x=120 y=700 adv=6 rend=6 font=Helvetica mcid=Some(0)\n'e' x=126 y=700 adv=6 rend=6 font=Helvetica mcid=Some(0)\n'1' x=132 y=700 adv=6 rend=6 font=Helvetica mcid=Some(0)\n' ' x=138 y=700 adv=6 rend=6 font=Helvetica mcid=Some(0)\n'W' x=144 y=700 adv=6 rend=6 font=Helvetica mcid=Some(0)\n'o' x=150 y=700 adv=6 rend=6 font=Helvetica mcid=Some(0)\n'r' x=156 y=700 adv=6 rend=6 font=Helvetica mcid=Some(0)\n'l' x=162 y=700 adv=6 rend=6 font=Helvetica mcid=Some(0)\n'd' x=168 y=700 adv=6 rend=6 font=Helvetica mcid=Some(0)\n'H' x=72 y=680 adv=6 rend=6 font=Helvetica mcid=Some(1)\n'e' x=78 y=680 adv=6 rend=6 font=Helvetica mcid=Some(1)\n'l' x=84 y=680 adv=6 rend=6 font=Helvetica mcid=Some(1)\n' ' x=90 y=680 adv=3 rend=3 font=F1 mcid=Some(1)\n'l' x=93 y=680 adv=6 rend=6 font=Helvetica mcid=Some(1)\n'o' x=99 y=680 adv=6 rend=6 font=Helvetica mcid=Some(1)\n'W' x=103.56 y=680 adv=6 rend=6 font=Helvetica mcid=Some(1)\n' ' x=109.56 y=680 adv=4.8 rend=4.8 font=F1 mcid=Some(1)\n'o' x=114.36 y=680 adv=6 rend=6 font=Helvetica mcid=Some(1)\n'r' x=120.36 y=680 adv=6 rend=6 font=Helvetica mcid=Some(1)\n'l' x=126.36 y=680 adv=6 rend=6 font=Helvetica mcid=Some(1)\n'd' x=132.36 y=680 adv=6 rend=6 font=Helvetica mcid=Some(1)\n'k' x=137.4 y=680 adv=6 rend=6 font=Helvetica mcid=Some(1)\n'e' x=143.4 y=680 adv=6 rend=6 font=Helvetica mcid=Some(1)\n'r' x=149.4 y=680 adv=6 rend=6 font=Helvetica mcid=Some(1)\n'n' x=155.4 y=680 adv=6 rend=6 font=Helvetica mcid=Some(1)\n'a' x=72 y=660 adv=6 rend=6 font=ABCDEF+Subset mcid=Some(2)\n'f' x=78 y=660 adv=3.3 rend=3.3 font=ABCDEF+Subset mcid=Some(2)\n'i' x=81.3 y=660 adv=3.3 rend=3.3 font=ABCDEF+Subset mcid=Some(2)\n'b' x=84.6 y=660 adv=6 rend=6 font=ABCDEF+Subset mcid=Some(2)\n'�' x=90.6 y=660 adv=6.6 rend=6.6 font=ABCDEF+Subset mcid=Some(2)\n'c' x=97.2 y=660 adv=6 rend=6 font=ABCDEF+Subset mcid=Some(2)\n'—' x=103.2 y=660 adv=6.6 rend=6.6 font=ABCDEF+Subset mcid=Some(2)\n'd' x=109.8 y=660 adv=6 rend=6 font=ABCDEF+Subset mcid=Some(2)\n's' x=115.8 y=660 adv=6 rend=16 font=ABCDEF+Subset mcid=Some(2)\n'p' x=131.8 y=660 adv=6 rend=16 font=ABCDEF+Subset mcid=Some(2)\n'a' x=147.8 y=660 adv=6 rend=16 font=ABCDEF+Subset mcid=Some(2)\n'c' x=163.8 y=660 adv=6 rend=16 font=ABCDEF+Subset mcid=Some(2)\n'e' x=179.8 y=660 adv=6 rend=16 font=ABCDEF+Subset mcid=Some(2)\n'd' x=195.8 y=660 adv=6 rend=16 font=ABCDEF+Subset mcid=Some(2)\n'w' x=72 y=640 adv=5.5 rend=5.5 font=ABCDEF+Subset mcid=Some(3)\n'o' x=77.5 y=640 adv=5.5 rend=5.5 font=ABCDEF+Subset mcid=Some(3)\n'r' x=83 y=640 adv=5.5 rend=5.5 font=ABCDEF+Subset mcid=Some(3)\n'd' x=88.5 y=640 adv=5.5 rend=5.5 font=ABCDEF+Subset mcid=Some(3)\n' ' x=94 y=640 adv=5.5 rend=10.5 font=ABCDEF+Subset mcid=Some(3)\n's' x=104.5 y=640 adv=5.5 rend=5.5 font=ABCDEF+Subset mcid=Some(3)\n'p' x=110 y=640 adv=5.5 rend=5.5 font=ABCDEF+Subset mcid=Some(3)\n'a' x=115.5 y=640 adv=5.5 rend=5.5 font=ABCDEF+Subset mcid=Some(3)\n'c' x=121 y=640 adv=5.5 rend=5.5 font=ABCDEF+Subset mcid=Some(3)\n'e' x=126.5 y=640 adv=5.5 rend=5.5 font=ABCDEF+Subset mcid=Some(3)\n'R' x=72 y=620 adv=6 rend=6 font=Helvetica mcid=Some(4)\n'e' x=78 y=620 adv=6 rend=6 font=Helvetica mcid=Some(4)\n'p' x=84 y=620 adv=6 rend=6 font=Helvetica mcid=Some(4)\n'l' x=90 y=620 adv=6 rend=6 font=Helvetica mcid=Some(4)\n'a' x=96 y=620 adv=6 rend=6 font=Helvetica mcid=Some(4)\n'c' x=102 y=620 adv=6 rend=6 font=Helvetica mcid=Some(4)\n'e' x=108 y=620 adv=6 rend=6 font=Helvetica mcid=Some(4)\n'd' x=114 y=620 adv=6 rend=6 font=Helvetica mcid=Some(4)\n'α' x=72 y=600 adv=6 rend=6 font=Symbol mcid=None\n'β' x=78 y=600 adv=6 rend=6 font=Symbol mcid=None\n'γ' x=84 y=600 adv=6 rend=6 font=Symbol mcid=None\n'δ' x=90 y=600 adv=6 rend=6 font=Symbol mcid=None\n'A' x=72 y=580 adv=7.2 rend=7.2 font=CIDF mcid=None\n'B' x=79.2 y=580 adv=7.2 rend=7.2 font=CIDF mcid=None\n'C' x=86.4 y=580 adv=7.2 rend=7.2 font=CIDF mcid=None\n'f' x=93.6 y=580 adv=3.2 rend=3.2 font=CIDF mcid=None\n'f' x=96.8 y=580 adv=3.2 rend=3.2 font=CIDF mcid=None\n'l' x=100 y=580 adv=3.2 rend=3.2 font=CIDF mcid=None\n'é' x=103.2 y=580 adv=4.8 rend=4.8 font=CIDF mcid=None\n'D' x=108 y=580 adv=7.2 rend=7.2 font=CIDF mcid=None\n'A' x=72 y=560 adv=7.2 rend=7.2 font=CIDF mcid=None\n' ' x=79.2 y=560 adv=3.6 rend=3.6 font=F4 mcid=None\n'f' x=82.8 y=560 adv=3.2 rend=3.2 font=CIDF mcid=None\n'f' x=86 y=560 adv=3.2 rend=3.2 font=CIDF mcid=None\n'l' x=89.2 y=560 adv=3.2 rend=3.2 font=CIDF mcid=None\n'B' x=91.8 y=560 adv=7.2 rend=7.2 font=CIDF mcid=None\n'é' x=99 y=560 adv=4.8 rend=4.8 font=CIDF mcid=None\n's' x=72 y=540 adv=5.4 rend=6.75 font=Helvetica mcid=None\n'\\'' x=72 y=540 adv=6 rend=6 font=Helvetica mcid=None\n' ' x=78 y=540 adv=6 rend=11 font=Helvetica mcid=None\n'c' x=78.75 y=540 adv=5.4 rend=6.75 font=Helvetica mcid=None\n'a' x=85.5 y=540 adv=5.4 rend=6.75 font=Helvetica mcid=None\n'l' x=92.25 y=540 adv=5.4 rend=6.75 font=Helvetica mcid=None\n'e' x=99 y=540 adv=5.4 rend=6.75 font=Helvetica mcid=None\n'd' x=105.75 y=540 adv=5.4 rend=6.75 font=Helvetica mcid=None\n'f' x=72 y=520 adv=6 rend=6 font=ABCDEF+Subset mcid=None\n'i' x=78 y=520 adv=6 rend=6 font=ABCDEF+Subset mcid=None\n'r' x=84 y=520 adv=6 rend=6 font=ABCDEF+Subset mcid=None\n's' x=90 y=520 adv=6 rend=6 font=ABCDEF+Subset mcid=None\n't' x=96 y=520 adv=6 rend=6 font=ABCDEF+Subset mcid=None\n's' x=72 y=506 adv=6 rend=6 font=ABCDEF+Subset mcid=None\n'e' x=78 y=506 adv=6 rend=6 font=ABCDEF+Subset mcid=None\n'c' x=84 y=506 adv=6 rend=6 font=ABCDEF+Subset mcid=None\n'o' x=90 y=506 adv=6 rend=6 font=ABCDEF+Subset mcid=None\n'n' x=96 y=506 adv=6 rend=6 font=ABCDEF+Subset mcid=None\n'd' x=102 y=506 adv=6 rend=6 font=ABCDEF+Subset mcid=None\n'P' x=72 y=40 adv=4 rend=4 font=Helvetica mcid=None\n'a' x=76 y=40 adv=4 rend=4 font=Helvetica mcid=None\n'g' x=80 y=40 adv=4 rend=4 font=Helvetica mcid=None\n'e' x=84 y=40 adv=4 rend=4 font=Helvetica mcid=None\n' ' x=88 y=40 adv=4 rend=9 font=Helvetica mcid=None\n'1' x=97 y=40 adv=4 rend=4 font=Helvetica mcid=None";

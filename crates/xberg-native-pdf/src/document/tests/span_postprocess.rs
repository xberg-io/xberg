use super::super::*;
use super::common::*;

#[test]
fn test_run_is_signed_number() {
    // Signed numeric exponents (unit notation) are detected for every
    // common minus/hyphen sign and left to the caller to skip. ~keep
    assert!(PdfDocument::run_is_signed_number("-1")); // U+002D hyphen-minus ~keep
    assert!(PdfDocument::run_is_signed_number("\u{2212}2")); // U+2212 minus sign ~keep
    assert!(PdfDocument::run_is_signed_number("\u{2010}3")); // U+2010 hyphen ~keep
    assert!(PdfDocument::run_is_signed_number("\u{2011}45"));
    // ~keep
    // A bare sign with no digit is not a signed number. ~keep
    assert!(!PdfDocument::run_is_signed_number("-"));
    // Unsigned digit runs (chemistry subscripts, ordinals, exponents the
    // plaintext convention DOES want as Unicode) are not affected. ~keep
    assert!(!PdfDocument::run_is_signed_number("2"));
    assert!(!PdfDocument::run_is_signed_number("th"));
    assert!(!PdfDocument::run_is_signed_number(""));
    // The sign must lead: an interior hyphen is not a signed exponent. ~keep
    assert!(!PdfDocument::run_is_signed_number("1-"));
}

#[test]
fn test_rotate_span_bbox_identity_and_180() {
    let r = crate::geometry::Rect::new(10.0, 20.0, 30.0, 5.0);
    let (w, h) = (200.0, 100.0);

    // rot == 0 is the identity (byte-identical, unrotated pages untouched). ~keep
    let id = PdfDocument::rotate_span_bbox(r, 0, w, h);
    assert!((id.x - r.x).abs() < 1e-4 && (id.y - r.y).abs() < 1e-4);
    assert!((id.width - r.width).abs() < 1e-4 && (id.height - r.height).abs() < 1e-4);

    // rot == 180 matches the legacy mirror: x' = w-(x+width), y' = h-(y+height). ~keep
    let m = PdfDocument::rotate_span_bbox(r, 180, w, h);
    assert!((m.x - (w - (r.x + r.width))).abs() < 1e-4, "180 x: {}", m.x);
    assert!((m.y - (h - (r.y + r.height))).abs() < 1e-4, "180 y: {}", m.y);
    assert!((m.width - r.width).abs() < 1e-4 && (m.height - r.height).abs() < 1e-4);
}

#[test]
fn test_rotate_span_bbox_90_270_roundtrip_and_swap() {
    let r = crate::geometry::Rect::new(10.0, 20.0, 30.0, 5.0);
    // 90° / 270° swap width and height of the AABB. ~keep
    let r90 = PdfDocument::rotate_span_bbox(r, 90, 200.0, 100.0);
    assert!((r90.width - r.height).abs() < 1e-4, "w/h swap: {}", r90.width);
    assert!((r90.height - r.width).abs() < 1e-4, "w/h swap: {}", r90.height);

    // Applying 90° four times around a square page returns to the start. ~keep
    let s = crate::geometry::Rect::new(12.0, 34.0, 6.0, 8.0);
    let p = 100.0;
    let a = PdfDocument::rotate_span_bbox(s, 90, p, p);
    let b = PdfDocument::rotate_span_bbox(a, 90, p, p);
    let c = PdfDocument::rotate_span_bbox(b, 90, p, p);
    let d = PdfDocument::rotate_span_bbox(c, 90, p, p);
    assert!((d.x - s.x).abs() < 1e-3, "roundtrip x: {} vs {}", d.x, s.x);
    assert!((d.y - s.y).abs() < 1e-3, "roundtrip y: {} vs {}", d.y, s.y);
    assert!((d.width - s.width).abs() < 1e-3 && (d.height - s.height).abs() < 1e-3);
}

#[test]
fn test_y_band_candidates_is_superset_of_tolerance() {
    let band = 4.0_f32;
    let spans: Vec<TextSpan> = [0.0, 1.5, 3.9, 4.0, 4.1, 8.0, 100.0, -3.0, -8.0]
        .iter()
        .map(|&y| make_test_span("x", 0.0, y, 5.0, 10.0))
        .collect();
    let idx = PdfDocument::build_y_band_index(&spans, band);
    for &cy in &[0.0_f32, 4.0, 4.05, 100.0, -3.0] {
        let got: std::collections::HashSet<usize> = PdfDocument::y_band_candidates(&idx, cy, band).collect();
        for (j, s) in spans.iter().enumerate() {
            if (s.bbox.y - cy).abs() <= band {
                assert!(
                    got.contains(&j),
                    "index missed span {j} (y={}) within band of cy={cy}",
                    s.bbox.y
                );
            }
        }
    }
}

#[test]
fn test_merge_drop_cap_initial() {
    let mut spans = vec![
        make_test_span("T", 0.0, 100.0, 14.0, 20.0),
        make_test_span("ABLE 102.3", 15.0, 100.0, 60.0, 12.0),
    ];
    PdfDocument::merge_drop_cap_initials(&mut spans);
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].text, "TABLE 102.3");
    assert_eq!(spans[0].bbox.x, 0.0);
}

#[test]
fn test_merge_drop_cap_skips_same_size_capital() {
    let mut spans = vec![
        make_test_span("A", 0.0, 100.0, 8.0, 12.0),
        make_test_span("word", 9.0, 100.0, 30.0, 12.0),
    ];
    PdfDocument::merge_drop_cap_initials(&mut spans);
    assert_eq!(spans.len(), 2, "same-size capital is not a drop-cap initial");
}

#[test]
fn test_merge_drop_cap_skips_math_subscript_base() {
    let mut spans = vec![
        make_test_span("the shuffle algebra", 0.0, 100.0, 90.0, 10.0),
        make_test_span("A", 92.0, 100.0, 7.0, 10.0),
        make_test_span("st", 99.0, 98.0, 6.0, 6.5),
        make_test_span("of a statistic", 106.0, 100.0, 70.0, 10.0),
    ];
    PdfDocument::merge_drop_cap_initials(&mut spans);
    assert_eq!(spans.len(), 4, "inline math base letter is not a drop-cap initial");
    assert_eq!(spans[1].text, "A");
    assert_eq!(spans[2].text, "st");
}

#[test]
fn test_merge_drop_cap_skips_word_spaced_standalone_capital() {
    let mut spans = vec![
        make_test_span("ordinary body sentence one", 0.0, 200.0, 120.0, 10.0),
        make_test_span("ordinary body sentence two", 0.0, 188.0, 120.0, 10.0),
        make_test_span("A", 0.0, 100.0, 12.0, 18.0),
        make_test_span("Perspective", 17.0, 100.0, 90.0, 18.0),
    ];
    PdfDocument::merge_drop_cap_initials(&mut spans);
    assert_eq!(spans.len(), 4, "word-spaced standalone capital is not a drop cap");
    assert_eq!(spans[2].text, "A");
    assert_eq!(spans[3].text, "Perspective");
}

#[test]
fn test_order_rotated_blocks_groups_by_rotation() {
    let mk = |t: &str, x: f32, y: f32, rot: f32| {
        let mut s = make_test_span(t, x, y, 10.0, 10.0);
        s.rotation_degrees = rot;
        s
    };
    // Two 90° runs (seen first) then one -90° run. ~keep
    let spans = vec![
        mk("A", 10.0, 50.0, 90.0),
        mk("B", 10.0, 80.0, 90.0),
        mk("C", 200.0, 50.0, -90.0),
    ];
    let out = PdfDocument::order_rotated_blocks(spans);
    assert_eq!(out.len(), 3, "no spans dropped");
    // Groups stay contiguous in first-seen order; 90° block before -90°. ~keep
    let rots: Vec<f32> = out.iter().map(|s| s.rotation_degrees).collect();
    assert_eq!(rots, vec![90.0, 90.0, -90.0]);
    // Within the 90° block, upright-frame order keeps A before B. ~keep
    assert_eq!(out[0].text, "A");
    assert_eq!(out[1].text, "B");
}

#[test]
fn test_merge_drop_cap_does_not_reach_line_above() {
    // A tall oversized "A" (16.8pt, baseline y=328) whose bbox top reaches
    // up into the previous line ("Or if", y~342). It must NOT merge with
    // "if" on the line above — only with same-baseline words on its own line
    // (which here are word-spaced and so also stay separate). Reproduces the
    // alice_old "OrAif" corruption. ~keep
    let mut spans = vec![
        make_test_span("Or", 44.0, 344.0, 14.4, 12.0),
        make_test_span("if", 62.0, 342.5, 10.7, 8.9),
        make_test_span("Idrop upon my toe", 74.0, 343.9, 90.0, 12.2),
        make_test_span("A", 54.7, 328.1, 10.1, 16.8),
        make_test_span("very heavy weight", 69.8, 327.8, 90.0, 8.4),
    ];
    PdfDocument::merge_drop_cap_initials(&mut spans);
    assert!(
        spans.iter().all(|s| s.text != "Aif" && !s.text.contains("OrA")),
        "tall initial must not steal a word from the line above"
    );
    assert!(
        spans.iter().any(|s| s.text == "A"),
        "initial left intact on its own line"
    );
}

#[test]
fn test_fix_digit_logicalnot_decimal() {
    // `¬` between digits → `.`; spaced or non-digit-flanked `¬` is left alone. ~keep
    assert_eq!(PdfDocument::fix_digit_logicalnot_decimal("1\u{00AC}00"), "1.00");
    assert_eq!(
        PdfDocument::fix_digit_logicalnot_decimal("0\u{00AC}75 1\u{00AC}00"),
        "0.75 1.00"
    );
    assert_eq!(
        PdfDocument::fix_digit_logicalnot_decimal("A \u{00AC} B"),
        "A \u{00AC} B"
    );
    assert_eq!(
        PdfDocument::fix_digit_logicalnot_decimal("5 \u{00AC} 3"),
        "5 \u{00AC} 3"
    );
    assert_eq!(PdfDocument::fix_digit_logicalnot_decimal("\u{00AC}5"), "\u{00AC}5");
    // Spaced decimal: a subset that emits a single space between the decimal
    // glyph and the fractional digits → drop the lone space, recover `.`. ~keep
    assert_eq!(PdfDocument::fix_digit_logicalnot_decimal("1\u{00AC} 00"), "1.00");
    assert_eq!(
        PdfDocument::fix_digit_logicalnot_decimal("0\u{00AC} 75 1\u{00AC} 00"),
        "0.75 1.00"
    );
    // Still NOT a decimal when the leading digit does not abut `¬`
    // (genuine spaced negation): `5 ¬ 3` stays untouched even though a
    // digit follows the space. ~keep
    assert_eq!(
        PdfDocument::fix_digit_logicalnot_decimal("5 \u{00AC} 3"),
        "5 \u{00AC} 3"
    );
    assert_eq!(
        PdfDocument::fix_digit_logicalnot_decimal("1\u{00AC}  00"),
        "1\u{00AC}  00"
    );
}

fn stamp_decimal_with_nearby_dot(extra_dot_x: u32) -> Vec<f32> {
    let stream = format!(
        "BT /F1 4 Tf 1 0 0 1 13 60 Tm (1) Tj 1 0 0 1 14 60 Tm (2) Tj \
         1 0 0 1 16 60 Tm (3) Tj 1 0 0 1 25 60 Tm (.) Tj 1 0 0 1 29 60 Tm (4) Tj \
         1 0 0 1 {extra_dot_x} 60 Tm (.) Tj ET\n"
    );
    let content = format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len());
    let pdf = super::pdf_fixtures::build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &[
            (3, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>"),
            (4, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"),
            (5, content.as_bytes()),
        ],
    );
    let document = PdfDocument::from_bytes(pdf).expect("parse decimal glyph fixture");
    let mut dots: Vec<_> = document
        .extract_chars(0)
        .unwrap()
        .into_iter()
        .filter(|glyph| glyph.char == '.')
        .map(|glyph| glyph.origin_x)
        .collect();
    dots.sort_by(f32::total_cmp);
    let mut expected_dots = [25.0, extra_dot_x as f32];
    expected_dots.sort_by(f32::total_cmp);
    assert_eq!(dots, expected_dots);
    let mut span = crate::layout::TextSpan {
        text: "123.4".to_owned(),
        bbox: crate::geometry::Rect::new(13.0, 60.0, 20.0, 4.0),
        font_size: 4.0,
        ..Default::default()
    };
    document.stamp_table_decimal_glyph_positions(0, std::slice::from_mut(&mut span));
    span.char_x_offsets
}

#[test]
fn decimal_stamp_rejects_an_overprinted_dot_inside_the_span() {
    assert!(stamp_decimal_with_nearby_dot(17).is_empty());
}

#[test]
fn decimal_stamp_retains_the_unique_sequence_with_a_dot_outside_the_span() {
    assert_eq!(stamp_decimal_with_nearby_dot(34), [13.0, 14.0, 16.0, 25.0, 29.0]);
}

#[test]
fn dense_decimal_baseline_leaves_unsearched_words_without_offsets() {
    use std::fmt::Write as _;

    let mut stream = String::from("BT /F1 8 Tf\n");
    let mut spans = Vec::new();
    for word in 0..64 {
        let x = 10 + word * 20;
        writeln!(stream, "1 0 0 1 {x} 60 Tm (1.0) Tj").unwrap();
        spans.push(crate::layout::TextSpan {
            text: "1.0".to_owned(),
            bbox: crate::geometry::Rect::new(x as f32, 60.0, 15.0, 8.0),
            font_size: 8.0,
            char_x_offsets: vec![-1.0; 3],
            ..Default::default()
        });
    }
    stream.push_str("ET\n");
    let content = format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len());
    let pdf = super::pdf_fixtures::build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &[
            (3, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 1320 100] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>"),
            (4, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"),
            (5, content.as_bytes()),
        ],
    );
    let document = PdfDocument::from_bytes(pdf).unwrap();
    assert_eq!(document.extract_chars(0).unwrap().len(), 64 * 3);
    document.stamp_table_decimal_glyph_positions(0, &mut spans);
    assert_eq!(spans[0].char_x_offsets.len(), 3);
    assert_eq!(spans[0].char_x_offsets[0], 10.0);
    assert!(spans[63].char_x_offsets.is_empty(), "unsearched word retains offsets");
    assert_eq!(spans.iter().filter(|span| !span.char_x_offsets.is_empty()).count(), 32);
}

/// `stamp_char_x_offsets`'s span loop before its baseline rows were shared across spans.
fn stamp_char_x_offsets_oracle(
    accurate: &[crate::layout::TextChar],
    spans: &mut [crate::layout::TextSpan],
    exact_decimals: bool,
) {
    let is_decimal_word = |span: &crate::layout::TextSpan| {
        span.text.contains('.') && span.text.chars().any(|glyph| glyph.is_ascii_digit())
    };
    let mut by_y: Vec<u32> = (0..accurate.len() as u32).collect();
    by_y.sort_by(|&a, &b| crate::utils::safe_float_cmp(accurate[a as usize].origin_y, accurate[b as usize].origin_y));
    let ys: Vec<f32> = by_y.iter().map(|&i| accurate[i as usize].origin_y).collect();
    let mut decimal_candidates_left = accurate.len().saturating_mul(32);
    for span in spans.iter_mut() {
        if span.rotation_degrees != 0.0 || (exact_decimals && !is_decimal_word(span)) {
            continue;
        }
        span.char_x_offsets.clear();
        if exact_decimals && decimal_candidates_left == 0 {
            continue;
        }
        let glyphs: Vec<char> = span.text.chars().collect();
        let n = glyphs.len();
        if n == 0 {
            continue;
        }
        let baseline_tol = 0.6 * span.font_size.max(1.0);
        let bracket = baseline_tol + baseline_tol.abs() * 1e-6 + f32::EPSILON;
        let lo = ys.partition_point(|&y| y < span.bbox.y - bracket);
        let hi = ys.partition_point(|&y| y <= span.bbox.y + bracket);
        if exact_decimals {
            let Some(remaining) = decimal_candidates_left.checked_sub(hi - lo) else {
                decimal_candidates_left = 0;
                continue;
            };
            decimal_candidates_left = remaining;
        }
        let horizontal = span.bbox.left()..span.bbox.right();
        let mut idx: Vec<u32> = by_y[lo..hi]
            .iter()
            .copied()
            .filter(|&i| {
                let glyph = &accurate[i as usize];
                (glyph.origin_y - span.bbox.y).abs() <= baseline_tol
                    && (!exact_decimals || horizontal.contains(&glyph.origin_x))
            })
            .collect();
        if idx.is_empty() {
            continue;
        }
        idx.sort_by(|&a, &b| {
            crate::utils::safe_float_cmp(accurate[a as usize].origin_x, accurate[b as usize].origin_x).then(a.cmp(&b))
        });
        let line: Vec<&crate::layout::TextChar> = idx.iter().map(|&i| &accurate[i as usize]).collect();
        if exact_decimals {
            let mut source = line.iter();
            let baseline = line[0].origin_y;
            let positions = glyphs
                .iter()
                .map(|glyph| {
                    source
                        .next()
                        .filter(|item| {
                            item.char == *glyph
                                && item.rotation_degrees == 0.0
                                && (item.origin_y - baseline).abs() <= 0.05
                        })
                        .map(|item| item.origin_x)
                })
                .collect::<Option<Vec<_>>>();
            if let Some(positions) = positions
                && source.next().is_none()
                && positions.windows(2).all(|pair| pair[0] < pair[1])
            {
                span.char_x_offsets = positions;
            }
            continue;
        }
        let start = line.iter().position(|c| c.origin_x >= span.bbox.x - 0.5).unwrap_or(0);
        let mut assigned: Vec<Option<f32>> = vec![None; n];
        let mut li = start;
        for (k, &g) in glyphs.iter().enumerate() {
            let mut j = li;
            let mut steps = 0;
            while j < line.len() && steps < 6 {
                if line[j].char == g {
                    assigned[k] = Some(line[j].origin_x);
                    li = j + 1;
                    break;
                }
                j += 1;
                steps += 1;
            }
        }
        let anchors = assigned.iter().filter(|a| a.is_some()).count();
        if anchors * 5 < n * 3 {
            continue;
        }
        let cw = &span.char_widths;
        let width_at = |i: usize| -> f32 {
            if cw.len() == n {
                cw[i]
            } else {
                span.bbox.width / n as f32
            }
        };
        let mut offs = vec![0.0f32; n];
        let mut last: Option<(usize, f32)> = None;
        for k in 0..n {
            if let Some(x) = assigned[k] {
                offs[k] = x;
                last = Some((k, x));
            } else if let Some((lk, lx)) = last {
                let acc: f32 = (lk..k).map(width_at).sum();
                offs[k] = lx + acc;
            }
        }
        if assigned[0].is_none()
            && let Some(fk) = assigned.iter().position(|a| a.is_some())
        {
            let fx = assigned[fk].unwrap();
            for k in 0..fk {
                let acc: f32 = (k..fk).map(width_at).sum();
                offs[k] = fx - acc;
            }
        }
        span.char_x_offsets = offs;
    }
}

/// A deterministic xorshift stream, so a failing seed reproduces.
struct Xorshift(u64);

impl Xorshift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

fn random_stamp_page(rng: &mut Xorshift) -> (Vec<crate::layout::TextChar>, Vec<crate::layout::TextSpan>) {
    const GLYPHS: &[char] = &['1', '2', '.', '3', 'a', 'b', ' '];
    const BASELINES: &[f32] = &[100.0, 100.4, 103.0, 110.0, 110.05, 125.0];
    let mut chars = Vec::new();
    for _ in 0..rng.below(90) + 1 {
        let x = match rng.below(20) {
            0 => f32::NAN,
            1 => -0.0,
            _ => (rng.below(120) as f32) * 0.5,
        };
        chars.push(crate::layout::TextChar {
            char: rng.pick(GLYPHS),
            bbox: crate::geometry::Rect::new(x, 0.0, 1.0, 4.0),
            font_name: "F1".into(),
            font_size: 4.0,
            font_weight: crate::layout::FontWeight::Normal,
            color: crate::layout::Color::black(),
            mcid: None,
            is_italic: false,
            is_monospace: false,
            origin_x: x,
            origin_y: rng.pick(BASELINES) + rng.pick(&[0.0f32, 0.02, -0.3, 2.4, 2.41]),
            rotation_degrees: rng.pick(&[0.0, 0.0, 0.0, 90.0]),
            advance_width: 1.0,
            rendered_advance: 1.0,
            ascent: 3.8,
            descent: -1.4,
            matrix: None,
        });
    }
    let mut spans = Vec::new();
    for _ in 0..rng.below(80) + 1 {
        if rng.below(2) == 0 {
            let y = rng.pick(BASELINES);
            let mut row: Vec<&crate::layout::TextChar> = chars
                .iter()
                .filter(|glyph| glyph.origin_y == y && !glyph.origin_x.is_nan())
                .collect();
            row.sort_by(|a, b| a.origin_x.total_cmp(&b.origin_x));
            if !row.is_empty() {
                let start = rng.below(row.len());
                let end = (start + 1 + rng.below(6)).min(row.len());
                let left = row[start].origin_x;
                let width = row[end - 1].origin_x + 0.25 - left;
                spans.push(crate::layout::TextSpan {
                    text: row[start..end].iter().map(|glyph| glyph.char).collect(),
                    bbox: crate::geometry::Rect::new(left, y, width, 4.0),
                    font_size: 4.0,
                    ..Default::default()
                });
                continue;
            }
        }
        let length = rng.below(7);
        let text: String = (0..length).map(|_| rng.pick(GLYPHS)).collect();
        let char_widths = if rng.below(2) == 0 {
            (0..length).map(|_| rng.below(4) as f32 * 0.5).collect()
        } else {
            vec![1.0; rng.below(3)]
        };
        spans.push(crate::layout::TextSpan {
            text,
            bbox: crate::geometry::Rect::new(
                rng.pick(&[f32::NAN, 0.0, 3.5, 10.0, 25.0, 40.0]),
                rng.pick(BASELINES) + rng.pick(&[0.0f32, 0.0, 0.3, f32::NAN]),
                rng.pick(&[0.0, 2.5, 8.0, 30.0]),
                4.0,
            ),
            font_size: rng.pick(&[0.5, 4.0, 4.0, 8.0, f32::NAN]),
            rotation_degrees: rng.pick(&[0.0, 0.0, 0.0, 0.0, 90.0]),
            char_widths,
            char_x_offsets: vec![-1.0; rng.below(3)],
            ..Default::default()
        });
    }
    (chars, spans)
}

fn offset_bits(spans: &[crate::layout::TextSpan]) -> Vec<Vec<u32>> {
    spans
        .iter()
        .map(|span| span.char_x_offsets.iter().map(|x| x.to_bits()).collect())
        .collect()
}

#[test]
fn stamp_with_shared_baseline_rows_matches_per_span_selection() {
    let mut rng = Xorshift(0x9e37_79b9_7f4a_7c15);
    let mut stamped = [0usize; 2];
    for case in 0..3000 {
        let (chars, spans) = random_stamp_page(&mut rng);
        for (mode, exact_decimals) in [false, true].into_iter().enumerate() {
            let mut expected = spans.clone();
            stamp_char_x_offsets_oracle(&chars, &mut expected, exact_decimals);
            let mut actual = spans.clone();
            PdfDocument::stamp_char_x_offsets_from_chars(&chars, &mut actual, exact_decimals);
            assert_eq!(
                offset_bits(&actual),
                offset_bits(&expected),
                "case {case}, exact_decimals {exact_decimals}"
            );
            stamped[mode] += expected.iter().filter(|span| !span.char_x_offsets.is_empty()).count();
        }
    }
    assert!(
        stamped.iter().all(|&count| count > 100),
        "the oracle stamped too few spans: {stamped:?}"
    );
}

use super::super::span_postprocess::AccentAnchors;

fn measured_span(text: &str, origins: &[f32], advances: &[f32]) -> crate::layout::TextSpan {
    let left = origins.iter().copied().fold(f32::INFINITY, f32::min);
    let right = origins
        .iter()
        .zip(advances)
        .map(|(origin, advance)| origin + advance)
        .fold(f32::NEG_INFINITY, f32::max);
    crate::layout::TextSpan {
        text: text.to_owned(),
        bbox: crate::geometry::Rect::new(left, 98.93, right - left, 8.5),
        font_size: 10.0,
        char_widths: advances.to_vec(),
        ..Default::default()
    }
}

/// Anchors for the run at `index` as `(origin x, glyph width)`: its accent, its next letter
/// and the previous run's last letter.
fn anchored(
    index: usize,
    mark: (f32, f32),
    next_letter: (f32, f32),
    previous_letter: Option<(f32, f32)>,
) -> HashMap<usize, AccentAnchors> {
    HashMap::from([(
        index,
        AccentAnchors {
            mark: Some(mark),
            next_letter: Some(next_letter),
            previous_letter,
        },
    )])
}

fn composed(mut spans: Vec<crate::layout::TextSpan>, anchors: &HashMap<usize, AccentAnchors>) -> Vec<String> {
    PdfDocument::apply_combining_mark_composition(&mut spans, anchors);
    spans.into_iter().map(|span| span.text).collect()
}

fn plos_fro_hlich() -> Vec<crate::layout::TextSpan> {
    vec![
        measured_span("Fro", &[36.0, 40.25, 43.25], &[4.25, 3.0, 4.08]),
        measured_span(
            "\u{a8}hlich",
            &[43.71, 47.65, 51.9, 53.9, 56.06, 59.48],
            &[3.16, 4.25, 2.0, 2.16, 3.42, 4.25],
        ),
    ]
}

/// `plos-journal.pcbi.1010783` p11 draws `Fröhlich` as `(Fro)(¨hlich)`, the diaeresis back
/// inside the `o`; these are its measured runs.
#[test]
fn spacing_accent_over_the_previous_letter_folds_into_that_letter() {
    let mut spans = plos_fro_hlich();
    let right = spans[1].bbox.x + spans[1].bbox.width;

    PdfDocument::apply_combining_mark_composition(
        &mut spans,
        &anchored(1, (43.71, 3.16), (47.65, 4.25), Some((43.25, 4.08))),
    );

    let texts: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
    assert_eq!(texts, ["Fr\u{f6}", "hlich"]);
    assert_eq!(spans[0].char_widths, [4.25, 3.0, 4.08]);
    assert_eq!(spans[1].char_widths, [4.25, 2.0, 2.16, 3.42, 4.25]);
    assert_eq!(spans[1].bbox.x, 47.65);
    assert!((spans[1].bbox.x + spans[1].bbox.width - right).abs() < 1e-4);
}

/// Without the page's chars, the runs' boxes and advances place the same glyphs.
#[test]
fn unmeasured_accent_over_the_previous_letter_still_folds() {
    assert_eq!(composed(plos_fro_hlich(), &HashMap::new()), ["Fr\u{f6}", "hlich"]);
}

/// An acute centred over a dotless `ı` overhangs the narrow letter on both sides; the
/// letter has no precomposed form, so the mark stays combining with no advance of its own.
#[test]
fn accent_centred_over_a_narrow_previous_letter_folds_into_it() {
    let mut spans = vec![
        measured_span("d\u{131}", &[0.0, 5.56], &[5.56, 2.78]),
        measured_span("\u{b4}r", &[4.45, 8.34], &[5.0, 3.33]),
    ];

    PdfDocument::apply_combining_mark_composition(
        &mut spans,
        &anchored(1, (4.45, 5.0), (8.34, 3.33), Some((5.56, 2.78))),
    );

    let texts: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
    assert_eq!(texts, ["d\u{131}\u{301}", "r"]);
    assert_eq!(spans[0].char_widths, [5.56, 2.78, 0.0]);
}

/// A tilde that opens a word, after a word that ends well before it, advances the pen like
/// any character and stays one (#3925).
#[test]
fn spacing_tilde_after_a_gap_is_not_an_accent() {
    let spans = vec![
        measured_span("when", &[36.0, 42.0, 47.0, 51.5], &[6.0, 5.0, 4.5, 4.5]),
        measured_span("~half", &[58.5, 63.5, 68.5, 73.0, 75.0], &[5.0, 5.0, 4.5, 2.0, 4.5]),
    ];

    assert_eq!(
        composed(spans.clone(), &anchored(1, (58.5, 5.0), (63.5, 5.0), None)),
        ["when", "~half"]
    );
    assert_eq!(composed(spans, &HashMap::new()), ["when", "~half"]);
}

/// Kerning that tightens the end of the run makes its advances exceed its box, but the
/// page's chars put the tilde before `h`.
#[test]
fn kerning_later_in_the_run_does_not_make_a_tilde_an_accent() {
    let spans = vec![measured_span(
        "~half full",
        &[0.0, 5.84, 11.4, 16.96, 19.18, 20.96, 22.74, 24.52, 29.08, 30.3],
        &[5.84, 5.56, 5.56, 2.22, 2.78, 2.78, 2.78, 5.56, 2.22, 2.22],
    )];

    assert_eq!(
        composed(spans.clone(), &anchored(0, (0.0, 5.84), (5.84, 5.56), None)),
        ["~half full"]
    );
    assert_eq!(composed(spans, &HashMap::new()), ["~half full"]);
}

fn merged_acute_ecole() -> crate::layout::TextSpan {
    measured_span(
        "\u{b4}Ecole",
        &[100.0, 100.0, 106.67, 111.67, 117.23, 119.45],
        &[3.33, 6.67, 5.0, 5.56, 2.22, 5.56],
    )
}

/// A merged `(´)(Ecole)` run puts `E` back at the accent's origin; its advances exceed its
/// box, so it folds with or without the page's chars.
#[test]
fn spacing_accent_drawn_over_the_next_letter_folds_into_it() {
    assert_eq!(
        composed(
            vec![merged_acute_ecole()],
            &anchored(0, (100.0, 3.33), (100.0, 6.67), None)
        ),
        ["\u{c9}cole"]
    );
    assert_eq!(composed(vec![merged_acute_ecole()], &HashMap::new()), ["\u{c9}cole"]);
}

/// TeX's `\"u` centres a narrower accent over the `u`, so the accent starts right of it.
#[test]
fn accent_starting_inside_a_wider_letter_folds_into_it() {
    let spans = vec![measured_span(
        "\u{a8}uber",
        &[100.3, 100.0, 105.56, 111.12, 116.68],
        &[5.0, 5.56, 5.56, 5.56, 3.33],
    )];

    assert_eq!(
        composed(spans, &anchored(0, (100.3, 5.0), (100.0, 5.56), None)),
        ["\u{fc}ber"]
    );
}

/// Tracking widens the run past its advances, but the acute is still centred over `e`.
#[test]
fn tracking_does_not_hide_an_accent_over_the_next_letter() {
    let spans = vec![measured_span(
        "\u{b4}ecole",
        &[1.1, 0.0, 6.56, 12.56, 19.12, 22.34],
        &[3.33, 5.56, 5.0, 5.56, 2.22, 5.56],
    )];

    assert_eq!(
        composed(spans, &anchored(0, (1.1, 3.33), (0.0, 5.56), None)),
        ["\u{e9}cole"]
    );
}

/// A run without one advance per glyph cannot be measured and folds as before.
#[test]
fn unmeasurable_run_keeps_folding_its_accent() {
    let mut span = merged_acute_ecole();
    span.char_widths.clear();

    assert_eq!(composed(vec![span], &HashMap::new()), ["\u{c9}cole"]);
}

/// Origins along a rotated or vertical run do not say whether an accent sits over a
/// letter, so the accent is kept as drawn.
#[test]
fn rotated_and_vertical_runs_keep_a_leading_accent() {
    let mut rotated = merged_acute_ecole();
    let mut vertical = rotated.clone();
    rotated.rotation_degrees = 90.0;
    vertical.wmode = 1;

    assert_eq!(composed(vec![rotated], &HashMap::new()), ["\u{b4}Ecole"]);
    assert_eq!(composed(vec![vertical], &HashMap::new()), ["\u{b4}Ecole"]);
}

/// Folding an accent into the next letter drops the accent's advance, and keeps a zero
/// advance for the combining mark when the pair has no precomposed form.
#[test]
fn accent_folded_into_the_next_letter_keeps_one_advance_per_character() {
    let mut spans = vec![merged_acute_ecole()];
    PdfDocument::apply_combining_mark_composition(&mut spans, &HashMap::new());
    assert_eq!(spans[0].text, "\u{c9}cole");
    assert_eq!(spans[0].char_widths, [6.67, 5.0, 5.56, 2.22, 5.56]);

    let mut spans = vec![measured_span("\u{b4}qa", &[100.0, 100.0, 105.56], &[3.33, 5.56, 5.56])];
    PdfDocument::apply_combining_mark_composition(&mut spans, &HashMap::new());
    assert_eq!(spans[0].text, "q\u{301}a");
    assert_eq!(spans[0].char_widths, [5.56, 0.0, 5.56]);
}

/// A run whose advances are out of step with its text cannot be measured; a tilde that
/// opens a word stays, a dedicated spacing accent still folds.
#[test]
fn unmeasurable_word_opening_tilde_stays_a_character() {
    let mut tilde = measured_span("~half", &[0.0, 5.0, 10.0, 14.5, 16.5], &[5.0, 5.0, 4.5, 2.0, 4.5]);
    tilde.char_widths.truncate(3);
    let mut acute = merged_acute_ecole();
    acute.char_widths.truncate(3);

    assert_eq!(composed(vec![tilde], &HashMap::new()), ["~half"]);
    assert_eq!(composed(vec![acute], &HashMap::new()), ["\u{c9}cole"]);
}

/// A letter the page's chars place inside the previous run is not taken as the folded
/// run's left edge; the edge moves by the accent's advance instead.
#[test]
fn folded_run_does_not_move_left_over_the_previous_run() {
    let mut spans = plos_fro_hlich();

    PdfDocument::apply_combining_mark_composition(
        &mut spans,
        &anchored(1, (43.71, 3.16), (40.25, 3.0), Some((43.25, 4.08))),
    );

    assert_eq!(spans[1].text, "hlich");
    assert!((spans[1].bbox.x - (43.71 + 3.16)).abs() < 1e-4, "{}", spans[1].bbox.x);
}

fn page_char(glyph: char, origin_x: f32, origin_y: f32, width: f32, rotation_degrees: f32) -> crate::layout::TextChar {
    crate::layout::TextChar {
        char: glyph,
        bbox: crate::geometry::Rect::new(origin_x, origin_y, width, 8.5),
        font_name: "F1".into(),
        font_size: 10.0,
        font_weight: crate::layout::FontWeight::Normal,
        color: crate::layout::Color::black(),
        mcid: None,
        is_italic: false,
        is_monospace: false,
        origin_x,
        origin_y,
        rotation_degrees,
        advance_width: width,
        rendered_advance: width,
        ascent: 7.2,
        descent: -2.1,
        matrix: None,
    }
}

/// The accent and its letters are matched by character on the run's baseline, upright: the
/// accent nearest the run's start, the next letter right of the previous run (so an `h`
/// ending that run is not taken for it), and the previous letter nearest that run's end.
#[test]
fn accent_anchors_pick_the_nearest_upright_glyph_on_the_baseline() {
    let spans = vec![
        measured_span("Fah", &[30.0, 36.11, 40.0], &[6.11, 3.89, 3.71]),
        measured_span(
            "\u{a8}hlich",
            &[43.71, 47.65, 51.9, 53.9, 56.06, 59.48],
            &[3.94, 4.25, 2.0, 2.16, 3.42, 4.25],
        ),
    ];
    let chars = vec![
        page_char('h', 40.0, 98.93, 3.71, 0.0),
        page_char('\u{a8}', 43.7, 98.93, 3.16, 90.0),
        page_char('\u{a8}', 43.71, 108.0, 3.16, 0.0),
        page_char('\u{a8}', 43.9, 98.93, 3.16, 0.0),
        page_char('h', 47.65, 98.93, 4.25, 0.0),
        page_char('\u{a8}', 43.8, -f32::NAN, 3.16, 0.0),
        page_char('\u{a8}', 43.8, f32::NAN, 3.16, 0.0),
    ];

    let anchors = PdfDocument::accent_anchors_from_chars(&chars, &spans);

    assert_eq!(anchors.keys().collect::<Vec<_>>(), [&1]);
    let run = anchors[&1];
    assert_eq!(run.mark, Some((43.9, 3.16)));
    assert_eq!(run.next_letter, Some((47.65, 4.25)));
    assert_eq!(run.previous_letter, Some((40.0, 3.71)));
}

/// TeX's `\\^e` before a doubled letter (`lêem`): the accent sits over the first `e`, and
/// the second `e`, nearer where the accent's own advance would put the pen, is not taken for
/// its letter. A word-opening tilde laid out from the same chars stays.
#[test]
fn accent_before_a_doubled_letter_composes_with_the_letter_under_it() {
    let spans = vec![
        measured_span("\u{2c6}eem", &[101.2, 100.0, 105.56, 111.12], &[5.0, 5.56, 5.56, 8.33]),
        measured_span(
            "~half",
            &[200.0, 205.84, 211.4, 216.96, 219.18],
            &[5.84, 5.56, 5.56, 2.22, 2.78],
        ),
    ];
    let chars = vec![
        page_char('\u{2c6}', 101.2, 98.93, 3.33, 0.0),
        page_char('e', 100.0, 98.93, 5.56, 0.0),
        page_char('e', 105.56, 98.93, 5.56, 0.0),
        page_char('m', 111.12, 98.93, 8.33, 0.0),
        page_char('~', 200.0, 98.93, 5.84, 0.0),
        page_char('h', 205.84, 98.93, 5.56, 0.0),
    ];

    let anchors = PdfDocument::accent_anchors_from_chars(&chars, &spans);

    assert_eq!(anchors[&0].next_letter, Some((100.0, 5.56)));
    assert_eq!(composed(spans, &anchors), ["\u{ea}em", "~half"]);
}

/// A copy of the letter left of the accent is not taken just for being leftmost: the letter
/// is the copy whose box holds the accent's centre.
#[test]
fn accent_composes_with_the_copy_under_its_centre_not_the_leftmost() {
    let spans = vec![measured_span("\u{2c6}e", &[101.2, 100.0], &[3.33, 5.56])];
    let chars = vec![
        page_char('e', 94.0, 98.93, 5.56, 0.0),
        page_char('\u{2c6}', 101.2, 98.93, 3.33, 0.0),
        page_char('e', 100.0, 98.93, 5.56, 0.0),
    ];

    let anchors = PdfDocument::accent_anchors_from_chars(&chars, &spans);

    assert_eq!(anchors[&0].next_letter, Some((100.0, 5.56)));
    assert_eq!(composed(spans, &anchors), ["\u{ea}"]);
}

/// An accent glyph with no width (a zero `/Widths` entry) drawn at the letter's origin sits
/// over that letter, before it in the run or as the start of the next run.
#[test]
fn zero_width_accent_composes_with_its_letter() {
    let next = vec![measured_span("\u{b4}e", &[100.0, 100.0], &[0.0, 5.56])];
    assert_eq!(
        composed(next, &anchored(0, (100.0, 0.0), (100.0, 5.56), None)),
        ["\u{e9}"]
    );

    let previous = vec![
        measured_span("ca", &[90.0, 95.0], &[5.0, 5.56]),
        measured_span("\u{b4}fe", &[95.0, 100.56, 103.34], &[0.0, 2.78, 5.56]),
    ];
    assert_eq!(
        composed(previous, &anchored(1, (95.0, 0.0), (100.56, 2.78), Some((95.0, 5.56)))),
        ["c\u{e1}", "fe"]
    );
}

/// A zero-width accent at the boundary of two letters is drawn at the next letter's origin,
/// so it composes with that letter, not with the one ending there.
#[test]
fn zero_width_accent_at_a_letter_boundary_composes_with_the_next_letter() {
    let spans = vec![
        measured_span("ca", &[90.0, 95.0], &[5.0, 5.56]),
        measured_span("\u{b4}e", &[100.56, 100.56], &[0.0, 5.56]),
    ];

    assert_eq!(
        composed(
            spans.clone(),
            &anchored(1, (100.56, 0.0), (100.56, 5.56), Some((95.0, 5.56)))
        ),
        ["ca", "\u{e9}"]
    );
    assert_eq!(composed(spans, &HashMap::new()), ["ca", "\u{e9}"]);
}

/// A zero-width `~` that a text move carries to the next word widens the run's box past its
/// advances; without the page's chars that gap shows it is not over the letter.
#[test]
fn zero_width_tilde_moved_to_its_word_stays_a_character() {
    let mut span = measured_span(
        "~half",
        &[100.0, 105.84, 111.4, 116.96, 119.18],
        &[0.0, 5.56, 5.56, 2.22, 2.78],
    );
    span.bbox = crate::geometry::Rect::new(100.0, 98.93, 21.96, 8.5);

    assert_eq!(composed(vec![span], &HashMap::new()), ["~half"]);
}

/// A zero-width `~` followed by a `TJ` kern to the word advances the pen by the kern, with
/// or without the page's chars.
#[test]
fn zero_width_tilde_kerned_to_its_word_stays_a_character() {
    let spans = vec![measured_span(
        "~half",
        &[100.0, 105.84, 111.4, 116.96, 119.18],
        &[5.84, 5.56, 5.56, 2.22, 2.78],
    )];
    let chars = vec![
        page_char('~', 100.0, 98.93, 0.0, 0.0),
        page_char('h', 105.84, 98.93, 5.56, 0.0),
    ];

    let anchors = PdfDocument::accent_anchors_from_chars(&chars, &spans);

    assert_eq!(composed(spans.clone(), &anchors), ["~half"]);
    assert_eq!(composed(spans, &HashMap::new()), ["~half"]);
}

/// Folding an accent into the next letter also composes the rest of the run, keeping one
/// advance per character.
#[test]
fn accent_fold_composes_the_rest_of_the_run() {
    let mut spans = vec![measured_span(
        "\u{b4}Ecafe\u{301}",
        &[100.0, 100.0, 106.67, 111.67, 117.23, 120.01, 125.57],
        &[3.33, 6.67, 5.0, 5.56, 2.78, 5.56, 0.0],
    )];

    PdfDocument::apply_combining_mark_composition(&mut spans, &HashMap::new());

    assert_eq!(spans[0].text, "\u{c9}caf\u{e9}");
    assert_eq!(spans[0].char_widths, [6.67, 5.0, 5.56, 2.78, 5.56]);
}

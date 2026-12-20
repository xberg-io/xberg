//! An OCR text layer that shows each word at the bottom-left corner of its box, in a size that fits
//! the box, is read one baseline and one size per printed line (austin_planning_458517.pdf). ~keep

use super::super::*;
use super::extraction_and_rotation::create_test_font;

/// `(word, size, drop below the line's baseline)`, the shape of the Austin layer's words.
type Word = (&'static str, f32, f32);

const WORDS: [&str; 12] = [
    "alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta", "iota", "kappa", "lambda", "mu",
];

const TITLE: (f32, &[Word]) = (640.0, &[("Annual", 30.0, 0.0), ("Review", 32.0, 0.8)]);

const BODY: [(f32, &[Word]); 3] = [
    (
        600.0,
        &[
            ("Pursuant", 10.9, 0.0),
            ("to", 9.9, 0.4),
            ("ordinances", 11.9, 0.4),
            ("adopted", 14.8, 2.5),
            ("by", 14.8, 2.5),
            ("the", 11.4, 0.0),
            ("council,", 13.9, 1.8),
            ("exercise", 11.6, 0.0),
            ("control", 11.4, 0.0),
            ("over", 7.6, 0.0),
            ("platting", 14.8, 2.5),
        ],
    ),
    (
        586.3,
        &[
            ("subdividing", 15.3, 2.5),
            ("land", 11.9, 0.0),
            ("within", 11.9, 0.0),
            ("the", 11.9, 0.0),
            ("corporate", 12.4, 2.2),
            ("limits", 11.9, 0.0),
            ("of", 11.9, 0.0),
            ("city", 15.3, 2.5),
            ("areas", 7.6, 0.0),
        ],
    ),
    (
        572.6,
        &[
            ("process", 11.0, 2.5),
            ("of", 11.9, 0.0),
            ("developing", 15.3, 2.5),
            ("Neighborhood", 15.3, 2.5),
            ("Plans;", 13.4, 1.4),
            ("the", 11.4, 0.0),
            ("former", 11.9, 0.0),
            ("Robert", 11.4, 0.0),
        ],
    ),
];

/// Times-Roman with a `/Widths` array that copies the Adobe metrics.
fn widths_font() -> FontInfo {
    let bare = create_test_font();
    let mut font = create_test_font();
    font.widths = Some((32u32..=126).map(|code| bare.get_glyph_width(code as u16)).collect());
    font.first_char = Some(32);
    font.last_char = Some(126);
    font
}

/// Each word placed by its own `Tm` at its size and dropped baseline, 0.3 em after the previous one.
fn layer_of(render_mode: u8, lines: &[(f32, Vec<Word>)]) -> String {
    let font = widths_font();
    let mut stream = format!("BT /F1 1 Tf {render_mode} Tr ");
    for (baseline, words) in lines {
        let mut x = 90.0;
        for &(word, size, drop) in words {
            let y = *baseline - drop;
            stream.push_str(&format!("{size} 0 0 {size} {x} {y} Tm ({word}) Tj "));
            let advance: f32 = word.bytes().map(|b| font.get_glyph_width(u16::from(b))).sum();
            x += advance / 1000.0 * size + 0.3 * size;
        }
    }
    stream.push_str("ET");
    stream
}

fn layer(render_mode: u8, lines: &[(f32, &[Word])]) -> String {
    let lines: Vec<(f32, Vec<Word>)> = lines
        .iter()
        .map(|&(baseline, words)| (baseline, words.to_vec()))
        .collect();
    layer_of(render_mode, &lines)
}

/// Build printed lines from per-line word sizes and drops, one baseline 14 points below the last.
fn gate_lines(spec: &[(&[f32], &[f32])]) -> Vec<(f32, Vec<Word>)> {
    spec.iter()
        .enumerate()
        .map(|(line, (sizes, drops))| {
            let words = sizes
                .iter()
                .zip(*drops)
                .enumerate()
                .map(|(index, (&size, &drop))| (WORDS[index], size, drop))
                .collect();
            (640.0 - 14.0 * line as f32, words)
        })
        .collect()
}

/// The number of distinct baselines in `spans` after extraction.
fn baseline_count(spans: &[TextSpan]) -> usize {
    lines_by_baseline(spans).len()
}

fn spans(stream: &str) -> Vec<TextSpan> {
    let mut extractor = TextExtractor::new();
    extractor.add_font("F1".to_string(), widths_font());
    extractor
        .extract_text_spans(stream.as_bytes())
        .unwrap()
        .into_iter()
        .filter(|span| !span.text.trim().is_empty())
        .collect()
}

/// The words of `spans` grouped by exact baseline, top line first, each line left to right.
fn lines_by_baseline(spans: &[TextSpan]) -> Vec<(f32, String)> {
    let mut baselines: Vec<f32> = spans.iter().map(|span| span.bbox.y).collect();
    baselines.sort_by(|a, b| b.total_cmp(a));
    baselines.dedup();
    baselines
        .into_iter()
        .map(|baseline| {
            let mut line: Vec<&TextSpan> = spans.iter().filter(|span| span.bbox.y == baseline).collect();
            line.sort_by(|a, b| a.bbox.x.total_cmp(&b.bbox.x));
            let text = line
                .iter()
                .flat_map(|span| span.text.split_whitespace())
                .collect::<Vec<_>>()
                .join(" ");
            (baseline, text)
        })
        .collect()
}

fn body_text(line: &[Word]) -> String {
    line.iter().map(|(word, _, _)| *word).collect::<Vec<_>>().join(" ")
}

#[test]
fn ocr_layer_line_reads_one_baseline_and_one_size() {
    let mut lines = vec![TITLE];
    lines.extend(BODY);
    let spans = spans(&layer(3, &lines));
    let read = lines_by_baseline(&spans);

    let expected: Vec<(f32, String)> = std::iter::once((TITLE.0, "Annual Review".to_string()))
        .chain(BODY.iter().map(|(baseline, words)| (*baseline, body_text(words))))
        .collect();
    assert_eq!(read.len(), expected.len(), "{read:?}");
    for ((baseline, text), (expected_baseline, expected_text)) in read.iter().zip(&expected) {
        assert_eq!(text, expected_text);
        assert!(
            (baseline - expected_baseline).abs() < 0.01,
            "{text:?} on {baseline}, not on the line's top baseline {expected_baseline}"
        );
    }

    let title_size = spans
        .iter()
        .find(|span| span.text.contains("Annual"))
        .unwrap()
        .font_size;
    let body_sizes: Vec<f32> = spans
        .iter()
        .filter(|span| span.bbox.y < TITLE.0)
        .map(|span| span.font_size)
        .collect();
    assert!(
        body_sizes.windows(2).all(|pair| pair[0] == pair[1]),
        "one body size: {body_sizes:?}"
    );
    assert!(
        title_size > 2.0 * body_sizes[0],
        "a title set clearly larger keeps its size: {title_size} over {}",
        body_sizes[0]
    );
}

#[test]
fn visible_text_with_the_same_jitter_is_left_as_drawn() {
    let spans = spans(&layer(0, &BODY));
    let baselines = lines_by_baseline(&spans).len();
    assert!(baselines > BODY.len(), "{baselines} baselines");
    let over = spans.iter().find(|span| span.text.contains("over")).unwrap();
    assert!((over.font_size - 7.6).abs() < 0.01, "{}", over.font_size);
}

#[test]
fn ocr_layer_set_one_size_per_line_is_left_as_drawn() {
    let even = |words: &'static [Word], size: f32| -> Vec<Word> {
        words.iter().map(|(word, _, _)| (*word, size, 0.0)).collect()
    };
    let first = even(BODY[0].1, 12.0);
    let second = even(BODY[1].1, 13.5);
    let third = even(BODY[2].1, 12.0);
    let lines: [(f32, &[Word]); 3] = [(BODY[0].0, &first), (BODY[1].0, &second), (BODY[2].0, &third)];
    let spans = spans(&layer(3, &lines));

    assert_eq!(lines_by_baseline(&spans).len(), BODY.len());
    let subdividing = spans.iter().find(|span| span.text.contains("subdividing")).unwrap();
    assert!((subdividing.font_size - 13.5).abs() < 0.01, "{}", subdividing.font_size);
}

/// A layer set in type (a NASA scan's): 10.5 pt body words, a 6.825 pt subscript dropped 1.5 pt on
/// every line, and one 13 pt heading. The subscripts alone measure past the noise ratio, but three
/// sizes are type, not boxes: the subscripts and the heading keep their sizes.
#[test]
fn ocr_layer_set_in_a_few_type_sizes_is_left_as_drawn() {
    let lines: [(f32, &[Word]); 4] = [
        (640.0, &[("Results", 13.0, 0.0)]),
        (
            600.0,
            &[
                ("drag", 10.5, 0.0),
                ("Cd", 10.5, 0.0),
                ("0", 6.825, 1.5),
                ("rises", 10.5, 0.0),
            ],
        ),
        (
            586.3,
            &[
                ("lift", 10.5, 0.0),
                ("Cl", 10.5, 0.0),
                ("max", 6.825, 1.5),
                ("falls", 10.5, 0.0),
            ],
        ),
        (
            572.6,
            &[
                ("ratio", 10.5, 0.0),
                ("C/", 10.5, 0.0),
                ("Q", 6.825, 1.5),
                ("holds", 10.5, 0.0),
            ],
        ),
    ];
    let spans = spans(&layer(3, &lines));

    let size_of = |text: &str| spans.iter().find(|span| span.text.trim() == text).unwrap().font_size;
    assert!((size_of("Results") - 13.0).abs() < 0.01, "{}", size_of("Results"));
    assert!((size_of("0") - 6.825).abs() < 0.01, "{}", size_of("0"));
}

/// A typeset layer whose equations show many sizes (ntrs-19940027557 p10: 9 pt body, 5.85 pt
/// subscripts, a dozen sizes in all) sets each subscript on the body's baseline. Box-sized words
/// drop to their boxes' bottoms, so runs that share one baseline mark the layer as type.
#[test]
fn ocr_layer_with_subscripts_on_the_body_baseline_is_left_as_drawn() {
    let lines: [(f32, &[Word]); 4] = [
        (
            640.0,
            &[
                ("fit", 9.0, 0.0),
                ("C/", 9.0, 0.0),
                ("Q", 5.85, 0.0),
                ("data", 9.0, 0.0),
                ("(7)", 10.5, 0.0),
            ],
        ),
        (
            626.0,
            &[
                ("Cd", 9.0, 0.0),
                ("0", 5.85, 0.0),
                ("is", 9.0, 0.0),
                ("M", 11.0, 0.0),
                ("DD", 4.55, 0.0),
            ],
        ),
        (
            612.0,
            &[
                ("L", 7.0, 0.0),
                ("/", 9.0, 0.0),
                ("Cs", 5.85, 0.0),
                ("K", 8.0, 0.0),
                ("2", 7.15, 0.0),
            ],
        ),
        (
            598.0,
            &[
                ("max", 12.7, 0.0),
                ("and", 9.0, 0.0),
                ("m", 5.85, 0.0),
                ("at", 9.5, 0.0),
                ("F", 8.45, 0.0),
            ],
        ),
    ];
    let spans = spans(&layer(3, &lines));

    let size_of = |text: &str| spans.iter().find(|span| span.text.trim() == text).unwrap().font_size;
    assert!((size_of("Q") - 5.85).abs() < 0.01, "{}", size_of("Q"));
    assert!((size_of("DD") - 4.55).abs() < 0.01, "{}", size_of("DD"));
    assert!((size_of("max") - 12.7).abs() < 0.01, "{}", size_of("max"));
}

/// A box-sized layer whose word sizes vary by only 1.1x on each line is set in type with jitter,
/// not sized by its boxes: sizes within the layer's own noise band are left as drawn.
#[test]
fn ocr_layer_sizes_within_the_noise_band_are_left_as_drawn() {
    const JITTER: [Word; 12] = [
        ("alpha", 10.5, 0.0),
        ("beta", 10.6, 0.6),
        ("gamma", 10.7, 0.0),
        ("delta", 10.8, 0.6),
        ("epsilon", 10.9, 0.0),
        ("zeta", 11.0, 0.6),
        ("eta", 11.1, 0.0),
        ("theta", 11.2, 0.6),
        ("iota", 11.3, 0.0),
        ("kappa", 11.4, 0.6),
        ("lambda", 11.5, 0.0),
        ("mu", 11.6, 0.6),
    ];
    let lines: [(f32, &[Word]); 4] = [(640.0, &JITTER), (626.3, &JITTER), (612.6, &JITTER), (598.9, &JITTER)];
    let spans = spans(&layer(3, &lines));
    let read = lines_by_baseline(&spans);

    assert!(read.len() > lines.len(), "box jitter was leveled: {read:?}");
    for (text, size, _) in JITTER {
        let span = spans.iter().find(|span| span.text == text).unwrap();
        assert!(
            (span.font_size - size).abs() < 0.01,
            "{text}: {} not {size}",
            span.font_size
        );
    }
}

/// A wide gutter splits a row into runs before its words are leveled: the large heading in the left
/// column keeps its size instead of taking the median size of the body words across the gutter.
#[test]
fn a_gutter_cuts_a_row_into_runs_with_their_own_sizes() {
    let font = widths_font();
    let title_size = 30.0_f32;
    let title = "Heading";
    let title_width: f32 = title.bytes().map(|b| font.get_glyph_width(u16::from(b))).sum::<f32>() / 1000.0 * title_size;
    let body_x = 90.0 + title_width + 90.0;
    let mut stream = layer(3, &BODY).strip_suffix("ET").unwrap().to_string();
    stream.push_str(&format!("{title_size} 0 0 {title_size} 90 560 Tm ({title}) Tj "));
    let mut x = body_x;
    for word in ["alpha", "beta", "gamma", "delta"] {
        stream.push_str(&format!("11.8 0 0 11.8 {x} 560 Tm ({word}) Tj "));
        let advance: f32 = word.bytes().map(|b| font.get_glyph_width(u16::from(b))).sum();
        x += advance / 1000.0 * 11.8 + 0.3 * 11.8;
    }
    stream.push_str("ET");
    let spans = spans(&stream);

    let heading = spans.iter().find(|span| span.text == title).unwrap();
    assert!(heading.font_size > 20.0, "gutter was ignored: {}", heading.font_size);
}

/// Three large heading words outnumber the two body words on the row, so the row's median size is
/// the heading size. The gutter between them is still measured from the words on either side, not
/// the row median, and the body words keep their own size.
#[test]
fn a_gutter_beside_heading_words_splits_off_body_words() {
    let font = widths_font();
    let heading_size = 30.0_f32;
    let heading_words = ["Annual", "Budget", "Report"];
    let mut stream = layer(3, &BODY).strip_suffix("ET").unwrap().to_string();
    let mut x = 90.0;
    for word in heading_words {
        stream.push_str(&format!("{heading_size} 0 0 {heading_size} {x} 560 Tm ({word}) Tj "));
        let advance: f32 = word.bytes().map(|b| font.get_glyph_width(u16::from(b))).sum();
        x += advance / 1000.0 * heading_size + 0.3 * heading_size;
    }
    // Wider than 3 ems of the body size, narrower than 3 ems of the heading row median.
    x += 80.0;
    for word in ["alpha", "beta"] {
        stream.push_str(&format!("11.8 0 0 11.8 {x} 560 Tm ({word}) Tj "));
        let advance: f32 = word.bytes().map(|b| font.get_glyph_width(u16::from(b))).sum();
        x += advance / 1000.0 * 11.8 + 0.3 * 11.8;
    }
    stream.push_str("ET");
    let spans = spans(&stream);
    let size_of = |word: &str| {
        spans
            .iter()
            .find(|span| span.text.contains(word))
            .unwrap_or_else(|| panic!("missing word {word}: {spans:?}"))
            .font_size
    };

    for heading in heading_words {
        assert!(
            size_of(heading) > 20.0,
            "heading {heading} lost its size: {}",
            size_of(heading)
        );
    }
    for body in ["alpha", "beta"] {
        assert!(
            size_of(body) < 16.0,
            "body word {body} took the heading size: {}",
            size_of(body)
        );
    }
}

#[test]
fn leveller_requires_eight_distinct_word_sizes() {
    let small = [10.0_f32, 10.1, 10.2, 10.3, 10.4, 10.5, 10.6];
    let drops = [0.0_f32, 0.7, 1.4];
    let layer_with = |small_count: usize| {
        let lines: Vec<(f32, Vec<Word>)> = (0..4)
            .map(|line| {
                let sizes = [15.0_f32, small[line % small_count], small[(line + 3) % small_count]];
                let words = sizes
                    .iter()
                    .zip(drops)
                    .enumerate()
                    .map(|(index, (&size, drop))| (WORDS[index], size, drop))
                    .collect();
                (640.0 - 14.0 * line as f32, words)
            })
            .collect();
        spans(&layer_of(3, &lines))
    };

    let seven = layer_with(6);
    assert!(baseline_count(&seven) > 4, "seven distinct sizes must stay as drawn");
    let eight = layer_with(7);
    assert_eq!(baseline_count(&eight), 4, "eight distinct sizes level the layer");
}

#[test]
fn leveller_requires_three_measured_runs() {
    let drops = [0.0_f32, 0.8, 1.4];
    let three = gate_lines(&[
        (&[10.0, 10.5, 15.0], &drops),
        (&[10.1, 10.6, 15.1], &drops),
        (&[10.2, 10.7, 15.2], &drops),
    ]);
    assert_eq!(baseline_count(&spans(&layer_of(3, &three))), 3);

    let two = gate_lines(&[
        (&[10.0, 10.5, 15.0], &drops),
        (&[10.1, 10.6, 15.1], &drops),
        (&[10.2, 15.2], &drops[..2]),
    ]);
    assert!(
        baseline_count(&spans(&layer_of(3, &two))) > 3,
        "two measured runs must stay as drawn"
    );
}

#[test]
fn leveller_requires_three_words_in_a_measured_run() {
    let drops = [0.0_f32, 0.8];
    let pairs = gate_lines(&[
        (&[10.0, 15.0], &drops),
        (&[10.1, 15.1], &drops),
        (&[10.2, 15.2], &drops),
        (&[10.3, 15.3], &drops),
    ]);
    assert!(
        baseline_count(&spans(&layer_of(3, &pairs))) > 4,
        "two-word runs must not be measured"
    );

    let drops = [0.0_f32, 0.8, 1.4];
    let triples = gate_lines(&[
        (&[10.0, 10.5, 15.0], &drops),
        (&[10.1, 10.6, 15.1], &drops),
        (&[10.2, 10.7, 15.2], &drops),
    ]);
    assert_eq!(baseline_count(&spans(&layer_of(3, &triples))), 3);
}

#[test]
fn leveller_requires_a_median_size_noise_of_one_point_four() {
    let drops = [0.0_f32, 0.8, 1.4];
    let below = gate_lines(&[
        (&[8.0, 8.2, 11.1], &drops),
        (&[8.1, 8.3, 11.2], &drops),
        (&[8.4, 8.6, 11.5], &drops),
    ]);
    assert!(
        baseline_count(&spans(&layer_of(3, &below))) > 3,
        "a noise ratio below 1.4 must stay as drawn"
    );

    let drops = [0.0_f32, 0.5, 1.0, 1.4];
    let at = gate_lines(&[
        (&[8.0, 8.2, 8.4, 11.2], &drops),
        (&[8.0, 9.0, 9.5, 11.2], &drops),
        (&[8.0, 10.0, 10.8, 11.2], &drops),
    ]);
    assert_eq!(
        baseline_count(&spans(&layer_of(3, &at))),
        3,
        "a noise ratio of 1.4 levels the layer"
    );

    let drops = [0.0_f32, 0.8, 1.4];
    let above = gate_lines(&[
        (&[8.0, 8.5, 11.3], &drops),
        (&[8.1, 8.6, 11.4], &drops),
        (&[8.2, 8.7, 11.5], &drops),
    ]);
    assert_eq!(
        baseline_count(&spans(&layer_of(3, &above))),
        3,
        "a noise ratio above 1.4 levels the layer"
    );
}

#[test]
fn leveller_stops_at_half_the_runs_sharing_one_baseline() {
    let jitter = [0.0_f32, 0.8, 1.4];
    let flat = [0.0_f32; 3];
    let sizes = [
        [10.0_f32, 10.4, 15.0],
        [10.1, 10.5, 15.1],
        [10.2, 10.6, 15.2],
        [10.3, 10.7, 15.3],
    ];
    let layer_with = |flat_runs: usize| {
        let lines: Vec<(f32, Vec<Word>)> = sizes
            .iter()
            .enumerate()
            .map(|(line, sizes)| {
                let drops = if line < flat_runs { &flat[..] } else { &jitter[..] };
                let words = sizes
                    .iter()
                    .zip(drops)
                    .enumerate()
                    .map(|(index, (&size, &drop))| (WORDS[index], size, drop))
                    .collect();
                (640.0 - 14.0 * line as f32, words)
            })
            .collect();
        spans(&layer_of(3, &lines))
    };

    let below = layer_with(1);
    assert_eq!(baseline_count(&below), 4, "a share below one half levels");
    let at = layer_with(2);
    assert!(
        baseline_count(&at) > 4,
        "a one-baseline share of one half stays as drawn"
    );
    let above = layer_with(3);
    assert!(
        baseline_count(&above) > 4,
        "a one-baseline share above one half stays as drawn"
    );
}

/// A title set six times the body size does not reach down to the first body line under it: the
/// body line keeps its own baseline and size.
#[test]
fn large_title_does_not_take_the_first_body_line_into_its_row() {
    let lift = |(baseline, words): (f32, &'static [Word])| (baseline + 16.0, words);
    let mut lines: Vec<(f32, &[Word])> = vec![(640.0, &[("Review", 72.0, 0.0)])];
    lines.extend(BODY.map(lift));
    let spans = spans(&layer(3, &lines));
    let read = lines_by_baseline(&spans);

    assert_eq!(read.len(), BODY.len() + 1, "{read:?}");
    assert_eq!(read[0].1, "Review");
    assert_eq!(read[1].1, body_text(BODY[0].1));
    assert!((read[1].0 - (BODY[0].0 + 16.0)).abs() < 0.01, "{read:?}");
    let pursuant = spans.iter().find(|span| span.text.contains("Pursuant")).unwrap();
    assert!(pursuant.font_size < 20.0, "{}", pursuant.font_size);
}

/// The cap on a row's reach holds between a title and the body only: two words of one large title,
/// the second dropped 12 points, still read as one line.
#[test]
fn words_of_one_large_title_still_share_a_row() {
    let mut lines: Vec<(f32, &[Word])> = vec![(680.0, &[("Annual", 60.0, 0.0), ("report", 60.0, 12.0)])];
    lines.extend(BODY);
    let spans = spans(&layer(3, &lines));
    let read = lines_by_baseline(&spans);

    assert_eq!(read.len(), BODY.len() + 1, "{read:?}");
    assert_eq!(read[0].1, "Annual report");
}

/// Two large headings of separate columns, 20 points apart and a gutter apart, are two lines: the
/// title reach joins only words a space apart.
#[test]
fn large_headings_of_two_columns_keep_their_own_baselines() {
    let font = widths_font();
    let left_width: f32 = b"Overview"
        .iter()
        .map(|&b| font.get_glyph_width(u16::from(b)))
        .sum::<f32>()
        / 1000.0
        * 60.0;
    let right_x = 90.0 + left_width + 100.0;
    let headings = format!("60 0 0 60 90 680 Tm (Overview) Tj 60 0 0 60 {right_x} 660 Tm (Results) Tj ET");
    let stream = format!("{}{headings}", layer(3, &BODY).strip_suffix("ET").unwrap());
    let read = lines_by_baseline(&spans(&stream));

    assert_eq!(read.len(), BODY.len() + 2, "{read:?}");
    assert_eq!(read[0], (680.0, "Overview".to_string()));
    assert_eq!(read[1], (660.0, "Results".to_string()));
}

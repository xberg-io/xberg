use super::*;

#[test]
fn an_interrupt_stops_a_parse_at_the_next_stride_of_operators() {
    type Parse = fn(&[u8], &ResourceLimits) -> Result<Vec<Operator>>;
    let parsers: [(Parse, &str); 2] = [
        (parse_content_stream_for, "q "),
        (parse_content_stream_images_only_with_limit, "/Im0 Do "),
    ];
    for (parse, operator) in parsers {
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = std::sync::Arc::clone(&asked);
        let limits = ResourceLimits::default()
            .with_interrupt(move || seen.fetch_add(1, std::sync::atomic::Ordering::Relaxed) > 0);

        let parsed = parse(operator.repeat(5000).as_bytes(), &limits);

        assert!(matches!(parsed, Err(crate::error::Error::Cancelled)), "{operator}");
        assert_eq!(asked.load(std::sync::atomic::Ordering::Relaxed), 2, "{operator}");
    }
}

#[test]
fn operands_beyond_the_stack_cap_keep_the_most_recent() {
    let mut data = b"0 ".repeat(300_000);
    data.extend_from_slice(b"2 0 0 2 5 6 Tm");

    OPERAND_STACK_HIGH_WATER.set(0);
    let operators = parse_content_stream(&data).unwrap();

    let deepest = OPERAND_STACK_HIGH_WATER.get();
    // Equality, not `<=`: a stack that is never reached would read 0 and pass vacuously.
    assert_eq!(
        deepest, MAX_OPERANDS,
        "300k operands must fill the stack exactly to its cap"
    );
    match operators.last() {
        Some(Operator::Tm { a, d, e, f, .. }) => assert_eq!((*a, *d, *e, *f), (2.0, 2.0, 5.0, 6.0)),
        other => panic!("expected Tm, got {other:?}"),
    }
}

#[test]
fn test_parse_simple_text() {
    let stream = b"BT /F1 12 Tf 100 700 Td (Hello) Tj ET";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 5);

    assert!(matches!(ops[0], Operator::BeginText));
    assert!(matches!(ops[1], Operator::Tf { ref font, size } if font == "F1" && size == 12.0));
    assert!(matches!(ops[2], Operator::Td { tx, ty } if tx == 100.0 && ty == 700.0));
    assert!(matches!(ops[3], Operator::Tj { .. }));
    assert!(matches!(ops[4], Operator::EndText));
}

#[test]
fn test_parse_text_matrix() {
    let stream = b"1 0 0 1 100 200 Tm";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);

    match &ops[0] {
        Operator::Tm { a, b, c, d, e, f } => {
            assert_eq!(*a, 1.0);
            assert_eq!(*b, 0.0);
            assert_eq!(*c, 0.0);
            assert_eq!(*d, 1.0);
            assert_eq!(*e, 100.0);
            assert_eq!(*f, 200.0);
        }
        _ => panic!("Expected Tm operator"),
    }
}

#[test]
fn test_parse_tj_array() {
    let stream = b"[(Hello) -100 (World)] TJ";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);

    match &ops[0] {
        Operator::TJ { array } => {
            assert_eq!(array.len(), 3);
            assert!(matches!(array[0], TextElement::String(_)));
            assert!(matches!(array[1], TextElement::Offset(-100.0)));
            assert!(matches!(array[2], TextElement::String(_)));
        }
        _ => panic!("Expected TJ operator"),
    }
}

#[test]
fn test_parse_color_operators() {
    let stream = b"1 0 0 rg\n0 1 0 RG";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 2);

    match &ops[0] {
        Operator::SetFillRgb { r, g, b } => {
            assert_eq!(*r, 1.0);
            assert_eq!(*g, 0.0);
            assert_eq!(*b, 0.0);
        }
        _ => panic!("Expected rg operator"),
    }

    match &ops[1] {
        Operator::SetStrokeRgb { r, g, b } => {
            assert_eq!(*r, 0.0);
            assert_eq!(*g, 1.0);
            assert_eq!(*b, 0.0);
        }
        _ => panic!("Expected RG operator"),
    }
}

#[test]
fn test_parse_graphics_state() {
    let stream = b"q 1 0 0 1 50 50 cm Q";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 3);

    assert!(matches!(ops[0], Operator::SaveState));
    assert!(matches!(ops[1], Operator::Cm { .. }));
    assert!(matches!(ops[2], Operator::RestoreState));
}

#[test]
fn test_parse_t_star() {
    let stream = b"T*";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    assert!(matches!(ops[0], Operator::TStar));
}

#[test]
fn test_parse_text_state() {
    let stream = b"2 Tc 3 Tw 50 Tz 14 TL";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 4);

    assert!(matches!(ops[0], Operator::Tc { char_space } if char_space == 2.0));
    assert!(matches!(ops[1], Operator::Tw { word_space } if word_space == 3.0));
    assert!(matches!(ops[2], Operator::Tz { scale } if scale == 50.0));
    assert!(matches!(ops[3], Operator::TL { leading } if leading == 14.0));
}

#[test]
fn test_parse_quote_operators() {
    let stream = b"(Text1) ' 1 0.5 (Text2) \"";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 2);

    assert!(matches!(ops[0], Operator::Quote { .. }));
    assert!(matches!(ops[1], Operator::DoubleQuote { .. }));
}

#[test]
fn test_parse_path_operators() {
    let stream = b"100 200 m 150 250 l 10 10 50 50 re S";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 4);

    assert!(matches!(ops[0], Operator::MoveTo { x, y } if x == 100.0 && y == 200.0));
    assert!(matches!(ops[1], Operator::LineTo { x, y } if x == 150.0 && y == 250.0));
    assert!(matches!(ops[2], Operator::Rectangle { .. }));
    assert!(matches!(ops[3], Operator::Stroke));
}

#[test]
fn test_parse_do_operator() {
    let stream = b"/Im1 Do";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);

    match &ops[0] {
        Operator::Do { name } => {
            assert_eq!(name, "Im1");
        }
        _ => panic!("Expected Do operator"),
    }
}

#[test]
fn test_parse_empty_stream() {
    let stream = b"";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 0);
}

#[test]
fn test_parse_whitespace_only() {
    let stream = b"   \n  \t  ";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 0);
}

#[test]
fn test_parse_real_numbers() {
    let stream = b"1.5 2.7 Td";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);

    match &ops[0] {
        Operator::Td { tx, ty } => {
            assert_eq!(*tx, 1.5);
            assert_eq!(*ty, 2.7);
        }
        _ => panic!("Expected Td operator"),
    }
}

#[test]
fn test_content_stream_operator_limit() {
    let count = super::MAX_OPERATORS + 1000;
    let stream: Vec<u8> = "q\n".repeat(count).into_bytes();
    let ops = parse_content_stream(&stream).unwrap();
    assert_eq!(ops.len(), super::MAX_OPERATORS);
}

#[test]
fn test_content_stream_consecutive_error_bailout() {
    let junk = vec![0xFFu8; super::MAX_CONSECUTIVE_ERRORS + 500];
    let ops = parse_content_stream(&junk).unwrap();
    assert!(ops.is_empty());
}

#[test]
fn test_text_only_skips_graphics() {
    let stream = b"100 200 m 300 400 l S BT /F1 12 Tf (Hello) Tj ET";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert_eq!(ops.len(), 4);
    assert!(matches!(ops[0], Operator::BeginText));
    assert!(matches!(ops[1], Operator::Tf { ref font, size } if font == "F1" && size == 12.0));
    assert!(matches!(ops[2], Operator::Tj { .. }));
    assert!(matches!(ops[3], Operator::EndText));
}

#[test]
fn test_text_only_preserves_state_ops() {
    let stream = b"q 1 0 0 1 50 50 cm /Im1 Do Q";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert_eq!(ops.len(), 4);
    assert!(matches!(ops[0], Operator::SaveState));
    assert!(matches!(ops[1], Operator::Cm { .. }));
    assert!(matches!(ops[2], Operator::Do { ref name } if name == "Im1"));
    assert!(matches!(ops[3], Operator::RestoreState));
}

#[test]
fn test_do_resolves_name_when_stray_operands_precede_it() {
    // A `q ... /Name Do Q` sequence whose leading numeric operands were
    // never consumed by a `cm` (missing/dropped token, or any other
    // non-conformant producer quirk). Per ISO 32000-1:2008 §7.8.2 an
    // operator's operand is whatever immediately precedes it — here
    // that's the Name, not the stray numbers ahead of it — so Do must
    // still resolve "Overlay", not silently produce "". ~keep
    let stream = b"q 1 0 0 1 20 150 /Overlay Do Q";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert!(
        ops.iter()
            .any(|op| matches!(op, Operator::Do { name } if name == "Overlay")),
        "expected a Do operator naming \"Overlay\", got: {:?}",
        ops
    );

    // Same stream through the full parser (used when ink exclusion is active). ~keep
    let ops_full = parse_content_stream(stream).unwrap();
    assert!(
        ops_full
            .iter()
            .any(|op| matches!(op, Operator::Do { name } if name == "Overlay"))
    );
}

#[test]
fn test_text_only_preserves_color_ops_outside_bt() {
    // Color operators outside BT/ET are NOT skipped: nothing reverts
    // them before a later BT, so a colour set here must still reach
    // GraphicsState for whatever text object comes next (regression
    // for the "colour set before BT extracted as black" bug fixed by ~keep
    // is_color_op_bytes in scan_graphics_region).
    let stream = b"1 0 0 rg 0.5 g /CS1 cs";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert_eq!(ops.len(), 3);
    assert!(matches!(ops[0], Operator::SetFillRgb { r, g, b } if r == 1.0 && g == 0.0 && b == 0.0));
    assert!(matches!(ops[1], Operator::SetFillGray { gray } if gray == 0.5));
    assert!(matches!(ops[2], Operator::SetFillColorSpace { ref name } if name == "CS1"));
}

#[test]
fn test_text_only_skips_complex_paths() {
    let stream = b"0 0 m 100 0 l 100 100 l 0 100 l h f 50 50 m 60 50 70 60 80 70 c S \
              BT /F1 10 Tf 72 700 Td (Text after paths) Tj ET \
              200 200 m 300 300 l S";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert_eq!(ops.len(), 5);
    assert!(matches!(ops[0], Operator::BeginText));
    assert!(matches!(ops[1], Operator::Tf { .. }));
    assert!(matches!(ops[2], Operator::Td { .. }));
    assert!(matches!(ops[3], Operator::Tj { .. }));
    assert!(matches!(ops[4], Operator::EndText));
}

#[test]
fn test_text_only_handles_marked_content() {
    let stream = b"/Span BMC BT (Hello) Tj ET EMC";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert_eq!(ops.len(), 5);
    assert!(matches!(ops[0], Operator::BeginMarkedContent { ref tag } if tag == "Span"));
    assert!(matches!(ops[1], Operator::BeginText));
    assert!(matches!(ops[2], Operator::Tj { .. }));
    assert!(matches!(ops[3], Operator::EndText));
    assert!(matches!(ops[4], Operator::EndMarkedContent));
}

#[test]
fn test_text_only_empty_and_whitespace() {
    assert_eq!(parse_content_stream_text_only(b"").unwrap().len(), 0);
    assert_eq!(parse_content_stream_text_only(b"   \n\t  ").unwrap().len(), 0);
}

#[test]
fn test_text_only_graphics_only_stream() {
    let stream = b"0 0 m 100 0 l 100 100 l 0 100 l h f";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert_eq!(ops.len(), 0);
}

#[test]
fn test_text_only_dash_pattern_skipped() {
    let stream = b"[3 2] 0 d BT (Hi) Tj ET";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert_eq!(ops.len(), 3);
    assert!(matches!(ops[0], Operator::BeginText));
    assert!(matches!(ops[1], Operator::Tj { .. }));
    assert!(matches!(ops[2], Operator::EndText));
}

#[test]
fn test_text_only_gs_operator_preserved() {
    let stream = b"/GS0 gs BT (text) Tj ET";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert_eq!(ops.len(), 4);
    assert!(matches!(ops[0], Operator::SetExtGState { ref dict_name } if dict_name == "GS0"));
    assert!(matches!(ops[1], Operator::BeginText));
}

#[test]
fn test_text_only_matches_full_parse_for_text() {
    let stream = b"q 1 0 0 1 72 700 cm BT /F1 12 Tf 0 0 Td (Hello World) Tj ET Q";
    let full = parse_content_stream(stream).unwrap();
    let text_only = parse_content_stream_text_only(stream).unwrap();

    assert_eq!(full.len(), text_only.len());
}

#[test]
fn test_skip_operand_token_numbers() {
    assert_eq!(skip_operand_token(b"123 ").unwrap().0, b" ");
    assert_eq!(skip_operand_token(b"-45.6 ").unwrap().0, b" ");
    assert_eq!(skip_operand_token(b"+0.5 ").unwrap().0, b" ");
    assert_eq!(skip_operand_token(b".002 ").unwrap().0, b" ");
}

#[test]
fn test_skip_operand_token_strings() {
    assert_eq!(skip_operand_token(b"(hello) ").unwrap().0, b" ");
    assert_eq!(skip_operand_token(b"(nested (parens)) ").unwrap().0, b" ");
    assert_eq!(skip_operand_token(b"(escaped \\) paren) ").unwrap().0, b" ");
    assert_eq!(skip_operand_token(b"<48656C6C6F> ").unwrap().0, b" ");
}

#[test]
fn test_skip_operand_token_names_arrays_dicts() {
    assert_eq!(skip_operand_token(b"/Name ").unwrap().0, b" ");
    assert_eq!(skip_operand_token(b"[1 2 3] ").unwrap().0, b" ");
    assert_eq!(skip_operand_token(b"[(text) -100] ").unwrap().0, b" ");
    assert_eq!(skip_operand_token(b"<< /K 1 >> ").unwrap().0, b" ");
}

#[test]
fn test_text_only_consecutive_error_bailout() {
    let junk = vec![0xFFu8; super::MAX_CONSECUTIVE_ERRORS + 500];
    let ops = parse_content_stream_text_only(&junk).unwrap();
    assert!(ops.is_empty());
}

#[test]
fn test_prescan_single_bt_et() {
    let stream = b"BT /F1 12 Tf (Hello) Tj ET";
    let result = prescan_text_regions(stream, super::MAX_OPERATORS, &mut |_| false);
    assert!(result.is_some(), "Should return Some for valid stream");
    let regions = result.unwrap().regions().to_vec();
    assert!(!regions.is_empty(), "Should find at least 1 region");
    let (start, end) = regions[0];
    assert_eq!(start, 0, "Region should start at BT");
    assert!(end >= 26, "Region should extend to or past ET");
}

#[test]
fn test_prescan_multiple_bt_et() {
    let stream = b"BT (A) Tj ET BT (B) Tj ET BT (C) Tj ET";
    let result = prescan_text_regions(stream, super::MAX_OPERATORS, &mut |_| false);
    assert!(result.is_some());
    let regions = result.unwrap().regions().to_vec();
    assert!(!regions.is_empty(), "Should find regions for 3 BT/ET blocks");
}

#[test]
fn test_prescan_do_operator() {
    let stream = b"/Im1 Do";
    let result = prescan_text_regions(stream, super::MAX_OPERATORS, &mut |_| false);
    assert!(result.is_some());
    let regions = result.unwrap().regions().to_vec();
    assert!(!regions.is_empty(), "Should find region for Do operator");
}

#[test]
fn test_prescan_no_text_ops() {
    let stream = b"100 200 m 300 400 l S 0 0 100 100 re f";
    let result = prescan_text_regions(stream, super::MAX_OPERATORS, &mut |_| false);
    assert!(result.is_some());
    let regions = result.unwrap().regions().to_vec();
    assert!(
        regions.is_empty(),
        "Pure graphics should return empty regions, got {:?}",
        regions
    );
}

#[test]
fn test_prescan_bt_in_string_literal() {
    let stream = b"(text BT here) Tj";
    let result = prescan_text_regions(stream, super::MAX_OPERATORS, &mut |_| false);
    assert!(result.is_some(), "Should not return None for string containing BT");
}

#[test]
fn test_prescan_merges_overlapping_regions() {
    let stream = b"q BT (A) Tj ET Q q BT (B) Tj ET Q";
    let result = prescan_text_regions(stream, super::MAX_OPERATORS, &mut |_| false);
    assert!(result.is_some());
    let regions = result.unwrap().regions().to_vec();
    assert!(!regions.is_empty());
    for i in 1..regions.len() {
        assert!(
            regions[i].0 >= regions[i - 1].1,
            "Regions should not overlap after merge: {:?} and {:?}",
            regions[i - 1],
            regions[i]
        );
    }
}

/// The inline image and the strings shown after it in `stream`.
fn image_and_shown_text(stream: &[u8]) -> (Vec<u8>, Vec<Vec<u8>>) {
    let ops = parse_content_stream(stream).unwrap();
    let mut data = None;
    let mut shown = Vec::new();
    for op in ops {
        match op {
            Operator::InlineImage { data: bytes, .. } => data = Some(bytes),
            Operator::Tj { text } => shown.push(text),
            Operator::Other { name, .. } => panic!("stray operator {name}"),
            _ => {}
        }
    }
    (data.expect("inline image"), shown)
}

#[test]
fn inline_image_keeps_leading_white_space_bytes_and_embedded_ei_samples() {
    let samples: &[u8] = b" \n EI (x";
    let mut stream = b"BI /W 8 /H 1 /BPC 8 /CS /G ID ".to_vec();
    stream.extend_from_slice(samples);
    stream.extend_from_slice(b"\nEI BT (after) Tj ET");
    let (data, shown) = image_and_shown_text(&stream);
    assert_eq!(data, samples);
    assert_eq!(shown, [b"after".to_vec()]);
}

#[test]
fn filtered_inline_image_is_read_by_its_declared_length() {
    let encoded: &[u8] = b"x\x9c EI \x01\x02";
    let mut stream = b"BI /W 8 /H 1 /BPC 8 /CS /G /F /Fl /L 8 ID\r\n".to_vec();
    stream.extend_from_slice(encoded);
    stream.extend_from_slice(b"\nEI BT (after) Tj ET");
    let (data, shown) = image_and_shown_text(&stream);
    assert_eq!(data, encoded);
    assert_eq!(shown, [b"after".to_vec()]);
}

#[test]
fn inline_image_with_a_wrong_length_ends_at_the_first_ei() {
    let (data, shown) = image_and_shown_text(b"BI /W 9 /H 9 /BPC 8 /CS /G ID abcd EI BT (after) Tj ET");
    assert_eq!(data, b"abcd");
    assert_eq!(shown, [b"after".to_vec()]);
}

#[test]
fn a_length_past_the_filters_end_of_data_does_not_swallow_the_operators_after_the_image() {
    // zlib of "A", then the two ASCII filters' own end-of-data markers. ~keep
    let cases: [(&str, &[u8]); 3] = [
        ("/Fl", b"x\x9cs\x04\x00\x00B\x00B"),
        ("/AHx", b"41>"),
        ("/A85", b"5l~>"),
    ];
    for (filter, encoded) in cases {
        let tail = b"\nEI Q BT (kept) Tj ET ";
        let length = encoded.len() + tail.len();
        let mut stream = format!("BI /W 1 /H 1 /BPC 8 /CS /G /F {filter} /L {length} ID\n").into_bytes();
        stream.extend_from_slice(encoded);
        stream.extend_from_slice(tail);
        stream.extend_from_slice(b"EI BT (after) Tj ET");
        // The `EI` that `/L` reached is left over as an operator of its own. ~keep
        let mut data = None;
        let mut shown = Vec::new();
        for op in parse_content_stream(&stream).unwrap() {
            match op {
                Operator::InlineImage { data: bytes, .. } => data = Some(bytes),
                Operator::Tj { text } => shown.push(text),
                _ => {}
            }
        }
        assert_eq!(data.expect("inline image"), encoded, "{filter}");
        assert_eq!(shown, [b"kept".to_vec(), b"after".to_vec()], "{filter}");
    }
}

#[test]
fn a_nul_or_form_feed_after_id_is_the_delimiter() {
    for delimiter in *b"\x00\x0C" {
        for length in [&b"/L 2 "[..], b""] {
            let mut stream = b"BI /W 2 /H 1 /BPC 8 /CS /G /F /Fl ".to_vec();
            stream.extend_from_slice(length);
            stream.extend_from_slice(b"ID");
            stream.push(delimiter);
            stream.extend_from_slice(b"AB EI BT (after) Tj ET");
            let (data, shown) = image_and_shown_text(&stream);
            assert_eq!(data, b"AB");
            assert_eq!(shown, [b"after".to_vec()]);
        }
    }
}

#[test]
fn a_length_that_contradicts_the_sample_size_is_ignored() {
    let stream = b"BI /W 1 /H 1 /BPC 8 /CS /G /L 52 ID A EI BT (lost) Tj ET BI /W 1 /H 1 /BPC 8 /CS /G ID B EI Q";
    let ops = parse_content_stream(stream).unwrap();
    let images: Vec<&[u8]> = ops
        .iter()
        .filter_map(|op| match op {
            Operator::InlineImage { data, .. } => Some(data.as_slice()),
            _ => None,
        })
        .collect();
    assert_eq!(images, [b"A", b"B"]);
    assert!(
        ops.iter()
            .any(|op| matches!(op, Operator::Tj { text } if text == b"lost"))
    );
}

#[test]
fn a_cr_lf_after_id_is_one_two_byte_delimiter() {
    // Read as one byte, the data would start at the LF and still end before white space and `EI`.
    let (data, _) = image_and_shown_text(b"BI /W 2 /H 1 /BPC 8 /CS /G ID\r\nA \nEI BT (after) Tj ET");
    assert_eq!(data, b"A ");
}

#[test]
fn the_unbalanced_restore_check_skips_an_inline_image_from_its_bi() {
    // Only the dictionary's length shows that the `EI Q` in the data does not end the image.
    let stream = b"BI /W 8 /H 1 /BPC 8 /CS /G ID ab EI Q \nEI";
    assert!(!has_unbalanced_restore(stream, 0, stream.len()));
}

#[test]
fn a_resource_colour_space_name_gives_no_inline_image_length() {
    let dict = |space: &str| {
        HashMap::from([
            ("W".to_string(), Object::Integer(8)),
            ("H".to_string(), Object::Integer(1)),
            ("BPC".to_string(), Object::Integer(8)),
            ("CS".to_string(), Object::Name(space.to_string())),
        ])
    };
    for space in ["CalGray", "CalRGB", "Indexed", "I"] {
        assert_eq!(inline_image_length(&dict(space)), None, "{space}");
    }
    assert_eq!(inline_image_length(&dict("G")), Some(8));
}

#[test]
fn a_restore_after_an_image_with_a_bad_dictionary_is_seen() {
    let stream = b"BI /W ID X EI Q";
    assert!(has_unbalanced_restore(stream, 0, stream.len()));
}

#[test]
fn an_oversized_inline_image_dictionary_is_refused_by_the_ctm_scan_and_restore_check() {
    let pad = "x".repeat(MAX_INLINE_IMAGE_DICTIONARY_BYTES);
    let stream = format!("BI /W 8 /H 1 /BPC 8 /CS /G /Pad ({pad}) ID ab EI Q \nEI");
    let stream = stream.as_bytes();
    // Refusing the dictionary leaves both with the first `EI`, the one inside the data.
    assert!(has_unbalanced_restore(stream, 0, stream.len()));
    let after = skip_inline_image_scan(&mut StringEnds::new(stream), stream, 2);
    assert_eq!(&stream[after..], b" Q \nEI");
}

#[test]
fn ctm_scan_skips_an_inline_image_to_its_declared_end() {
    let stream = b"BI /W 8 /H 1 /BPC 8 /CS /G ID ab EI q \nEI Q";
    assert_eq!(
        &stream[skip_inline_image_scan(&mut StringEnds::new(stream), stream, 2)..],
        b" Q"
    );
}

#[test]
fn test_parse_inline_image_basic() {
    let stream = b"BI /W 4 /H 4 /BPC 8 /CS /DeviceGray ID ABCD EI";
    let ops = parse_content_stream(stream).unwrap();
    assert!(ops.iter().any(|op| matches!(op, Operator::InlineImage { .. })));
    for op in &ops {
        if let Operator::InlineImage { dict, data } = op {
            assert_eq!(dict.get("W").and_then(|o| o.as_integer()), Some(4));
            assert_eq!(dict.get("H").and_then(|o| o.as_integer()), Some(4));
            assert_eq!(dict.get("BPC").and_then(|o| o.as_integer()), Some(8));
            assert!(!data.is_empty());
        }
    }
}

#[test]
fn test_parse_inline_image_large_palette_dictionary_is_kept() {
    let palette = "00".repeat(256 * 4);
    let stream = format!("BI /W 1 /H 1 /BPC 8 /CS [/I /DeviceCMYK 255 <{palette}>] ID ABCD EI");
    let ops = parse_content_stream(stream.as_bytes()).expect("the stream parses");
    let Some(Operator::InlineImage { dict, data }) = ops.iter().find(|op| matches!(op, Operator::InlineImage { .. }))
    else {
        panic!("the palette inline image must parse");
    };
    assert!(dict.contains_key("CS"));
    assert_eq!(data, b"ABCD");
}

#[test]
fn test_parse_inline_image_empty_data() {
    let stream = b"BI /W 1 /H 1 ID X EI";
    let ops = parse_content_stream(stream).unwrap();
    assert!(ops.iter().any(|op| matches!(op, Operator::InlineImage { .. })));
}

#[test]
fn test_parse_inline_image_in_stream_context() {
    let stream = b"q 1 0 0 1 0 0 cm BI /W 2 /H 2 ID AB EI Q";
    let ops = parse_content_stream(stream).unwrap();
    assert!(ops.len() >= 3);
    assert!(matches!(ops[0], Operator::SaveState));
    assert!(matches!(ops[1], Operator::Cm { .. }));
    assert!(ops.iter().any(|op| matches!(op, Operator::InlineImage { .. })));
    assert!(ops.iter().any(|op| matches!(op, Operator::RestoreState)));
}

#[test]
fn test_parse_inline_image_null_before_ei() {
    // PDF spec Table 1 lists NULL (0x00) as whitespace. ~keep
    let mut stream = b"q BI /W 2 /H 2 ID AB".to_vec();
    stream.extend_from_slice(b"\x00EI Q BT (Hi) Tj ET");
    let ops = parse_content_stream(&stream).unwrap();
    assert!(ops.iter().any(|op| matches!(op, Operator::InlineImage { .. })));
    assert!(ops.iter().any(|op| matches!(op, Operator::RestoreState)));
    assert!(ops.iter().any(|op| matches!(op, Operator::Tj { .. })));
}

#[test]
fn test_parse_negative_numbers() {
    let stream = b"-100 -200 Td";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::Td { tx, ty } => {
            assert_eq!(*tx, -100.0);
            assert_eq!(*ty, -200.0);
        }
        _ => panic!("Expected Td"),
    }
}

#[test]
fn test_parse_decimal_numbers() {
    let stream = b"0.001 99.999 Td";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::Td { tx, ty } => {
            assert!((tx - 0.001).abs() < 0.0001);
            assert!((ty - 99.999).abs() < 0.01);
        }
        _ => panic!("Expected Td"),
    }
}

#[test]
fn test_parse_leading_dot_number() {
    let stream = b".5 .25 Td";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::Td { tx, ty } => {
            assert!((tx - 0.5).abs() < 0.001);
            assert!((ty - 0.25).abs() < 0.001);
        }
        _ => panic!("Expected Td"),
    }
}

#[test]
fn test_parse_large_numbers() {
    let stream = b"99999 88888 Td";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::Td { tx, ty } => {
            assert_eq!(*tx, 99999.0);
            assert_eq!(*ty, 88888.0);
        }
        _ => panic!("Expected Td"),
    }
}

#[test]
fn test_parse_zero() {
    let stream = b"0 0 Td";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::Td { tx, ty } => {
            assert_eq!(*tx, 0.0);
            assert_eq!(*ty, 0.0);
        }
        _ => panic!("Expected Td"),
    }
}

#[test]
fn test_parse_string_with_nested_parens() {
    let stream = b"(Hello (World)) Tj";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::Tj { text } => {
            assert_eq!(text, b"Hello (World)");
        }
        _ => panic!("Expected Tj"),
    }
}

#[test]
fn test_parse_string_with_escape_sequences() {
    let stream = b"(Line1\\nLine2\\r\\t) Tj";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::Tj { text } => {
            assert!(!text.is_empty());
        }
        _ => panic!("Expected Tj"),
    }
}

#[test]
fn test_parse_empty_string() {
    let stream = b"() Tj";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::Tj { text } => {
            assert!(text.is_empty());
        }
        _ => panic!("Expected Tj"),
    }
}

#[test]
fn test_parse_hex_string() {
    let stream = b"<48656C6C6F> Tj";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::Tj { text } => {
            assert_eq!(text, b"Hello");
        }
        _ => panic!("Expected Tj"),
    }
}

#[test]
fn test_parse_hex_string_odd_digits() {
    // Odd number of hex digits: trailing nibble should be padded with 0 ~keep
    let stream = b"<ABC> Tj";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::Tj { text } => {
            assert_eq!(text.len(), 2);
            assert_eq!(text[0], 0xAB);
            assert_eq!(text[1], 0xC0);
        }
        _ => panic!("Expected Tj"),
    }
}

#[test]
fn test_parse_empty_hex_string() {
    let stream = b"<> Tj";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::Tj { text } => {
            assert!(text.is_empty());
        }
        _ => panic!("Expected Tj"),
    }
}

#[test]
fn test_parse_line_width() {
    let stream = b"2.5 w";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    assert!(matches!(ops[0], Operator::SetLineWidth { width } if (width - 2.5).abs() < 0.001));
}

#[test]
fn test_parse_line_cap() {
    let stream = b"1 J";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    assert!(matches!(ops[0], Operator::SetLineCap { cap_style: 1 }));
}

#[test]
fn test_parse_line_join() {
    let stream = b"2 j";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    assert!(matches!(ops[0], Operator::SetLineJoin { join_style: 2 }));
}

#[test]
fn test_parse_miter_limit() {
    let stream = b"10 M";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    assert!(matches!(ops[0], Operator::SetMiterLimit { limit } if limit == 10.0));
}

#[test]
fn test_parse_dash_pattern() {
    let stream = b"[3 2] 0 d";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::SetDash { array, phase } => {
            assert_eq!(array, &[3.0, 2.0]);
            assert_eq!(*phase, 0.0);
        }
        _ => panic!("Expected SetDash"),
    }
}

#[test]
fn test_parse_rendering_intent() {
    let stream = b"/AbsoluteColorimetric ri";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::SetRenderingIntent { intent } => {
            assert_eq!(intent, "AbsoluteColorimetric");
        }
        _ => panic!("Expected SetRenderingIntent"),
    }
}

#[test]
fn test_parse_flatness() {
    let stream = b"50 i";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    assert!(matches!(ops[0], Operator::SetFlatness { tolerance } if tolerance == 50.0));
}

#[test]
fn test_parse_ext_gstate() {
    let stream = b"/GS0 gs";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::SetExtGState { dict_name } => {
            assert_eq!(dict_name, "GS0");
        }
        _ => panic!("Expected SetExtGState"),
    }
}

#[test]
fn test_parse_paint_shading() {
    let stream = b"/Sh0 sh";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::PaintShading { name } => {
            assert_eq!(name, "Sh0");
        }
        _ => panic!("Expected PaintShading"),
    }
}

#[test]
fn test_parse_gray_color() {
    let stream = b"0.5 g 0.8 G";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 2);
    assert!(matches!(ops[0], Operator::SetFillGray { gray } if (gray - 0.5).abs() < 0.001));
    assert!(matches!(ops[1], Operator::SetStrokeGray { gray } if (gray - 0.8).abs() < 0.001));
}

#[test]
fn test_parse_cmyk_color() {
    let stream = b"0.1 0.2 0.3 0.4 k\n0.5 0.6 0.7 0.8 K";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 2);
    match &ops[0] {
        Operator::SetFillCmyk { c, m, y, k } => {
            assert!((c - 0.1).abs() < 0.01);
            assert!((m - 0.2).abs() < 0.01);
            assert!((y - 0.3).abs() < 0.01);
            assert!((k - 0.4).abs() < 0.01);
        }
        _ => panic!("Expected SetFillCmyk"),
    }
    match &ops[1] {
        Operator::SetStrokeCmyk { c, m, y, k } => {
            assert!((c - 0.5).abs() < 0.01);
            assert!((m - 0.6).abs() < 0.01);
            assert!((y - 0.7).abs() < 0.01);
            assert!((k - 0.8).abs() < 0.01);
        }
        _ => panic!("Expected SetStrokeCmyk"),
    }
}

#[test]
fn test_parse_color_space_operators() {
    let stream = b"/DeviceRGB cs /DeviceCMYK CS";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 2);
    match &ops[0] {
        Operator::SetFillColorSpace { name } => assert_eq!(name, "DeviceRGB"),
        _ => panic!("Expected SetFillColorSpace"),
    }
    match &ops[1] {
        Operator::SetStrokeColorSpace { name } => assert_eq!(name, "DeviceCMYK"),
        _ => panic!("Expected SetStrokeColorSpace"),
    }
}

#[test]
fn test_parse_sc_color_components() {
    let stream = b"0.1 0.2 0.3 sc";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::SetFillColor { components } => {
            assert_eq!(components.len(), 3);
            assert!((components[0] - 0.1).abs() < 0.01);
            assert!((components[1] - 0.2).abs() < 0.01);
            assert!((components[2] - 0.3).abs() < 0.01);
        }
        _ => panic!("Expected SetFillColor"),
    }
}

#[test]
fn test_parse_sc_stroke_color_components() {
    let stream = b"0.5 0.6 SC";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::SetStrokeColor { components } => {
            assert_eq!(components.len(), 2);
        }
        _ => panic!("Expected SetStrokeColor"),
    }
}

#[test]
fn test_parse_scn_with_pattern_name() {
    let stream = b"0.5 /Pattern1 scn";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::SetFillColorN { components, name } => {
            assert_eq!(components.len(), 1);
            assert!(name.is_some());
            assert_eq!(**name.as_ref().unwrap(), "Pattern1");
        }
        _ => panic!("Expected SetFillColorN"),
    }
}

#[test]
fn test_parse_scn_without_pattern_name() {
    let stream = b"0.1 0.2 0.3 scn";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::SetFillColorN { components, name } => {
            assert_eq!(components.len(), 3);
            assert!(name.is_none());
        }
        _ => panic!("Expected SetFillColorN"),
    }
}

#[test]
fn test_parse_scn_stroke_with_pattern() {
    let stream = b"0.5 /P1 SCN";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::SetStrokeColorN { components, name } => {
            assert_eq!(components.len(), 1);
            assert!(name.is_some());
        }
        _ => panic!("Expected SetStrokeColorN"),
    }
}

#[test]
fn test_parse_bmc() {
    let stream = b"/Span BMC";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::BeginMarkedContent { tag } => assert_eq!(tag, "Span"),
        _ => panic!("Expected BeginMarkedContent"),
    }
}

#[test]
fn test_parse_bdc_with_dict() {
    let stream = b"/Span << /MCID 0 >> BDC";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::BeginMarkedContentDict { tag, properties } => {
            assert_eq!(tag, "Span");
            assert!(!matches!(**properties, Object::Null));
        }
        _ => panic!("Expected BeginMarkedContentDict"),
    }
}

#[test]
fn test_parse_bdc_with_name_ref() {
    let stream = b"/Span /MC0 BDC";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::BeginMarkedContentDict { tag, properties } => {
            assert_eq!(tag, "Span");
            assert_eq!(properties.as_name(), Some("MC0"));
        }
        _ => panic!("Expected BeginMarkedContentDict"),
    }
}

#[test]
fn test_parse_emc() {
    let stream = b"EMC";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    assert!(matches!(ops[0], Operator::EndMarkedContent));
}

#[test]
fn test_parse_marked_content_nesting() {
    let stream = b"/Article BMC /P << /MCID 1 >> BDC BT (text) Tj ET EMC EMC";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 7);
    assert!(matches!(ops[0], Operator::BeginMarkedContent { .. }));
    assert!(matches!(ops[1], Operator::BeginMarkedContentDict { .. }));
    assert!(matches!(ops[2], Operator::BeginText));
    assert!(matches!(ops[3], Operator::Tj { .. }));
    assert!(matches!(ops[4], Operator::EndText));
    assert!(matches!(ops[5], Operator::EndMarkedContent));
    assert!(matches!(ops[6], Operator::EndMarkedContent));
}

#[test]
fn test_parse_bezier_curves() {
    let stream = b"10 20 30 40 50 60 c";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::CurveTo { x1, y1, x2, y2, x3, y3 } => {
            assert_eq!(*x1, 10.0);
            assert_eq!(*y1, 20.0);
            assert_eq!(*x2, 30.0);
            assert_eq!(*y2, 40.0);
            assert_eq!(*x3, 50.0);
            assert_eq!(*y3, 60.0);
        }
        _ => panic!("Expected CurveTo"),
    }
}

#[test]
fn test_parse_curve_to_v() {
    let stream = b"10 20 30 40 v";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::CurveToV { x2, y2, x3, y3 } => {
            assert_eq!(*x2, 10.0);
            assert_eq!(*y2, 20.0);
            assert_eq!(*x3, 30.0);
            assert_eq!(*y3, 40.0);
        }
        _ => panic!("Expected CurveToV"),
    }
}

#[test]
fn test_parse_curve_to_y() {
    let stream = b"10 20 30 40 y";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::CurveToY { x1, y1, x3, y3 } => {
            assert_eq!(*x1, 10.0);
            assert_eq!(*y1, 20.0);
            assert_eq!(*x3, 30.0);
            assert_eq!(*y3, 40.0);
        }
        _ => panic!("Expected CurveToY"),
    }
}

#[test]
fn test_parse_close_path() {
    let stream = b"h";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    assert!(matches!(ops[0], Operator::ClosePath));
}

#[test]
fn test_parse_fill_variants() {
    let stream = b"f\nf*\nn";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 3);
    assert!(matches!(ops[0], Operator::Fill));
    assert!(matches!(ops[1], Operator::FillEvenOdd));
    assert!(matches!(ops[2], Operator::EndPath));
}

#[test]
fn test_parse_close_fill_stroke() {
    let stream = b"b";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    assert!(matches!(ops[0], Operator::CloseFillStroke));
}

#[test]
fn text_showing_operators_move_their_strings_out_of_the_operands() {
    let operands = |items: Vec<Object>| items.into_iter().collect::<SmallVec<[Object; 6]>>();
    assert_eq!(
        build_operator("Tj", operands(vec![Object::String(b"ab".to_vec())])),
        Operator::Tj { text: b"ab".to_vec() }
    );
    assert_eq!(
        build_operator("'", operands(vec![Object::String(b"q".to_vec())])),
        Operator::Quote { text: b"q".to_vec() }
    );
    assert_eq!(
        build_operator(
            "\"",
            operands(vec![
                Object::Real(1.5),
                Object::Integer(2),
                Object::String(b"dq".to_vec())
            ])
        ),
        Operator::DoubleQuote {
            word_space: 1.5,
            char_space: 2.0,
            text: b"dq".to_vec()
        }
    );
    assert_eq!(
        build_operator(
            "TJ",
            operands(vec![Object::Array(vec![
                Object::String(b"A".to_vec()),
                Object::Integer(-120),
                Object::Name("skipped".into()),
                Object::Real(7.5),
                Object::String(b"B".to_vec()),
            ])])
        ),
        Operator::TJ {
            array: vec![
                TextElement::String(b"A".to_vec()),
                TextElement::Offset(-120.0),
                TextElement::Offset(7.5),
                TextElement::String(b"B".to_vec()),
            ]
        }
    );
    assert_eq!(build_operator("Tj", SmallVec::new()), Operator::Tj { text: Vec::new() });
    assert_eq!(
        build_operator("TJ", operands(vec![Object::Integer(1)])),
        Operator::TJ { array: Vec::new() }
    );
}

#[test]
fn close_stroke_operator_reaches_consumers_instead_of_being_dropped() {
    // GH#1633: `s` fell through to `Operator::Other`, which every consumer
    // ignores -- so the stroke was never painted AND the path was never
    // cleared, leaving the geometry for the next fill to paint. ~keep
    let op = build_operator("s", SmallVec::new());
    assert!(
        matches!(op, Operator::CloseStroke),
        "object parser must map `s` to CloseStroke, got {op:?}"
    );
}

#[test]
fn both_parsers_agree_that_s_closes_then_strokes() {
    // The byte-level fast path (`parse_content_stream_paths_only`)
    // decomposes `s` into ClosePath + Stroke; the object parser emits the
    // single CloseStroke variant. Different shapes, same semantics --
    // assert both, so neither can drift back to a no-op. ~keep
    let byte_ops = parse_content_stream_paths_only(b"20 20 m 180 20 l s").unwrap();
    let tail = &byte_ops[byte_ops.len() - 2..];
    assert!(
        matches!(tail[0], Operator::ClosePath) && matches!(tail[1], Operator::Stroke),
        "byte parser must decompose `s`, got {tail:?}"
    );
    assert!(matches!(build_operator("s", SmallVec::new()), Operator::CloseStroke));
}

#[test]
fn form_operator_count_matches_the_replayed_operators() {
    // A Form is counted against the page budget and then replayed from the same bytes, so both
    // passes must see one sequence, including `s`, which the fast path emits as two operators. ~keep
    let form = b"q 1 0 0 1 5 5 cm 0 0 m 10 0 l s BT /F1 9 Tf (x) Tj ET 0 0 4 4 re f /Fm0 Do Q";
    let expected = parse_content_stream_paths_only(form).unwrap();
    assert_eq!(expected.len(), 10, "{expected:?}");

    assert_eq!(
        count_complete_form_path_operators(form, expected.len()),
        Some(expected.len())
    );
    let mut replayed = Vec::new();
    visit_form_path_operators(form, expected.len(), |op| replayed.push(op));
    assert_eq!(replayed, expected);

    assert_eq!(
        count_complete_form_path_operators(form, expected.len() - 1),
        None,
        "a Form with more operators than the limit is incomplete"
    );
}

fn visited_page_operators(page: &[u8]) -> Vec<Operator> {
    let mut visited = Vec::new();
    let flow = visit_page_path_operators(page, MAX_OPERATORS, |op| {
        visited.push(op);
        ControlFlow::<()>::Continue(())
    });
    assert_eq!(flow, ControlFlow::Continue(()));
    visited
}

#[test]
fn page_operator_visit_stops_at_the_first_break() {
    let mut visited = Vec::new();
    let flow = visit_page_path_operators(b"q 0 0 m 5 5 l S Q", MAX_OPERATORS, |op| {
        let stop = matches!(op, Operator::MoveTo { .. });
        visited.push(op);
        if stop {
            ControlFlow::Break("stopped")
        } else {
            ControlFlow::Continue(())
        }
    });
    assert_eq!(flow, ControlFlow::Break("stopped"));
    assert_eq!(visited, vec![Operator::SaveState, Operator::MoveTo { x: 0.0, y: 0.0 }]);
}

#[test]
fn page_operator_visit_yields_the_stream_path_operators_in_order() {
    let page = b"q 1 0 0 rg 1 0 0 1 5 5 cm 0 0 m 10 0 l s q 0 0 1 RG 0 0 4 4 re W n Q BT /F1 9 Tf (x) Tj ET \
                     0 0 4 4 re f /Fm0 Do Q 3 w [2 1] 0 d 1 0 0 1 re B";
    let rect = |x, y, width, height| Operator::Rectangle { x, y, width, height };
    let expected = vec![
        Operator::SaveState,
        Operator::SetFillRgb { r: 1.0, g: 0.0, b: 0.0 },
        Operator::Cm {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            e: 5.0,
            f: 5.0,
        },
        Operator::MoveTo { x: 0.0, y: 0.0 },
        Operator::LineTo { x: 10.0, y: 0.0 },
        Operator::ClosePath,
        Operator::Stroke,
        Operator::SaveState,
        Operator::SetStrokeRgb { r: 0.0, g: 0.0, b: 1.0 },
        rect(0.0, 0.0, 4.0, 4.0),
        Operator::ClipNonZero,
        Operator::EndPath,
        Operator::RestoreState,
        rect(0.0, 0.0, 4.0, 4.0),
        Operator::Fill,
        Operator::Do {
            name: "Fm0".to_string(),
        },
        Operator::RestoreState,
        Operator::SetLineWidth { width: 3.0 },
        Operator::SetDash {
            array: vec![2.0, 1.0],
            phase: 0.0,
        },
        rect(1.0, 0.0, 0.0, 1.0),
        Operator::FillStroke,
    ];
    assert_eq!(visited_page_operators(page), expected);
}

#[test]
fn page_operator_visit_ignores_operators_inside_comments() {
    // A commented-out `BT` must not open a text object that hides the rest of the stream. ~keep
    let page = b"q % 1 0 0 1 re f Q\n% BT (x) Tj\n0 0 m 5 5 l S";
    assert_eq!(
        visited_page_operators(page),
        vec![
            Operator::SaveState,
            Operator::MoveTo { x: 0.0, y: 0.0 },
            Operator::LineTo { x: 5.0, y: 5.0 },
            Operator::Stroke,
        ]
    );
}

#[test]
fn page_operator_visit_stops_at_an_unterminated_text_object() {
    let page = b"0 0 m BT /F1 9 Tf (x) Tj 5 5 l S";
    assert_eq!(visited_page_operators(page), vec![Operator::MoveTo { x: 0.0, y: 0.0 }]);
}

#[test]
fn test_parse_clipping() {
    let stream = b"W\nW*";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 2);
    assert!(matches!(ops[0], Operator::ClipNonZero));
    assert!(matches!(ops[1], Operator::ClipEvenOdd));
}

#[test]
fn test_parse_rectangle() {
    let stream = b"10 20 100 50 re";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::Rectangle { x, y, width, height } => {
            assert_eq!(*x, 10.0);
            assert_eq!(*y, 20.0);
            assert_eq!(*width, 100.0);
            assert_eq!(*height, 50.0);
        }
        _ => panic!("Expected Rectangle"),
    }
}

#[test]
fn test_parse_tr_render_mode() {
    let stream = b"1 Tr";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    assert!(matches!(ops[0], Operator::Tr { render: 1 }));
}

#[test]
fn test_parse_ts_text_rise() {
    let stream = b"5 Ts";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    assert!(matches!(ops[0], Operator::Ts { rise } if rise == 5.0));
}

#[test]
fn test_parse_double_quote_operator() {
    let stream = b"1.5 0.5 (Hello) \"";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::DoubleQuote {
            word_space,
            char_space,
            text,
        } => {
            assert!((word_space - 1.5).abs() < 0.001);
            assert!((char_space - 0.5).abs() < 0.001);
            assert_eq!(text, b"Hello");
        }
        _ => panic!("Expected DoubleQuote"),
    }
}

#[test]
fn test_parse_single_quote_operator() {
    let stream = b"(NextLine) '";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::Quote { text } => {
            assert_eq!(text, b"NextLine");
        }
        _ => panic!("Expected Quote"),
    }
}

#[test]
fn test_parse_unknown_operator() {
    let stream = b"42 XYZ";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::Other { name, operands } => {
            assert_eq!(name, "XYZ");
            assert_eq!(operands.len(), 1);
        }
        _ => panic!("Expected Other operator"),
    }
}

#[test]
fn test_parse_unknown_operator_no_operands() {
    let stream = b"BX";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::Other { name, operands } => {
            assert_eq!(name, "BX");
            assert_eq!(operands.len(), 0);
        }
        _ => panic!("Expected Other for BX"),
    }
}

#[test]
fn test_parse_compatibility_operators() {
    let stream = b"BX EX";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 2);
    assert!(matches!(&ops[0], Operator::Other { name, .. } if name == "BX"));
    assert!(matches!(&ops[1], Operator::Other { name, .. } if name == "EX"));
}

#[test]
fn test_parse_mp_dp_marked_point() {
    let stream = b"/Tag MP /Tag2 << /K 1 >> DP";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 2);
    assert!(matches!(&ops[0], Operator::Other { name, .. } if name == "MP"));
    assert!(matches!(&ops[1], Operator::Other { name, .. } if name == "DP"));
}

#[test]
fn test_images_only_captures_do() {
    let stream = b"q 1 0 0 1 0 0 cm /Im1 Do Q";
    let ops = parse_content_stream_images_only(stream).unwrap();
    assert!(
        ops.iter()
            .any(|op| matches!(op, Operator::Do { name } if name == "Im1"))
    );
    assert!(ops.iter().any(|op| matches!(op, Operator::SaveState)));
    assert!(ops.iter().any(|op| matches!(op, Operator::RestoreState)));
    assert!(ops.iter().any(|op| matches!(op, Operator::Cm { .. })));
}

#[test]
fn test_images_only_skips_text_blocks() {
    let stream = b"BT /F1 12 Tf (Hello) Tj ET /Im1 Do";
    let ops = parse_content_stream_images_only(stream).unwrap();
    for op in &ops {
        assert!(!matches!(op, Operator::BeginText));
        assert!(!matches!(op, Operator::EndText));
        assert!(!matches!(op, Operator::Tf { .. }));
        assert!(!matches!(op, Operator::Tj { .. }));
    }
    assert!(ops.iter().any(|op| matches!(op, Operator::Do { .. })));
}

#[test]
fn test_images_only_empty_stream() {
    let ops = parse_content_stream_images_only(b"").unwrap();
    assert!(ops.is_empty());
}

#[test]
fn test_images_only_pure_text_stream() {
    let stream = b"BT /F1 12 Tf 100 700 Td (Hello) Tj ET";
    let ops = parse_content_stream_images_only(stream).unwrap();
    assert!(ops.is_empty() || !ops.iter().any(|op| matches!(op, Operator::Tj { .. })));
}

#[test]
fn test_images_only_inline_image() {
    let stream = b"q 1 0 0 1 0 0 cm BI /W 2 /H 2 ID AB EI Q";
    let ops = parse_content_stream_images_only(stream).unwrap();
    assert!(ops.iter().any(|op| matches!(op, Operator::InlineImage { .. })));
}

#[test]
fn test_images_only_multiple_text_blocks() {
    let stream = b"BT (A) Tj ET BT (B) Tj ET q /Im1 Do Q BT (C) Tj ET";
    let ops = parse_content_stream_images_only(stream).unwrap();
    assert!(ops.iter().any(|op| matches!(op, Operator::Do { .. })));
    assert!(!ops.iter().any(|op| matches!(op, Operator::Tj { .. })));
}

#[test]
fn test_text_only_preserves_text_state_ops_inside_bt() {
    let stream = b"BT 2 Tc 3 Tw 50 Tz 14 TL 1 Tr 5 Ts ET";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert_eq!(ops.len(), 8);
    assert!(matches!(ops[0], Operator::BeginText));
    assert!(matches!(ops[1], Operator::Tc { .. }));
    assert!(matches!(ops[2], Operator::Tw { .. }));
    assert!(matches!(ops[3], Operator::Tz { .. }));
    assert!(matches!(ops[4], Operator::TL { .. }));
    assert!(matches!(ops[5], Operator::Tr { .. }));
    assert!(matches!(ops[6], Operator::Ts { .. }));
    assert!(matches!(ops[7], Operator::EndText));
}

#[test]
fn test_text_only_inline_image_outside_bt_skipped() {
    let stream = b"BI /W 2 /H 2 ID XY EI BT (Hi) Tj ET";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert!(!ops.iter().any(|op| matches!(op, Operator::InlineImage { .. })));
    assert!(ops.iter().any(|op| matches!(op, Operator::Tj { .. })));
}

#[test]
fn test_text_only_cm_before_bt_preserved() {
    let stream = b"q 1 0 0 1 72 700 cm BT (Hello) Tj ET Q";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert!(ops.iter().any(|op| matches!(op, Operator::Cm { .. })));
    assert!(ops.iter().any(|op| matches!(op, Operator::Tj { .. })));
}

#[test]
fn test_parse_and_execute_text_only_basic() {
    let stream = b"BT /F1 12 Tf (Hello) Tj ET";
    let mut ops = Vec::new();
    parse_and_execute_text_only(stream, |op| {
        ops.push(op);
        Ok(())
    })
    .unwrap();
    assert!(ops.len() >= 3);
    assert!(matches!(ops[0], Operator::BeginText));
}

#[test]
fn test_parse_and_execute_text_only_skips_graphics() {
    let stream = b"100 200 m 300 400 l S BT (Hello) Tj ET";
    let mut ops = Vec::new();
    parse_and_execute_text_only(stream, |op| {
        ops.push(op);
        Ok(())
    })
    .unwrap();
    assert!(!ops.iter().any(|op| matches!(op, Operator::MoveTo { .. })));
    assert!(ops.iter().any(|op| matches!(op, Operator::Tj { .. })));
}

#[test]
fn test_parse_and_execute_text_only_empty() {
    let mut ops = Vec::new();
    parse_and_execute_text_only(b"", |op| {
        ops.push(op);
        Ok(())
    })
    .unwrap();
    assert!(ops.is_empty());
}

#[test]
fn test_prescan_preserves_outer_ctm_for_deeply_nested_text() {
    // Regression test: prescan_text_regions loses outer CTM context when
    // text is deeply nested in graphics state with scaling cm operators
    // separated by >4KB of path data.
    //
    // Build a >256KB stream with:
    //   q / cm (scaling) / >4KB of filler / q / cm (translation) / BT...ET / Q / Q
    //
    // The forward CTM scan should capture the outer scaling and inject it
    // as part of the accumulated CTM before the text region. The injected
    // Cm should reflect the combined outer scaling × inner translation. ~keep
    let mut cs = Vec::new();

    cs.extend_from_slice(b"q\n");
    cs.extend_from_slice(b"0.1 0 0 0.1 50 50 cm\n");

    // >260KB of path filler to exceed the 256KB prescan threshold
    // and push the outer cm beyond the 4KB backward scan limit ~keep
    for i in 0..13000u32 {
        let line = format!(
            "{}.0 {}.0 m {}.0 {}.0 l n\n",
            i % 500,
            (i * 7) % 500,
            (i * 3) % 500,
            (i * 11) % 500
        );
        cs.extend_from_slice(line.as_bytes());
    }
    assert!(cs.len() > 256 * 1024, "stream must exceed 256KB prescan threshold");

    cs.extend_from_slice(b"q\n");
    cs.extend_from_slice(b"1 0 0 1 3000 4000 cm\n");
    cs.extend_from_slice(b"BT\n");
    cs.extend_from_slice(b"/F1 80 Tf\n");
    cs.extend_from_slice(b"(Test) Tj\n");
    cs.extend_from_slice(b"ET\n");
    cs.extend_from_slice(b"Q\n");
    cs.extend_from_slice(b"Q\n");

    let mut ops = Vec::new();
    parse_and_execute_text_only(&cs, |op| {
        ops.push(op);
        Ok(())
    })
    .unwrap();

    // The injected Cm should reflect the accumulated CTM at the BT position:
    // outer scaling (0.1) × inner translation (3000, 4000).
    // Net: a=0.1, d=0.1, e=0.1*3000+50=350, f=0.1*4000+50=450 ~keep
    let cm_ops: Vec<_> = ops.iter().filter(|op| matches!(op, Operator::Cm { .. })).collect();
    assert!(!cm_ops.is_empty(), "expected at least 1 Cm operator (injected CTM)");

    let has_scaled_cm = cm_ops
        .iter()
        .any(|op| matches!(op, Operator::Cm { a, d, .. } if (*a - 0.1).abs() < 0.01 && (*d - 0.1).abs() < 0.02));
    assert!(
        has_scaled_cm,
        "injected Cm should include outer 0.1x scaling, got: {:?}",
        cm_ops
    );
}

#[test]
fn test_prescan_captures_top_level_cm_with_no_enclosing_q() {
    // Regression test: a common CAD-exporter pattern issues a single
    // top-level `cm` (no enclosing q/Q at all) right at
    // the start of the stream, with text shortly after — within the
    // same <4KB window `find_region_start` scans backward from BT.
    // That scan only tracks q/Q; when it found no unmatched q and
    // reached all the way back to byte 0, it reported "nothing
    // missing" (hit_limit == false), silently discarding the leading
    // cm. The resulting text region started exactly at BT — excluding
    // the cm's bytes entirely — and no forward-scan fallback ever ran
    // to recover it, so the text was parsed under an identity CTM
    // instead of the real ~16.67x scale (matching the reported
    // extract_spans-vs-extract_chars position mismatch). ~keep
    let mut cs = Vec::new();

    // Top-level scaling cm — NO enclosing q, unlike the other prescan
    // tests in this module. ~keep
    cs.extend_from_slice(b"16.6666667 0 0 16.6666667 0 0 cm\n");

    cs.extend_from_slice(b"BT\n");
    cs.extend_from_slice(b"/F1 80 Tf\n");
    cs.extend_from_slice(b"(G0.2) Tj\n");
    cs.extend_from_slice(b"ET\n");

    // >256KB of filler AFTER the text, so the overall stream crosses
    // the prescan fast-path threshold while the BT position itself
    // stays well within the first 4KB find_region_start scans. ~keep
    for i in 0..13000u32 {
        let line = format!(
            "{}.0 {}.0 m {}.0 {}.0 l n\n",
            i % 500,
            (i * 7) % 500,
            (i * 3) % 500,
            (i * 11) % 500
        );
        cs.extend_from_slice(line.as_bytes());
    }
    assert!(cs.len() > 256 * 1024, "stream must exceed 256KB prescan threshold");

    let mut ops = Vec::new();
    parse_and_execute_text_only(&cs, |op| {
        ops.push(op);
        Ok(())
    })
    .unwrap();

    let cm_ops: Vec<_> = ops.iter().filter(|op| matches!(op, Operator::Cm { .. })).collect();
    let has_scaled_cm = cm_ops.iter().any(|op| {
        matches!(
            op,
            Operator::Cm { a, d, .. }
                if (*a - 16.666_666).abs() < 0.01 && (*d - 16.666_666).abs() < 0.01
        )
    });
    assert!(
        has_scaled_cm,
        "the top-level 16.6667x cm (no enclosing q) must not be silently \
             dropped, got: {:?}",
        cm_ops
    );
}

#[test]
fn test_prescan_forward_ctm_injects_font_state() {
    // When BT blocks share font state (second BT has no Tf), the forward
    // CTM scan should track the font and inject it so font_size is correct. ~keep
    let mut cs = Vec::new();

    cs.extend_from_slice(b"q\n");
    cs.extend_from_slice(b"0.1 0 0 0.1 50 50 cm\n");

    for i in 0..13000u32 {
        let line = format!(
            "{}.0 {}.0 m {}.0 {}.0 l n\n",
            i % 500,
            (i * 7) % 500,
            (i * 3) % 500,
            (i * 11) % 500
        );
        cs.extend_from_slice(line.as_bytes());
    }
    assert!(cs.len() > 256 * 1024);

    cs.extend_from_slice(b"q\n");
    cs.extend_from_slice(b"1 0 0 1 1000 2000 cm\n");
    cs.extend_from_slice(b"BT\n");
    cs.extend_from_slice(b"/F1 80 Tf\n");
    cs.extend_from_slice(b"(First) Tj\n");
    cs.extend_from_slice(b"ET\n");

    // Second BT inherits font (no Tf) — same q scope ~keep
    cs.extend_from_slice(b"BT\n");
    cs.extend_from_slice(b"(Second) Tj\n");
    cs.extend_from_slice(b"ET\n");
    cs.extend_from_slice(b"Q\n");
    cs.extend_from_slice(b"Q\n");

    let mut ops = Vec::new();
    parse_and_execute_text_only(&cs, |op| {
        ops.push(op);
        Ok(())
    })
    .unwrap();

    let tf_ops: Vec<_> = ops.iter().filter(|op| matches!(op, Operator::Tf { .. })).collect();
    assert!(
        tf_ops.len() >= 2,
        "expected Tf for both BT blocks (explicit + inherited), got {}",
        tf_ops.len()
    );
}

#[test]
fn test_prescan_merged_region_injects_earliest_state() {
    // Two BT blocks close enough that marked-content extension merges them
    // into one region. The merge keeps one state for the whole span, and it
    // must be the state at the EARLIEST text position — the state in effect
    // where parsing actually starts. Keeping a later block's state would
    // apply char spacing the first block never had.
    //
    // This holds because region starts are monotonic in BT position
    // (nearest-preceding BDC is monotonic, and the pos-256 clamp only
    // tightens as pos grows), so sorting by start never reorders. The test
    // pins that invariant rather than leaving it to inspection. ~keep
    let mut cs = Vec::new();
    for i in 0..14000u32 {
        let line = format!(
            "{}.0 {}.0 m {}.0 {}.0 l n\n",
            i % 500,
            (i * 7) % 500,
            (i * 3) % 500,
            (i * 11) % 500
        );
        cs.extend_from_slice(line.as_bytes());
    }
    assert!(cs.len() > 256 * 1024);

    cs.extend_from_slice(b"3 Tc\n");
    cs.extend_from_slice(b"/Span <</MCID 0>> BDC\n");
    cs.extend_from_slice(b"BT (First) Tj ET\n");
    cs.extend_from_slice(b"7 Tc\n");
    cs.extend_from_slice(b"BT (Second) Tj ET\n");
    cs.extend_from_slice(b"EMC\n");

    let mut ops = Vec::new();
    parse_and_execute_text_only(&cs, |op| {
        ops.push(op);
        Ok(())
    })
    .unwrap();

    let first_tc = ops.iter().find_map(|op| match op {
        Operator::Tc { char_space } => Some(*char_space),
        _ => None,
    });
    assert_eq!(
        first_tc,
        Some(3.0),
        "merged region must inject the earliest block's char spacing, got {first_tc:?}"
    );
}

/// Build a stream with two BT regions separated by >256KB of path filler,
/// forcing the prescan's forward-scan path. `first_region` is the body of
/// the first BT block (state setters + show ops).
fn two_region_prescan_stream(first_region: &[u8]) -> Vec<u8> {
    let mut cs = Vec::new();
    cs.extend_from_slice(b"BT ");
    cs.extend_from_slice(first_region);
    cs.extend_from_slice(b" ET\n");
    for i in 0..14000u32 {
        let line = format!(
            "{}.0 {}.0 m {}.0 {}.0 l n\n",
            i % 500,
            (i * 7) % 500,
            (i * 3) % 500,
            (i * 11) % 500
        );
        cs.extend_from_slice(line.as_bytes());
    }
    assert!(cs.len() > 256 * 1024, "stream must exceed 256KB prescan threshold");
    cs.extend_from_slice(b"BT (B) Tj T* (C) Tj ET\n");
    cs
}

/// The operators injected for the LAST region: everything between the
/// final SaveState and the final BeginText.
fn last_region_injected(ops: &[Operator]) -> &[Operator] {
    let last_bt = ops
        .iter()
        .rposition(|op| matches!(op, Operator::BeginText))
        .expect("no BeginText");
    let save = ops[..last_bt]
        .iter()
        .rposition(|op| matches!(op, Operator::SaveState))
        .expect("no SaveState before last BeginText");
    &ops[save..last_bt]
}

fn padded_prescan_stream(head: &[u8], tail: &[u8]) -> Vec<u8> {
    let mut cs = head.to_vec();
    for i in 0..14000u32 {
        cs.extend_from_slice(format!("{}.0 {}.0 m {}.0 {}.0 l n\n", i % 500, (i * 7) % 500, i % 97, i % 89).as_bytes());
    }
    cs.extend_from_slice(tail);
    assert!(cs.len() > 256 * 1024, "stream must exceed 256KB prescan threshold");
    cs
}

fn prescan_ops(cs: &[u8]) -> Vec<Operator> {
    let mut ops = Vec::new();
    parse_and_execute_text_only(cs, |op| {
        ops.push(op);
        Ok(())
    })
    .unwrap();
    ops
}

/// ISO 32000-1 §7.3.5: `#xx` in a name is the byte, also for the names the fast operator
/// reader takes inside a text object.
#[test]
fn names_inside_a_text_object_have_their_hex_escapes_decoded() {
    let stream = b"BT /F#201 12 Tf /GS#230 gs (x) Tj ET";
    for ops in [
        parse_content_stream(stream).unwrap(),
        parse_content_stream_text_only(stream).unwrap(),
        prescan_ops(stream),
    ] {
        assert!(
            ops.iter()
                .any(|op| matches!(op, Operator::Tf { font, .. } if font == "F 1")),
            "{ops:?}"
        );
        assert!(
            ops.iter()
                .any(|op| matches!(op, Operator::SetExtGState { dict_name } if dict_name == "GS#0")),
            "{ops:?}"
        );
    }
}

/// A name with a raw byte above 0x7F and its `#XX` spelling are one name (§7.3.5), in the
/// forward scan, the `gs` operand of the region check and the reader inside a text object.
#[test]
fn a_large_stream_keeps_a_font_name_that_holds_a_raw_byte() {
    let shown_font = |head: &[u8], gs: &str| {
        let mut ops = Vec::new();
        parse_and_execute_text_only_with_fonts(
            &padded_prescan_stream(head, b""),
            super::MAX_OPERATORS,
            &mut |name| name == gs,
            |op| {
                ops.push(op);
                Ok(())
            },
        )
        .unwrap();
        ops.into_iter()
            .take_while(|op| !matches!(op, Operator::Tj { .. }))
            .filter_map(|op| match op {
                Operator::Tf { font, .. } => Some(font),
                Operator::SetExtGState { dict_name } => Some(dict_name),
                _ => None,
            })
            .last()
    };
    for (head, expected) in [
        (&b"/F1 12 Tf q /F\xE9 24 Tf BT (ABC) Tj ET Q\n"[..], "F\u{e9}"),
        (&b"/F1 12 Tf /G\xE9 gs BT (ABC) Tj ET\n"[..], "G\u{e9}"),
        (&b"BT /F\xE9 12 Tf (ABC) Tj ET\n"[..], "F\u{e9}"),
        // NUL is white space (§7.2.2), so it ends the name. ~keep
        (&b"/F\xE9\x00 24 Tf q BT (ABC) Tj ET Q\n"[..], "F\u{e9}"),
    ] {
        assert_eq!(shown_font(head, "G\u{e9}").as_deref(), Some(expected), "{head:?}");
    }
}

/// A `gs` whose name operand lies beyond the lookup window, behind a long comment, still
/// selects its font: the operand is unavailable, not missing.
#[test]
fn a_large_stream_keeps_a_gs_font_whose_name_sits_behind_a_long_comment() {
    // The text sits in the first 4 KiB, so the prescan keeps its regions and only checks the
    // gap before them for a font selection.
    let mut head = b"/G1 %".to_vec();
    head.extend(std::iter::repeat_n(b'x', 1100));
    head.extend_from_slice(b"\ngs\nBT (ABC) Tj ET\n");
    let mut ops = Vec::new();
    parse_and_execute_text_only_with_fonts(
        &padded_prescan_stream(&head, b""),
        super::MAX_OPERATORS,
        &mut |name| name == "G1",
        |op| {
            ops.push(op);
            Ok(())
        },
    )
    .unwrap();
    let last_show = ops.iter().rposition(|op| matches!(op, Operator::Tj { .. })).unwrap();
    let before_show = &ops[..last_show];
    assert!(
        before_show
            .iter()
            .any(|op| matches!(op, Operator::SetExtGState { dict_name } if dict_name == "G1")),
        "{before_show:?}"
    );
}

#[test]
fn test_prescan_keeps_marked_content_when_a_string_operand_holds_q() {
    let cs = padded_prescan_stream(b"", b"/PlacedPDF << /Label (Q) >> BDC BT (x) Tj ET EMC\n");
    let ops = prescan_ops(&cs);
    assert!(
        ops.iter()
            .any(|op| matches!(op, Operator::BeginMarkedContentDict { tag, .. } if tag == "PlacedPDF")),
        "the PlacedPDF tag was discarded: {ops:?}"
    );
}

#[test]
fn test_prescan_recovers_a_form_name_glued_to_q() {
    let cs = padded_prescan_stream(b"BT (a) Tj ET\n", b"q/Fm0 Do Q\n");
    let ops = prescan_ops(&cs);
    assert!(
        ops.iter()
            .any(|op| matches!(op, Operator::Do { name } if name == "Fm0")),
        "the Do lost its name: {ops:?}"
    );
}

#[test]
fn test_prescan_keeps_a_restore_that_pops_an_inherited_save() {
    let cs = padded_prescan_stream(b"q 2 0 0 2 0 0 cm\n", b"/Span BMC BT (a) Tj ET Q BT (b) Tj ET EMC\n");
    let ops = prescan_ops(&cs);
    let first_tj = ops.iter().position(|op| matches!(op, Operator::Tj { .. })).expect("Tj");
    let second_tj = ops
        .iter()
        .rposition(|op| matches!(op, Operator::Tj { .. }))
        .expect("Tj");
    assert_ne!(first_tj, second_tj);
    assert!(
        ops[first_tj..second_tj]
            .iter()
            .any(|op| matches!(op, Operator::RestoreState)),
        "the Q between the text objects was suppressed: {ops:?}"
    );
}

#[test]
fn test_prescan_injects_inherited_text_state() {
    // Tc, Tw, and the leading persist across BT/ET (ISO 32000-1 §9.3;
    // BT resets only the text and line matrices, §9.4.1), so the second
    // region legitimately runs with the first region's values. The
    // prescan path parses each region in an isolated
    // SaveState/RestoreState wrap; without reconstruction the
    // second region's T* would step by zero leading and every advance
    // would lose Tc — glyphs land on the wrong line, slightly compressed. ~keep
    let cs = two_region_prescan_stream(b"/F1 10 Tf 0.5 Tc 0.25 Tw 0 -12 TD (A) Tj");
    let mut ops = Vec::new();
    parse_and_execute_text_only(&cs, |op| {
        ops.push(op);
        Ok(())
    })
    .unwrap();

    let injected = last_region_injected(&ops);
    assert!(
        injected
            .iter()
            .any(|op| matches!(op, Operator::Tc { char_space } if (*char_space - 0.5).abs() < 1e-6)),
        "inherited Tc not injected: {:?}",
        injected
    );
    assert!(
        injected
            .iter()
            .any(|op| matches!(op, Operator::Tw { word_space } if (*word_space - 0.25).abs() < 1e-6)),
        "inherited Tw not injected: {:?}",
        injected
    );
    assert!(
        injected
            .iter()
            .any(|op| matches!(op, Operator::TL { leading } if (*leading - 12.0).abs() < 1e-6)),
        "leading set via TD not injected: {:?}",
        injected
    );
}

#[test]
fn test_prescan_injects_double_quote_spacing() {
    // `aw ac string "` persistently sets the word and character spacing
    // (ISO 32000-1 §9.4.3), exactly like `Tw`/`Tc` — a later region
    // relies on the persisted values the same way. ~keep
    let cs = two_region_prescan_stream(b"/F1 10 Tf 12 TL 1.5 0.3 (A) \"");
    let mut ops = Vec::new();
    parse_and_execute_text_only(&cs, |op| {
        ops.push(op);
        Ok(())
    })
    .unwrap();

    let injected = last_region_injected(&ops);
    assert!(
        injected
            .iter()
            .any(|op| matches!(op, Operator::Tw { word_space } if (*word_space - 1.5).abs() < 1e-6)),
        "Tw persisted by \" not injected: {:?}",
        injected
    );
    assert!(
        injected
            .iter()
            .any(|op| matches!(op, Operator::Tc { char_space } if (*char_space - 0.3).abs() < 1e-6)),
        "Tc persisted by \" not injected: {:?}",
        injected
    );
}

#[test]
fn test_prescan_double_quote_hex_string_operand() {
    // The string operand of `"` may be a hex string; the numeric
    // operands must survive the <...> skip too. ~keep
    let cs = two_region_prescan_stream(b"/F1 10 Tf 12 TL 2.0 0.5 <41> \"");
    let mut ops = Vec::new();
    parse_and_execute_text_only(&cs, |op| {
        ops.push(op);
        Ok(())
    })
    .unwrap();

    let injected = last_region_injected(&ops);
    assert!(
        injected
            .iter()
            .any(|op| matches!(op, Operator::Tw { word_space } if (*word_space - 2.0).abs() < 1e-6)),
        "Tw persisted by \" with hex string not injected: {:?}",
        injected
    );
    assert!(
        injected
            .iter()
            .any(|op| matches!(op, Operator::Tc { char_space } if (*char_space - 0.5).abs() < 1e-6)),
        "Tc persisted by \" with hex string not injected: {:?}",
        injected
    );
}

#[test]
fn test_prescan_does_not_inject_default_text_state() {
    let cs = two_region_prescan_stream(b"/F1 10 Tf (A) Tj");
    let mut ops = Vec::new();
    parse_and_execute_text_only(&cs, |op| {
        ops.push(op);
        Ok(())
    })
    .unwrap();

    let injected = last_region_injected(&ops);
    assert!(
        !injected.iter().any(|op| matches!(
            op,
            Operator::Tc { .. }
                | Operator::Tw { .. }
                | Operator::Tz { .. }
                | Operator::TL { .. }
                | Operator::Ts { .. }
                | Operator::Tr { .. }
        )),
        "default text state must not be injected: {:?}",
        injected
    );
}

#[test]
fn test_prescan_injects_inherited_fill_color() {
    // Glyph color reads the fill state, which persists across BT/ET like
    // the rest of the graphics state. A region relying on a color set
    // before or in an earlier region must get it re-injected, or colored
    // text silently turns black on the prescan path (the old vec parser
    // preserved color operators, so this shows up as chars_hash-only
    // sweep diffs). ~keep
    let cs = two_region_prescan_stream(b"/F1 10 Tf (A) Tj ET 0.2 0.4 0.6 rg BT (X) Tj");
    let mut ops = Vec::new();
    parse_and_execute_text_only(&cs, |op| {
        ops.push(op);
        Ok(())
    })
    .unwrap();

    let injected = last_region_injected(&ops);
    assert!(
        injected.iter().any(|op| matches!(
            op,
            Operator::SetFillRgb { r, g, b }
                if (*r - 0.2).abs() < 1e-6 && (*g - 0.4).abs() < 1e-6 && (*b - 0.6).abs() < 1e-6
        )),
        "inherited fill color not injected: {:?}",
        injected
    );
}

#[test]
fn test_prescan_scn_does_not_inherit_stale_name() {
    // `/GS0 gs 0.5 scn`: the name operand belongs to `gs`; the scanner
    // must not hand it to `scn` as a pattern name. ~keep
    let cs = two_region_prescan_stream(b"/F1 10 Tf (A) Tj ET /GS0 gs 0.5 scn BT (X) Tj");
    let mut ops = Vec::new();
    parse_and_execute_text_only(&cs, |op| {
        ops.push(op);
        Ok(())
    })
    .unwrap();
    let injected = last_region_injected(&ops);
    assert!(
        !injected
            .iter()
            .any(|op| matches!(op, Operator::SetFillColorN { name: Some(_), .. })),
        "stale name fabricated a pattern: {:?}",
        injected
    );
}

#[test]
fn test_prescan_scn_with_too_many_operands_injects_nothing() {
    // A 6-component scn (DeviceN) exceeds what the rolling buffer can
    // faithfully replay; a truncated color would be plausible and wrong. ~keep
    let cs = two_region_prescan_stream(b"/F1 10 Tf (A) Tj ET 0.1 0.2 0.3 0.4 0.5 0.6 scn BT (X) Tj");
    let mut ops = Vec::new();
    parse_and_execute_text_only(&cs, |op| {
        ops.push(op);
        Ok(())
    })
    .unwrap();
    let injected = last_region_injected(&ops);
    assert!(
        !injected
            .iter()
            .any(|op| matches!(op, Operator::SetFillColor { .. } | Operator::SetFillColorN { .. })),
        "truncated color injected: {:?}",
        injected
    );
}

#[test]
fn test_prescan_text_state_respects_q_restore() {
    // Text state set inside a q/Q scope is restored at Q, so it must not
    // be injected into a region that begins after the Q. ~keep
    let cs = two_region_prescan_stream(b"/F1 10 Tf (A) Tj ET q 3 Tc BT (X) Tj ET Q BT (Y) Tj");
    let mut ops = Vec::new();
    parse_and_execute_text_only(&cs, |op| {
        ops.push(op);
        Ok(())
    })
    .unwrap();

    let injected = last_region_injected(&ops);
    assert!(
        !injected.iter().any(|op| matches!(op, Operator::Tc { .. })),
        "Tc from a closed q/Q scope must not leak into a later region: {:?}",
        injected
    );
}

#[test]
fn test_prescan_forward_ctm_restores_after_nested_scope() {
    let mut cs = Vec::new();

    cs.extend_from_slice(b"q\n");
    cs.extend_from_slice(b"1 0 0 1 0 0 cm\n");

    for i in 0..13000u32 {
        let line = format!(
            "{}.0 {}.0 m {}.0 {}.0 l n\n",
            i % 500,
            (i * 7) % 500,
            (i * 3) % 500,
            (i * 11) % 500
        );
        cs.extend_from_slice(line.as_bytes());
    }
    assert!(cs.len() > 256 * 1024);

    cs.extend_from_slice(b"q\n");
    cs.extend_from_slice(b"10 0 0 10 0 0 cm\n");
    cs.extend_from_slice(b"BT\n");
    cs.extend_from_slice(b"/F1 12 Tf\n");
    cs.extend_from_slice(b"(Scaled) Tj\n");
    cs.extend_from_slice(b"ET\n");
    cs.extend_from_slice(b"Q\n");

    cs.extend_from_slice(b"BT\n");
    cs.extend_from_slice(b"/F1 12 Tf\n");
    cs.extend_from_slice(b"(Normal) Tj\n");
    cs.extend_from_slice(b"ET\n");
    cs.extend_from_slice(b"Q\n");

    let mut ops = Vec::new();
    parse_and_execute_text_only(&cs, |op| {
        ops.push(op);
        Ok(())
    })
    .unwrap();

    let cm_ops: Vec<_> = ops
        .iter()
        .filter_map(|op| {
            if let Operator::Cm { a, .. } = op {
                Some(*a)
            } else {
                None
            }
        })
        .collect();

    assert!(cm_ops.len() >= 2, "expected at least 2 Cm operators, got {:?}", cm_ops);

    let last_cm = cm_ops.last().unwrap();
    assert!(
        (*last_cm - 1.0).abs() < 0.1,
        "CTM after nested Q should be restored to ~1.0, got {}",
        last_cm
    );
}

#[test]
fn test_prescan_forward_ctm_multiple_depths() {
    let mut cs = Vec::new();

    cs.extend_from_slice(b"q\n");
    cs.extend_from_slice(b"0.5 0 0 0.5 100 100 cm\n");

    for i in 0..13000u32 {
        let line = format!(
            "{}.0 {}.0 m {}.0 {}.0 l n\n",
            i % 500,
            (i * 7) % 500,
            (i * 3) % 500,
            (i * 11) % 500
        );
        cs.extend_from_slice(line.as_bytes());
    }
    assert!(cs.len() > 256 * 1024);

    cs.extend_from_slice(b"BT\n");
    cs.extend_from_slice(b"/F1 20 Tf\n");
    cs.extend_from_slice(b"(Depth1) Tj\n");
    cs.extend_from_slice(b"ET\n");

    cs.extend_from_slice(b"q\n");
    cs.extend_from_slice(b"2 0 0 2 0 0 cm\n");
    cs.extend_from_slice(b"BT\n");
    cs.extend_from_slice(b"/F1 20 Tf\n");
    cs.extend_from_slice(b"(Depth2) Tj\n");
    cs.extend_from_slice(b"ET\n");
    cs.extend_from_slice(b"Q\n");

    cs.extend_from_slice(b"Q\n");

    let mut ops = Vec::new();
    parse_and_execute_text_only(&cs, |op| {
        ops.push(op);
        Ok(())
    })
    .unwrap();

    let cm_ops: Vec<_> = ops
        .iter()
        .filter_map(|op| {
            if let Operator::Cm { a, .. } = op {
                Some(*a)
            } else {
                None
            }
        })
        .collect();

    assert!(
        cm_ops.len() >= 2,
        "expected at least 2 Cm operators for 2 BT blocks, got {:?}",
        cm_ops
    );

    assert!(
        (cm_ops[0] - 0.5).abs() < 0.05,
        "First BT should get outer 0.5x CTM, got {}",
        cm_ops[0]
    );

    assert!(
        (cm_ops[1] - 1.0).abs() < 0.1,
        "Second BT should get composed 0.5×2.0=1.0 CTM, got {}",
        cm_ops[1]
    );
}

#[test]
fn test_parse_recovers_from_garbage_bytes() {
    let mut stream = vec![0xFF, 0xFE, 0xFD];
    stream.extend_from_slice(b" BT (Hello) Tj ET");
    let ops = parse_content_stream(&stream).unwrap();
    assert!(ops.iter().any(|op| matches!(op, Operator::BeginText)));
    assert!(ops.iter().any(|op| matches!(op, Operator::Tj { .. })));
}

#[test]
fn test_parse_truncated_inline_image() {
    let stream = b"BI /W 2 /H 2 ID AAAA";
    let ops = parse_content_stream(stream).unwrap();
    let _ = ops;
}

#[test]
fn test_parse_unbalanced_bt_et() {
    let stream = b"ET";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    assert!(matches!(ops[0], Operator::EndText));
}

#[test]
fn test_parse_missing_operands() {
    let stream = b"Td";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::Td { tx, ty } => {
            assert_eq!(*tx, 0.0);
            assert_eq!(*ty, 0.0);
        }
        _ => panic!("Expected Td with default values"),
    }
}

#[test]
fn test_parse_stream_with_only_comments() {
    let stream = b"% This is a comment\n% Another comment\n";
    let ops = parse_content_stream(stream).unwrap();
    let _ = ops;
}

#[test]
fn test_parse_complete_page_stream() {
    let stream = b"q\n\
            1 0 0 1 72 720 cm\n\
            /GS0 gs\n\
            BT\n\
            /F1 12 Tf\n\
            0 0 Td\n\
            14 TL\n\
            (First line) Tj\n\
            T*\n\
            (Second line) Tj\n\
            ET\n\
            Q\n\
            0 0 612 792 re\n\
            S";
    let ops = parse_content_stream(stream).unwrap();
    assert!(ops.len() >= 10);

    assert!(matches!(ops[0], Operator::SaveState));
    assert!(matches!(ops[1], Operator::Cm { .. }));
    assert!(matches!(ops[2], Operator::SetExtGState { .. }));
    assert!(matches!(ops[3], Operator::BeginText));
    assert!(ops.iter().any(|op| matches!(op, Operator::TStar)));
    assert!(ops.iter().any(|op| matches!(op, Operator::EndText)));
    assert!(ops.iter().any(|op| matches!(op, Operator::RestoreState)));
    assert!(ops.iter().any(|op| matches!(op, Operator::Rectangle { .. })));
    assert!(ops.iter().any(|op| matches!(op, Operator::Stroke)));
}

#[test]
fn test_parse_mixed_text_and_graphics() {
    let stream = b"q\n\
            0 0 100 100 re W n\n\
            BT /F1 10 Tf 0 0 Td (Hello) Tj ET\n\
            1 0 0 rg\n\
            0 0 m 100 0 l 100 100 l h f\n\
            Q";
    let ops = parse_content_stream(stream).unwrap();
    assert!(ops.len() > 5);
    assert!(ops.iter().any(|op| matches!(op, Operator::BeginText)));
    assert!(ops.iter().any(|op| matches!(op, Operator::Tj { .. })));
    assert!(ops.iter().any(|op| matches!(op, Operator::MoveTo { .. })));
    assert!(ops.iter().any(|op| matches!(op, Operator::Fill)));
}

#[test]
fn test_parse_tj_with_hex_strings_in_array() {
    let stream = b"[<48656C6C6F> -50 <576F726C64>] TJ";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::TJ { array } => {
            assert_eq!(array.len(), 3);
            match &array[0] {
                TextElement::String(s) => assert_eq!(s, b"Hello"),
                _ => panic!("Expected string"),
            }
            assert!(matches!(array[1], TextElement::Offset(_)));
            match &array[2] {
                TextElement::String(s) => assert_eq!(s, b"World"),
                _ => panic!("Expected string"),
            }
        }
        _ => panic!("Expected TJ"),
    }
}

#[test]
fn test_parse_td_with_varied_whitespace() {
    let stream = b"100\t200\nTd";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        Operator::Td { tx, ty } => {
            assert_eq!(*tx, 100.0);
            assert_eq!(*ty, 200.0);
        }
        _ => panic!("Expected Td"),
    }
}

#[test]
fn test_parse_multiple_bt_et_blocks() {
    let stream = b"BT (A) Tj ET BT (B) Tj ET BT (C) Tj ET";
    let ops = parse_content_stream(stream).unwrap();
    assert_eq!(ops.len(), 9);
    let bt_count = ops.iter().filter(|op| matches!(op, Operator::BeginText)).count();
    let et_count = ops.iter().filter(|op| matches!(op, Operator::EndText)).count();
    assert_eq!(bt_count, 3);
    assert_eq!(et_count, 3);
}

#[test]
fn test_fast_parser_tf_operator() {
    let stream = b"BT /Helvetica 14.5 Tf ET";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert_eq!(ops.len(), 3);
    match &ops[1] {
        Operator::Tf { font, size } => {
            assert_eq!(font, "Helvetica");
            assert!((size - 14.5).abs() < 0.01);
        }
        _ => panic!("Expected Tf from fast parser"),
    }
}

#[test]
fn test_fast_parser_td_operator() {
    let stream = b"BT 72.5 -14.0 Td ET";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert!(ops.iter().any(|op| matches!(op, Operator::Td { tx, ty }
            if (*tx - 72.5).abs() < 0.01 && (*ty - (-14.0)).abs() < 0.01)));
}

#[test]
fn test_fast_parser_td_upper_operator() {
    let stream = b"BT 10 -12 TD ET";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert!(ops.iter().any(|op| matches!(op, Operator::TD { tx, ty }
            if (*tx - 10.0).abs() < 0.01 && (*ty - (-12.0)).abs() < 0.01)));
}

#[test]
fn test_fast_parser_tm_operator() {
    let stream = b"BT 1 0 0 1 72 700 Tm ET";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert!(ops.iter().any(|op| matches!(op, Operator::Tm { a, b, c, d, e, f }
            if *a == 1.0 && *b == 0.0 && *c == 0.0 && *d == 1.0 && *e == 72.0 && *f == 700.0)));
}

#[test]
fn test_fast_parser_tstar_operator() {
    let stream = b"BT T* ET";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert!(ops.iter().any(|op| matches!(op, Operator::TStar)));
}

#[test]
fn test_fast_parser_tj_with_hex_string() {
    let stream = b"BT <48656C6C6F> Tj ET";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert!(ops.iter().any(|op| {
        if let Operator::Tj { text } = op {
            text == b"Hello"
        } else {
            false
        }
    }));
}

#[test]
fn test_fast_parser_tj_array() {
    let stream = b"BT [(AB) -100 (CD)] TJ ET";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert!(
        ops.iter()
            .any(|op| matches!(op, Operator::TJ { array } if array.len() == 3))
    );
}

#[test]
fn test_fast_parser_quote_operator() {
    let stream = b"BT (Line2) ' ET";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert!(ops.iter().any(|op| matches!(op, Operator::Quote { .. })));
}

#[test]
fn test_fast_parser_double_quote_operator() {
    let stream = b"BT 1 2 (text) \" ET";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert!(ops.iter().any(|op| matches!(op, Operator::DoubleQuote { .. })));
}

#[test]
fn test_fast_parser_color_ops_inside_bt() {
    let stream = b"BT 1 0 0 rg 0 g ET";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert!(ops.iter().any(|op| matches!(op, Operator::SetFillRgb { .. })));
    assert!(ops.iter().any(|op| matches!(op, Operator::SetFillGray { .. })));
}

#[test]
fn test_fast_parser_gs_inside_bt() {
    let stream = b"BT /GS1 gs ET";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert!(
        ops.iter()
            .any(|op| matches!(op, Operator::SetExtGState { dict_name } if dict_name == "GS1"))
    );
}

#[test]
fn test_fast_parser_do_inside_bt() {
    let stream = b"BT /XObj1 Do ET";
    let ops = parse_content_stream_text_only(stream).unwrap();
    assert!(
        ops.iter()
            .any(|op| matches!(op, Operator::Do { name } if name == "XObj1"))
    );
}

#[test]
fn test_is_operator_start() {
    assert!(is_operator_start(b'B'));
    assert!(is_operator_start(b'a'));
    assert!(is_operator_start(b'\''));
    assert!(is_operator_start(b'"'));
    assert!(is_operator_start(b'*'));
    assert!(!is_operator_start(b'0'));
    assert!(!is_operator_start(b' '));
    assert!(!is_operator_start(b'('));
    assert!(!is_operator_start(b'/'));
}

#[test]
fn test_is_whitespace() {
    // NUL (0x00) is one of the six PDF white-space chars (ISO 32000-1:2008 §7.2, Table 1).
    // ~keep
    assert!(is_whitespace(0x00));
    assert!(is_whitespace(b' '));
    assert!(is_whitespace(b'\t'));
    assert!(is_whitespace(b'\r'));
    assert!(is_whitespace(b'\n'));
    assert!(is_whitespace(0x0C));
    assert!(!is_whitespace(b'A'));
    assert!(!is_whitespace(b'0'));
}

#[test]
fn test_is_whitespace_or_delimiter() {
    assert!(is_whitespace_or_delimiter(b' '));
    assert!(is_whitespace_or_delimiter(b'('));
    assert!(is_whitespace_or_delimiter(b')'));
    assert!(is_whitespace_or_delimiter(b'<'));
    assert!(is_whitespace_or_delimiter(b'>'));
    assert!(is_whitespace_or_delimiter(b'['));
    assert!(is_whitespace_or_delimiter(b']'));
    assert!(is_whitespace_or_delimiter(b'{'));
    assert!(is_whitespace_or_delimiter(b'}'));
    assert!(is_whitespace_or_delimiter(b'/'));
    assert!(is_whitespace_or_delimiter(b'%'));
    assert!(!is_whitespace_or_delimiter(b'A'));
    assert!(!is_whitespace_or_delimiter(b'0'));
}

#[test]
fn number_bytes_match_the_standard_float_parser() {
    let mut tokens: Vec<String> = [
        "",
        "-",
        "+",
        ".",
        "-.",
        "1.2.3",
        "--1",
        "1e5",
        "inf",
        "NaN",
        "0x1",
        "1,5",
        "12a",
        "-0",
        "+0.0",
        "5.",
        ".5",
        "16777216",
        "16777217",
        "33554433",
        "0.1",
        "0.0000000001",
        "0.00000000001",
        "3.4028235e38",
        "340282350000000000000000000000000000000",
        "1.00000000000000000000001",
        "00000000000000000000012.5",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    // A fixed linear congruential sequence: signs, lengths and point positions all vary. ~keep
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    for _ in 0..50_000 {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let digits = format!("{:020}", state);
        let length = 1 + (state >> 8) as usize % 14;
        let point = (state >> 16) as usize % (length + 1);
        let sign = ["", "-", "+"][(state >> 24) as usize % 3];
        let body = &digits[digits.len() - length..];
        tokens.push(format!("{sign}{}.{}", &body[..point], &body[point..]));
        tokens.push(format!("{sign}{body}"));
    }
    for token in &tokens {
        assert_eq!(
            parse_number_bytes(token.as_bytes()).map(f32::to_bits),
            token.parse::<f32>().ok().map(f32::to_bits),
            "{token:?}"
        );
    }
}

#[test]
fn parse_floats_binds_the_last_operands_and_rejects_invalid_utf8() {
    assert_eq!(parse_floats::<2>(b"  7 1\t2\n"), Some([1.0, 2.0]));
    assert_eq!(parse_floats::<2>(b"1"), None);
    assert_eq!(parse_floats::<1>(b"\xff 1"), None);
    assert_eq!(parse_floats::<1>("é 1".as_bytes()), Some([1.0]));
}

#[test]
fn test_parse_float_fast() {
    assert_eq!(parse_float_fast(b"123"), Some((123.0, 3)));
    assert_eq!(parse_float_fast(b"-45"), Some((-45.0, 3)));
    assert_eq!(parse_float_fast(b"+10"), Some((10.0, 3)));
    assert_eq!(parse_float_fast(b"0.5"), Some((0.5, 3)));
    assert_eq!(parse_float_fast(b".25"), Some((0.25, 3)));
    assert_eq!(parse_float_fast(b"-0.001"), Some((-0.001, 6)));
    assert_eq!(parse_float_fast(b"0"), Some((0.0, 1)));
    assert_eq!(parse_float_fast(b"abc"), None);
    assert_eq!(parse_float_fast(b""), None);
    assert_eq!(parse_float_fast(b"-"), None);
    assert_eq!(parse_float_fast(b"+"), None);
}

#[test]
fn test_parse_literal_string_fast_simple() {
    let data = b"(Hello)";
    let result = parse_literal_string_fast(data, 0);
    assert!(result.is_some());
    let (bytes, end) = result.unwrap();
    assert_eq!(bytes, b"Hello");
    assert_eq!(end, 7);
}

#[test]
fn test_parse_literal_string_fast_with_escapes() {
    let data = b"(Hello\\nWorld)";
    let result = parse_literal_string_fast(data, 0);
    assert!(result.is_some());
    let (bytes, _end) = result.unwrap();
    assert!(bytes.contains(&b'\n'));
}

#[test]
fn test_parse_literal_string_fast_nested_parens() {
    let data = b"(Hello (World))";
    let result = parse_literal_string_fast(data, 0);
    assert!(result.is_some());
    let (bytes, _) = result.unwrap();
    assert_eq!(bytes, b"Hello (World)");
}

#[test]
fn test_parse_literal_string_fast_octal_escape() {
    let data = b"(\\101)"; // \101 = 'A' in octal ~keep
    let result = parse_literal_string_fast(data, 0);
    assert!(result.is_some());
    let (bytes, _) = result.unwrap();
    assert_eq!(bytes, b"A");
}

#[test]
fn test_parse_literal_string_fast_all_escapes() {
    let data = b"(\\n\\r\\t\\b\\f\\\\\\(\\))";
    let result = parse_literal_string_fast(data, 0);
    assert!(result.is_some());
    let (bytes, _) = result.unwrap();
    assert_eq!(bytes, &[b'\n', b'\r', b'\t', 0x08, 0x0C, b'\\', b'(', b')']);
}

#[test]
fn test_parse_literal_string_fast_line_continuation_cr() {
    // Backslash-CR should be ignored (line continuation) ~keep
    let data = b"(AB\\\rCD)";
    let result = parse_literal_string_fast(data, 0);
    assert!(result.is_some());
    let (bytes, _) = result.unwrap();
    assert_eq!(bytes, b"ABCD");
}

#[test]
fn test_parse_literal_string_fast_line_continuation_lf() {
    // Backslash-LF should be ignored (line continuation) ~keep
    let data = b"(AB\\\nCD)";
    let result = parse_literal_string_fast(data, 0);
    assert!(result.is_some());
    let (bytes, _) = result.unwrap();
    assert_eq!(bytes, b"ABCD");
}

#[test]
fn test_parse_literal_string_fast_line_continuation_crlf() {
    // Backslash-CRLF should be ignored (line continuation) ~keep
    let data = b"(AB\\\r\nCD)";
    let result = parse_literal_string_fast(data, 0);
    assert!(result.is_some());
    let (bytes, _) = result.unwrap();
    assert_eq!(bytes, b"ABCD");
}

#[test]
fn test_parse_literal_string_fast_unterminated() {
    let data = b"(Hello";
    let result = parse_literal_string_fast(data, 0);
    assert!(result.is_none());
}

#[test]
fn test_parse_hex_string_fast_basic() {
    let data = b"<48656C6C6F>";
    let result = parse_hex_string_fast(data, 0);
    assert!(result.is_some());
    let (bytes, end) = result.unwrap();
    assert_eq!(bytes, b"Hello");
    assert_eq!(end, 12);
}

#[test]
fn test_parse_hex_string_fast_with_whitespace() {
    let data = b"<48 65 6C 6C 6F>";
    let result = parse_hex_string_fast(data, 0);
    assert!(result.is_some());
    let (bytes, _) = result.unwrap();
    assert_eq!(bytes, b"Hello");
}

#[test]
fn test_parse_hex_string_fast_odd_nibbles() {
    let data = b"<ABC>";
    let result = parse_hex_string_fast(data, 0);
    assert!(result.is_some());
    let (bytes, _) = result.unwrap();
    assert_eq!(bytes.len(), 2);
    assert_eq!(bytes[0], 0xAB);
    assert_eq!(bytes[1], 0xC0);
}

#[test]
fn test_parse_hex_string_fast_empty() {
    let data = b"<>";
    let result = parse_hex_string_fast(data, 0);
    assert!(result.is_some());
    let (bytes, _) = result.unwrap();
    assert!(bytes.is_empty());
}

#[test]
fn test_parse_hex_string_fast_unterminated() {
    let data = b"<4865";
    let result = parse_hex_string_fast(data, 0);
    assert!(result.is_none());
}

#[test]
fn test_hex_nibble() {
    assert_eq!(hex_nibble(b'0'), Some(0));
    assert_eq!(hex_nibble(b'9'), Some(9));
    assert_eq!(hex_nibble(b'a'), Some(10));
    assert_eq!(hex_nibble(b'f'), Some(15));
    assert_eq!(hex_nibble(b'A'), Some(10));
    assert_eq!(hex_nibble(b'F'), Some(15));
    assert_eq!(hex_nibble(b'G'), None);
    assert_eq!(hex_nibble(b' '), None);
}

#[test]
fn test_parse_name_fast() {
    let data = b"/Font1 12";
    let (name, end) = parse_name_fast(data, 0);
    assert_eq!(name, "Font1");
    assert_eq!(end, 6);
}

#[test]
fn test_parse_name_fast_empty() {
    let data = b"/ next";
    let (name, end) = parse_name_fast(data, 0);
    assert_eq!(name, "");
    assert_eq!(end, 1);
}

#[test]
fn test_parse_tj_array_fast_basic() {
    let data = b"[(AB) -100 (CD)]";
    let result = parse_tj_array_fast(data, 0);
    assert!(result.is_some());
    let (elements, end) = result.unwrap();
    assert_eq!(elements.len(), 3);
    assert_eq!(end, 16);
    assert!(matches!(&elements[0], TextElement::String(s) if s == b"AB"));
    assert!(matches!(elements[1], TextElement::Offset(f) if (f + 100.0).abs() < 0.01));
    assert!(matches!(&elements[2], TextElement::String(s) if s == b"CD"));
}

#[test]
fn test_parse_tj_array_fast_with_hex() {
    let data = b"[<4142> 50 <4344>]";
    let result = parse_tj_array_fast(data, 0);
    assert!(result.is_some());
    let (elements, _) = result.unwrap();
    assert_eq!(elements.len(), 3);
}

#[test]
fn test_parse_tj_array_fast_empty() {
    let data = b"[]";
    let result = parse_tj_array_fast(data, 0);
    assert!(result.is_some());
    let (elements, _) = result.unwrap();
    assert!(elements.is_empty());
}

#[test]
fn test_parse_tj_array_fast_unterminated() {
    let data = b"[(AB) -100";
    let result = parse_tj_array_fast(data, 0);
    assert!(result.is_none());
}

#[test]
fn test_parse_six_floats_valid() {
    let data = b"1 0 0 1 72 700";
    let result = parse_six_floats(data);
    assert!(result.is_some());
    let (a, b, c, d, e, f) = result.unwrap();
    assert_eq!(a, 1.0);
    assert_eq!(b, 0.0);
    assert_eq!(c, 0.0);
    assert_eq!(d, 1.0);
    assert_eq!(e, 72.0);
    assert_eq!(f, 700.0);
}

#[test]
fn test_parse_six_floats_too_few() {
    let data = b"1 0 0";
    let result = parse_six_floats(data);
    assert!(result.is_none());
}

#[test]
fn test_parse_six_floats_with_negatives() {
    let data = b"-1 0.5 0 -0.5 -72 700.5";
    let result = parse_six_floats(data);
    assert!(result.is_some());
    let (a, _b, _c, d, e, f) = result.unwrap();
    assert_eq!(a, -1.0);
    assert_eq!(d, -0.5);
    assert_eq!(e, -72.0);
    assert!((f - 700.5).abs() < 0.01);
}

#[test]
fn test_parse_six_floats_invalid() {
    let data = b"not numbers";
    let result = parse_six_floats(data);
    assert!(result.is_none());
}

#[test]
fn test_scan_to_et_basic() {
    let data = b"/F1 12 Tf (Hello) Tj ET";
    let result = scan_to_et(&mut StringEnds::new(data), 0);
    assert!(result.is_some());
    let remaining = result.unwrap();
    assert!(remaining.is_empty() || remaining[0] != b'E');
}

#[test]
fn test_scan_to_et_with_string_containing_et() {
    let data = b"(text ET here) Tj ET";
    let result = scan_to_et(&mut StringEnds::new(data), 0);
    assert!(result.is_some());
}

#[test]
fn test_scan_to_et_no_et() {
    let data = b"/F1 12 Tf (Hello) Tj";
    let result = scan_to_et(&mut StringEnds::new(data), 0);
    assert!(result.is_none());
}

#[test]
fn test_scan_to_et_in_hex_string() {
    let data = b"<4554> Tj ET";
    let result = scan_to_et(&mut StringEnds::new(data), 0);
    assert!(result.is_some());
}

#[test]
fn test_scan_graphics_region_finds_bt() {
    let data = b"100 200 m 300 400 l BT";
    let mut errors = 0usize;
    let result = scan_graphics_region(&mut StringEnds::new(data), data, &mut errors);
    assert!(matches!(result, ScanResult::FoundBT { .. }));
}

#[test]
fn test_scan_graphics_region_finds_bi() {
    let data = b"100 200 m BI";
    let mut errors = 0usize;
    let result = scan_graphics_region(&mut StringEnds::new(data), data, &mut errors);
    assert!(matches!(result, ScanResult::InlineImage { .. }));
}

#[test]
fn test_scan_graphics_region_end_of_data() {
    let data = b"100 200 300 ";
    let mut errors = 0usize;
    let result = scan_graphics_region(&mut StringEnds::new(data), data, &mut errors);
    assert!(matches!(result, ScanResult::EndOfData));
}

#[test]
fn test_scan_graphics_region_skips_path_ops() {
    let data = b"100 200 m 300 400 l h f BT";
    let mut errors = 0usize;
    let result = scan_graphics_region(&mut StringEnds::new(data), data, &mut errors);
    assert!(matches!(result, ScanResult::FoundBT { .. }));
}

#[test]
fn test_scan_graphics_region_unmatched_q() {
    let data = b"Q";
    let mut errors = 0usize;
    let result = scan_graphics_region(&mut StringEnds::new(data), data, &mut errors);
    assert!(matches!(
        result,
        ScanResult::SimpleOp {
            op: Operator::RestoreState,
            ..
        }
    ));
}

#[test]
fn test_scan_graphics_region_deferred_q_with_trigger() {
    let data = b"q 1 0 0 1 0 0 cm /Im1 Do";
    let mut errors = 0usize;
    let result = scan_graphics_region(&mut StringEnds::new(data), data, &mut errors);
    assert!(matches!(result, ScanResult::DeferredThenText { .. }));
}

#[test]
fn test_scan_graphics_region_cm_with_inline_floats() {
    let data = b"1 0 0 1 72 700 cm";
    let mut errors = 0usize;
    let result = scan_graphics_region(&mut StringEnds::new(data), data, &mut errors);
    match result {
        ScanResult::SimpleOp {
            op: Operator::Cm { a, b, c, d, e, f },
            ..
        } => {
            assert_eq!(a, 1.0);
            assert_eq!(b, 0.0);
            assert_eq!(c, 0.0);
            assert_eq!(d, 1.0);
            assert_eq!(e, 72.0);
            assert_eq!(f, 700.0);
        }
        _ => panic!(
            "Expected SimpleOp with Cm, got {:?}",
            match result {
                ScanResult::EndOfData => "EndOfData",
                ScanResult::FoundBT { .. } => "FoundBT",
                ScanResult::InlineImage { .. } => "InlineImage",
                ScanResult::NeedFullParse { .. } => "NeedFullParse",
                ScanResult::DeferredThenText { .. } => "DeferredThenText",
                ScanResult::SimpleOp { .. } => "SimpleOp (wrong variant)",
                ScanResult::TooManyErrors { .. } => "TooManyErrors",
            }
        ),
    }
}

#[test]
fn test_scan_graphics_region_skips_comments() {
    let data = b"% this is a comment\nBT";
    let mut errors = 0usize;
    let result = scan_graphics_region(&mut StringEnds::new(data), data, &mut errors);
    assert!(matches!(result, ScanResult::FoundBT { .. }));
}

#[test]
fn test_scan_graphics_region_skips_strings() {
    let data = b"(some string) BT";
    let mut errors = 0usize;
    let result = scan_graphics_region(&mut StringEnds::new(data), data, &mut errors);
    // After skipping the string, should eventually find BT
    // (or NeedFullParse since string is an operand to an unknown op) ~keep
    assert!(!matches!(result, ScanResult::TooManyErrors { .. }));
}

#[test]
fn test_scan_graphics_region_skips_hex_strings() {
    let data = b"<4142> BT";
    let mut errors = 0usize;
    let result = scan_graphics_region(&mut StringEnds::new(data), data, &mut errors);
    assert!(!matches!(result, ScanResult::TooManyErrors { .. }));
}

#[test]
fn test_scan_graphics_region_skips_arrays() {
    let data = b"[1 2 3] BT";
    let mut errors = 0usize;
    let result = scan_graphics_region(&mut StringEnds::new(data), data, &mut errors);
    assert!(!matches!(result, ScanResult::TooManyErrors { .. }));
}

#[test]
fn test_scan_graphics_region_skips_dicts() {
    let data = b"<< /K 1 >> BT";
    let mut errors = 0usize;
    let result = scan_graphics_region(&mut StringEnds::new(data), data, &mut errors);
    assert!(!matches!(result, ScanResult::TooManyErrors { .. }));
}

#[test]
fn test_scan_graphics_region_skips_names() {
    let data = b"/Name BT";
    let mut errors = 0usize;
    let result = scan_graphics_region(&mut StringEnds::new(data), data, &mut errors);
    assert!(!matches!(result, ScanResult::TooManyErrors { .. }));
}

#[test]
fn test_scan_graphics_region_keyword_operands() {
    let data = b"true false null BT";
    let mut errors = 0usize;
    let result = scan_graphics_region(&mut StringEnds::new(data), data, &mut errors);
    assert!(matches!(result, ScanResult::FoundBT { .. }));
}

#[test]
fn test_skip_literal_string_raw_basic() {
    let data = b"(Hello) rest";
    let result = skip_literal_string_raw(data, 0);
    assert_eq!(result, Some(7));
}

#[test]
fn test_skip_literal_string_raw_nested() {
    let data = b"(Hello (World)) rest";
    let result = skip_literal_string_raw(data, 0);
    assert_eq!(result, Some(15));
}

#[test]
fn test_skip_literal_string_raw_escaped() {
    let data = b"(Hello\\)World) rest";
    let result = skip_literal_string_raw(data, 0);
    assert_eq!(result, Some(14));
}

#[test]
fn test_skip_literal_string_raw_unterminated() {
    let data = b"(Hello";
    let result = skip_literal_string_raw(data, 0);
    assert!(result.is_none());
}

#[test]
fn test_skip_name_raw_basic() {
    let data = b"/FontName 12";
    let result = skip_name_raw(data, 0);
    assert_eq!(result, 9);
}

#[test]
fn test_skip_array_raw_basic() {
    let data = b"[1 2 3] rest";
    let result = skip_array_raw(data, 0);
    assert_eq!(result, Some(7));
}

#[test]
fn test_skip_array_raw_nested() {
    let data = b"[1 [2 3] 4]";
    let result = skip_array_raw(data, 0);
    assert_eq!(result, Some(data.len()));
}

#[test]
fn test_skip_array_raw_with_string() {
    let data = b"[(Hello) 1]";
    let result = skip_array_raw(data, 0);
    assert_eq!(result, Some(data.len()));
}

#[test]
fn test_skip_array_raw_with_dict() {
    let data = b"[<< /K 1 >>]";
    let result = skip_array_raw(data, 0);
    assert_eq!(result, Some(data.len()));
}

#[test]
fn test_skip_array_raw_with_hex_string() {
    let data = b"[<4142>] rest";
    let result = skip_array_raw(data, 0);
    assert_eq!(result, Some(8));
}

#[test]
fn test_skip_array_raw_unterminated() {
    let data = b"[1 2 3";
    let result = skip_array_raw(data, 0);
    assert!(result.is_none());
}

#[test]
fn test_dict_end_basic() {
    let data = b"<< /K 1 >>";
    assert_eq!(dict_end(data, 0), StringEnd::Closed(data.len()));
}

#[test]
fn test_dict_end_nested() {
    let data = b"<< /A << /B 1 >> >>";
    assert_eq!(dict_end(data, 0), StringEnd::Closed(data.len()));
}

#[test]
fn test_dict_end_with_string() {
    let data = b"<< /K (Hello) >>";
    assert_eq!(dict_end(data, 0), StringEnd::Closed(data.len()));
}

#[test]
fn test_dict_end_with_hex_string() {
    let data = b"<< /K <4142> >>";
    assert_eq!(dict_end(data, 0), StringEnd::Closed(data.len()));
}

#[test]
fn test_dict_end_unterminated() {
    let data = b"<< /K 1";
    assert_eq!(dict_end(data, 0), StringEnd::Unclosed);
}

#[test]
fn test_is_skippable_path_construction() {
    assert!(is_skippable_graphics_op_bytes(b"m"));
    assert!(is_skippable_graphics_op_bytes(b"l"));
    assert!(is_skippable_graphics_op_bytes(b"c"));
    assert!(is_skippable_graphics_op_bytes(b"v"));
    assert!(is_skippable_graphics_op_bytes(b"y"));
    assert!(is_skippable_graphics_op_bytes(b"h"));
    assert!(is_skippable_graphics_op_bytes(b"re"));
}

#[test]
fn test_is_skippable_path_painting() {
    assert!(is_skippable_graphics_op_bytes(b"S"));
    assert!(is_skippable_graphics_op_bytes(b"s"));
    assert!(is_skippable_graphics_op_bytes(b"f"));
    assert!(is_skippable_graphics_op_bytes(b"F"));
    assert!(is_skippable_graphics_op_bytes(b"f*"));
    assert!(is_skippable_graphics_op_bytes(b"B"));
    assert!(is_skippable_graphics_op_bytes(b"B*"));
    assert!(is_skippable_graphics_op_bytes(b"b"));
    assert!(is_skippable_graphics_op_bytes(b"b*"));
    assert!(is_skippable_graphics_op_bytes(b"n"));
}

#[test]
fn test_is_skippable_clipping() {
    assert!(is_skippable_graphics_op_bytes(b"W"));
    assert!(is_skippable_graphics_op_bytes(b"W*"));
}

#[test]
fn test_is_skippable_graphics_state() {
    assert!(is_skippable_graphics_op_bytes(b"w"));
    assert!(is_skippable_graphics_op_bytes(b"J"));
    assert!(is_skippable_graphics_op_bytes(b"j"));
    assert!(is_skippable_graphics_op_bytes(b"M"));
    assert!(is_skippable_graphics_op_bytes(b"d"));
    assert!(is_skippable_graphics_op_bytes(b"i"));
    assert!(is_skippable_graphics_op_bytes(b"ri"));
    assert!(is_skippable_graphics_op_bytes(b"sh"));
}

#[test]
fn test_is_skippable_color() {
    assert!(is_skippable_graphics_op_bytes(b"rg"));
    assert!(is_skippable_graphics_op_bytes(b"RG"));
    assert!(is_skippable_graphics_op_bytes(b"g"));
    assert!(is_skippable_graphics_op_bytes(b"G"));
    assert!(is_skippable_graphics_op_bytes(b"k"));
    assert!(is_skippable_graphics_op_bytes(b"K"));
    assert!(is_skippable_graphics_op_bytes(b"cs"));
    assert!(is_skippable_graphics_op_bytes(b"CS"));
    assert!(is_skippable_graphics_op_bytes(b"sc"));
    assert!(is_skippable_graphics_op_bytes(b"SC"));
    assert!(is_skippable_graphics_op_bytes(b"scn"));
    assert!(is_skippable_graphics_op_bytes(b"SCN"));
}

#[test]
fn test_is_not_skippable() {
    assert!(!is_skippable_graphics_op_bytes(b"BT"));
    assert!(!is_skippable_graphics_op_bytes(b"ET"));
    assert!(!is_skippable_graphics_op_bytes(b"Tj"));
    assert!(!is_skippable_graphics_op_bytes(b"TJ"));
    assert!(!is_skippable_graphics_op_bytes(b"Td"));
    assert!(!is_skippable_graphics_op_bytes(b"Tm"));
    assert!(!is_skippable_graphics_op_bytes(b"Tf"));
    assert!(!is_skippable_graphics_op_bytes(b"Do"));
    assert!(!is_skippable_graphics_op_bytes(b"cm"));
    assert!(!is_skippable_graphics_op_bytes(b"q"));
    assert!(!is_skippable_graphics_op_bytes(b"Q"));
    assert!(!is_skippable_graphics_op_bytes(b"gs"));
    assert!(!is_skippable_graphics_op_bytes(b"BI"));
}

#[test]
fn test_byte_class_whitespace_and_digits() {
    assert_eq!(BYTE_CLASS[b' ' as usize], SCAN_SKIP);
    assert_eq!(BYTE_CLASS[b'\t' as usize], SCAN_SKIP);
    assert_eq!(BYTE_CLASS[b'\n' as usize], SCAN_SKIP);
    assert_eq!(BYTE_CLASS[b'\r' as usize], SCAN_SKIP);
    assert_eq!(BYTE_CLASS[0x0C], SCAN_SKIP);
    assert_eq!(BYTE_CLASS[0x00], SCAN_SKIP);
    for d in b'0'..=b'9' {
        assert_eq!(BYTE_CLASS[d as usize], SCAN_SKIP, "digit {} should be SKIP", d as char);
    }
    assert_eq!(BYTE_CLASS[b'.' as usize], SCAN_SKIP);
    assert_eq!(BYTE_CLASS[b'+' as usize], SCAN_SKIP);
    assert_eq!(BYTE_CLASS[b'-' as usize], SCAN_SKIP);
}

#[test]
fn test_byte_class_alpha() {
    for c in b'A'..=b'Z' {
        assert_eq!(
            BYTE_CLASS[c as usize], SCAN_ALPHA,
            "uppercase {} should be ALPHA",
            c as char
        );
    }
    for c in b'a'..=b'z' {
        assert_eq!(
            BYTE_CLASS[c as usize], SCAN_ALPHA,
            "lowercase {} should be ALPHA",
            c as char
        );
    }
    assert_eq!(BYTE_CLASS[b'\'' as usize], SCAN_ALPHA);
    assert_eq!(BYTE_CLASS[b'"' as usize], SCAN_ALPHA);
    assert_eq!(BYTE_CLASS[b'*' as usize], SCAN_ALPHA);
}

#[test]
fn test_byte_class_delimiters() {
    assert_eq!(BYTE_CLASS[b'(' as usize], SCAN_PAREN);
    assert_eq!(BYTE_CLASS[b'<' as usize], SCAN_ANGLE);
    assert_eq!(BYTE_CLASS[b'[' as usize], SCAN_BRACKET);
    assert_eq!(BYTE_CLASS[b'/' as usize], SCAN_SLASH);
    assert_eq!(BYTE_CLASS[b'%' as usize], SCAN_PERCENT);
}

#[test]
fn test_find_ei_operator_basic() {
    let data = b"binary data \nEI ";
    let result = find_ei_operator(data);
    assert!(result.is_ok());
}

#[test]
fn test_find_ei_operator_at_end() {
    let data = b"data \nEI";
    let result = find_ei_operator(data);
    assert!(result.is_ok());
}

#[test]
fn test_find_ei_operator_not_found() {
    let data = b"binary data without end marker";
    let result = find_ei_operator(data);
    assert!(result.is_err());
}

#[test]
fn test_find_ei_operator_ei_without_whitespace_prefix() {
    let data = b"dataEI ";
    let result = find_ei_operator(data);
    assert!(result.is_err());
}

#[test]
fn test_text_only_operator_limit() {
    let count = super::MAX_OPERATORS + 500;
    let mut stream: Vec<u8> = Vec::new();
    stream.extend_from_slice(b"BT\n");
    for _ in 0..count {
        stream.extend_from_slice(b"T*\n");
    }
    stream.extend_from_slice(b"ET\n");
    let ops = parse_content_stream_text_only(&stream).unwrap();
    assert!(ops.len() <= super::MAX_OPERATORS + 1); // +1 for possible BT ~keep
}

#[test]
fn test_images_only_operator_limit() {
    let count = super::MAX_OPERATORS + 500;
    let stream: Vec<u8> = "q\n".repeat(count).into_bytes();
    let ops = parse_content_stream_images_only(&stream).unwrap();
    assert!(ops.len() <= super::MAX_OPERATORS);
}

#[test]
fn test_full_and_text_only_agree_on_text_operators() {
    let stream = b"BT /F1 12 Tf 72 700 Td (Test) Tj T* (Line2) Tj ET";
    let full = parse_content_stream(stream).unwrap();
    let text_only = parse_content_stream_text_only(stream).unwrap();
    assert_eq!(full.len(), text_only.len());
    for (f, t) in full.iter().zip(text_only.iter()) {
        assert_eq!(f, t);
    }
}

#[test]
fn test_full_parse_and_execute_agree() {
    let stream = b"BT /F1 12 Tf (Hello) Tj ET";
    let full = parse_content_stream(stream).unwrap();
    let mut exec_ops = Vec::new();
    parse_and_execute_text_only(stream, |op| {
        exec_ops.push(op);
        Ok(())
    })
    .unwrap();
    assert_eq!(full.len(), exec_ops.len());
}

#[test]
fn test_skip_operand_token_dict_with_strings() {
    assert_eq!(skip_operand_token(b"<< /Key (value) >> ").unwrap().0, b" ");
}

#[test]
fn test_skip_operand_token_nested_array() {
    assert_eq!(skip_operand_token(b"[1 [2 3] 4] ").unwrap().0, b" ");
}

#[test]
fn test_skip_operand_token_array_with_hex_string() {
    assert_eq!(skip_operand_token(b"[<4142> 1] ").unwrap().0, b" ");
}

#[test]
fn test_skip_operand_token_array_with_dict() {
    assert_eq!(skip_operand_token(b"[<< /K 1 >>] ").unwrap().0, b" ");
}

#[test]
fn test_skip_operand_token_dict_with_nested_dict() {
    assert_eq!(skip_operand_token(b"<< /A << /B 1 >> >> ").unwrap().0, b" ");
}

#[test]
fn test_skip_operand_token_dict_with_hex_string() {
    assert_eq!(skip_operand_token(b"<< /K <4142> >> ").unwrap().0, b" ");
}

#[test]
fn test_skip_operand_token_errors() {
    assert!(skip_operand_token(b"").is_err());
    assert!(skip_operand_token(b"@").is_err());
}

#[test]
fn test_prescan_forward_ctm_preserves_marked_content() {
    // Regression test: when prescan forward CTM builds regions starting at BT,
    // preceding BDC/BMC operators must be preserved so tagged PDF structure
    // (BDC ... BT ... ET ... EMC) is not broken. ~keep
    let mut cs = Vec::new();

    cs.extend_from_slice(b"q\n");
    cs.extend_from_slice(b"1.5 0 0 1.5 50 50 cm\n");

    for i in 0..13000u32 {
        let line = format!(
            "{}.0 {}.0 m {}.0 {}.0 l n\n",
            i % 500,
            (i * 7) % 500,
            (i * 3) % 500,
            (i * 11) % 500
        );
        cs.extend_from_slice(line.as_bytes());
    }
    assert!(cs.len() > 256 * 1024);

    cs.extend_from_slice(b"/Span << /MCID 0 >> BDC\n");
    cs.extend_from_slice(b"BT\n");
    cs.extend_from_slice(b"/F1 12 Tf\n");
    cs.extend_from_slice(b"(Hello tagged) Tj\n");
    cs.extend_from_slice(b"ET\n");
    cs.extend_from_slice(b"EMC\n");

    cs.extend_from_slice(b"Q\n");

    let mut ops = Vec::new();
    parse_and_execute_text_only(&cs, |op| {
        ops.push(op);
        Ok(())
    })
    .unwrap();

    let has_bdc = ops
        .iter()
        .any(|op| matches!(op, Operator::BeginMarkedContentDict { tag, .. } if tag == "Span"));
    assert!(
        has_bdc,
        "BeginMarkedContentDict(/Span) must be preserved; got ops: {:?}",
        ops.iter()
            .map(|op| format!("{:?}", std::mem::discriminant(op)))
            .collect::<Vec<_>>()
    );

    let has_emc = ops.iter().any(|op| matches!(op, Operator::EndMarkedContent));
    assert!(has_emc, "EndMarkedContent (EMC) must be preserved in tagged PDF output");
}

fn text_only_ops_debug(stream: &[u8]) -> Vec<String> {
    let mut ops = Vec::new();
    parse_and_execute_text_only(stream, |op| {
        ops.push(format!("{op:?}"));
        Ok(())
    })
    .unwrap();
    ops
}

fn large_stream_with_tail(tail: &[u8]) -> Vec<u8> {
    let mut cs = b"0 0 m 1 1 l S\n".repeat(20_000);
    cs.extend_from_slice(tail);
    assert!(cs.len() > 256 * 1024, "stream must exceed 256KB prescan threshold");
    cs
}

#[test]
fn wrapped_cm_before_bdc_parses_like_the_one_line_form() {
    let text = b"/P << /MCID 1 >> BDC\nBT /F1 12 Tf 1 0 0 1 100 700 Tm (beta) Tj ET\nEMC\n";
    let wrapped = large_stream_with_tail(&[b"1 0 0 1\n4 4.29 cm ".as_slice(), text].concat());
    let oneline = large_stream_with_tail(&[b"1 0 0 1 4 4.29 cm ".as_slice(), text].concat());

    let expected = text_only_ops_debug(&oneline);
    assert!(
        expected.iter().any(|op| op.contains("Cm") && op.contains("4.29")),
        "one-line control must apply the translation, got: {expected:?}"
    );
    assert_eq!(text_only_ops_debug(&wrapped), expected);
}

#[test]
fn wrapped_properties_dict_before_bdc_parses_like_the_one_line_form() {
    let tail = |sep: &[u8]| {
        let mut t = b"1 0 0 1 4 4.29 cm /P << /MCID 1".to_vec();
        t.extend_from_slice(sep);
        t.extend_from_slice(b">> BDC\nBT /F1 12 Tf 1 0 0 1 100 700 Tm (beta) Tj ET\nEMC\n");
        large_stream_with_tail(&t)
    };
    let expected = text_only_ops_debug(&tail(b" "));
    assert!(
        expected.iter().any(|op| op.contains("Tj")),
        "one-line control must keep the text, got: {expected:?}"
    );
    assert_eq!(text_only_ops_debug(&tail(b"\n")), expected);
}

fn do_names(stream: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    parse_and_execute_text_only(stream, |op| {
        if let Operator::Do { name } = op {
            names.push(name);
        }
        Ok(())
    })
    .unwrap();
    names
}

fn shown_strings(stream: &[u8]) -> Vec<Vec<u8>> {
    let mut shown = Vec::new();
    parse_and_execute_text_only(stream, |op| {
        match op {
            Operator::Tj { text } | Operator::Quote { text } => shown.push(text),
            Operator::TJ { array } => {
                for el in array {
                    if let TextElement::String(s) = el {
                        shown.push(s);
                    }
                }
            }
            _ => {}
        }
        Ok(())
    })
    .unwrap();
    shown
}

fn path_padding() -> Vec<u8> {
    let mut pad = Vec::new();
    for i in 0..14000u32 {
        pad.extend_from_slice(
            format!("{}.0 {}.0 m {}.0 {}.0 l n\n", i % 500, (i * 7) % 500, i % 97, i % 89).as_bytes(),
        );
    }
    assert!(pad.len() > 256 * 1024);
    pad
}

#[test]
fn do_name_survives_nul_and_comment_separators_in_a_large_stream() {
    let pad = path_padding();
    let seps: [(&str, &str); 7] = [
        ("space", " "),
        ("NUL", "\0"),
        ("two NUL", "\0\0"),
        ("form feed", "\x0c"),
        ("comment LF", " % c\n"),
        ("comment CR", " % c\r"),
        ("comment holding Do", " % /X Do\n"),
    ];
    for (label, sep) in seps {
        let tail = format!("q 1 0 0 1 4 4 cm /Fm0{sep}Do Q\n");
        let small = do_names(tail.as_bytes());
        let mut large_stream = pad.clone();
        large_stream.extend_from_slice(tail.as_bytes());
        let large = do_names(&large_stream);
        assert_eq!(small, ["Fm0"], "small stream, separator {label}");
        assert_eq!(large, ["Fm0"], "large stream, separator {label}");
    }
}

#[test]
fn do_name_before_a_comment_naming_another_xobject_is_the_real_operand() {
    let mut stream = path_padding();
    stream.extend_from_slice(b"q /Real % /Decoy\nDo Q\n");
    assert_eq!(do_names(&stream), ["Real"]);
}

#[test]
fn a_comment_in_a_skipped_array_does_not_end_it_early() {
    let cases: [(&str, &[u8]); 3] = [
        ("bracket in comment", b"[ (a) % ]\n (b) ] TJ"),
        ("paren in comment", b"[ (a) % (\n ] TJ"),
        ("dash array", b"[ 3 % ]\n 2 ] 0 d"),
    ];
    for (label, src) in cases {
        let end = src.iter().rposition(|&b| b == b']').unwrap() + 1;
        assert_eq!(skip_array_raw(src, 0), Some(end), "skip_array_raw, {label}");
        assert_eq!(
            skip_bracket_array_scan(&mut StringEnds::new(src), 0),
            StringEnd::Closed(end),
            "skip_bracket_array_scan, {label}"
        );
    }
}

#[test]
fn a_comment_in_a_text_array_keeps_the_shown_strings_in_a_large_stream() {
    let tails: [&[u8]; 3] = [
        b"BT /F1 12 Tf [ (alpha) % ]\n ] TJ ET\n",
        b"BT /F1 12 Tf [ (alpha) % (\n ] TJ ET\n",
        b"[ 3 % ]\n 2 ] 0 d BT /F1 12 Tf (alpha) Tj ET\n",
    ];
    let pad = path_padding();
    for tail in tails {
        let small = shown_strings(tail);
        assert_eq!(small, [b"alpha".to_vec()], "small stream");
        let mut large_stream = pad.clone();
        large_stream.extend_from_slice(tail);
        assert_eq!(shown_strings(&large_stream), small, "large stream");
    }
}

/// A large stream whose text all sits near its start is read from its text regions, which must not
/// lose what was set before or between them (ISO 32000-1 §9.3).
#[test]
fn a_large_stream_keeps_state_set_outside_its_text_regions() {
    for head in [
        &b"14 TL BT /F1 10 Tf (a) Tj T* (b) Tj ET\n"[..],
        b"50 Tz BT /F1 10 Tf (a) Tj ET\n",
        b"3 Tr BT /F1 10 Tf (a) Tj ET\n",
        b"1 0 0 rg BT /F1 10 Tf (a) Tj ET\n",
        b"/P << /MCID 0 >> BDC BT /F1 10 Tf (a) Tj ET EMC\n",
        b"q 5 Tc BT /F1 10 Tf (a) Tj ET Q BT /F1 10 Tf (b) Tj ET\n",
    ] {
        let ops = prescan_ops(&padded_prescan_stream(head, b""));
        assert_eq!(
            format!("{ops:?}"),
            format!("{:?}", prescan_ops(head)),
            "{}",
            String::from_utf8_lossy(head)
        );
    }
}

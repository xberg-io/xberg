use super::*;

fn from_object_parser(input: &[u8]) -> Operator {
    let mut operators = parse_content_stream(input).expect("the operator parses");
    assert_eq!(operators.len(), 1);
    operators.remove(0)
}

fn from_text_parser(input: &[u8]) -> Operator {
    let (rest, operator) = parse_text_operator_fast(input).expect("the operator parses");
    assert!(rest.is_empty());
    operator
}

#[test]
fn both_parsers_coerce_a_style_operand_the_same_way() {
    let cases: [(&[u8], Operator); 4] = [
        (b"-1 Tr", Operator::Tr { render: 0 }),
        (b"2.7 Tr", Operator::Tr { render: 2 }),
        (b"300 J", Operator::SetLineCap { cap_style: 255 }),
        (b"1.5 j", Operator::SetLineJoin { join_style: 1 }),
    ];
    for (input, expected) in cases {
        let name = String::from_utf8_lossy(input);
        assert_eq!(from_object_parser(input), expected, "object parser: {name}");
        assert_eq!(from_text_parser(input), expected, "text parser: {name}");
    }
}

/// What `parse_and_execute_text_only` reads inside `BT`/`ET`: the byte parser, else the object parser.
fn from_inside_text(input: &[u8]) -> Operator {
    let mut strings = StringEnds::new(input);
    let (rest, operator) = parse_inside_text_operator(&mut strings, input).expect("the operator parses");
    assert!(rest.is_empty());
    operator
}

fn name(value: &str) -> Object {
    Object::Name(value.to_string())
}

fn other(operator: &str, operands: Vec<Object>) -> Operator {
    Operator::Other {
        name: operator.to_string(),
        operands: Box::new(operands),
    }
}

#[test]
fn both_parsers_build_every_fixed_arity_operator_identically() {
    let cases: Vec<(&[u8], Operator)> = vec![
        (
            b"1 2 3 4 5 6 cm",
            Operator::Cm {
                a: 1.0,
                b: 2.0,
                c: 3.0,
                d: 4.0,
                e: 5.0,
                f: 6.0,
            },
        ),
        (
            b"cm",
            Operator::Cm {
                a: 1.0,
                b: 0.0,
                c: 0.0,
                d: 1.0,
                e: 0.0,
                f: 0.0,
            },
        ),
        (
            b"1 2 3 4 5 6 c",
            Operator::CurveTo {
                x1: 1.0,
                y1: 2.0,
                x2: 3.0,
                y2: 4.0,
                x3: 5.0,
                y3: 6.0,
            },
        ),
        (
            b"9 1 2 3 4 5 6 Tm",
            Operator::Tm {
                a: 1.0,
                b: 2.0,
                c: 3.0,
                d: 4.0,
                e: 5.0,
                f: 6.0,
            },
        ),
        (
            b"Tm",
            Operator::Tm {
                a: 1.0,
                b: 0.0,
                c: 0.0,
                d: 1.0,
                e: 0.0,
                f: 0.0,
            },
        ),
        (
            b"1 2 3 4 re",
            Operator::Rectangle {
                x: 1.0,
                y: 2.0,
                width: 3.0,
                height: 4.0,
            },
        ),
        (
            b"9 1 2 re",
            other("re", vec![Object::Integer(9), Object::Integer(1), Object::Integer(2)]),
        ),
        (
            b"9 1 2 /a 4 re",
            other(
                "re",
                vec![Object::Integer(1), Object::Integer(2), name("a"), Object::Integer(4)],
            ),
        ),
        (
            b"1 2 3 4 v",
            Operator::CurveToV {
                x2: 1.0,
                y2: 2.0,
                x3: 3.0,
                y3: 4.0,
            },
        ),
        (
            b"1 2 3 4 y",
            Operator::CurveToY {
                x1: 1.0,
                y1: 2.0,
                x3: 3.0,
                y3: 4.0,
            },
        ),
        (
            b"0.5 1 2 3 k",
            Operator::SetFillCmyk {
                c: 0.5,
                m: 1.0,
                y: 2.0,
                k: 3.0,
            },
        ),
        (
            b"0.5 1 2 3 K",
            Operator::SetStrokeCmyk {
                c: 0.5,
                m: 1.0,
                y: 2.0,
                k: 3.0,
            },
        ),
        (b"0.5 1 2 rg", Operator::SetFillRgb { r: 0.5, g: 1.0, b: 2.0 }),
        (b"0.5 1 2 RG", Operator::SetStrokeRgb { r: 0.5, g: 1.0, b: 2.0 }),
        (b"1 2 m", Operator::MoveTo { x: 1.0, y: 2.0 }),
        (b"1 2 l", Operator::LineTo { x: 1.0, y: 2.0 }),
        (b"1 2 Td", Operator::Td { tx: 1.0, ty: 2.0 }),
        (b"1 2 TD", Operator::TD { tx: 1.0, ty: 2.0 }),
        (
            b"/F1 9 Tf",
            Operator::Tf {
                font: "F1".to_string(),
                size: 9.0,
            },
        ),
        (
            b"Tf",
            Operator::Tf {
                font: String::new(),
                size: 12.0,
            },
        ),
        (
            b"[3 2] 1 d",
            Operator::SetDash {
                array: vec![3.0, 2.0],
                phase: 1.0,
            },
        ),
        (b"2 w", Operator::SetLineWidth { width: 2.0 }),
        (b"w", Operator::SetLineWidth { width: 1.0 }),
        (b"1 J", Operator::SetLineCap { cap_style: 1 }),
        (b"2 j", Operator::SetLineJoin { join_style: 2 }),
        (b"4 M", Operator::SetMiterLimit { limit: 4.0 }),
        (b"3 i", Operator::SetFlatness { tolerance: 3.0 }),
        (b"i", Operator::SetFlatness { tolerance: 1.0 }),
        (b"2 Tc", Operator::Tc { char_space: 2.0 }),
        (b"2 Tw", Operator::Tw { word_space: 2.0 }),
        (b"50 Tz", Operator::Tz { scale: 50.0 }),
        (b"Tz", Operator::Tz { scale: 100.0 }),
        (b"14 TL", Operator::TL { leading: 14.0 }),
        (b"3 Ts", Operator::Ts { rise: 3.0 }),
        (b"3 Tr", Operator::Tr { render: 3 }),
        (b"0.5 g", Operator::SetFillGray { gray: 0.5 }),
        (b"0.5 G", Operator::SetStrokeGray { gray: 0.5 }),
        (
            b"/G0 gs",
            Operator::SetExtGState {
                dict_name: "G0".to_string(),
            },
        ),
        (
            b"/Perceptual ri",
            Operator::SetRenderingIntent {
                intent: "Perceptual".to_string(),
            },
        ),
        (
            b"/DeviceRGB cs",
            Operator::SetFillColorSpace {
                name: "DeviceRGB".to_string(),
            },
        ),
        (
            b"CS",
            Operator::SetStrokeColorSpace {
                name: "DeviceGray".to_string(),
            },
        ),
        (
            b"/Sh0 sh",
            Operator::PaintShading {
                name: "Sh0".to_string(),
            },
        ),
        (
            b"/Span BMC",
            Operator::BeginMarkedContent {
                tag: "Span".to_string(),
            },
        ),
        (
            b"/Span /P0 BDC",
            Operator::BeginMarkedContentDict {
                tag: "Span".to_string(),
                properties: Box::new(name("P0")),
            },
        ),
        (b"q", Operator::SaveState),
        (b"Q", Operator::RestoreState),
        (b"BT", Operator::BeginText),
        (b"ET", Operator::EndText),
        (b"T*", Operator::TStar),
        (b"(ab) Tj", Operator::Tj { text: b"ab".to_vec() }),
        (b"(ab) '", Operator::Quote { text: b"ab".to_vec() }),
        (
            b"1 2 (ab) \"",
            Operator::DoubleQuote {
                word_space: 1.0,
                char_space: 2.0,
                text: b"ab".to_vec(),
            },
        ),
        (
            b"[(a) -2 (b)] TJ",
            Operator::TJ {
                array: vec![
                    TextElement::String(b"a".to_vec()),
                    TextElement::Offset(-2.0),
                    TextElement::String(b"b".to_vec()),
                ],
            },
        ),
        (
            b"/X /Im0 Do",
            Operator::Do {
                name: "Im0".to_string(),
            },
        ),
        (b"h", Operator::ClosePath),
        (b"S", Operator::Stroke),
        (b"s", Operator::CloseStroke),
        (b"f", Operator::Fill),
        (b"F", Operator::Fill),
        (b"f*", Operator::FillEvenOdd),
        (b"b", Operator::CloseFillStroke),
        (b"b*", Operator::CloseFillStrokeEvenOdd),
        (b"B", Operator::FillStroke),
        (b"B*", Operator::FillStrokeEvenOdd),
        (b"n", Operator::EndPath),
        (b"W", Operator::ClipNonZero),
        (b"W*", Operator::ClipEvenOdd),
        (b"EMC", Operator::EndMarkedContent),
        (b"/Tag MP", other("MP", vec![name("Tag")])),
        (b"/Tag /P0 DP", other("DP", vec![name("Tag"), name("P0")])),
    ];
    for (input, expected) in cases {
        let text = String::from_utf8_lossy(input);
        assert_eq!(from_object_parser(input), expected, "object parser: {text}");
        assert_eq!(from_inside_text(input), expected, "text parser: {text}");
    }
}

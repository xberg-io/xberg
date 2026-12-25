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

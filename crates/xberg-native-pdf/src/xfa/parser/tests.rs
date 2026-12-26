use super::*;

#[test]
fn test_xfa_field_type_from_name() {
    assert_eq!(XfaFieldType::from_xfa_name("textEdit"), XfaFieldType::Text);
    assert_eq!(XfaFieldType::from_xfa_name("numericEdit"), XfaFieldType::Numeric);
    assert_eq!(XfaFieldType::from_xfa_name("checkButton"), XfaFieldType::Checkbox);
    assert_eq!(XfaFieldType::from_xfa_name("choiceList"), XfaFieldType::DropDown);
    assert!(matches!(
        XfaFieldType::from_xfa_name("unknown"),
        XfaFieldType::Unknown(_)
    ));
}

#[test]
fn test_xfa_field_new() {
    let field = XfaField::new("firstName", "form.page1.firstName[0]");

    assert_eq!(field.name, "firstName");
    assert_eq!(field.binding, "form.page1.firstName[0]");
    assert_eq!(field.field_type, XfaFieldType::Text);
    assert!(field.value.is_none());
}

#[test]
fn test_xfa_page_default() {
    let page = XfaPage::default();

    assert!(page.name.is_empty());
    assert!(page.fields.is_empty());
    assert_eq!(page.width, 612.0);
    assert_eq!(page.height, 792.0);
}

#[test]
fn test_xfa_form_get_field() {
    let mut form = XfaForm::default();
    form.fields.push(XfaField::new("test", "binding"));

    assert!(form.get_field("test").is_some());
    assert!(form.get_field("nonexistent").is_none());
}

#[test]
fn test_xfa_form_get_field_by_binding() {
    let mut form = XfaForm::default();
    form.fields.push(XfaField::new("test", "root.test[0]"));

    assert!(form.get_field_by_binding("root.test[0]").is_some());
    assert!(form.get_field_by_binding("other").is_none());
}

#[test]
fn test_parser_dimension_parsing() {
    let parser = XfaParser::new();

    assert_eq!(parser.parse_dimension("72pt"), Some(72.0));
    assert_eq!(parser.parse_dimension("1in"), Some(72.0));
    assert_eq!(parser.parse_dimension("2.54cm"), Some(72.0));
    assert_eq!(parser.parse_dimension("25.4mm"), Some(72.0));
    assert_eq!(parser.parse_dimension("100"), Some(100.0));
}

#[test]
fn test_is_xfa_data() {
    assert!(is_xfa_data(
        b"<template xmlns=\"http://www.xfa.org/schema/xfa-template/2.8/\">"
    ));
    assert!(is_xfa_data(b"<xfa:datasets>"));
    assert!(is_xfa_data(b"<xdp:xdp xmlns:xdp=\"http://ns.adobe.com/xdp/\">"));
    assert!(!is_xfa_data(b"<html><body>Not XFA</body></html>"));
    assert!(!is_xfa_data(b"Random data"));
}

#[test]
fn test_parse_simple_template() {
    let template = r#"<?xml version="1.0"?>
<template xmlns="http://www.xfa.org/schema/xfa-template/3.0/">
    <subform name="form1">
        <field name="firstName" w="200pt" h="20pt">
            <ui>
                <textEdit/>
            </ui>
            <caption>
                <value><text>First Name</text></value>
            </caption>
        </field>
        <field name="lastName">
            <ui>
                <textEdit/>
            </ui>
        </field>
    </subform>
</template>"#;

    let mut parser = XfaParser::new();
    let form = parser.parse(template.as_bytes()).unwrap();

    assert_eq!(form.fields.len(), 2);
    assert_eq!(form.fields[0].name, "firstName");
    assert_eq!(form.fields[0].field_type, XfaFieldType::Text);
    assert_eq!(form.fields[0].width, Some(200.0));
    assert_eq!(form.fields[0].height, Some(20.0));
    assert_eq!(form.fields[1].name, "lastName");
}

/// A stray `</xfa:datasets>` literal appearing *before* the real
/// `<xfa:datasets` opening tag (e.g. injected text, a comment, or a
/// malformed prior packet) used to make `parse_xdp` slice
/// `xml[data_start..data_end + 15]` with `data_end < data_start`.
///
/// Before the fix: `XfaParser::parse` panics with
/// "slice index starts at 16 but ends at 15" instead of returning a
/// `Result`. After the fix, the closing-tag search is scoped to
/// `xml[data_start..]`, so it can never find a match before
/// `data_start` and the call returns `Ok` (with the datasets packet
/// parsed from the *real* tag pair).
#[test]
fn parse_does_not_panic_on_closing_tag_before_opening_tag() {
    let malformed = "</xfa:datasets>x<xfa:datasets>hello</xfa:datasets>";

    let mut parser = XfaParser::new();
    let result = parser.parse(malformed.as_bytes());

    assert!(result.is_ok(), "malformed XFA data must not panic: {result:?}");
}

/// Same defect, for the `<template>`/`</template>` pair: a stray
/// `</template>` literal before the real `<template>` tag must not
/// panic `parse_xdp`'s slicing.
#[test]
fn parse_does_not_panic_on_template_closing_tag_before_opening_tag() {
    let malformed = "<xfa:datasets/></template>x<template>hi</template>";

    let mut parser = XfaParser::new();
    let result = parser.parse(malformed.as_bytes());

    assert!(result.is_ok(), "malformed XFA data must not panic: {result:?}");
}

#[test]
fn test_parse_datasets() {
    let datasets = r#"<?xml version="1.0"?>
<xfa:datasets xmlns:xfa="http://www.xfa.org/schema/xfa-data/1.0/">
    <xfa:data>
        <form1>
            <firstName>John</firstName>
            <lastName>Doe</lastName>
        </form1>
    </xfa:data>
</xfa:datasets>"#;

    let mut parser = XfaParser::new();

    parser
        .form
        .fields
        .push(XfaField::new("firstName", "form1[0].firstName[0]"));
    parser
        .form
        .fields
        .push(XfaField::new("lastName", "form1[0].lastName[0]"));

    parser.parse_datasets(datasets).unwrap();
    parser.apply_dataset_values().unwrap();

    assert_eq!(parser.form.fields[0].value, Some("John".to_string()));
    assert_eq!(parser.form.fields[1].value, Some("Doe".to_string()));
}

#[test]
fn test_parse_field_with_options() {
    let template = r#"<?xml version="1.0"?>
<template>
    <subform name="form1">
        <field name="country">
            <ui>
                <choiceList/>
            </ui>
            <items>
                <text>United States</text>
                <text>Canada</text>
                <text>Mexico</text>
            </items>
        </field>
    </subform>
</template>"#;

    let mut parser = XfaParser::new();
    let form = parser.parse(template.as_bytes()).unwrap();

    assert_eq!(form.fields.len(), 1);
    assert_eq!(form.fields[0].name, "country");
    assert_eq!(form.fields[0].field_type, XfaFieldType::DropDown);
    assert_eq!(form.fields[0].options.len(), 3);
    assert_eq!(form.fields[0].options[0].text, "United States");
}

#[test]
fn test_parse_checkbox_field() {
    let template = r#"<?xml version="1.0"?>
<template>
    <subform name="form1">
        <field name="agree">
            <ui>
                <checkButton/>
            </ui>
            <caption>
                <value><text>I agree to the terms</text></value>
            </caption>
        </field>
    </subform>
</template>"#;

    let mut parser = XfaParser::new();
    let form = parser.parse(template.as_bytes()).unwrap();

    assert_eq!(form.fields.len(), 1);
    assert_eq!(form.fields[0].name, "agree");
    assert_eq!(form.fields[0].field_type, XfaFieldType::Checkbox);
}

fn datasets_nested(depth: usize) -> String {
    format!(
        "<xfa:datasets><xfa:data>{}x{}</xfa:data></xfa:datasets>",
        "<a>".repeat(depth),
        "</a>".repeat(depth)
    )
}

fn exceeded_limit(xml: &str) -> Option<&'static str> {
    match XfaParser::new().parse(xml.as_bytes()) {
        Err(Error::LimitExceeded { limit, .. }) => Some(limit),
        other => {
            assert!(other.is_ok(), "{other:?}");
            None
        }
    }
}

#[test]
fn nesting_is_read_up_to_the_depth_limit() {
    assert_eq!(exceeded_limit(&datasets_nested(256)), None);
    assert_eq!(exceeded_limit(&datasets_nested(257)), Some("xfa_depth"));

    let template = |depth| format!("<template>{}", "<subform>".repeat(depth));
    assert_eq!(exceeded_limit(&template(255)), None);
    assert_eq!(exceeded_limit(&template(256)), Some("xfa_depth"));
}

#[test]
fn field_and_value_counts_are_limited() {
    let fields = format!("<template>{}</template>", "<field/>".repeat(100_001));
    assert_eq!(exceeded_limit(&fields), Some("xfa_fields"));

    let values: String = (0..100_001).map(|i| format!("<v{i}>x</v{i}>")).collect();
    let datasets = format!("<xfa:datasets><xfa:data>{values}</xfa:data></xfa:datasets>");
    assert_eq!(exceeded_limit(&datasets), Some("xfa_fields"));
}

#[test]
fn repeated_ancestor_names_are_limited_by_binding_bytes() {
    let name = "n".repeat(64 * 1024);
    let template = format!(
        "<template><subform name=\"{name}\">{}</subform></template>",
        "<field name=\"f\"/>".repeat(300)
    );

    assert_eq!(exceeded_limit(&template), Some("xfa_binding_bytes"));
}

#[test]
fn a_self_closing_element_does_not_stay_open() {
    let template = r#"<template>
<subform name="outer">
    <subform name="a"/>
    <subform/>
    <field name="x"/>
    <subform><field name="y"/></subform>
    <field name="z"/>
</subform>
</template>"#;

    let form = XfaParser::new().parse(template.as_bytes()).unwrap();
    let bindings: Vec<&str> = form.fields.iter().map(|field| field.binding.as_str()).collect();

    assert_eq!(bindings, ["outer[0].x[0]", "outer[0].y[0]", "outer[0].z[0]"]);
}

#[test]
fn copied_dataset_values_are_limited_per_form() {
    let value = "v".repeat(64 * 1024);
    let xdp = |fields: usize, paged: bool| {
        let fields = "<field name=\"t\"/>".repeat(fields);
        let template = if paged {
            format!("<subform name=\"f\">{fields}</subform>")
        } else {
            fields
        };
        format!(
            "<xdp:xdp><template>{template}</template><xfa:datasets><xfa:data><f><t>{value}</t></f>\
             </xfa:data></xfa:datasets></xdp:xdp>"
        )
    };

    assert_eq!(exceeded_limit(&xdp(256, false)), None);
    assert_eq!(exceeded_limit(&xdp(257, false)), Some("xfa_value_bytes"));
    assert_eq!(exceeded_limit(&xdp(128, true)), None);
    assert_eq!(exceeded_limit(&xdp(129, true)), Some("xfa_value_bytes"));

    let packets = [
        (
            "template".to_string(),
            format!("<template>{}</template>", "<field name=\"t\"/>".repeat(300)).into_bytes(),
        ),
        (
            "datasets".to_string(),
            format!("<xfa:datasets><xfa:data><f><t>{value}</t></f></xfa:data></xfa:datasets>").into_bytes(),
        ),
    ];
    let result = XfaParser::new().parse_packets(&packets);
    assert!(
        matches!(
            result,
            Err(Error::LimitExceeded {
                limit: "xfa_value_bytes",
                ..
            })
        ),
        "{result:?}"
    );
}

#[test]
fn a_reused_parser_starts_each_parse_empty() {
    let open = |depth| {
        format!(
            "<template>{}<field name=\"old\"/>",
            "<subform name=\"a\">".repeat(depth)
        )
    };
    let valid = "<template><subform><field name=\"x\"/></subform></template>";
    let packets = [("template".to_string(), valid.as_bytes().to_vec())];
    let mut parser = XfaParser::new();

    for truncated in [open(254), open(256)] {
        for use_packets in [false, true] {
            let first = parser.parse(truncated.as_bytes());
            assert_eq!(first.is_err(), truncated == open(256), "{first:?}");

            let form = if use_packets {
                parser.parse_packets(&packets)
            } else {
                parser.parse(valid.as_bytes())
            }
            .unwrap();
            let bindings: Vec<&str> = form.fields.iter().map(|field| field.binding.as_str()).collect();

            assert_eq!(bindings, ["x[0]"]);
        }
    }
}

#[test]
fn a_value_matched_by_name_is_the_first_in_document_order() {
    let xdp = r#"<xdp:xdp><template><field name="total"/></template><xfa:datasets><xfa:data>
<f><b><total>first</total></b><a><total>second</total></a></f>
</xfa:data></xfa:datasets></xdp:xdp>"#;

    let form = XfaParser::new().parse(xdp.as_bytes()).unwrap();

    assert_eq!(form.fields[0].value.as_deref(), Some("first"));
}

#[test]
fn test_xfa_option() {
    let option = XfaOption {
        text: "Display Text".to_string(),
        value: "actual_value".to_string(),
    };

    assert_eq!(option.text, "Display Text");
    assert_eq!(option.value, "actual_value");
}

use super::parse_chart_text;

fn chart_text(body: &str) -> Option<String> {
    let xml = format!(
        r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart>{body}</c:chart></c:chartSpace>"#
    );
    parse_chart_text(xml.as_bytes()).expect("valid chart XML")
}

fn cache(values: &[&str], kind: &str) -> String {
    let points = values
        .iter()
        .enumerate()
        .map(|(index, value)| format!(r#"<c:pt idx="{index}"><c:v>{value}</c:v></c:pt>"#))
        .collect::<String>();
    format!("<c:{kind}>{points}</c:{kind}>")
}

#[test]
fn should_round_numeric_chart_cache_to_office_precision_gh2298() {
    let cache = cache(
        &[
            "1.1000000000000001",
            "42",
            "118.99999999999999",
            "0.30000000000000004",
            "-1.1000000000000001",
        ],
        "numCache",
    );
    assert_eq!(
        chart_text(&format!("<c:ser><c:val><c:numRef>{cache}</c:numRef></c:val></c:ser>")),
        Some("1.1, 42, 119, 0.3, -1.1".to_string())
    );
}

#[test]
fn should_preserve_numeric_looking_category_and_series_labels_gh2298() {
    let categories = cache(&["1.1000000000000001", "00042"], "numCache");
    let series = cache(&["118.99999999999999"], "strCache");
    let values = cache(&["0.30000000000000004"], "strCache");
    assert_eq!(
        chart_text(&format!(
            "<c:ser><c:cat><c:numRef>{categories}</c:numRef></c:cat><c:tx><c:strRef>{series}</c:strRef></c:tx><c:val><c:strRef>{values}</c:strRef></c:val></c:ser>"
        )),
        Some("1.1000000000000001, 00042, 118.99999999999999, 0.30000000000000004".to_string())
    );
}

#[test]
fn should_round_numeric_chart_literals_at_the_significant_digit_boundary_gh2298() {
    let values = cache(
        &["123456789012345.6", "999999999999999.9", "0.00012345678901234567"],
        "numLit",
    );
    assert_eq!(
        chart_text(&format!("<c:ser><c:yVal>{values}</c:yVal></c:ser>")),
        Some("123456789012346, 1000000000000000, 0.000123456789012346".to_string())
    );
}

#[test]
fn should_keep_unrepresentable_and_nonnumeric_chart_values_gh2298() {
    let values = cache(
        &["1.7976931348623157E308", "NaN", "INF", "-INF", "#N/A", "not-a-number"],
        "numCache",
    );
    assert_eq!(
        chart_text(&format!("<c:val><c:numRef>{values}</c:numRef></c:val>")),
        Some("1.7976931348623157E308, NaN, INF, -INF, #N/A, not-a-number".to_string())
    );
}

#[test]
fn should_ignore_empty_chart_values_without_inventing_text_gh2298() {
    let values = cache(&["", "  "], "numCache");
    assert_eq!(
        chart_text(&format!("<c:val><c:numRef>{values}</c:numRef></c:val>")),
        None
    );
}

fn sparse_cache(points: &[(&str, &str)], point_count: &str, kind: &str) -> String {
    let points = points
        .iter()
        .map(|(index, value)| format!(r#"<c:pt idx="{index}"><c:v>{value}</c:v></c:pt>"#))
        .collect::<String>();
    format!(r#"<c:{kind}><c:ptCount val="{point_count}"/>{points}</c:{kind}>"#)
}

fn sales_series(categories: &str, values: &str) -> String {
    let series = cache(&["S24"], "strCache");
    format!(
        "<c:ser><c:tx><c:strRef>{series}</c:strRef></c:tx><c:cat><c:strRef>{categories}</c:strRef></c:cat><c:val><c:numRef>{values}</c:numRef></c:val></c:ser>"
    )
}

#[test]
fn should_keep_a_blank_middle_value_in_its_category_slot() {
    let categories = cache(&["North", "South", "East"], "strCache");
    let values = sparse_cache(&[("0", "1234.5"), ("2", "0.075")], "3", "numCache");
    assert_eq!(
        chart_text(&sales_series(&categories, &values)),
        Some("S24, North, South, East, 1234.5, , 0.075".to_string())
    );
}

#[test]
fn should_keep_a_blank_first_value_in_its_category_slot() {
    let categories = cache(&["North", "South", "East"], "strCache");
    let values = sparse_cache(&[("1", "1234.5"), ("2", "0.075")], "3", "numCache");
    assert_eq!(
        chart_text(&sales_series(&categories, &values)),
        Some("S24, North, South, East, , 1234.5, 0.075".to_string())
    );
}

#[test]
fn should_keep_a_blank_category_name_in_its_slot() {
    let categories = sparse_cache(&[("0", "North"), ("2", "East")], "3", "strCache");
    let values = cache(&["1234.5", "0.5", "0.075"], "numCache");
    assert_eq!(
        chart_text(&sales_series(&categories, &values)),
        Some("S24, North, , East, 1234.5, 0.5, 0.075".to_string())
    );
}

#[test]
fn should_keep_a_blank_value_at_the_end() {
    let values = sparse_cache(&[("0", "1234.5"), ("1", "0.5"), ("2", "")], "3", "numCache");
    assert_eq!(
        chart_text(&format!("<c:ser><c:val><c:numRef>{values}</c:numRef></c:val></c:ser>")),
        Some("1234.5, 0.5, ".to_string())
    );
}

#[test]
fn should_leave_charts_without_blank_points_unchanged() {
    let categories = cache(&["North", "South", "East"], "strCache");
    let values = cache(&["1234.5", "0.5", "0.075"], "numCache");
    assert_eq!(
        chart_text(&sales_series(&categories, &values)),
        Some("S24, North, South, East, 1234.5, 0.5, 0.075".to_string())
    );
}

#[test]
fn should_ignore_a_point_index_that_is_out_of_range() {
    for xml in [
        r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart><c:val><c:numRef><c:numCache><c:ptCount val="1"/><c:pt idx="18446744073709551615"><c:v>1</c:v></c:pt></c:numCache></c:numRef></c:val></c:chart></c:chartSpace>"#,
        r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart><c:val><c:numRef><c:numCache><c:ptCount val="1"/><c:pt idx="-1"><c:v>1</c:v></c:pt></c:numCache></c:numRef></c:val></c:chart></c:chartSpace>"#,
    ] {
        assert_eq!(
            super::parse_chart_text(xml.as_bytes()).expect("valid chart XML"),
            Some("1".to_string()),
            "{xml}"
        );
    }
}

#[test]
fn should_limit_the_blank_points_added_to_one_chart() {
    let first = r#"<c:numCache><c:pt idx="999"><c:v>1</c:v></c:pt></c:numCache>"#;
    let second = r#"<c:numCache><c:pt idx="999"><c:v>2</c:v></c:pt></c:numCache>"#;
    let text = chart_text(&format!(
        "<c:ser><c:val><c:numRef>{first}</c:numRef></c:val><c:yVal><c:numRef>{second}</c:numRef></c:yVal></c:ser>"
    ))
    .expect("text");
    assert_eq!(text.split(", ").count(), 1_001);
    assert!(text.ends_with("1, 2"), "{text}");
}

#[test]
fn should_keep_a_blank_category_name_at_the_end() {
    let categories = sparse_cache(&[("0", "North"), ("1", "South")], "3", "strCache");
    let values = cache(&["1", "2", "3"], "numCache");
    assert_eq!(
        chart_text(&sales_series(&categories, &values)),
        Some("S24, North, South, , 1, 2, 3".to_string())
    );
}

#[test]
fn should_keep_a_blank_x_value_at_the_end_of_a_scatter_series() {
    let x = sparse_cache(&[("0", "1"), ("1", "2")], "3", "numCache");
    let y = cache(&["4", "5", "6"], "numCache");
    let series =
        format!("<c:ser><c:xVal><c:numRef>{x}</c:numRef></c:xVal><c:yVal><c:numRef>{y}</c:numRef></c:yVal></c:ser>");
    assert_eq!(
        chart_text(&format!("<c:scatterChart>{series}</c:scatterChart>")),
        Some("1, 2, , 4, 5, 6".to_string())
    );
}

#[test]
fn should_keep_a_blank_y_value_at_the_end_of_a_bubble_series() {
    let x = cache(&["1", "2", "3"], "numCache");
    let y = sparse_cache(&[("0", "4"), ("1", "5")], "3", "numCache");
    let size = cache(&["7", "8", "9"], "numCache");
    let series = format!(
        "<c:ser><c:xVal><c:numRef>{x}</c:numRef></c:xVal><c:yVal><c:numRef>{y}</c:numRef></c:yVal><c:bubbleSize><c:numRef>{size}</c:numRef></c:bubbleSize></c:ser>"
    );
    assert_eq!(
        chart_text(&format!("<c:bubbleChart>{series}</c:bubbleChart>")),
        Some("1, 2, 3, 4, 5, , 7, 8, 9".to_string())
    );
}

#[test]
fn should_add_nothing_for_a_huge_point_count() {
    for count in ["1002", "18446744073709551615", "99999999999999999999", "-1"] {
        let values = sparse_cache(&[("0", "1")], count, "numCache");
        assert_eq!(
            chart_text(&format!("<c:ser><c:val><c:numRef>{values}</c:numRef></c:val></c:ser>")),
            Some("1".to_string()),
            "{count}"
        );
    }
}

#[test]
fn should_put_points_in_point_number_order() {
    let values = sparse_cache(&[("2", "30"), ("0", "10"), ("1", "20")], "3", "numCache");
    assert_eq!(
        chart_text(&format!("<c:ser><c:val><c:numRef>{values}</c:numRef></c:val></c:ser>")),
        Some("10, 20, 30".to_string())
    );
}

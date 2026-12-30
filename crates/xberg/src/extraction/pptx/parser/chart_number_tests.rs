use super::parse_chart_text;

fn chart_text(body: &str) -> Option<String> {
    chart_text_and_flag(body).0
}

fn chart_text_and_flag(body: &str) -> (Option<String>, bool) {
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
    for (xml, expected) in [
        (
            r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart><c:val><c:numRef><c:numCache><c:ptCount val="1"/><c:pt idx="4294967295"><c:v>1</c:v></c:pt></c:numCache></c:numRef></c:val></c:chart></c:chartSpace>"#,
            "(remaining entries unpositioned), 1",
        ),
        (
            r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart><c:val><c:numRef><c:numCache><c:ptCount val="1"/><c:pt idx="-1"><c:v>1</c:v></c:pt></c:numCache></c:numRef></c:val></c:chart></c:chartSpace>"#,
            "1",
        ),
    ] {
        assert_eq!(
            super::parse_chart_text(xml.as_bytes()).expect("valid chart XML").0,
            Some(expected.to_string()),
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
    assert_eq!(text.split(", ").count(), 1_002);
    assert!(text.ends_with("1, (remaining entries unpositioned), 2"), "{text}");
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
fn should_mark_a_point_count_too_large_to_fill() {
    for (count, expected) in [
        ("1002", "1"),
        ("18446744073709551615", "1"),
        ("99999999999999999999", "1"),
        ("-1", "1"),
    ] {
        let values = sparse_cache(&[("0", "1")], count, "numCache");
        assert_eq!(
            chart_text(&format!("<c:ser><c:val><c:numRef>{values}</c:numRef></c:val></c:ser>")),
            Some(expected.to_string()),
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

#[test]
fn should_keep_the_slots_of_a_wholly_blank_category_series() {
    let categories = sparse_cache(&[], "3", "strCache");
    let values = cache(&["1", "2", "3"], "numCache");
    assert_eq!(
        chart_text(&sales_series(&categories, &values)),
        Some("S24, , , , 1, 2, 3".to_string())
    );
}

#[test]
fn should_keep_the_slots_of_a_wholly_blank_first_series() {
    let blank = sparse_cache(&[("0", ""), ("1", "")], "2", "numCache");
    let values = cache(&["1", "2"], "numCache");
    assert_eq!(
        chart_text(&format!(
            "<c:ser><c:val><c:numRef>{blank}</c:numRef></c:val></c:ser><c:ser><c:val><c:numRef>{values}</c:numRef></c:val></c:ser>"
        )),
        Some(", , 1, 2".to_string())
    );
}

#[test]
fn should_add_nothing_for_a_chart_of_blank_points_only() {
    let blank = sparse_cache(&[], "3", "numCache");
    assert_eq!(
        chart_text(&format!("<c:ser><c:val><c:numRef>{blank}</c:numRef></c:val></c:ser>")),
        None
    );
}

#[test]
fn should_keep_the_last_of_repeated_point_numbers_in_one_slot() {
    let categories = cache(&["North", "South"], "strCache");
    let values = sparse_cache(&[("0", "10"), ("0", "11"), ("1", "20")], "2", "numCache");
    assert_eq!(
        chart_text(&sales_series(&categories, &values)),
        Some("S24, North, South, 11, 20".to_string())
    );
}

#[test]
fn should_read_a_series_with_an_unnumbered_blank_point_in_file_order() {
    let values = r#"<c:numCache><c:ptCount val="3"/><c:pt idx="2"><c:v>5</c:v></c:pt><c:pt><c:v/></c:pt><c:pt idx="0"><c:v>7</c:v></c:pt></c:numCache>"#;
    assert_eq!(
        chart_text(&format!("<c:ser><c:val><c:numRef>{values}</c:numRef></c:val></c:ser>")),
        Some("5, 7".to_string())
    );
}

/// Labels taken from cells, of which the second is empty.
#[test]
fn should_keep_the_place_of_a_blank_data_label_from_cells() {
    let values = cache(&["10", "20", "30"], "numCache");
    let labels = r#"<c:extLst><c:ext><c15:datalabelsRange xmlns:c15="http://schemas.microsoft.com/office/drawing/2012/chart"><c15:f>Sheet1!$C$2:$C$4</c15:f><c15:dlblRangeCache><c:ptCount val="3"/><c:pt idx="0"><c:v>North</c:v></c:pt><c:pt idx="2"><c:v>East</c:v></c:pt></c15:dlblRangeCache></c15:datalabelsRange></c:ext></c:extLst>"#;
    assert_eq!(
        chart_text(&format!(
            "<c:ser><c:val><c:numRef>{values}</c:numRef></c:val>{labels}</c:ser>"
        )),
        Some("10, 20, 30, North, , East".to_string())
    );
}

#[test]
fn should_read_points_and_values_of_the_chosen_alternate_content() {
    let alternate = |choice: &str, fallback: &str| {
        format!(
            r#"<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice Requires="c15">{choice}</mc:Choice><mc:Fallback>{fallback}</mc:Fallback></mc:AlternateContent>"#
        )
    };
    let first = alternate(r#"<c:pt idx="0"><c:v>10</c:v></c:pt>"#, "");
    let third = alternate("", "<c:v>30</c:v>");
    assert_eq!(
        chart_text(&format!(
            r#"<c:numCache><c:ptCount val="3"/>{first}<c:pt idx="2">{third}</c:pt></c:numCache>"#
        )),
        Some("10, , 30".to_string())
    );
}

#[test]
fn should_read_the_value_after_an_empty_one_in_a_point() {
    assert_eq!(
        chart_text(r#"<c:numCache><c:pt idx="0"><c:v/><c:v>42</c:v></c:pt></c:numCache>"#),
        Some("42".to_string())
    );
}

fn spare_rows(point_count: &str, series: usize) -> String {
    let categories = sparse_cache(
        &[("0", "North"), ("1", "South"), ("2", "East")],
        point_count,
        "strCache",
    );
    let values = sparse_cache(&[("0", "1"), ("1", "2"), ("2", "3")], point_count, "numCache");
    sales_series(&categories, &values).repeat(series)
}

#[test]
fn should_not_mark_spare_rows_that_nothing_follows() {
    for (point_count, series) in [("600", 1), ("300", 2)] {
        let (text, unpositioned) = chart_text_and_flag(&spare_rows(point_count, series));
        let text = text.expect("text");
        assert!(!text.contains("unpositioned"), "{point_count} x {series}: {text}");
        assert!(!unpositioned, "{point_count} x {series}");
    }
}

#[test]
fn should_mark_spare_rows_that_an_entry_follows() {
    let (text, unpositioned) = chart_text_and_flag(&spare_rows("600", 2));
    let text = text.expect("text");
    assert!(unpositioned);
    assert_eq!(text.matches("(remaining entries unpositioned)").count(), 1, "{text}");
    assert!(text.contains("(remaining entries unpositioned), S24, North"), "{text}");
}

#[test]
fn should_keep_the_text_of_a_repeated_point_number_over_a_blank_repeat() {
    let values = sparse_cache(&[("0", "10"), ("0", ""), ("1", "20")], "2", "numCache");
    assert_eq!(
        chart_text(&format!("<c:ser><c:val><c:numRef>{values}</c:numRef></c:val></c:ser>")),
        Some("10, 20".to_string())
    );
}

#[test]
fn should_keep_a_label_that_reads_like_the_unpositioned_mark() {
    let label = "(remaining entries unpositioned)";
    assert_eq!(chart_text(&cache(&[label], "strCache")), Some(label.to_string()));
}

fn points_without_count(points: &[(&str, &str)], kind: &str) -> String {
    let points = points
        .iter()
        .map(|(index, value)| format!(r#"<c:pt idx="{index}"><c:v>{value}</c:v></c:pt>"#))
        .collect::<String>();
    format!("<c:{kind}>{points}</c:{kind}>")
}

#[test]
fn should_keep_explicit_blank_points_at_the_end_without_a_point_count() {
    let values = points_without_count(&[("0", "1"), ("1", "2"), ("2", "3")], "numCache");
    for (labels, expected) in [
        (vec![("0", "North"), ("1", "")], "S24, North, , 1, 2, 3"),
        (vec![("0", "North"), ("1", ""), ("2", "")], "S24, North, , , 1, 2, 3"),
        (vec![("0", ""), ("1", ""), ("2", "")], "S24, , , , 1, 2, 3"),
    ] {
        let categories = points_without_count(&labels, "strCache");
        assert_eq!(
            chart_text_and_flag(&sales_series(&categories, &values)),
            (Some(expected.to_string()), false)
        );
    }
}

#[test]
fn should_limit_explicit_blank_points_without_a_point_count() {
    let far = points_without_count(&[("0", "North"), ("4294967295", "")], "strCache");
    assert_eq!(chart_text_and_flag(&far), (Some("North".to_string()), false));
    let (text, unpositioned) = chart_text_and_flag(&sales_series(&far, &cache(&["1"], "numCache")));
    assert_eq!(text.as_deref(), Some("S24, North, (remaining entries unpositioned), 1"));
    assert!(unpositioned);
    let blank = points_without_count(&[("0", ""), ("1", "")], "strCache");
    assert_eq!(chart_text_and_flag(&blank), (None, false));
}

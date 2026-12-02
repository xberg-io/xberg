//! Render a cell value the way a spreadsheet viewer shows it.
//!
//! Only the number formats a saved workbook commonly carries are rendered: the
//! `General` format keeps the raw value, and an unsupported format falls back to
//! it rather than printing a guess.

use calamine::{Data, ExcelDateTime};

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Render a cell value with its saved number format.
pub(super) fn display_cell(value: &Data, format_code: Option<&str>, show_zeros: bool) -> String {
    let code = format_code.filter(|code| !code.is_empty() && !code.eq_ignore_ascii_case("General"));
    match value {
        Data::Float(number) => {
            if !show_zeros && *number == 0.0 {
                return String::new();
            }
            code.and_then(|code| format_number(*number, code))
                .unwrap_or_else(|| super::format_cell_to_string(value))
        }
        Data::Int(number) => {
            if !show_zeros && *number == 0 {
                return String::new();
            }
            code.and_then(|code| format_number(*number as f64, code))
                .unwrap_or_else(|| super::format_cell_to_string(value))
        }
        Data::DateTime(value) => code
            .and_then(|code| format_datetime(value, code))
            .unwrap_or_else(|| super::format_cell_to_string(&Data::DateTime(*value))),
        _ => super::format_cell_to_string(value),
    }
}

#[derive(Default)]
struct Section {
    condition: Option<String>,
    text: String,
}

fn split_sections(code: &str) -> Vec<Section> {
    let mut sections = vec![Section::default()];
    let mut chars = code.chars().peekable();
    while let Some(symbol) = chars.next() {
        let section = sections.last_mut().expect("at least one section");
        match symbol {
            '\\' => {
                section.text.push(symbol);
                if let Some(next) = chars.next() {
                    section.text.push(next);
                }
            }
            '"' => {
                section.text.push(symbol);
                for next in chars.by_ref() {
                    section.text.push(next);
                    if next == '"' {
                        break;
                    }
                }
            }
            '[' => {
                let mut bracket = String::new();
                for next in chars.by_ref() {
                    if next == ']' {
                        break;
                    }
                    bracket.push(next);
                }
                if bracket.starts_with(['<', '>', '=']) {
                    section.condition = Some(bracket);
                }
            }
            ';' => sections.push(Section::default()),
            _ => section.text.push(symbol),
        }
    }
    sections
}

fn condition_admits(condition: &str, value: f64) -> bool {
    let operator_len = condition
        .find(|c: char| !matches!(c, '<' | '>' | '='))
        .unwrap_or(condition.len());
    let (operator, operand) = condition.split_at(operator_len);
    let Ok(operand) = operand.trim().parse::<f64>() else {
        return false;
    };
    match operator {
        "<" => value < operand,
        "<=" => value <= operand,
        ">" => value > operand,
        ">=" => value >= operand,
        "=" => value == operand,
        "<>" => value != operand,
        _ => false,
    }
}

fn select_section(sections: &[Section], value: f64) -> &Section {
    if sections.iter().any(|section| section.condition.is_some()) {
        return sections
            .iter()
            .find(|section| section.condition.as_deref().is_none_or(|c| condition_admits(c, value)))
            .unwrap_or(&sections[sections.len() - 1]);
    }
    match sections.len() {
        0 | 1 => &sections[0],
        2 => {
            if value < 0.0 {
                &sections[1]
            } else {
                &sections[0]
            }
        }
        _ => {
            if value > 0.0 {
                &sections[0]
            } else if value < 0.0 {
                &sections[1]
            } else {
                &sections[2]
            }
        }
    }
}

/// Raw section characters as `(symbol, quoted)` pairs, with quoted/escaped text
/// kept as one literal unit.
fn section_chars(text: &str) -> Vec<(char, bool)> {
    let mut result = Vec::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(symbol) = chars.next() {
        match symbol {
            '\\' => {
                if let Some(next) = chars.next() {
                    result.push((next, true));
                }
            }
            '?' if chars.peek() == Some(&'/') => {
                result.push((symbol, false));
            }
            '_' | '*' => {
                chars.next();
            }
            '"' => {
                for next in chars.by_ref() {
                    if next == '"' {
                        break;
                    }
                    result.push((next, true));
                }
            }
            _ => result.push((symbol, false)),
        }
    }
    result
}

fn percent_count(chars: &[(char, bool)]) -> u32 {
    chars
        .iter()
        .filter(|(symbol, quoted)| !quoted && *symbol == '%')
        .count() as u32
}

fn render_literal(chars: &[(char, bool)]) -> String {
    chars.iter().map(|(symbol, _)| *symbol).collect()
}

fn format_number(value: f64, code: &str) -> Option<String> {
    if looks_like_date_code(code) {
        return None;
    }
    let sections = split_sections(code);
    let section = select_section(&sections, value);
    let chars = section_chars(&section.text);
    let percent = percent_count(&chars);
    let scaled = value.abs() * 100f64.powi(percent as i32);
    render_number_section(scaled, value < 0.0, &chars)
}

/// A date/time format needs the value's date components, not its number placeholders.
fn looks_like_date_code(code: &str) -> bool {
    let mut quoted = false;
    let mut bracketed = false;
    let mut escaped = false;
    for symbol in code.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match symbol {
            '\\' => escaped = true,
            '"' => quoted = !quoted,
            '[' => bracketed = true,
            ']' => bracketed = false,
            _ if !quoted && !bracketed => {
                if matches!(symbol.to_ascii_lowercase(), 'y' | 'd' | 'h' | 's') {
                    return true;
                }
            }
            _ => {}
        }
    }
    code.to_ascii_uppercase().contains("AM/PM")
}

fn render_number_section(value: f64, negative: bool, chars: &[(char, bool)]) -> Option<String> {
    let Some(first) = chars
        .iter()
        .position(|(symbol, quoted)| !quoted && matches!(symbol, '0' | '#' | '?'))
    else {
        if chars.iter().any(|(symbol, _)| *symbol == '@') {
            return None;
        }
        return Some(render_literal(chars));
    };
    let last = chars
        .iter()
        .rposition(|(symbol, quoted)| !quoted && matches!(symbol, '0' | '#' | '?'))?;
    let prefix = render_literal(&chars[..first]);
    let suffix = render_literal(&chars[last + 1..]);
    let pattern: String = chars[first..=last]
        .iter()
        .filter(|(_, quoted)| !quoted)
        .map(|(symbol, _)| *symbol)
        .collect();
    if pattern.contains(['E', '/']) {
        return None;
    }

    let (mut integer, fraction) = pattern.split_once('.').map_or((pattern.as_str(), ""), |(a, b)| (a, b));
    let mut grouping = integer.contains(',');
    let mut scale = 0u32;
    while integer.ends_with(',') {
        scale += 1;
        integer = &integer[..integer.len() - 1];
    }
    if integer.is_empty() {
        return None;
    }
    let integer_placeholders: usize = integer.chars().filter(|c| matches!(c, '0' | '#' | '?')).count();
    let integer_zeros = integer.chars().filter(|c| *c == '0').count();
    let decimals = fraction.chars().filter(|c| matches!(c, '0' | '#' | '?')).count();
    let optional_decimals = fraction.chars().all(|c| matches!(c, '#' | '?'));
    if integer_placeholders == 0 {
        return None;
    }
    grouping &= integer.contains(',');

    let scaled = value / 1000f64.powi(scale as i32);
    let formatted = format!("{scaled:.decimals$}");
    let (integer_text, decimal_text) = formatted.split_once('.').unwrap_or((formatted.as_str(), ""));
    let mut integer_text = integer_text.to_string();
    while integer_text.len() < integer_zeros {
        integer_text.insert(0, '0');
    }
    if grouping {
        integer_text = group_thousands(&integer_text);
    }
    let mut decimal_text = decimal_text.to_string();
    if optional_decimals {
        while decimal_text.ends_with('0') {
            decimal_text.pop();
        }
    }
    let mut number = integer_text;
    if !decimal_text.is_empty() {
        number.push('.');
        number.push_str(&decimal_text);
    }

    let parentheses = prefix.contains('(') || suffix.contains(')');
    let explicit_sign = prefix.contains('-') || prefix.contains('+');
    let mut result = String::with_capacity(prefix.len() + number.len() + suffix.len() + 1);
    result.push_str(&prefix);
    if negative && !explicit_sign && !parentheses {
        result.push('-');
    }
    result.push_str(&number);
    result.push_str(&suffix);
    Some(result)
}

fn group_thousands(digits: &str) -> String {
    let mut result = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            result.push(',');
        }
        result.push(digit);
    }
    result
}

#[derive(Clone, Copy)]
enum DateToken {
    Year(usize),
    Month(usize),
    Day(usize),
    Hour(usize),
    Minute(usize),
    Second(usize),
    Meridiem,
    Literal(char),
}

fn date_tokens(code: &str) -> Option<Vec<DateToken>> {
    let mut tokens = Vec::new();
    let mut chars = code.chars().peekable();
    while let Some(symbol) = chars.next() {
        match symbol {
            '\\' => tokens.push(DateToken::Literal(chars.next()?)),
            '_' | '*' => {
                chars.next();
            }
            '"' => {
                while let Some(next) = chars.next() {
                    if next == '"' {
                        break;
                    }
                    tokens.push(DateToken::Literal(next));
                }
            }
            '[' => {
                for next in chars.by_ref() {
                    if next == ']' {
                        break;
                    }
                }
            }
            'A' if code.to_ascii_uppercase().contains("AM/PM") => {
                while chars
                    .peek()
                    .is_some_and(|next| next.is_ascii_alphabetic() || *next == '/')
                {
                    chars.next();
                }
                tokens.push(DateToken::Meridiem);
            }
            symbol if symbol.is_ascii_alphabetic() => {
                let mut width = 1;
                while chars.peek().is_some_and(|next| next.eq_ignore_ascii_case(&symbol)) {
                    chars.next();
                    width += 1;
                }
                tokens.push(match symbol.to_ascii_lowercase() {
                    'y' => DateToken::Year(width),
                    'm' => DateToken::Month(width),
                    'd' => DateToken::Day(width),
                    'h' => DateToken::Hour(width),
                    's' => DateToken::Second(width),
                    _ => return None,
                });
            }
            other => tokens.push(DateToken::Literal(other)),
        }
    }
    resolve_minutes(&mut tokens);
    Some(tokens)
}

fn resolve_minutes(tokens: &mut [DateToken]) {
    for index in 0..tokens.len() {
        if let DateToken::Month(width) = tokens[index] {
            let after_hour = index > 0 && matches!(tokens[index - 1], DateToken::Hour(_));
            let before_second = matches!(tokens.get(index + 1), Some(DateToken::Second(_)));
            if width <= 2 && (after_hour || before_second) {
                tokens[index] = DateToken::Minute(width);
            }
        }
    }
}

fn format_datetime(value: &ExcelDateTime, code: &str) -> Option<String> {
    if value.is_duration() {
        return None;
    }
    let tokens = date_tokens(code)?;
    if !tokens.iter().any(|token| {
        matches!(
            token,
            DateToken::Year(_)
                | DateToken::Month(_)
                | DateToken::Day(_)
                | DateToken::Hour(_)
                | DateToken::Minute(_)
                | DateToken::Second(_)
        )
    }) {
        return None;
    }
    let (year, month, day, hour, minute, second, _) = value.to_ymd_hms_milli();
    let meridiem = tokens.iter().any(|token| matches!(token, DateToken::Meridiem));
    let mut result = String::with_capacity(code.len() + 8);
    for token in tokens {
        match token {
            DateToken::Year(width) if width <= 2 => result.push_str(&format!("{:02}", year % 100)),
            DateToken::Year(_) => result.push_str(&format!("{year:04}")),
            DateToken::Month(width) if width >= 4 => result.push_str(MONTHS[(month - 1) as usize]),
            DateToken::Month(3) => result.push_str(&MONTHS[(month - 1) as usize][..3]),
            DateToken::Month(width) if width == 1 => result.push_str(&month.to_string()),
            DateToken::Month(_) => result.push_str(&format!("{month:02}")),
            DateToken::Day(width) if width == 1 => result.push_str(&day.to_string()),
            DateToken::Day(_) => result.push_str(&format!("{day:02}")),
            DateToken::Hour(width) => {
                let shown = if meridiem {
                    let hour = hour % 12;
                    if hour == 0 { 12 } else { hour }
                } else {
                    hour
                };
                if width == 1 {
                    result.push_str(&shown.to_string());
                } else {
                    result.push_str(&format!("{shown:02}"));
                }
            }
            DateToken::Minute(width) if width == 1 => result.push_str(&minute.to_string()),
            DateToken::Minute(_) => result.push_str(&format!("{minute:02}")),
            DateToken::Second(width) if width == 1 => result.push_str(&second.to_string()),
            DateToken::Second(_) => result.push_str(&format!("{second:02}")),
            DateToken::Meridiem => result.push_str(if hour < 12 { "AM" } else { "PM" }),
            DateToken::Literal(symbol) => result.push(symbol),
        }
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use calamine::ExcelDateTimeType;

    #[test]
    fn should_apply_grouping_and_fixed_decimals() {
        assert_eq!(format_number(1234.5, "#,##0.00"), Some("1,234.50".to_string()));
    }

    #[test]
    fn should_apply_percentage_formats() {
        assert_eq!(format_number(0.125, "0.0%"), Some("12.5%".to_string()));
    }

    #[test]
    fn should_pad_leading_zeros() {
        assert_eq!(format_number(7.0, "0000"), Some("0007".to_string()));
    }

    #[test]
    fn should_render_literal_zero_section() {
        assert_eq!(format_number(0.0, "0;-0;\"-\""), Some("-".to_string()));
    }

    #[test]
    fn should_hide_values_with_empty_sections() {
        assert_eq!(format_number(12.5, ";;;"), Some(String::new()));
    }

    #[test]
    fn should_add_a_sign_for_a_negative_value() {
        assert_eq!(format_number(-1234.5, "#,##0.00"), Some("-1,234.50".to_string()));
        assert_eq!(
            format_number(-1234.5, "#,##0.00;(#,##0.00)"),
            Some("(1,234.50)".to_string())
        );
    }

    #[test]
    fn should_show_a_saved_date_with_its_format() {
        let date = ExcelDateTime::new(45292.0, ExcelDateTimeType::DateTime, false);
        assert_eq!(format_datetime(&date, "dd/mm/yyyy"), Some("01/01/2024".to_string()));
    }

    #[test]
    fn should_keep_raw_values_for_general_format() {
        assert_eq!(display_cell(&Data::Float(12.5), Some("General"), true), "12.5");
    }

    #[test]
    fn should_hide_zero_when_the_sheet_hides_zeros() {
        assert_eq!(display_cell(&Data::Float(0.0), Some("0"), false), "");
    }

    #[test]
    fn should_keep_a_numeric_value_raw_for_a_text_format() {
        assert_eq!(format_number(7.0, "@"), None);
    }
}

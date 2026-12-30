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

const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// Render a cell value with its saved number format.
pub(super) fn display_cell(value: &Data, format_code: Option<&str>, show_zeros: bool) -> String {
    let code = format_code.filter(|code| {
        !code.is_empty() && !code.eq_ignore_ascii_case("General") && code.chars().nth(MAX_FORMAT_CODE_LEN).is_none()
    });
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
        Data::String(text) => display_text(text, code),
        _ => super::format_cell_to_string(value),
    }
}

/// Render a text cell with the format's text (fourth) section.
///
/// Excel shows text unchanged when the format has no fourth section. An empty
/// fourth section hides the text, and `@` in it stands for the cell's text.
fn display_text(text: &str, code: Option<&str>) -> String {
    let Some(code) = code else {
        return text.to_owned();
    };
    let sections = split_sections(code);
    let Some(section) = sections.get(3) else {
        return text.to_owned();
    };
    let chars = section_chars(&section.text);
    if chars.is_empty() {
        return String::new();
    }
    let mut result = String::with_capacity(text.len());
    for (symbol, quoted) in chars {
        if !quoted && symbol == '@' {
            result.push_str(text);
        } else {
            result.push(symbol);
        }
    }
    result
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
                } else if let Some(symbol) = currency_symbol(&bracket) {
                    // `[$€-407]` names the currency symbol and its locale. Keep the symbol
                    // as escaped literal text; the locale suffix is not displayed.
                    for symbol in symbol.chars() {
                        section.text.push('\\');
                        section.text.push(symbol);
                    }
                }
            }
            ';' => sections.push(Section::default()),
            _ => section.text.push(symbol),
        }
    }
    sections
}

/// The symbol of a `[$<symbol>-<locale>]` currency token, or `None` for any other bracket.
///
/// Excel writes `[$$-409]`, `[$€-407]` or `[$USD-409]`; the trailing locale id is not
/// part of the displayed text. A token without a symbol (`[$-409]`) adds nothing.
fn currency_symbol(bracket: &str) -> Option<&str> {
    let rest = bracket.strip_prefix('$')?;
    let symbol = match rest.split_once('-') {
        Some((symbol, _locale)) => symbol,
        None => rest,
    };
    (!symbol.is_empty()).then_some(symbol)
}

fn parse_condition(condition: &str) -> Option<(&str, f64)> {
    let operator_len = condition
        .find(|c: char| !matches!(c, '<' | '>' | '='))
        .unwrap_or(condition.len());
    let (operator, operand) = condition.split_at(operator_len);
    Some((operator, operand.trim().parse().ok()?))
}

fn condition_admits(condition: &str, value: f64) -> bool {
    let Some((operator, operand)) = parse_condition(condition) else {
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

/// Whether Excel shows a negative number in this section without its minus: the section is meant for
/// negative numbers only, so its own text has to show the sign.
fn hides_minus(sections: &[Section], index: usize) -> bool {
    let condition = |index: usize| sections[index].condition.as_deref().and_then(parse_condition);
    match condition(index) {
        Some((operator, operand)) => match operator {
            "<" => operand <= 0.0,
            "<=" | "=" => operand < 0.0,
            _ => false,
        },
        // The second section is the one for negative numbers, unless the first one leaves it more.
        None if index == 1 && sections.len() == 2 => {
            condition(0).is_none_or(|(operator, operand)| !matches!(operator, "=" | "<>") && operand <= 0.0)
        }
        None => index == 1,
    }
}

/// The index of the section `value` displays with, or of the last one if none is for `value`.
fn select_section(conditions: &[Option<&str>], value: f64) -> usize {
    matching_section(conditions, value).unwrap_or(conditions.len().saturating_sub(1))
}

/// The index of the section for `value`, from the condition of each section. Excel fills the cell with
/// `#` if there is none.
pub(super) fn matching_section(conditions: &[Option<&str>], value: f64) -> Option<usize> {
    if conditions.iter().any(Option::is_some) {
        return conditions
            .iter()
            .enumerate()
            .position(|(index, condition)| match (condition, index) {
                (Some(condition), _) => condition_admits(condition, value),
                // Without a condition of its own, the first section is for positive numbers and the
                // second of three for negative ones.
                (None, 0) => value > 0.0,
                (None, 1) if conditions.len() > 2 => value < 0.0,
                (None, _) => true,
            });
    }
    Some(match conditions.len() {
        0 | 1 => 0,
        2 => {
            if value < 0.0 {
                1
            } else {
                0
            }
        }
        _ => {
            if value > 0.0 {
                0
            } else if value < 0.0 {
                1
            } else {
                2
            }
        }
    })
}

fn section_conditions(sections: &[Section]) -> Vec<Option<&str>> {
    sections.iter().map(|section| section.condition.as_deref()).collect()
}

/// Whether this format character stands for a digit.
fn is_place(entry: &(char, bool)) -> bool {
    matches!(entry, ('0' | '#' | '?', false))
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
                // The space keeps two groups of digits apart: `#_)?/4` has a whole number.
                if result.last().is_some_and(is_place) && matches!(chars.peek(), Some('0' | '#' | '?')) {
                    result.push((' ', true));
                }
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
    let sections = split_sections(code);
    let index = select_section(&section_conditions(&sections), value);
    // Only the section the value displays with decides whether the format needs date
    // components; a date-looking section that is not selected is not used.
    if looks_like_date_code(&sections[index].text) {
        return None;
    }
    let chars = section_chars(&sections[index].text);
    let negative = value < 0.0 && !hides_minus(&sections, index);
    render_number_section(value.abs(), negative, &chars)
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
        if chars.iter().any(|(symbol, quoted)| !quoted && *symbol == '@') {
            return None;
        }
        if let Some(start) = general_word(chars).filter(|_| value.is_finite()) {
            // Excel leaves the number unscaled here, `General%` shows 5 as `5%`.
            let number = super::format_cell_to_string(&Data::Float(value));
            return Some(join_signed(
                &render_literal(&chars[..start]),
                &number,
                &render_literal(&chars[start + GENERAL_WORD.len()..]),
                negative,
            ));
        }
        let text = render_literal(chars);
        return Some(if negative && !text.is_empty() {
            format!("-{text}")
        } else {
            text
        });
    };
    if let Some(slash) = fixed_fraction_slash(chars) {
        let value = value * 100f64.powi(percent_count(chars) as i32);
        return render_fraction(value, negative, chars, slash);
    }
    if first > 0 && chars[first - 1] == ('.', false) {
        // Excel reads `.00` as `#.00`.
        let mut chars = chars.to_vec();
        chars.insert(first - 1, ('#', false));
        return render_number_section(value, negative, &chars);
    }
    let last = chars
        .iter()
        .rposition(|(symbol, quoted)| !quoted && matches!(symbol, '0' | '#' | '?'))?;
    let prefix = render_literal(&chars[..first]);
    let (scale, suffix) = suffix_and_scale(chars, last + 1);
    let pattern: String = chars[first..=last]
        .iter()
        .filter(|(_, quoted)| !quoted)
        .map(|(symbol, _)| *symbol)
        .collect();
    if pattern.contains(['E', 'e', '/']) {
        return None;
    }

    let (integer, fraction) = pattern.split_once('.').map_or((pattern.as_str(), ""), |(a, b)| (a, b));
    let grouping = integer.contains(',');
    if integer.is_empty() {
        return None;
    }
    let integer_placeholders: usize = integer.chars().filter(|c| matches!(c, '0' | '#' | '?')).count();
    let integer_zeros = integer.chars().filter(|c| *c == '0').count();
    let (decimals, required_decimals) = fractional_placeholders(fraction);
    if integer_placeholders == 0 {
        return None;
    }

    let shift = 2 * i64::from(percent_count(chars)) - 3 * i64::from(scale);
    let (integer_digits, mut decimal_text) = round_to_decimals(value, shift, decimals)?;
    let mut integer_digits = integer_digits;
    while integer_digits.len() < integer_zeros {
        integer_digits.insert(0, '0');
    }
    if integer_zeros == 0 && integer_digits.chars().all(|digit| digit == '0') {
        // An integer part of only `#`/`?` shows no digit for a zero value.
        integer_digits.clear();
    }
    let integer_layout = integer_layout(&chars[first..=last]);
    let integer_text = render_integer(&integer_digits, &integer_layout, grouping);
    while decimal_text.len() > required_decimals && decimal_text.ends_with('0') {
        decimal_text.pop();
    }
    let mut number = integer_text;
    if pattern.contains('.') {
        // Excel keeps the point when no digit follows it, `0.##` shows 5 as `5.`.
        number.push('.');
        number.push_str(&decimal_text);
    }

    Some(join_signed(&prefix, &number, &suffix, negative))
}

/// Put a number between its literals. Excel writes the minus in front of both, and none for a number
/// that shows as zero.
fn join_signed(prefix: &str, number: &str, suffix: &str, negative: bool) -> String {
    let minus = if negative && number.contains(|digit: char| matches!(digit, '1'..='9')) {
        "-"
    } else {
        ""
    };
    format!("{minus}{prefix}{number}{suffix}")
}

/// Excel fills the cell with `#` for a larger numerator.
const MAX_NUMERATOR: f64 = 32_767.0;
/// Excel cuts digits off a larger denominator.
const MAX_DENOMINATOR: u32 = 32_768;
/// A whole number from here on has more than the 15 digits Excel keeps.
const MAX_WHOLE: f64 = 1e15;

/// Where the slash of a fraction format with a fixed denominator stands, such as `# ?/4`.
fn fixed_fraction_slash(chars: &[(char, bool)]) -> Option<usize> {
    let slash = chars.iter().position(|entry| *entry == ('/', false))?;
    let (symbol, quoted) = chars[slash + 1..].iter().find(|(symbol, _)| *symbol != ' ')?;
    (!quoted && matches!(symbol, '1'..='9')).then_some(slash)
}

/// Render a fraction format with a fixed denominator, or `None` to keep the stored value.
fn render_fraction(value: f64, negative: bool, chars: &[(char, bool)], slash: usize) -> Option<String> {
    let below = slash
        + 1
        + chars[slash + 1..]
            .iter()
            .take_while(|(symbol, _)| *symbol == ' ')
            .count();
    let digits = chars[below..]
        .iter()
        .take_while(|(symbol, quoted)| !quoted && symbol.is_ascii_digit());
    let end = below + digits.clone().count();
    let denominator: u32 = digits.map(|(symbol, _)| symbol).collect::<String>().parse().ok()?;
    if chars[end..].iter().any(is_place) {
        return None;
    }

    // The places right before the slash are for the numerator, any before those for the whole number.
    let above_end = chars[..slash].iter().rposition(is_place)? + 1;
    let above = chars[..above_end]
        .iter()
        .rposition(|entry| !is_place(entry))
        .map_or(0, |last| last + 1);
    let whole_end = chars[..above].iter().rposition(is_place).map_or(0, |last| last + 1);
    let start = chars.iter().position(is_place)?;
    let above_places = render_literal(&chars[above..above_end]);
    let whole_places = render_literal(&chars[start.min(whole_end)..whole_end]);
    let gap = render_literal(&chars[whole_end..above]);
    let places_only = whole_places
        .chars()
        .all(|symbol| matches!(symbol, '0' | '#' | '?' | ','));
    // Excel refuses a numerator with a thousands separator, and an exponent before a fraction.
    let exponent = chars[start..above_end]
        .iter()
        .any(|entry| matches!(entry, ('E' | 'e', false)));
    if !places_only || exponent || (!whole_places.is_empty() && gap == ",") {
        return None;
    }

    // Excel takes the whole number off first if it has a place, and forgives only the last bit when it
    // rounds: 0.145 is 15/100 (`0.145 * 100` is `14.499999999999998`), but 4.35 is 4 3/10.
    let mixed = !whole_places.is_empty();
    let mut whole = if mixed { value.trunc() } else { 0.0 };
    let mut parts = ((value - whole) * (1.0 + f64::EPSILON) * f64::from(denominator)).round();
    if whole >= MAX_WHOLE || parts > MAX_NUMERATOR || denominator > MAX_DENOMINATOR {
        return None;
    }
    if mixed && parts == f64::from(denominator) {
        whole += 1.0;
        parts = 0.0;
    }
    let (whole, parts) = (whole as u64, parts as u64);
    let sign = if negative && whole + parts > 0 { "-" } else { "" };
    let prefix = render_literal(&chars[..start]);
    let suffix = render_literal(&chars[end..]);
    let fraction = render_literal(&chars[above_end..end]);
    if !mixed {
        let above = fill_places(&parts.to_string(), &above_places);
        return Some(format!("{sign}{prefix}{above}{fraction}{suffix}"));
    }
    // `?` places stay as wide when they are empty, `#` places take no room.
    let padded = above_places.starts_with('?');
    if parts == 0 && !above_places.contains('0') {
        let whole = fill_places(&whole.to_string(), &whole_places);
        let width = if padded && !suffix.is_empty() {
            end - whole_end
        } else {
            0
        };
        return Some(format!("{sign}{prefix}{whole}{}{suffix}", " ".repeat(width)));
    }
    // With no digit for the whole number, Excel blanks the text after it, quoted or not.
    let hidden = whole == 0 && !whole_places.contains('0');
    let whole = fill_places(
        &if whole > 0 { whole.to_string() } else { String::new() },
        &whole_places,
    );
    let gap = match (hidden, padded) {
        (false, _) => gap,
        (true, true) => " ".repeat(gap.chars().count()),
        (true, false) => String::new(),
    };
    let above = fill_places(&parts.to_string(), &above_places);
    Some(format!("{sign}{prefix}{whole}{gap}{above}{fraction}{suffix}"))
}

/// Digits in their places: a free `0` place shows a zero, a free `?` a space and a free `#` nothing.
/// A comma among the places separates thousands, and is as wide as the place before it when free.
fn fill_places(digits: &str, places: &str) -> String {
    let grouping = places.contains(',');
    let mut places = places.chars().rev().filter(|symbol| *symbol != ',');
    let mut digits = digits.chars().rev();
    let mut reversed = String::new();
    for index in 0.. {
        let (symbol, separator) = match (digits.next(), places.next()) {
            (Some(digit), _) => (digit, ','),
            (None, Some('0')) => ('0', ','),
            (None, Some('?')) => (' ', ' '),
            (None, Some(_)) => continue,
            (None, None) => break,
        };
        if grouping && index > 0 && index % 3 == 0 {
            reversed.push(separator);
        }
        reversed.push(symbol);
    }
    reversed.chars().rev().collect()
}

const GENERAL_WORD: &str = "General";

/// The start of an unquoted `General` word, which shows the number the way the General format does.
fn general_word(chars: &[(char, bool)]) -> Option<usize> {
    chars.windows(GENERAL_WORD.len()).position(|window| {
        window
            .iter()
            .zip(GENERAL_WORD.chars())
            .all(|((symbol, quoted), letter)| !quoted && symbol.eq_ignore_ascii_case(&letter))
    })
}

/// Split the characters after the last placeholder into scaling commas and suffix text.
///
/// An unquoted comma after the last placeholder divides the value by a thousand; it
/// is not literal suffix text. Escaped or quoted commas stay literal.
fn suffix_and_scale(chars: &[(char, bool)], start: usize) -> (u32, String) {
    let mut index = start;
    let mut scale = 0u32;
    while matches!(chars.get(index), Some((',', false))) {
        scale += 1;
        index += 1;
    }
    (scale, render_literal(&chars[index..]))
}

/// Excel shows at most 30 decimal places.
const MAX_DECIMAL_PLACES: usize = 30;
/// The longest number format code Excel accepts. A longer one is not applied: it is parsed and
/// padded out again for every cell that uses it.
pub(super) const MAX_FORMAT_CODE_LEN: usize = 255;

/// Count the fractional placeholders and the position of the last required (`0`) one.
///
/// Required placeholders occupy positions: `0.#0` keeps the final zero even though
/// `0.0#` may trim it.
fn fractional_placeholders(fraction: &str) -> (usize, usize) {
    let mut decimals = 0usize;
    let mut required_decimals = 0usize;
    for symbol in fraction.chars().filter(|symbol| matches!(symbol, '0' | '#' | '?')) {
        decimals += 1;
        if symbol == '0' {
            required_decimals = decimals;
        }
    }
    (
        decimals.min(MAX_DECIMAL_PLACES),
        required_decimals.min(MAX_DECIMAL_PLACES),
    )
}

/// Round a non-negative value to `decimals` places on its decimal string.
///
/// Excel rounds the displayed decimal digits half away from zero; formatting the
/// binary float directly rounds its exact binary value instead, which is one unit
/// off on a tie such as `2.5` with format `0` (Excel: `3`, binary formatting: `2`).
///
/// Excel keeps 15 significant digits, so a value is cut to those first. The point then moves `shift`
/// places to the right in the text: scaling the float instead leaves binary noise, such as
/// `28.499999999999996` for `0.285 * 100`. A whole number keeps all its digits.
fn round_to_decimals(value: f64, shift: i64, decimals: usize) -> Option<(String, String)> {
    if !value.is_finite() {
        return None;
    }
    let mut text = format!("{value}");
    if text.contains('.') {
        text = super::format_excel_float(value);
    }
    let (integer, fraction) = text.split_once('.').unwrap_or((text.as_str(), ""));
    let digits = format!("{integer}{fraction}");
    let point = integer.len() as i64 + shift;
    let moved = if point <= 0 {
        format!("0.{}{digits}", "0".repeat(point.unsigned_abs() as usize))
    } else if point as usize >= digits.len() {
        format!("{digits}{}", "0".repeat(point as usize - digits.len()))
    } else {
        format!("{}.{}", &digits[..point as usize], &digits[point as usize..])
    };
    let (integer, fraction) = round_decimal_text(&moved, decimals);
    let integer = integer.trim_start_matches('0');
    Some((if integer.is_empty() { "0" } else { integer }.to_owned(), fraction))
}

/// Round plain decimal text to `decimals` places, half away from zero.
fn round_decimal_text(text: &str, decimals: usize) -> (String, String) {
    let (integer_part, fraction_part) = text.split_once('.').unwrap_or((text, ""));
    if fraction_part.len() <= decimals {
        let mut fraction = fraction_part.to_owned();
        fraction.push_str(&"0".repeat(decimals - fraction.len()));
        return (integer_part.to_owned(), fraction);
    }

    let kept = &fraction_part[..decimals];
    let round_up = fraction_part.as_bytes()[decimals] >= b'5';
    let mut digits: Vec<u8> = integer_part.bytes().chain(kept.bytes()).collect();
    if round_up {
        let mut index = digits.len();
        loop {
            if index == 0 {
                digits.insert(0, b'1');
                break;
            }
            index -= 1;
            if digits[index] == b'9' {
                digits[index] = b'0';
            } else {
                digits[index] += 1;
                break;
            }
        }
    }
    let split = digits.len() - decimals;
    let integer = String::from_utf8(digits[..split].to_vec()).unwrap_or_default();
    let fraction = String::from_utf8(digits[split..].to_vec()).unwrap_or_default();
    (integer, fraction)
}

enum IntegerItem {
    Placeholder(char),
    Literal(char),
}

/// The integer part's placeholders and literals, in display order.
///
/// Unquoted commas are grouping or scaling markers and are not rendered; an unquoted
/// period starts the fraction. Quoted and escaped characters stay literal, including
/// text between two placeholders (`0"x"0`).
fn integer_layout(chars: &[(char, bool)]) -> Vec<IntegerItem> {
    let mut items = Vec::new();
    for &(symbol, quoted) in chars {
        if !quoted && symbol == '.' {
            break;
        }
        if !quoted && symbol == ',' {
            continue;
        }
        if !quoted && matches!(symbol, '0' | '#' | '?') {
            items.push(IntegerItem::Placeholder(symbol));
        } else {
            items.push(IntegerItem::Literal(symbol));
        }
    }
    items
}

fn render_integer(digits: &str, items: &[IntegerItem], grouping: bool) -> String {
    if !items.iter().any(|item| matches!(item, IntegerItem::Literal(_))) {
        return if grouping {
            group_thousands(digits)
        } else {
            digits.to_owned()
        };
    }

    // Digits fill placeholders from the right; overflow extends the number to the left.
    let mut remaining: Vec<char> = digits.chars().collect();
    let mut slots = vec![None; items.len()];
    for index in (0..items.len()).rev() {
        if matches!(items[index], IntegerItem::Placeholder(_))
            && let Some(digit) = remaining.pop()
        {
            slots[index] = Some(digit);
        }
    }
    let mut result: String = remaining.into_iter().collect();
    for (item, slot) in items.iter().zip(slots) {
        match item {
            IntegerItem::Literal(symbol) => result.push(*symbol),
            IntegerItem::Placeholder('0') => result.push(slot.unwrap_or('0')),
            IntegerItem::Placeholder('?') => result.push(slot.unwrap_or(' ')),
            IntegerItem::Placeholder(_) => {
                if let Some(digit) = slot {
                    result.push(digit);
                }
            }
        }
    }
    result
}

fn group_thousands(digits: &str) -> String {
    let mut result = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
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
    FractionalSecond(usize),
    Meridiem(Meridiem),
    Literal(char),
}

/// An `AM/PM`, `am/pm`, `A/P` or `a/p` token, in the case the saved format uses.
#[derive(Clone, Copy)]
struct Meridiem {
    morning: [char; 2],
    evening: [char; 2],
    width: usize,
}

impl Meridiem {
    fn parse(token: &str) -> Option<Self> {
        let (morning, evening) = token.split_once('/')?;
        let width = morning.chars().count();
        if width != evening.chars().count() || !(1..=2).contains(&width) {
            return None;
        }
        let mut sides = ([char::default(); 2], [char::default(); 2]);
        for (index, symbol) in morning.chars().enumerate() {
            sides.0[index] = symbol;
        }
        for (index, symbol) in evening.chars().enumerate() {
            sides.1[index] = symbol;
        }
        Some(Self {
            morning: sides.0,
            evening: sides.1,
            width,
        })
    }

    fn text(self, hour: u8) -> [char; 2] {
        if hour < 12 { self.morning } else { self.evening }
    }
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
                for next in chars.by_ref() {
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
            'A' | 'a' => {
                let token = meridiem_at(symbol, &chars)?;
                for _ in 1..token.chars().count() {
                    chars.next()?;
                }
                tokens.push(DateToken::Meridiem(Meridiem::parse(&token)?));
            }
            '.' if matches!(tokens.last(), Some(DateToken::Second(_))) => {
                let mut width = 0;
                while chars.peek() == Some(&'0') {
                    chars.next();
                    width += 1;
                }
                tokens.push(DateToken::Literal('.'));
                if width > 0 {
                    tokens.push(DateToken::FractionalSecond(width));
                }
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

/// The meridiem token starting at `first`, matched case-insensitively at this position.
fn meridiem_at(first: char, chars: &std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
    let token: String = std::iter::once(first).chain(chars.clone().take(4)).collect();
    let upper = token.to_ascii_uppercase();
    let width = if upper.starts_with("AM/PM") {
        5
    } else if upper.starts_with("A/P") {
        3
    } else {
        return None;
    };
    Some(token.chars().take(width).collect())
}

fn resolve_minutes(tokens: &mut [DateToken]) {
    for index in 0..tokens.len() {
        if let DateToken::Month(width) = tokens[index] {
            let after_hour =
                previous_time_token(tokens, index).is_some_and(|token| matches!(token, DateToken::Hour(_)));
            let before_second =
                next_time_token(tokens, index).is_some_and(|token| matches!(token, DateToken::Second(_)));
            if width <= 2 && (after_hour || before_second) {
                tokens[index] = DateToken::Minute(width);
            }
        }
    }
}

/// The closest date/time token before `index`, looking across separator literals.
fn previous_time_token(tokens: &[DateToken], index: usize) -> Option<&DateToken> {
    tokens[..index]
        .iter()
        .rev()
        .find(|token| !matches!(token, DateToken::Literal(_)))
}

/// The closest date/time token after `index`, looking across separator literals.
fn next_time_token(tokens: &[DateToken], index: usize) -> Option<&DateToken> {
    tokens[index + 1..]
        .iter()
        .find(|token| !matches!(token, DateToken::Literal(_)))
}

fn format_datetime(value: &ExcelDateTime, code: &str) -> Option<String> {
    if value.is_duration() {
        return None;
    }
    // A date format can still carry several `;`-separated sections. Tokenizing the whole code
    // would render each section and join them, so pick the section a positive serial displays
    // with first, as Excel does.
    let sections = split_sections(code);
    let section = sections.get(select_section(&section_conditions(&sections), value.as_f64()))?;
    let code = section.text.as_str();
    if code.trim().is_empty() {
        return Some(String::new());
    }
    let tokens = date_tokens(code)?;
    let has_date_token = tokens.iter().any(|token| {
        matches!(
            token,
            DateToken::Year(_)
                | DateToken::Month(_)
                | DateToken::Day(_)
                | DateToken::Hour(_)
                | DateToken::Minute(_)
                | DateToken::Second(_)
        )
    });
    if !has_date_token {
        // A selected conditional section can be literal-only (`;` then `"archived"`), which
        // Excel shows as that text rather than falling back to the raw serial.
        return Some(
            tokens
                .iter()
                .filter_map(|token| match token {
                    DateToken::Literal(symbol) => Some(*symbol),
                    _ => None,
                })
                .collect(),
        );
    }
    // A format that shows fractions of a second needs the stored value; the others round it to the second.
    let shows_fraction = tokens
        .iter()
        .any(|token| matches!(token, DateToken::FractionalSecond(_)));
    let shown = if shows_fraction {
        *value
    } else {
        super::datetime::round_to_second(value)
    };
    let (year, month, day, hour, minute, second, millis) = shown.to_ymd_hms_milli();
    let meridiem = tokens.iter().any(|token| matches!(token, DateToken::Meridiem(_)));
    let mut result = String::with_capacity(code.len() + 8);
    for token in tokens {
        match token {
            DateToken::Year(width) if width <= 2 => result.push_str(&format!("{:02}", year % 100)),
            DateToken::Year(_) => result.push_str(&format!("{year:04}")),
            DateToken::Month(width) if width >= 5 => result.push_str(&MONTHS[(month - 1) as usize][..1]),
            DateToken::Month(width) if width >= 4 => result.push_str(MONTHS[(month - 1) as usize]),
            DateToken::Month(3) => result.push_str(&MONTHS[(month - 1) as usize][..3]),
            DateToken::Month(1) => result.push_str(&month.to_string()),
            DateToken::Month(_) => result.push_str(&format!("{month:02}")),
            DateToken::Day(width) if width >= 4 => result.push_str(weekday_name(year, month, day)),
            DateToken::Day(3) => result.push_str(&weekday_name(year, month, day)[..3]),
            DateToken::Day(1) => result.push_str(&day.to_string()),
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
            DateToken::Minute(1) => result.push_str(&minute.to_string()),
            DateToken::Minute(_) => result.push_str(&format!("{minute:02}")),
            DateToken::Second(1) => result.push_str(&second.to_string()),
            DateToken::Second(_) => result.push_str(&format!("{second:02}")),
            DateToken::FractionalSecond(width) => {
                let mut fraction = format!("{millis:03}");
                while fraction.len() < width {
                    fraction.push('0');
                }
                result.push_str(&fraction[..width]);
            }
            DateToken::Meridiem(meridiem) => {
                for symbol in &meridiem.text(hour)[..meridiem.width] {
                    result.push(*symbol);
                }
            }
            DateToken::Literal(symbol) => result.push(symbol),
        }
    }
    Some(result)
}

/// The weekday of a calendar date, from Sakamoto's day-of-week algorithm.
fn weekday_name(year: u16, month: u8, day: u8) -> &'static str {
    const OFFSETS: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let mut year = i32::from(year);
    let month = usize::from(month);
    if month < 3 {
        year -= 1;
    }
    let index = year + year / 4 - year / 100 + year / 400 + OFFSETS[month - 1] + i32::from(day);
    WEEKDAYS[index.rem_euclid(7) as usize]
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
    fn should_cap_the_decimal_places_a_format_can_ask_for() {
        let decimals = format!("0.{}", "0".repeat(200));
        assert_eq!(format_number(1.0, &decimals), Some(format!("1.{}", "0".repeat(30))));
    }

    #[test]
    fn should_apply_a_format_code_only_up_to_the_length_excel_accepts() {
        let longest = "0".repeat(255);
        assert_eq!(
            display_cell(&Data::Float(1.0), Some(&longest), true),
            format!("{}1", "0".repeat(254))
        );

        let zeros = "0".repeat(10_000);
        let split_by_a_literal = format!("0-{zeros}");
        let padded_with_spaces = "?".repeat(10_000);
        let literal_only = format!("\"{}\"", "x".repeat(10_000));
        for code in [&zeros, &split_by_a_literal, &padded_with_spaces, &literal_only] {
            assert_eq!(display_cell(&Data::Float(1.0), Some(code), true), "1");
        }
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
    fn should_render_only_the_selected_date_section() {
        let date = ExcelDateTime::new(45292.0, ExcelDateTimeType::DateTime, false);
        assert_eq!(
            format_datetime(&date, "yyyy-mm-dd;yyyy-mm-dd"),
            Some("2024-01-01".to_string())
        );
        assert_eq!(format_datetime(&date, "yyyy-mm-dd;@"), Some("2024-01-01".to_string()));
    }

    #[test]
    fn should_select_a_date_section_with_the_stored_serial() {
        let date = ExcelDateTime::new(45292.0, ExcelDateTimeType::DateTime, false);
        assert_eq!(
            format_datetime(&date, "[>=45000]yyyy-mm-dd;dd/mm/yyyy"),
            Some("2024-01-01".to_string())
        );
        assert_eq!(
            format_datetime(&date, "[>=46000]yyyy-mm-dd;dd/mm/yyyy"),
            Some("01/01/2024".to_string())
        );
    }

    #[test]
    fn should_hide_a_date_whose_selected_section_is_empty() {
        let date = ExcelDateTime::new(45292.0, ExcelDateTimeType::DateTime, false);
        assert_eq!(format_datetime(&date, "[<45000]yyyy-mm-dd;"), Some(String::new()));
    }

    #[test]
    fn should_render_a_literal_only_selected_date_section() {
        let date = ExcelDateTime::new(45292.0, ExcelDateTimeType::DateTime, false);
        assert_eq!(
            format_datetime(&date, "[<45000]yyyy-mm-dd;\"archived\""),
            Some("archived".to_string())
        );
    }

    #[test]
    fn should_keep_raw_values_for_general_format() {
        assert_eq!(display_cell(&Data::Float(12.5), Some("General"), true), "12.5");
    }

    /// The expected texts below are what Excel 16 shows, without spaces at the end, unless noted.
    fn assert_shown(cases: &[(f64, &str, &str)]) {
        for (value, code, expected) in cases {
            assert_eq!(
                display_cell(&Data::Float(*value), Some(code), true),
                *expected,
                "{value} {code}"
            );
        }
    }

    #[test]
    fn should_hide_zero_when_the_sheet_hides_zeros() {
        assert_eq!(display_cell(&Data::Float(0.0), Some("0"), false), "");
    }

    #[test]
    fn should_keep_a_numeric_value_raw_for_a_text_format() {
        assert_eq!(format_number(7.0, "@"), None);
    }

    #[test]
    fn should_round_an_exact_tie_half_away_from_zero() {
        assert_eq!(format_number(2.5, "0"), Some("3".to_string()));
        assert_eq!(format_number(1.25, "0.0"), Some("1.3".to_string()));
        assert_eq!(format_number(1.005, "0.00"), Some("1.01".to_string()));
    }

    #[test]
    fn should_keep_the_point_when_no_digit_follows() {
        assert_shown(&[
            (-0.001, "#.##", "."),
            (5.0, "0.##", "5."),
            (-5.0, "0.##", "-5."),
            (5.0, "0.##\" kg\"", "5. kg"),
            (0.5, "0.#%", "50.%"),
        ]);
    }

    #[test]
    fn should_read_a_leading_point_as_part_of_the_number() {
        assert_shown(&[
            (0.5, ".00", ".50"),
            (-1.25, "$.00", "-$1.25"),
            (0.004, ".00\" kg\"", ".00 kg"),
            (-0.5, ".00;(.00)", "(.50)"),
            (0.995, ".0%", "99.5%"),
            (1234.5, ".00,", "1.23"),
        ]);
    }

    #[test]
    fn should_leave_a_cell_blank_when_no_digit_shows() {
        // As in Excel.
        assert_shown(&[(0.4, "#", ""), (-0.4, "#,###", ""), (400.0, "#,", "")]);
        assert_shown(&[(0.0, "#", ""), (0.4, "#\" kg\"", " kg"), (-3.0, "0;;0", "")]);
        // Hidden on purpose, though Excel reads this one as `[<=0]General;;;`.
        assert_shown(&[(-42.0, "[<=0];;;", "")]);
    }

    #[test]
    fn should_show_the_number_in_a_general_section_with_text() {
        assert_shown(&[
            (5.0, "General\" pcs\"", "5 pcs"),
            (12.5, "\"$\"General", "$12.5"),
            (-3.0, "\"$\"General", "-$3"),
            (5.0, "[Red]General", "5"),
            (5.0, "General%", "5%"),
            (5.0, "General\" @ retail\"", "5 @ retail"),
            (-3.0, "General;[Red]-General", "-3"),
            (-3.0, "[<0](General);General", "(3)"),
        ]);
    }

    #[test]
    fn should_put_the_minus_where_excel_does() {
        assert_shown(&[
            (-3.0, "0\" (kg)\"", "-3 (kg)"),
            (-0.2, "0\" (kg)\"", "0 (kg)"),
            (-3.0, "\"$\"0", "-$3"),
            (-3.0, "(0)", "-(3)"),
            (-3.0, "\"Q-\"0", "-Q-3"),
            (-3.0, "\"a\"", "-a"),
            (-3.0, "0;0", "3"),
            (-3.0, "[<0]0\" n\";0", "3 n"),
            (-3.0, "[<5]0\" n\";0", "-3 n"),
            (-3.0, "[=-3]0\" n\";0", "3 n"),
            (-3.0, "[>0]0;0\" n\"", "3 n"),
            (-3.0, "[<-100]0;0\" n\"", "3 n"),
            (-3.0, "[=0]0;0\" n\"", "-3 n"),
            (-3.0, "[>100]0\" high\";0\" low\"", "-3 low"),
            (-7.0, "[>5]0;[>2]0;0\" n\"", "-7 n"),
        ]);
    }

    #[test]
    fn should_pick_the_section_excel_picks_beside_a_condition() {
        assert_shown(&[
            (3.0, "[>100]0\" a\";0\" b\";0\" c\"", "3 c"),
            (-3.0, "[>100]0\" a\";0\" b\";0\" c\"", "3 b"),
            (0.0, "[<-100]0\" a\";0\" b\";0\" c\"", "0 c"),
            (3.0, "0\" a\";[<-5]0\" b\";0\" c\"", "3 a"),
            (-3.0, "0\" a\";[<-5]0\" b\";0\" c\"", "-3 c"),
        ]);
    }

    #[test]
    fn should_show_a_fraction_with_a_fixed_denominator() {
        assert_shown(&[
            (5.25, "# ?/4", "5 1/4"),
            (-5.25, "# ?/4", "-5 1/4"),
            (0.5, "# ?/2", " 1/2"),
            (0.99, "# ?/4", "1"),
            (2.5, "# ?/4\" in\"", "2 2/4 in"),
            (5.25, "0/4", "21/4"),
            (0.25, "00/4", "01/4"),
            (0.25, "??/4", " 1/4"),
            (0.25, "?? ?/4", "   1/4"),
            (1.0, "# 0/4", "1 0/4"),
            (1.25, "# \"x\"?/4", "1 x1/4"),
            (1.3, "# ?/10", "1 3/10"),
            (0.25, "# ??/100", " 25/100"),
            (6.85, "0/10", "69/10"),
            (0.145, "0/100", "15/100"),
            (0.145, "# ??/100", " 15/100"),
            (1.005, "# ??/100", "1"),
            (0.25, "# \"x\"?/4", "  1/4"),
            (0.25, "# \"x\"0/4", "1/4"),
            (0.25, "0 \"x\"?/4", "0 x1/4"),
            (1.25, "???,??? ?/4", "      1 1/4"),
            (1234.25, "#,##0 ?/4", "1,234 1/4"),
            (1.25, "0###,### ?/4", "0,1 1/4"),
            (999_999_999.0, "# ?/9999", "999999999"),
            (4.35, "# ?/10", "4 3/10"),
            (6.85, "# ?/10", "6 8/10"),
            (1.255, "# ??/100", "1 25/100"),
            (8.805, "# ??/100", "8 81/100"),
            (17.465, "# ??/100", "17 47/100"),
            (2.19, "# ??/50", "2 10/50"),
            (0.08885, "# ??/100%", "8 89/100%"),
            (0.995, "# ?/4%", "99 2/4%"),
            (1.25, "#_)?/4", "1 1/4"),
            (12.5, "0_)0", "1 3"),
            (1.0, "# ?/4\" in\"", "1     in"),
            (1.0, "# #/4\" in\"", "1 in"),
            (0.25, "# #/4", "1/4"),
            (327.67, "0/100", "32767/100"),
            (0.5, "0/32768", "16384/32768"),
            (0.99998, "# ?/32768", " 32767/32768"),
            (0.99999, "0/32767", "32767/32767"),
            (0.99999, "# ?/32767", "1"),
        ]);
        // Excel 16 shows a minus for a mixed fraction, `-0` and `-0/4`.
        assert_shown(&[(-0.01, "# ?/4", "0"), (-0.01, "# 0/4", "0/4"), (-0.01, "0/4", "0/4")]);
        // These keep the stored value: a denominator that Excel picks, a numerator or denominator that is too
        // large, and formats Excel refuses.
        assert_shown(&[
            (1.25, "# ?/?", "1.25"),
            (0.5, "# ??/??", "0.5"),
            (327.68, "0/100", "327.68"),
            (0.99999, "0/32768", "0.99999"),
            (0.99999, "# ?/32768", "0.99999"),
            (0.5, "0/32769", "0.5"),
            (1000.0, "#,##0/4", "1000"),
            (1.25, "0E+0/4", "1.25"),
        ]);
    }

    #[test]
    fn should_round_a_scaled_value_as_written() {
        assert_shown(&[
            (0.285, "0%", "29%"),
            (0.0745, "0.0%", "7.5%"),
            (1.15 * 3.5, "0.00", "4.03"),
            (1_000_000_000_000.125, "0.00", "1000000000000.12"),
            (10_000_000_000_000.45, "0", "10000000000000"),
            (0.004_999_999_999_999_995, "0%", "0%"),
            (1_000_000_000_000_045.0, "0.0,", "1000000000000.0"),
            (0.000_012_345, "0.00000000", "0.00001235"),
        ]);
        // Excel shows a zero for the last digit. An ID stored as a number keeps it here.
        assert_eq!(
            display_cell(&Data::Float(1_234_567_890_123_456.0), Some("0"), true),
            "1234567890123456"
        );
    }

    #[test]
    fn should_keep_a_literal_between_number_placeholders() {
        assert_eq!(format_number(5.0, "0\"x\"0"), Some("0x5".to_string()));
        assert_eq!(format_number(1234.0, "0\"x\"0"), Some("123x4".to_string()));
    }

    #[test]
    fn should_trim_optional_fraction_zeros_down_to_the_required_placeholders() {
        assert_eq!(format_number(1.5, "0.0#"), Some("1.5".to_string()));
        assert_eq!(format_number(1.5, "#,##0.0#"), Some("1.5".to_string()));
        assert_eq!(format_number(1234.5, "#,##0.0#"), Some("1,234.5".to_string()));
        assert_eq!(format_number(1.55, "0.0#"), Some("1.55".to_string()));
        assert_eq!(format_number(1.0, "0.0#"), Some("1.0".to_string()));
    }

    #[test]
    fn should_keep_the_zero_at_a_required_placeholder_after_an_optional_one() {
        assert_eq!(format_number(1.2, "0.#0"), Some("1.20".to_string()));
        assert_eq!(format_number(1.0, "0.#0"), Some("1.00".to_string()));
    }

    #[test]
    fn should_scale_by_trailing_unquoted_commas() {
        assert_eq!(format_number(12_000.0, "#,"), Some("12".to_string()));
        assert_eq!(format_number(12_000.0, "#,##0,"), Some("12".to_string()));
        assert_eq!(format_number(1_000_000.0, "0.0,,\"M\""), Some("1.0M".to_string()));
        assert_eq!(format_number(12_000.0, "0\",\""), Some("12000,".to_string()));
    }

    #[test]
    fn should_hide_text_with_an_empty_text_section() {
        assert_eq!(
            display_cell(&Data::String("archive".to_string()), Some(";;;"), true),
            ""
        );
        assert_eq!(
            display_cell(&Data::String("shown".to_string()), Some(";;;\"shown\""), true),
            "shown"
        );
        assert_eq!(
            display_cell(&Data::String("kept".to_string()), Some(";;;@"), true),
            "kept"
        );
        assert_eq!(
            display_cell(&Data::String("kept".to_string()), Some("0.00"), true),
            "kept"
        );
    }

    #[test]
    fn should_render_weekday_tokens() {
        let date = ExcelDateTime::new(45292.0, ExcelDateTimeType::DateTime, false);
        assert_eq!(format_datetime(&date, "ddd"), Some("Mon".to_string()));
        assert_eq!(format_datetime(&date, "dddd"), Some("Monday".to_string()));
        assert_eq!(format_datetime(&date, "d"), Some("1".to_string()));
        assert_eq!(format_datetime(&date, "dd"), Some("01".to_string()));
    }

    #[test]
    fn should_read_minutes_across_a_time_separator() {
        let noonish = ExcelDateTime::new(45292.0 + 45_296.0 / 86_400.0, ExcelDateTimeType::DateTime, false);
        assert_eq!(format_datetime(&noonish, "h:mm"), Some("12:34".to_string()));
        assert_eq!(format_datetime(&noonish, "h:mm:ss"), Some("12:34:56".to_string()));
        assert_eq!(format_datetime(&noonish, "mm:ss"), Some("34:56".to_string()));
        assert_eq!(format_datetime(&noonish, "mm/dd/yyyy"), Some("01/01/2024".to_string()));
    }

    #[test]
    fn should_not_add_an_automatic_minus_for_a_negative_section() {
        assert_eq!(format_number(-1234.0, "#,##0;#,##0"), Some("1,234".to_string()));
        assert_eq!(format_number(-1234.0, "#,##0"), Some("-1,234".to_string()));
    }

    #[test]
    fn should_drop_a_zero_integer_digit_for_optional_placeholders() {
        assert_eq!(format_number(0.0, "#.##"), Some(".".to_string()));
        assert_eq!(format_number(0.5, "#.##"), Some(".5".to_string()));
        assert_eq!(format_number(0.0, "#"), Some(String::new()));
    }

    #[test]
    fn should_keep_the_currency_symbol_from_a_locale_token() {
        assert_eq!(format_number(12.5, "[$€-407]0.00"), Some("€12.50".to_string()));
        assert_eq!(format_number(12.5, "[$$-409]#,##0.00"), Some("$12.50".to_string()));
        assert_eq!(format_number(12.5, "[$USD-409]0.00"), Some("USD12.50".to_string()));
        assert_eq!(format_number(12.5, "[$€]0.00"), Some("€12.50".to_string()));
        assert_eq!(format_number(12.5, "[$-409]0.00"), Some("12.50".to_string()));
        assert_eq!(format_number(12.5, "[$-x-sysdate]0.00"), Some("12.50".to_string()));
    }

    #[test]
    fn should_reject_lowercase_scientific_notation() {
        assert_eq!(format_number(12.25, "0.00e+00"), None);
        assert_eq!(format_number(12.25, "0.00E+00"), None);
        assert_eq!(format_number(12.25, "##0.0e-0"), None);
    }

    #[test]
    fn should_render_the_saved_meridiem_in_its_own_case_and_length() {
        let afternoon = ExcelDateTime::new(45292.0 + 59_760.0 / 86_400.0, ExcelDateTimeType::DateTime, false);
        assert_eq!(format_datetime(&afternoon, "h:mm AM/PM"), Some("4:36 PM".to_string()));
        assert_eq!(format_datetime(&afternoon, "h:mm am/pm"), Some("4:36 pm".to_string()));
        assert_eq!(format_datetime(&afternoon, "h:mm A/P"), Some("4:36 P".to_string()));
        assert_eq!(format_datetime(&afternoon, "h:mm a/p"), Some("4:36 p".to_string()));
        let morning = ExcelDateTime::new(45292.0 + 9_000.0 / 86_400.0, ExcelDateTimeType::DateTime, false);
        assert_eq!(format_datetime(&morning, "h:mm am/pm"), Some("2:30 am".to_string()));
        assert_eq!(format_datetime(&morning, "h:mm A/P"), Some("2:30 A".to_string()));
    }

    #[test]
    fn should_render_saved_fractional_seconds() {
        let timestamp = ExcelDateTime::new(45292.0 + 45_296.75 / 86_400.0, ExcelDateTimeType::DateTime, false);
        assert_eq!(
            format_datetime(&timestamp, "h:mm:ss.00"),
            Some("12:34:56.75".to_string())
        );
        assert_eq!(format_datetime(&timestamp, "mm:ss.0"), Some("34:56.7".to_string()));
        assert_eq!(
            format_datetime(&timestamp, "h:mm:ss.000"),
            Some("12:34:56.750".to_string())
        );
        assert_eq!(format_datetime(&timestamp, "h:mm:ss"), Some("12:34:57".to_string()));
    }

    #[test]
    fn should_render_the_month_initial_for_five_month_letters() {
        let date = ExcelDateTime::new(45292.0, ExcelDateTimeType::DateTime, false);
        assert_eq!(format_datetime(&date, "mmmm"), Some("January".to_string()));
        assert_eq!(format_datetime(&date, "mmmmm"), Some("J".to_string()));
    }

    #[test]
    fn should_ignore_date_tokens_in_an_unselected_number_section() {
        assert_eq!(format_number(12.5, "0.00;yyyy-mm-dd"), Some("12.50".to_string()));
        assert_eq!(format_number(-12.5, "0.00;yyyy-mm-dd"), None);
    }
}

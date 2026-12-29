//! The field codes of Word, as DOCX and RTF files store them (ECMA-376 Part 1, §17.16.1).

/// The target of a `HYPERLINK` field: its address, the place in there that `\l` names, or both as in
/// `https://example.com#part`. `None` for another field and for one without a target.
pub(crate) fn hyperlink_field_target(instruction: &str) -> Option<String> {
    let (field, mut rest) = split_argument(instruction);
    if !field.eq_ignore_ascii_case("HYPERLINK") {
        return None;
    }

    let (mut address, mut place, mut other) = (String::new(), String::new(), String::new());
    while !rest.is_empty() {
        let target = match split_switch(rest) {
            None => &mut address,
            Some((name, after)) => {
                rest = after;
                let target = match name.to_ascii_lowercase() {
                    'l' => &mut place,
                    // The document location, the screen tip, the window and the format of the result.
                    's' | 'o' | 't' | '*' | '#' | '@' => &mut other,
                    _ => continue,
                };
                if split_switch(rest).is_some() {
                    continue;
                }
                target
            }
        };
        let (text, after) = split_argument(rest);
        rest = after;
        if target.is_empty() {
            *target = text.trim().to_string();
        }
    }

    match (address.is_empty(), place.is_empty()) {
        (true, true) => None,
        (true, false) => Some(format!("#{place}")),
        (false, false) if !address.contains('#') => Some(format!("{address}#{place}")),
        _ => Some(address),
    }
}

/// Split a switch such as `\l` from the start of a field code. A backslash at the end is one without a
/// name.
fn split_switch(code: &str) -> Option<(char, &str)> {
    let mut characters = code.strip_prefix('\\')?.chars();
    let name = characters.next().unwrap_or_default();
    (!matches!(name, '\\' | '"')).then(|| (name, characters.as_str().trim_start()))
}

/// Split an argument from the start of a field code. It ends at its closing quote, or at a space if it
/// has no quotes. In it `\"` is a quote and `\\` a backslash.
fn split_argument(code: &str) -> (String, &str) {
    let code = code.trim_start();
    let quoted = code.strip_prefix('"');
    let mut rest = quoted.unwrap_or(code);
    let mut text = String::new();
    while let Some(character) = rest.chars().next() {
        if quoted.is_none() && (character == '"' || character.is_whitespace()) {
            break;
        }
        rest = &rest[character.len_utf8()..];
        match character {
            '"' => break,
            '\\' if rest.starts_with(['\\', '"']) => {
                text.push_str(&rest[..1]);
                rest = &rest[1..];
            }
            _ => text.push(character),
        }
    }
    (text, rest.trim_start())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_target_is_the_address_with_the_place_in_it() {
        for (instruction, target) in [
            (
                r#" HYPERLINK "https://example.com/?a=1&b=2" "#,
                "https://example.com/?a=1&b=2",
            ),
            (r#"HYPERLINK  \l "_Toc1""#, "#_Toc1"),
            (r#"HYPERLINK "" \l "part""#, "#part"),
            (
                r#"HYPERLINK "https://example.com/page" \l "part""#,
                "https://example.com/page#part",
            ),
            (
                r#"HYPERLINK \l "part" "https://example.com/page""#,
                "https://example.com/page#part",
            ),
            // Like a `w:hyperlink` whose relationship has a fragment already.
            (
                r#"HYPERLINK "https://example.com/page#here" \l "part""#,
                "https://example.com/page#here",
            ),
        ] {
            assert_eq!(
                hyperlink_field_target(instruction).as_deref(),
                Some(target),
                "{instruction}"
            );
        }
    }

    #[test]
    fn the_syntax_of_a_field_code_is_followed() {
        for (instruction, target) in [
            (
                r#"HYPERLINK "https://example.com" \o "A \"good\" tip" \t "_blank""#,
                "https://example.com",
            ),
            (r#"HYPERLINK \o "tip" "https://example.com""#, "https://example.com"),
            (r#"hyperlink \L bookmark \* MERGEFORMAT"#, "#bookmark"),
            (
                r#"HYPERLINK "https://example.com"\n\h\m\l"part""#,
                "https://example.com#part",
            ),
            (r#"HYPERLINK"https://example.com""#, "https://example.com"),
            ("HYPERLINK https://example.com \\h", "https://example.com"),
            ("HYPERLINK \"https://example.com", "https://example.com"),
            (r#"HYPERLINK \l \o "tip" "https://example.com""#, "https://example.com"),
            (
                r#"HYPERLINK "C:\\My Documents\\budget.xls""#,
                r"C:\My Documents\budget.xls",
            ),
            // A path that was written without doubling its backslashes.
            (r#"HYPERLINK "C:\docs\ä.xls""#, r"C:\docs\ä.xls"),
        ] {
            assert_eq!(
                hyperlink_field_target(instruction).as_deref(),
                Some(target),
                "{instruction}"
            );
        }
    }

    #[test]
    fn another_field_or_one_without_a_target_has_none() {
        for instruction in [
            "",
            " ",
            "\\",
            "\"",
            "HYPERLINK",
            r#"HYPERLINK "" \l "" "#,
            r#"HYPERLINK \l"#,
            r#"HYPERLINK \o "tip" \"#,
            r#"HYPERLINKS "https://example.com""#,
            r"PAGEREF _Toc1 \h",
            r#"TOC \o "1-3" \h \z \u"#,
        ] {
            assert_eq!(hyperlink_field_target(instruction), None, "{instruction}");
        }
    }
}

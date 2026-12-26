//! Joining the text of an element with the text of its inline children.

/// Append `fragment` to `text` with each run of whitespace collapsed to one space, keeping a
/// space at either end only where `fragment` has whitespace there.
pub(crate) fn push_collapsed(text: &mut String, fragment: &str) {
    let words: Vec<&str> = fragment.split_whitespace().collect();
    let separated = |text: &String| text.is_empty() || text.ends_with([' ', '\n']);
    if words.is_empty() {
        if !fragment.is_empty() && !separated(text) {
            text.push(' ');
        }
        return;
    }
    if fragment.starts_with(char::is_whitespace) && !separated(text) {
        text.push(' ');
    }
    text.push_str(&words.join(" "));
    if fragment.ends_with(char::is_whitespace) {
        text.push(' ');
    }
}

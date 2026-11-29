//! OmniDocBench's text and formula normalizations, ported from github.com/opendatalab/OmniDocBench
//! commit baf13e5a009cb3bc7400ab7891b6a05d7fd330b7: `normalized_text` (`textblock2unicode` then
//! `clean_string`), `replace_textcircle` and `normalized_formula` in
//! `src/core/preprocess/data_preprocess.py`, and the guards of `safe_latex_to_text` in
//! `src/core/preprocess/text_postprocess.py`.
//!
//! One piece is not a port: upstream converts inline LaTeX to text with pylatexenc's
//! `LatexNodes2Text`. [`latex_to_text`] reproduces what survives `clean_string`, which keeps only
//! word characters: a macro with a letter or name equivalent (Greek letters, `\ell`, `\sin`, ...)
//! becomes it, an accent macro (`\hat`, `\'`, ...) composes its mark onto each argument character
//! as pylatexenc does, any other macro disappears while its braced arguments stay, and braces go. Both
//! sides of every comparison pass through the same function, so a symbol pylatexenc renders as a
//! non-word character cannot change a match.

use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;

static INLINE_MATH_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$(.*?)\$|\\\((.*?)\\\)").expect("invalid inline math regex"));
static TEXTCIRCLED_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\textcircled\s*\{\s*([^{}]+?)\s*\}").expect("invalid textcircled regex"));
static ESCAPED_SPECIAL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\([\\_&%^])").expect("invalid escape regex"));
static LATEX_SIGNAL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\[A-Za-z]+|[_^{}$]|\\[\[\]()]\]|&|%|#").expect("invalid signal regex"));
static NATURAL_WORD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z]{3,}").expect("invalid regex"));
static LATEX_COMMAND_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\[A-Za-z]+").expect("invalid regex"));
static ENV_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\(begin|end)\{([^{}]+)\}").expect("invalid regex"));
static LEFT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\left\b").expect("invalid regex"));
static RIGHT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\right\b").expect("invalid regex"));
static PUNCTUATION_SPACE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\[!,;:]").expect("invalid regex"));
static HSPACE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\hspace\{.*?\}").expect("invalid regex"));
static BEGIN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\begin\{.*?\}").expect("invalid regex"));
static END_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\end\{.*?\}").expect("invalid regex"));
static ARRAYCOLSEP_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\arraycolsep.*?\}").expect("invalid regex"));
static COLUMN_SPEC_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{[lcr| ]+\}").expect("invalid regex"));
static SIMPLE_GROUP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{([A-Za-z0-9.+\-]+)\}").expect("invalid regex"));
static OPEN_BRACES_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{+").expect("invalid regex"));
static CLOSE_BRACES_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\}\}+").expect("invalid regex"));
static SHORT_GROUP_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([^{}]{1,160})\}").expect("invalid regex"));
static WHITESPACE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("invalid regex"));

/// `normalized_formula`'s `filter_list`, removed in this order.
const FORMULA_FILTER: [&str; 39] = [
    "\\mathbf",
    "\\mathrm",
    "\\mathnormal",
    "\\mathit",
    "\\mathbb",
    "\\mathcal",
    "\\mathscr",
    "\\mathfrak",
    "\\mathsf",
    "\\mathtt",
    "\\textbf",
    "\\text",
    "\\boldmath",
    "\\boldsymbol",
    "\\operatorname",
    "\\bm",
    "\\symbfit",
    "\\mathbfcal",
    "\\symbf",
    "\\scriptscriptstyle",
    "\\notag",
    "\\setlength",
    "\\coloneqq",
    "\\space",
    "\\thickspace",
    "\\thinspace",
    "\\medspace",
    "\\nobreakspace",
    "\\negmedspace",
    "\\quad",
    "\\qquad",
    "\\enspace",
    "\\substackw",
    " ",
    "$$",
    "\\left",
    "\\right",
    "\\displaystyle",
    "\\text",
];

/// Tokens whose presence in a braced group lets `normalized_formula` unwrap it.
const UNWRAP_TOKENS: [&str; 10] = ["=", "+", "-", "\\\\", "^", "_", "[", "]", "(", ")"];

/// Macros whose text form is made of word characters (what survives `clean_string`).
const WORD_MACROS: [(&str, &str); 75] = [
    ("alpha", "α"),
    ("beta", "β"),
    ("gamma", "γ"),
    ("delta", "δ"),
    ("epsilon", "ϵ"),
    ("varepsilon", "ε"),
    ("zeta", "ζ"),
    ("eta", "η"),
    ("theta", "θ"),
    ("vartheta", "ϑ"),
    ("iota", "ι"),
    ("kappa", "κ"),
    ("lambda", "λ"),
    ("mu", "μ"),
    ("nu", "ν"),
    ("xi", "ξ"),
    ("pi", "π"),
    ("varpi", "ϖ"),
    ("rho", "ρ"),
    ("varrho", "ϱ"),
    ("sigma", "σ"),
    ("varsigma", "ς"),
    ("tau", "τ"),
    ("upsilon", "υ"),
    ("phi", "ϕ"),
    ("varphi", "φ"),
    ("chi", "χ"),
    ("psi", "ψ"),
    ("omega", "ω"),
    ("Gamma", "Γ"),
    ("Delta", "Δ"),
    ("Theta", "Θ"),
    ("Lambda", "Λ"),
    ("Xi", "Ξ"),
    ("Pi", "Π"),
    ("Sigma", "Σ"),
    ("Upsilon", "Υ"),
    ("Phi", "Φ"),
    ("Psi", "Ψ"),
    ("Omega", "Ω"),
    ("ell", "ℓ"),
    ("hbar", "ℏ"),
    ("aleph", "ℵ"),
    ("imath", "ı"),
    ("jmath", "ȷ"),
    ("AA", "Å"),
    ("aa", "å"),
    ("AE", "Æ"),
    ("ae", "æ"),
    ("OE", "Œ"),
    ("oe", "œ"),
    ("O", "Ø"),
    ("o", "ø"),
    ("ss", "ß"),
    ("L", "Ł"),
    ("l", "ł"),
    ("i", "ı"),
    ("j", "ȷ"),
    ("arccos", "arccos"),
    ("arcsin", "arcsin"),
    ("arctan", "arctan"),
    ("cos", "cos"),
    ("cosh", "cosh"),
    ("cot", "cot"),
    ("deg", "deg"),
    ("det", "det"),
    ("exp", "exp"),
    ("lim", "lim"),
    ("ln", "ln"),
    ("log", "log"),
    ("max", "max"),
    ("min", "min"),
    ("sin", "sin"),
    ("sinh", "sinh"),
    ("tan", "tan"),
];

/// pylatexenc 2.10's `unicode_accents_list`: accent macros and the combining mark each puts on
/// every character of its argument.
const ACCENT_MACROS: [(&str, char); 26] = [
    ("'", '\u{301}'),
    ("`", '\u{300}'),
    ("\"", '\u{308}'),
    ("c", '\u{327}'),
    ("^", '\u{302}'),
    ("~", '\u{303}'),
    ("H", '\u{30b}'),
    ("k", '\u{328}'),
    ("=", '\u{304}'),
    ("b", '\u{331}'),
    (".", '\u{307}'),
    ("d", '\u{323}'),
    ("r", '\u{30a}'),
    ("u", '\u{306}'),
    ("v", '\u{30c}'),
    ("vec", '\u{20d7}'),
    ("dot", '\u{307}'),
    ("hat", '\u{302}'),
    ("check", '\u{30c}'),
    ("breve", '\u{306}'),
    ("acute", '\u{301}'),
    ("grave", '\u{300}'),
    ("tilde", '\u{303}'),
    ("bar", '\u{305}'),
    ("ddot", '\u{308}'),
    ("not", '\u{338}'),
];

/// `replace_textcircle`: `\textcircled{x}` and circled digits/letters become their inner character.
pub fn replace_textcircle(text: &str) -> String {
    let text = TEXTCIRCLED_RE.replace_all(text, |captures: &regex::Captures| captures[1].trim().to_string());
    text.chars()
        .map(|character| match u32::from(character) {
            code @ 0x2460..=0x2473 => (code - 0x2460 + 1).to_string(),
            code @ 0x24D0..=0x24E9 => char::from_u32(u32::from('a') + code - 0x24D0)
                .map(String::from)
                .unwrap_or_default(),
            code @ 0x24B6..=0x24CF => char::from_u32(u32::from('A') + code - 0x24B6)
                .map(String::from)
                .unwrap_or_default(),
            _ => character.to_string(),
        })
        .collect()
}

/// `_should_skip_inline_textblock_formula`.
fn should_skip_inline_formula(latex: &str) -> bool {
    let latex = latex.trim();
    if latex.is_empty() {
        return false;
    }
    if latex.chars().count() > 128 {
        return true;
    }
    let complex = [
        r"\begin{",
        r"\end{",
        r"\array",
        r"\matrix",
        r"\tabular",
        r"\cases",
        r"\align",
        r"\\",
        "&",
    ];
    complex.iter().any(|token| latex.contains(token)) || latex.matches('{').count() != latex.matches('}').count()
}

/// `looks_like_plaintext_formula_noise`.
fn looks_like_plaintext_formula_noise(line: &str) -> bool {
    let stripped = line.trim();
    if stripped.chars().count() < 32 || LATEX_SIGNAL_RE.find_iter(stripped).count() > 2 {
        return false;
    }
    if stripped.contains(['{', '}', '$', '^', '_']) {
        return false;
    }
    let commands = [
        r"\frac", r"\sqrt", r"\left", r"\right", r"\begin", r"\end", r"\sum", r"\int", r"\alpha", r"\beta",
    ];
    if commands.iter().any(|token| stripped.contains(token)) {
        return false;
    }
    NATURAL_WORD_RE.find_iter(stripped).count() >= 6 && stripped.matches(' ').count() >= 5
}

/// `looks_like_weak_latex_input` with `latex_type='formula'`.
fn looks_like_weak_latex_input(line: &str) -> bool {
    let stripped = line.trim();
    if stripped.is_empty() || stripped == "\\" || stripped == "\\\\" {
        return true;
    }
    let command_hits = LATEX_COMMAND_RE.find_iter(stripped).count();
    let word_hits = NATURAL_WORD_RE.find_iter(stripped).count();
    let backslash_hits = stripped.matches('\\').count();
    let math_signal_hits = stripped.chars().filter(|c| "{}$^_=&%#".contains(*c)).count();
    (stripped.ends_with('\\') && !stripped.ends_with("\\\\") && command_hits == 0)
        || (backslash_hits > 0 && command_hits == 0 && math_signal_hits == 0)
        || (word_hits >= 2 && command_hits == 0 && math_signal_hits <= 1)
        || (word_hits >= 4 && command_hits <= 1 && math_signal_hits <= 2)
}

/// `braces_balanced`: `\{`-style escapes do not count.
fn braces_balanced(line: &str) -> bool {
    let chars: Vec<char> = line.chars().collect();
    let mut depth = 0i64;
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '\\' && index + 1 < chars.len() && "{}[]()".contains(chars[index + 1]) {
            index += 2;
            continue;
        }
        match chars[index] {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
        index += 1;
    }
    depth == 0
}

fn env_balanced(line: &str) -> bool {
    let mut stack: Vec<&str> = Vec::new();
    for captures in ENV_RE.captures_iter(line) {
        let name = captures.get(2).map_or("", |m| m.as_str());
        if &captures[1] == "begin" {
            stack.push(name);
        } else if stack.pop() != Some(name) {
            return false;
        }
    }
    stack.is_empty()
}

/// `$` signs not preceded by a backslash (`(?<!\\)\$`).
fn unescaped_dollars(line: &str) -> usize {
    let mut previous = None;
    let mut count = 0;
    for character in line.chars() {
        if character == '$' && previous != Some('\\') {
            count += 1;
        }
        previous = Some(character);
    }
    count
}

/// `likely_bad_latex` with `latex_type='formula'` and the default 8000-character limit.
fn likely_bad_latex(line: &str) -> bool {
    let stripped = line.trim();
    if stripped.is_empty() {
        return false;
    }
    stripped.chars().count() > 8000
        || !braces_balanced(stripped)
        || !env_balanced(stripped)
        || LEFT_RE.find_iter(stripped).count() != RIGHT_RE.find_iter(stripped).count()
        || stripped.matches("\\(").count() != stripped.matches("\\)").count()
        || stripped.matches("\\[").count() != stripped.matches("\\]").count()
        || !unescaped_dollars(stripped).is_multiple_of(2)
}

/// What pylatexenc's `LatexNodes2Text` leaves of `latex` once only word characters are kept.
pub fn latex_to_text(latex: &str) -> String {
    let chars: Vec<char> = latex.chars().collect();
    let mut out = String::new();
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '\\' => {
                let name_start = index + 1;
                let mut name_end = name_start;
                while name_end < chars.len() && chars[name_end].is_ascii_alphabetic() {
                    name_end += 1;
                }
                let name_end = if name_end == name_start {
                    (name_start + 1).min(chars.len())
                } else {
                    name_end
                };
                let name: String = chars[name_start..name_end].iter().collect();
                if let Some((_, combining)) = ACCENT_MACROS.iter().find(|(macro_name, _)| *macro_name == name) {
                    let (argument, next) = accent_argument(&chars, name_end);
                    out.push_str(&accented(&argument, *combining));
                    index = next;
                    continue;
                }
                if !chars.get(name_start).is_some_and(char::is_ascii_alphabetic) {
                    match chars.get(name_start) {
                        Some('\\') => out.push('\n'),
                        Some(',' | ';' | ':' | '!' | ' ') => out.push(' '),
                        Some(other) => out.push(*other),
                        None => {}
                    }
                    index = name_start + 1;
                    continue;
                }
                if let Some((_, text)) = WORD_MACROS.iter().find(|(macro_name, _)| *macro_name == name) {
                    out.push_str(text);
                }
                index = name_end;
            }
            '{' | '}' => index += 1,
            '%' => {
                while index < chars.len() && chars[index] != '\n' {
                    index += 1;
                }
            }
            '~' => {
                out.push('\u{a0}');
                index += 1;
            }
            other => {
                out.push(other);
                index += 1;
            }
        }
    }
    out
}

/// The text of the argument an accent macro takes at `start`, and where it ends: after optional
/// whitespace, a braced group, one macro token or one character (pylatexenc's
/// `get_latex_expression`).
fn accent_argument(chars: &[char], start: usize) -> (String, usize) {
    let mut index = start;
    while index < chars.len() && chars[index].is_whitespace() {
        index += 1;
    }
    match chars.get(index) {
        None | Some('}') => (String::new(), index),
        Some('{') => match balanced_group_end(chars, index) {
            Some(end) => (
                latex_to_text(&chars[index + 1..end - 1].iter().collect::<String>()),
                end,
            ),
            None => (
                latex_to_text(&chars[index + 1..].iter().collect::<String>()),
                chars.len(),
            ),
        },
        Some('\\') => {
            let mut end = index + 1;
            while end < chars.len() && chars[end].is_ascii_alphabetic() {
                end += 1;
            }
            let end = if end == index + 1 {
                (end + 1).min(chars.len())
            } else {
                end
            };
            (latex_to_text(&chars[index..end].iter().collect::<String>()), end)
        }
        Some(character) => (latex_to_text(&character.to_string()), index + 1),
    }
}

/// pylatexenc's `make_accented_char`: the combining mark follows every character of the stripped
/// argument (dotless i and j regain their dot first), each pair NFC-composed.
fn accented(argument: &str, combining: char) -> String {
    argument
        .trim()
        .chars()
        .flat_map(|character| {
            let base = match character {
                'ı' => 'i',
                'ȷ' => 'j',
                other => other,
            };
            [base, combining].into_iter().nfc()
        })
        .collect()
}

/// `safe_latex_to_text(latex, fallback=latex, latex_type='formula')`.
fn safe_latex_to_text(latex: &str) -> String {
    let stripped = latex.trim();
    if stripped.is_empty() {
        return latex.to_string();
    }
    if !stripped.contains(['\\', '{', '}', '$']) {
        return stripped.to_string();
    }
    if looks_like_plaintext_formula_noise(stripped)
        || looks_like_weak_latex_input(stripped)
        || likely_bad_latex(stripped)
    {
        return latex.to_string();
    }
    latex_to_text(stripped)
}

/// `textblock2unicode`: inline formulas with `\`, `^` or `_` become text.
pub fn textblock_to_unicode(text: &str) -> String {
    let text = replace_textcircle(text);
    INLINE_MATH_RE
        .replace_all(&text, |captures: &regex::Captures| {
            let whole = captures[0].to_string();
            let content = captures.get(1).or_else(|| captures.get(2)).map_or("", |m| m.as_str());
            let mut clean = ESCAPED_SPECIAL_RE.replace_all(content, "").into_owned();
            if !clean.contains(['\\', '^', '_']) {
                return whole;
            }
            if clean.ends_with('\\') {
                clean.push(' ');
            }
            if should_skip_inline_formula(&clean) {
                return whole;
            }
            safe_latex_to_text(&clean).trim().to_string()
        })
        .into_owned()
}

/// `clean_string`: only word characters (and CJK ideographs) remain.
pub fn clean_string(text: &str) -> String {
    let text = replace_textcircle(text);
    let text = ["\\t", "\\n", "\t", "\n", "/t", "/n"]
        .iter()
        .fold(text, |text, token| text.replace(token, ""));
    text.chars()
        .filter(|c| c.is_alphanumeric() || *c == '_' || ('\u{4e00}'..='\u{9fff}').contains(c))
        .collect()
}

/// Upstream's `normalized_text`: the form text blocks are matched and scored on.
pub fn normalized_text(text: &str) -> String {
    clean_string(&textblock_to_unicode(text))
}

/// `strip_formula_delimiters`.
pub fn strip_formula_delimiters(text: &str) -> String {
    let mut text = text.trim().trim_matches('\n').to_string();
    let pairs = [("$$", "$$"), ("\\[", "\\]"), ("\\(", "\\)"), ("$", "$")];
    'strip: while !text.is_empty() {
        for (left, right) in pairs {
            if text.starts_with(left) && text.ends_with(right) && text.len() >= left.len() + right.len() {
                text = text[left.len()..text.len() - right.len()].trim().to_string();
                continue 'strip;
            }
        }
        break;
    }
    text
}

/// End of the balanced brace group opening at `open` (a `{`), or `None` when it never closes.
fn balanced_group_end(chars: &[char], open: usize) -> Option<usize> {
    let mut depth = 1;
    let mut index = open + 1;
    while index < chars.len() && depth > 0 {
        match chars[index] {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        index += 1;
    }
    (depth == 0).then_some(index)
}

/// `_strip_command_with_balanced_group`: `\command{...}` removed with its group.
fn strip_command_with_group(text: &str, command: &str) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    let token: Vec<char> = format!("{command}{{").chars().collect();
    let command_len = command.chars().count();
    while let Some(start) = chars.windows(token.len()).position(|window| window == token.as_slice()) {
        match balanced_group_end(&chars, start + token.len() - 1) {
            Some(end) => {
                chars.drain(start..end);
            }
            None => {
                chars.drain(start..start + command_len);
                break;
            }
        }
    }
    chars.into_iter().collect()
}

/// `_strip_command_with_optional_star_and_balanced_group`, as `strip_formula_tags` uses it for `\tag`.
fn strip_command_with_optional_star(text: &str, command: &str) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    let command: Vec<char> = command.chars().collect();
    let mut search_from = 0;
    while let Some(start) =
        (search_from..chars.len().saturating_sub(command.len() - 1)).find(|&at| chars[at..].starts_with(&command))
    {
        let mut index = start + command.len();
        if index < chars.len() && chars[index].is_alphabetic() {
            search_from = index;
            continue;
        }
        while index < chars.len() && chars[index].is_whitespace() {
            index += 1;
        }
        if index < chars.len() && chars[index] == '*' {
            index += 1;
            while index < chars.len() && chars[index].is_whitespace() {
                index += 1;
            }
        }
        if index >= chars.len() || chars[index] != '{' {
            search_from = start + command.len();
            continue;
        }
        match balanced_group_end(&chars, index) {
            Some(end) => {
                chars.drain(start..end);
            }
            None => {
                chars.drain(start..start + command.len());
            }
        }
        search_from = start;
    }
    chars.into_iter().collect()
}

/// `strip_formula_tags`.
pub fn strip_formula_tags(text: &str) -> String {
    strip_command_with_optional_star(text, "\\tag")
        .replace("\\notag", "")
        .replace("\\nonumber", "")
}

/// The first `\[...\]` or `\(...\)` (content on one line, closer not escaped), as upstream's
/// `\\\[(.+?)(?<!\\)\\\]|\\\((.+?)(?<!\\)\\\)` search finds it.
fn first_bracketed_math(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    for start in 0..chars.len().saturating_sub(1) {
        if chars[start] != '\\' {
            continue;
        }
        let close = match chars[start + 1] {
            '[' => ']',
            '(' => ')',
            _ => continue,
        };
        let content_start = start + 2;
        let mut index = content_start + 1;
        while index + 1 < chars.len() && chars[index - 1] != '\n' {
            if chars[index] == '\\' && chars[index + 1] == close && chars[index - 1] != '\\' {
                return Some(chars[content_start..index].iter().collect());
            }
            index += 1;
        }
    }
    None
}

/// Remove `&` not preceded by a backslash (`(?<!\\)&`).
fn remove_unescaped_ampersands(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous = None;
    for character in text.chars() {
        if !(character == '&' && previous != Some('\\')) {
            out.push(character);
        }
        previous = Some(character);
    }
    out
}

/// Upstream's `normalized_formula`: the form display formulas are matched and scored on.
pub fn normalized_formula(text: &str) -> String {
    let text = replace_textcircle(text);
    let text = strip_formula_delimiters(&text);
    let mut text = strip_formula_tags(&text);
    if let Some(inner) = first_bracketed_math(&text) {
        text = inner.trim().to_string();
    }
    let text = strip_command_with_group(&text, "\\phantom");
    let text = PUNCTUATION_SPACE_RE.replace_all(&text, "");
    let text = remove_unescaped_ampersands(&text)
        .replace("\\mid", "|")
        .replace("\\vert", "|")
        .replace("\\{", "")
        .replace("\\}", "")
        .replace('~', "");
    let text = HSPACE_RE.replace_all(&text, "");
    let text = BEGIN_RE.replace_all(&text, "");
    let text = END_RE.replace_all(&text, "");
    let text = ARRAYCOLSEP_RE.replace_all(&text, "");
    let text = COLUMN_SPEC_RE.replace_all(&text, "");
    let mut text = text.trim_matches('.').to_string();
    for token in FORMULA_FILTER {
        text = text.replace(token, "");
    }
    loop {
        let previous = text.clone();
        text = SIMPLE_GROUP_RE.replace_all(&text, "$1").into_owned();
        text = text.replace("{}", "");
        text = OPEN_BRACES_RE.replace_all(&text, "{").into_owned();
        text = CLOSE_BRACES_RE.replace_all(&text, "}").into_owned();
        text = SHORT_GROUP_RE
            .replace_all(&text, |captures: &regex::Captures| {
                let inner = &captures[1];
                if UNWRAP_TOKENS.iter().any(|token| inner.contains(token)) {
                    inner.to_string()
                } else {
                    captures[0].to_string()
                }
            })
            .into_owned();
        if text == previous {
            break;
        }
    }
    WHITESPACE_RE.replace_all(&text.to_lowercase(), "").into_owned()
}

#[cfg(test)]
#[path = "latex_text/tests.rs"]
mod tests;

//! LaTeX command processing.
//!
//! This module handles inline LaTeX commands like formatting (\textbf, \emph, etc.),
//! math mode ($...$), and other inline elements.

use super::utilities::read_braced_from_chars;

/// Processes a line of LaTeX, handling commands and inline math.
///
/// Recursively processes nested commands and preserves math mode content.
pub(crate) fn process_line(line: &str) -> String {
    let line = super::utilities::resolve_text_symbols(line);
    let mut result = String::new();
    let mut chars = line.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let mut cmd = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_alphabetic() {
                    cmd.push(chars.next().unwrap());
                } else {
                    break;
                }
            }

            process_command(&cmd, &mut chars, &mut result);
        } else if ch == '$' {
            result.push(ch);
            while let Some(&c) = chars.peek() {
                result.push(chars.next().unwrap());
                if c == '$' {
                    break;
                }
            }
        } else {
            result.push(ch);
        }
    }

    result
}

/// Processes a single LaTeX command.
///
/// Handles formatting commands (\textbf, \emph, etc.) and extracts their content.
fn process_command(cmd: &str, chars: &mut std::iter::Peekable<std::str::Chars>, result: &mut String) {
    match cmd {
        "textbf" | "textit" | "emph" | "underline" | "sout" | "mbox" | "hbox" | "vbox" | "text" | "mathrm"
        | "mathbf" | "mathit" | "mathsf" | "mathtt" | "boldsymbol" | "textrm" | "textsf" => {
            push_processed_argument(chars, result);
        }
        "texttt" | "url" | "ensuremath" | "textsuperscript" | "textsubscript" => push_raw_argument(chars, result),
        "font" => skip_to_next_command(chars),
        "usepackage" | "documentclass" | "pagestyle" | "setlength" | "newcommand" | "renewcommand" | "def" | "let"
        | "input" | "include" | "bibliography" | "bibliographystyle" | "graphicspath" | "geometry" | "hypersetup"
        | "rule" | "hspace" | "vspace" | "addtolength" | "setcounter" | "addtocounter" | "value"
        | "VerbatimFootnotes" | "numberwithin" => skip_arguments(chars),
        "cite" | "citep" | "citet" | "citealp" | "citeauthor" | "citeyear" => {
            skip_optional_argument(chars);
            push_bracketed_argument(chars, result);
        }
        "ref" | "eqref" | "pageref" | "autoref" | "cref" | "Cref" | "nameref" => {
            push_bracketed_argument(chars, result);
        }
        "label" => {
            read_braced_from_chars(chars);
        }
        "href" => push_link(chars, result),
        "footnote" | "footnotetext" => push_footnote(chars, result),
        "textgreater" => push_symbol(chars, result, '>'),
        "textless" => push_symbol(chars, result, '<'),
        "textbackslash" => push_symbol(chars, result, '\\'),
        "ldots" | "dots" => push_symbol(chars, result, '\u{2026}'),
        "textendash" => push_symbol(chars, result, '\u{2013}'),
        "textemdash" => push_symbol(chars, result, '\u{2014}'),
        "par" | "noindent" | "newline" | "linebreak" | "pagebreak" | "newpage" | "clearpage" | "cleardoublepage"
        | "bigskip" | "medskip" | "smallskip" | "vfill" | "hfill" | "centering" | "raggedright" | "raggedleft"
        | "maketitle" | "tableofcontents" | "listoffigures" | "listoftables" | "appendix" | "indent" | "relax"
        | "protect" | "nobreak" | "allowbreak" | "sloppy" | "fussy" | "normalsize" | "small" | "footnotesize"
        | "large" | "Large" | "LARGE" | "huge" | "Huge" | "tiny" | "scriptsize" | "doublespacing" | "singlespacing"
        | "onehalfspacing" => {}
        _ => {
            if chars.peek() == Some(&'{') {
                push_processed_argument(chars, result);
            }
        }
    }
}

/// Appends the command's argument with its own commands processed.
fn push_processed_argument(chars: &mut std::iter::Peekable<std::str::Chars>, result: &mut String) {
    if let Some(content) = read_braced_from_chars(chars) {
        result.push_str(&process_line(&content));
    }
}

/// Appends the command's argument as written.
fn push_raw_argument(chars: &mut std::iter::Peekable<std::str::Chars>, result: &mut String) {
    if let Some(content) = read_braced_from_chars(chars) {
        result.push_str(&content);
    }
}

/// Appends a citation key or reference label in square brackets.
fn push_bracketed_argument(chars: &mut std::iter::Peekable<std::str::Chars>, result: &mut String) {
    if let Some(key) = read_braced_from_chars(chars) {
        result.push('[');
        result.push_str(&key);
        result.push(']');
    }
}

/// Appends the symbol a command stands for, consuming an empty argument such as `\dots{}`.
fn push_symbol(chars: &mut std::iter::Peekable<std::str::Chars>, result: &mut String, symbol: char) {
    if chars.peek() == Some(&'{') {
        read_braced_from_chars(chars);
    }
    result.push(symbol);
}

/// Appends `\href{url}{text}` as `text (url)`.
fn push_link(chars: &mut std::iter::Peekable<std::str::Chars>, result: &mut String) {
    let url = read_braced_from_chars(chars);
    let text = read_braced_from_chars(chars);
    match (text, url) {
        (Some(text), Some(url)) => {
            result.push_str(&process_line(&text));
            result.push_str(" (");
            result.push_str(&url);
            result.push(')');
        }
        (Some(text), None) => result.push_str(&process_line(&text)),
        (None, Some(url)) => result.push_str(&url),
        _ => {}
    }
}

/// Appends a footnote inline, in parentheses.
fn push_footnote(chars: &mut std::iter::Peekable<std::str::Chars>, result: &mut String) {
    if let Some(content) = read_braced_from_chars(chars) {
        let processed = process_line(&content);
        result.push_str(" (");
        result.push_str(&processed);
        result.push(')');
    }
}

/// Drops everything up to the next command.
fn skip_to_next_command(chars: &mut std::iter::Peekable<std::str::Chars>) {
    while let Some(&c) = chars.peek() {
        if c == '\\' {
            break;
        }
        chars.next();
    }
}

/// Drops the `[...]` argument at the cursor, if there is one.
fn skip_optional_argument(chars: &mut std::iter::Peekable<std::str::Chars>) {
    if chars.peek() == Some(&'[') {
        chars.next();
        while let Some(&c) = chars.peek() {
            chars.next();
            if c == ']' {
                break;
            }
        }
    }
}

/// Drops every `[...]` and `{...}` argument of a command that produces no text.
fn skip_arguments(chars: &mut std::iter::Peekable<std::str::Chars>) {
    while chars.peek() == Some(&'{') || chars.peek() == Some(&'[') {
        if chars.peek() == Some(&'[') {
            skip_optional_argument(chars);
        } else {
            read_braced_from_chars(chars);
        }
    }
}

//! The coordinate reference system named by a `.prj` sidecar, which holds it as well-known
//! text (OGC 01-009 WKT, the ESRI dialect of it, or OGC 18-010 WKT 2).

use super::{clip, parse_error};
use crate::Result;

/// A CRS definition is a few kilobytes at most.
const MAX_PRJ_BYTES: usize = 64 * 1024;

pub(super) struct Crs {
    kind: &'static str,
    name: String,
    /// Only the code the text states for the whole system; ESRI files state none.
    epsg: Option<u32>,
}

impl Crs {
    pub(super) fn label(&self) -> String {
        match self.epsg {
            Some(code) => format!("{} (EPSG:{code})", self.name),
            None => self.name.clone(),
        }
    }

    pub(super) fn metadata(&self) -> serde_json::Value {
        let mut value = serde_json::json!({ "type": self.kind, "name": self.name });
        if let Some(code) = self.epsg {
            value["epsg"] = code.into();
        }
        value
    }
}

fn kind_of(keyword: &str) -> Option<&'static str> {
    Some(match keyword.to_ascii_uppercase().as_str() {
        "GEOGCS" | "GEOGCRS" | "GEOGRAPHICCRS" => "geographic",
        "PROJCS" | "PROJCRS" | "PROJECTEDCRS" => "projected",
        "GEODCRS" | "GEODETICCRS" => "geodetic",
        "GEOCCS" => "geocentric",
        "COMPD_CS" | "COMPOUNDCRS" => "compound",
        "VERT_CS" | "VERTCRS" | "VERTICALCRS" => "vertical",
        "LOCAL_CS" | "ENGCRS" | "ENGINEERINGCRS" => "engineering",
        _ => return None,
    })
}

#[derive(PartialEq)]
enum Token<'a> {
    Word(&'a str),
    Quoted(std::borrow::Cow<'a, str>),
    Open,
    Close,
}

/// The next token and the text after it, skipping commas and whitespace. `None` at the end of
/// the text or inside an unterminated string.
fn next_token(text: &str) -> Option<(Token<'_>, &str)> {
    let text = text.trim_start_matches(|c: char| c == ',' || c.is_whitespace());
    let first = text.chars().next()?;
    match first {
        '[' | '(' => Some((Token::Open, &text[1..])),
        ']' | ')' => Some((Token::Close, &text[1..])),
        '"' => {
            // A literal quote inside a string is written as two (OGC 18-010, 6.3.5). ~keep
            let mut end = 1;
            loop {
                end += text[end..].find('"')?;
                if text[end + 1..].starts_with('"') {
                    end += 2;
                } else {
                    break;
                }
            }
            let inner = &text[1..end];
            let value = if inner.contains("\"\"") {
                std::borrow::Cow::Owned(inner.replace("\"\"", "\""))
            } else {
                std::borrow::Cow::Borrowed(inner)
            };
            Some((Token::Quoted(value), &text[end + 1..]))
        }
        _ => {
            let end = text
                .find(|c: char| matches!(c, ',' | '[' | ']' | '(' | ')' | '"') || c.is_whitespace())
                .unwrap_or(text.len());
            Some((Token::Word(&text[..end]), &text[end..]))
        }
    }
}

/// The code of an `AUTHORITY["EPSG","4326"]` or `ID["EPSG",4326]` node, given the text after
/// its keyword.
fn epsg_code(text: &str) -> Option<u32> {
    let (Token::Open, text) = next_token(text)? else {
        return None;
    };
    let (Token::Quoted(authority), text) = next_token(text)? else {
        return None;
    };
    let (code_token, _) = next_token(text)?;
    let code = match &code_token {
        Token::Quoted(code) => code.as_ref(),
        Token::Word(code) => code,
        _ => return None,
    };
    authority
        .eq_ignore_ascii_case("EPSG")
        .then(|| code.parse().ok())
        .flatten()
}

pub(super) fn parse_prj(content: &[u8]) -> Result<Crs> {
    if content.len() > MAX_PRJ_BYTES {
        return Err(parse_error(format!("larger than {MAX_PRJ_BYTES} bytes")));
    }
    let text = String::from_utf8_lossy(content);
    parse_wkt(text.trim_start_matches('\u{feff}'))
        .ok_or_else(|| parse_error("not a well-known text coordinate reference system"))
}

/// `None` unless the text is one complete node whose keyword names a CRS.
fn parse_wkt(text: &str) -> Option<Crs> {
    let (Token::Word(keyword), rest) = next_token(text)? else {
        return None;
    };
    let kind = kind_of(keyword)?;
    let (Token::Open, rest) = next_token(rest)? else {
        return None;
    };
    let (Token::Quoted(name), mut rest) = next_token(rest)? else {
        return None;
    };
    let mut depth = 1_usize;
    let mut epsg = None;
    while depth > 0 {
        let (token, after) = next_token(rest)?;
        match token {
            Token::Open => depth += 1,
            Token::Close => depth -= 1,
            Token::Word(word)
                if depth == 1 && (word.eq_ignore_ascii_case("AUTHORITY") || word.eq_ignore_ascii_case("ID")) =>
            {
                epsg = epsg.or_else(|| epsg_code(after));
            }
            Token::Word(_) | Token::Quoted(_) => {}
        }
        rest = after;
    }
    Some(Crs {
        kind,
        name: clip(&name),
        epsg,
    })
}

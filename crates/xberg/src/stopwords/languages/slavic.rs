//! Slavic language stopwords.
//!
//! Includes: Russian (ru), Polish (pl), Czech (cs), Ukrainian (uk),
//! Bulgarian (bg), Slovak (sk), Croatian (hr), Slovenian (sl).

/// Embeds each language's JSON list as a `(code, json)` pair; nothing is parsed here.
macro_rules! embed_sources {
    ($($lang:literal),* $(,)?) => {
        &[
            $(($lang, include_str!(concat!("../../../stopwords/", $lang, "_stopwords.json")))),*
        ]
    };
}

/// Embedded `(language code, JSON array of words)` pairs for this family.
pub(in crate::stopwords) const SOURCES: &[(&str, &str)] =
    embed_sources!("ru", "pl", "cs", "uk", "bg", "sk", "hr", "sl");

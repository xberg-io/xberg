//! Romance language stopwords.
//!
//! Includes: French (fr), Spanish (es), Italian (it), Portuguese (pt),
//! Romanian (ro), Catalan (ca), Galician (gl).

/// Embeds each language's JSON list as a `(code, json)` pair; nothing is parsed here.
macro_rules! embed_sources {
    ($($lang:literal),* $(,)?) => {
        &[
            $(($lang, include_str!(concat!("../../../stopwords/", $lang, "_stopwords.json")))),*
        ]
    };
}

/// Embedded `(language code, JSON array of words)` pairs for this family.
pub(in crate::stopwords) const SOURCES: &[(&str, &str)] = embed_sources!("fr", "es", "it", "pt", "ro", "ca", "gl");

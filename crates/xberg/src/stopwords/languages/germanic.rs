//! Germanic language stopwords.
//!
//! Includes: English (en), German (de), Dutch (nl), Swedish (sv),
//! Norwegian (no), Danish (da), Afrikaans (af).

/// Embeds each language's JSON list as a `(code, json)` pair; nothing is parsed here.
macro_rules! embed_sources {
    ($($lang:literal),* $(,)?) => {
        &[
            $(($lang, include_str!(concat!("../../../stopwords/", $lang, "_stopwords.json")))),*
        ]
    };
}

/// Embedded `(language code, JSON array of words)` pairs for this family.
pub(in crate::stopwords) const SOURCES: &[(&str, &str)] = embed_sources!("en", "de", "nl", "sv", "no", "da", "af");

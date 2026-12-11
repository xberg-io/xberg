//! Asian language stopwords.
//!
//! Includes: Chinese (zh), Japanese (ja), Korean (ko), Thai (th),
//! Vietnamese (vi), Hindi (hi), Bengali (bn), Gujarati (gu),
//! Kannada (kn), Malayalam (ml), Marathi (mr), Tamil (ta),
//! Telugu (te), Nepali (ne), Sinhala (si), Urdu (ur).

/// Embeds each language's JSON list as a `(code, json)` pair; nothing is parsed here.
macro_rules! embed_sources {
    ($($lang:literal),* $(,)?) => {
        &[
            $(($lang, include_str!(concat!("../../../stopwords/", $lang, "_stopwords.json")))),*
        ]
    };
}

/// Embedded `(language code, JSON array of words)` pairs for this family.
pub(in crate::stopwords) const SOURCES: &[(&str, &str)] = embed_sources!(
    "zh", "ja", "ko", "th", "vi", "hi", "bn", "gu", "kn", "ml", "mr", "ta", "te", "ne", "si", "ur"
);

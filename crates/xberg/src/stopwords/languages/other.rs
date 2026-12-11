//! Other language stopwords.
//!
//! Includes: Arabic (ar), Hebrew (he), Turkish (tr), Persian (fa),
//! Kurdish (ku), Armenian (hy), Estonian (et), Basque (eu),
//! Breton (br), Esperanto (eo), Finnish (fi), Irish (ga),
//! Hungarian (hu), Indonesian (id), Latin (la), Lithuanian (lt),
//! Latvian (lv), Malay (ms), Tagalog (tl), Greek (el),
//! Hausa (ha), Swahili (sw), Yoruba (yo), Zulu (zu),
//! Somali (so), Sesotho (st).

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
    "ar", "he", "tr", "fa", "ku", "hy", "et", "eu", "br", "eo", "fi", "ga", "hu", "id", "la", "lt", "lv", "ms", "tl",
    "el", "ha", "sw", "yo", "zu", "so", "st"
);

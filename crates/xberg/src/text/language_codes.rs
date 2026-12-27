//! The one table of language codes, shared by stopword lookup and the OCR backends.
//!
//! `ExtractedDocument::detected_languages` carries ISO 639-3, while the stopword lists are keyed
//! by ISO 639-1 and OCR backends accept either, ISO 639-2/B, locales or engine names.

/// `(ISO 639-3, ISO 639-1, other spellings)`. Spellings use `_` where a caller may write `-`.
const LANGUAGES: &[(&str, &str, &[&str])] = &[
    ("afr", "af", &[]),
    ("aka", "ak", &[]),
    ("amh", "am", &[]),
    ("ara", "ar", &["arb", "arabic"]),
    ("aze", "az", &[]),
    ("bel", "be", &["belarusian"]),
    ("ben", "bn", &[]),
    ("bos", "bs", &[]),
    ("bre", "br", &[]),
    ("bul", "bg", &[]),
    ("cat", "ca", &[]),
    ("ces", "cs", &["cze", "czech"]),
    (
        "cmn",
        "zh",
        &[
            "zho",
            "chi",
            "ch",
            "chs",
            "chinese",
            "chinese_cht",
            "chinese_simplified",
            "simplified_chinese",
        ],
    ),
    ("cym", "cy", &["wel"]),
    ("dan", "da", &["danish"]),
    ("deu", "de", &["ger", "german"]),
    ("ell", "el", &["gre", "greek"]),
    ("eng", "en", &["english"]),
    ("epo", "eo", &[]),
    ("est", "et", &["ekk"]),
    ("eus", "eu", &["baq"]),
    ("fin", "fi", &["finnish"]),
    ("fra", "fr", &["fre", "french"]),
    ("gle", "ga", &[]),
    ("glg", "gl", &[]),
    ("guj", "gu", &[]),
    ("hau", "ha", &[]),
    ("heb", "he", &[]),
    ("hin", "hi", &["hindi"]),
    ("hrv", "hr", &["croatian"]),
    ("hun", "hu", &["hungarian"]),
    ("hye", "hy", &["arm"]),
    ("ind", "id", &["indonesian"]),
    ("isl", "is", &["ice"]),
    ("ita", "it", &["italian"]),
    ("jav", "jv", &[]),
    ("jpn", "ja", &["japan", "japanese"]),
    ("kan", "kn", &["kannada"]),
    ("kat", "ka", &["geo"]),
    ("khm", "km", &[]),
    ("kor", "ko", &["korean"]),
    ("kur", "ku", &["kmr"]),
    ("lat", "la", &[]),
    ("lav", "lv", &["lvs"]),
    ("lit", "lt", &[]),
    ("mal", "ml", &[]),
    ("mar", "mr", &["marathi"]),
    ("mkd", "mk", &["mac"]),
    ("mlt", "mt", &[]),
    ("mon", "mn", &[]),
    ("mri", "mi", &["mao"]),
    ("msa", "ms", &["may", "zsm", "malay"]),
    ("mya", "my", &["bur"]),
    ("nep", "ne", &["nepali"]),
    ("nld", "nl", &["dut", "dutch"]),
    ("nno", "nn", &[]),
    ("nob", "nb", &[]),
    ("nor", "no", &["norwegian"]),
    ("oci", "oc", &[]),
    ("ori", "or", &[]),
    ("pan", "pa", &[]),
    ("pes", "fa", &["fas", "per", "persian"]),
    ("pli", "pi", &[]),
    ("pol", "pl", &["polish"]),
    ("por", "pt", &["portuguese"]),
    ("ron", "ro", &["rum", "romanian"]),
    ("rus", "ru", &["russian"]),
    ("san", "sa", &["sanskrit"]),
    ("sin", "si", &[]),
    ("slk", "sk", &["slo", "slovak"]),
    ("slv", "sl", &[]),
    ("sna", "sn", &[]),
    ("som", "so", &[]),
    ("sot", "st", &[]),
    ("spa", "es", &["spanish"]),
    ("sqi", "sq", &["alb"]),
    ("srp", "sr", &["rs_latin", "rs_cyrillic"]),
    ("swa", "sw", &["swh"]),
    ("swe", "sv", &["swedish"]),
    ("tam", "ta", &["tamil"]),
    ("tel", "te", &["telugu"]),
    ("tgk", "tg", &["tjk"]),
    ("tgl", "tl", &["fil"]),
    ("tha", "th", &["thai"]),
    ("tuk", "tk", &[]),
    ("tur", "tr", &["turkish"]),
    ("ukr", "uk", &["ukrainian"]),
    ("urd", "ur", &["urdu"]),
    ("uzb", "uz", &[]),
    ("vie", "vi", &["vietnamese"]),
    ("yid", "yi", &[]),
    ("yor", "yo", &[]),
    ("zul", "zu", &[]),
];

/// The table row for `code`: a whole spelling first, then the primary subtag, so that a locale
/// or a script or orthography suffix (`en-US`, `chi_sim`, `deu_frak`) is ignored.
pub(crate) fn find(code: &str) -> Option<(&'static str, &'static str)> {
    let lower = code.to_ascii_lowercase().replace('-', "_");
    let primary = lower
        .split(|c: char| !c.is_ascii_alphabetic())
        .next()
        .unwrap_or_default();
    [lower.as_str(), primary].into_iter().find_map(|candidate| {
        LANGUAGES
            .iter()
            .find(|(iso3, iso1, others)| *iso3 == candidate || *iso1 == candidate || others.contains(&candidate))
            .map(|(iso3, iso1, _)| (*iso3, *iso1))
    })
}

/// The ISO 639-3 codes of OCR languages. Every alias the OCR language table knows is read as its
/// model name, which is itself the ISO 639-3 code where this table has no row for it. A value that
/// names no known language (a script group such as `latin`, or `osd`) is kept unchanged.
#[cfg(any(
    test,
    paddle_ocr,
    all(sceptre_ocr, not(target_arch = "wasm32")),
    feature = "ocr-candle-trocr",
    feature = "ocr-candle-paddleocr-vl",
    all(
        not(target_arch = "wasm32"),
        any(feature = "ocr-candle-glm", feature = "ocr-candle-deepseek", feature = "liter-llm")
    )
))]
pub(crate) fn to_iso639_3(languages: &[String]) -> Vec<String> {
    languages
        .iter()
        .map(|code| {
            let model = crate::ocr_language::tesseract_name(code);
            find(model).map_or_else(|| model.to_string(), |(iso3, _)| iso3.to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_map_ocr_spellings_to_iso_639_3() {
        for (code, expected) in [
            ("en", "eng"),
            ("eng", "eng"),
            ("ch", "cmn"),
            ("chi_sim", "cmn"),
            ("chi_tra", "cmn"),
            ("zh", "cmn"),
            ("japan", "jpn"),
            ("jpn_vert", "jpn"),
            ("german", "deu"),
            ("ger", "deu"),
            ("deu_frak", "deu"),
            ("pt-BR", "por"),
            ("latin", "latin"),
            ("osd", "osd"),
            ("Custom_Model", "Custom_Model"),
        ] {
            assert_eq!(to_iso639_3(&[code.to_string()]), [expected], "{code}");
        }
    }

    #[test]
    fn should_give_every_alias_of_a_model_the_code_of_the_model() {
        for language in crate::ocr_language::all() {
            let Some(model) = language.tesseract else {
                continue;
            };
            let expected = to_iso639_3(&[model.to_string()]);
            for name in language.names() {
                assert_eq!(to_iso639_3(&[name.to_string()]), expected, "{name}");
            }
        }
        for (name, expected) in [
            ("bulgarian", "bul"),
            ("welsh", "cym"),
            ("Afrikaans", "afr"),
            ("assamese", "asm"),
            ("farsi", "pes"),
            ("tagalog", "tgl"),
        ] {
            assert_eq!(to_iso639_3(&[name.to_string()]), [expected], "{name}");
        }
    }

    #[test]
    fn should_name_each_spelling_in_one_row_only() {
        let mut seen = ahash::AHashSet::new();
        for (iso3, iso1, others) in LANGUAGES {
            for spelling in [iso3, iso1].into_iter().chain(others.iter()) {
                assert!(seen.insert(*spelling), "{spelling} appears twice");
            }
        }
    }
}

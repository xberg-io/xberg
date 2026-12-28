//! The one table of OCR languages, shared by every backend.
//!
//! Tesseract model names are canonical; ISO 639 codes and English names are aliases of them.
//! A language a backend cannot read is a validation error. Ungated, so that configuration
//! validation gives the same answer in every build.

use crate::plugins::registry::{PADDLE_OCR, SCEPTRE, TESSERACT, canonical_builtin_name};
use crate::{Result, XbergError};

/// A writing system, as far as OCR output can be told apart by code points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Script {
    Latin,
    Cyrillic,
    Greek,
    Arabic,
    Hebrew,
    Devanagari,
    Thai,
    Han,
    Kana,
    Hangul,
}

/// A Sceptre recognition model, independent of the `sceptre` crate being compiled in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SceptreGroup {
    English,
    Latin,
    ChineseSimplified,
    Japanese,
    Korean,
    Telugu,
    Kannada,
    Cyrillic,
}

/// One language, or one model family that a backend accepts by name.
pub(crate) struct OcrLanguage {
    /// Traineddata name, `None` when Tesseract has no model under any of these names.
    pub(crate) tesseract: Option<&'static str>,
    aliases: &'static [&'static str],
    /// Empty when the scripts of the language are not judged.
    #[cfg_attr(not(feature = "ocr-candle"), allow(dead_code))]
    pub(crate) scripts: &'static [Script],
    /// PaddleOCR language code.
    pub(crate) paddle: Option<&'static str>,
    pub(crate) sceptre: Option<SceptreGroup>,
}

impl OcrLanguage {
    const fn scripts(mut self, scripts: &'static [Script]) -> Self {
        self.scripts = scripts;
        self
    }

    const fn paddle(mut self, code: &'static str) -> Self {
        self.paddle = Some(code);
        self
    }

    const fn sceptre(mut self, group: SceptreGroup) -> Self {
        self.sceptre = Some(group);
        self
    }

    /// The canonical name, when there is one, followed by the aliases.
    pub(crate) fn names(&self) -> impl Iterator<Item = &'static str> {
        self.tesseract.into_iter().chain(self.aliases.iter().copied())
    }
}

/// A language with a Tesseract model.
const fn model(tesseract: &'static str, aliases: &'static [&'static str]) -> OcrLanguage {
    OcrLanguage {
        tesseract: Some(tesseract),
        aliases,
        scripts: &[],
        paddle: None,
        sceptre: None,
    }
}

/// A name without a Tesseract model.
const fn family(aliases: &'static [&'static str]) -> OcrLanguage {
    OcrLanguage {
        tesseract: None,
        aliases,
        scripts: &[],
        paddle: None,
        sceptre: None,
    }
}

const LATIN: &[Script] = &[Script::Latin];
const CYRILLIC: &[Script] = &[Script::Cyrillic];
const ARABIC: &[Script] = &[Script::Arabic];
const HEBREW: &[Script] = &[Script::Hebrew];
const DEVANAGARI: &[Script] = &[Script::Devanagari];
const HAN: &[Script] = &[Script::Han];

static LANGUAGES: &[OcrLanguage] = &[
    model("afr", &["af", "afrikaans"]).sceptre(SceptreGroup::Latin),
    model("amh", &["am", "amharic"]),
    model("ara", &["ar", "arabic"]).scripts(ARABIC).paddle("arabic"),
    model("asm", &["as", "assamese"]),
    model("aze", &["az", "azerbaijani"]).sceptre(SceptreGroup::Latin),
    model("aze_cyrl", &[]),
    model("bel", &["be", "belarusian"])
        .paddle("cyrillic")
        .sceptre(SceptreGroup::Cyrillic),
    model("ben", &["bn", "bengali"]),
    model("bod", &["bo", "tib", "tibetan"]),
    model("bos", &["bs", "bosnian"]).sceptre(SceptreGroup::Latin),
    model("bre", &["br", "breton"]),
    model("bul", &["bg", "bulgarian"])
        .scripts(CYRILLIC)
        .sceptre(SceptreGroup::Cyrillic),
    model("cat", &["ca", "catalan"]),
    model("ceb", &["cebuano"]),
    model("ces", &["cs", "cze", "czech"])
        .paddle("latin")
        .sceptre(SceptreGroup::Latin),
    model(
        "chi_sim",
        &[
            "zh",
            "zho",
            "chi",
            "chs",
            "ch",
            "ch-sim",
            "zh-cn",
            "zh-hans",
            "chinese",
            "chinese-simplified",
            "simplified-chinese",
        ],
    )
    .scripts(HAN)
    .paddle("ch")
    .sceptre(SceptreGroup::ChineseSimplified),
    model("chi_sim_vert", &[]),
    model(
        "chi_tra",
        &[
            "zh-tw",
            "zh-hant",
            "chinese_cht",
            "chinese-traditional",
            "traditional-chinese",
        ],
    )
    .scripts(HAN)
    .paddle("chinese_cht"),
    model("chi_tra_vert", &[]),
    model("chr", &["cherokee"]),
    model("cos", &["co", "corsican"]),
    model("cym", &["cy", "wel", "welsh"]).sceptre(SceptreGroup::Latin),
    model("dan", &["da", "danish"])
        .paddle("latin")
        .sceptre(SceptreGroup::Latin),
    model("deu", &["de", "ger", "german"])
        .scripts(LATIN)
        .paddle("german")
        .sceptre(SceptreGroup::Latin),
    model("deu_latf", &[]),
    model("div", &["dv", "divehi", "dhivehi"]),
    model("dzo", &["dz", "dzongkha"]),
    model("ell", &["el", "gre", "greek"])
        .scripts(&[Script::Greek])
        .paddle("greek"),
    model("eng", &["en", "english"])
        .scripts(LATIN)
        .paddle("en")
        .sceptre(SceptreGroup::English),
    model("enm", &[]),
    model("epo", &["eo", "esperanto"]),
    model("equ", &[]),
    model("est", &["et", "estonian"]).sceptre(SceptreGroup::Latin),
    model("eus", &["eu", "baq", "basque"]),
    model("fao", &["fo", "faroese"]),
    model("fas", &["fa", "per", "persian", "farsi"])
        .scripts(ARABIC)
        .paddle("arabic"),
    model("fil", &["tl", "filipino", "tagalog"]).sceptre(SceptreGroup::Latin),
    model("fin", &["fi", "finnish"]).paddle("latin"),
    model("fra", &["fr", "fre", "french"])
        .scripts(LATIN)
        .paddle("french")
        .sceptre(SceptreGroup::Latin),
    model("frk", &[]),
    model("frm", &[]),
    model("fry", &["fy", "frisian"]),
    model("gla", &["gd", "gaelic"]),
    model("gle", &["ga", "irish"]).sceptre(SceptreGroup::Latin),
    model("glg", &["gl", "galician"]),
    model("grc", &[]),
    model("guj", &["gu", "gujarati"]),
    model("hat", &["ht", "haitian"]),
    model("heb", &["he", "hebrew"]).scripts(HEBREW),
    model("hin", &["hi", "hindi"]).scripts(DEVANAGARI).paddle("devanagari"),
    model("hrv", &["hr", "croatian"])
        .paddle("latin")
        .sceptre(SceptreGroup::Latin),
    model("hun", &["hu", "hungarian"])
        .paddle("latin")
        .sceptre(SceptreGroup::Latin),
    model("hye", &["hy", "arm", "armenian"]),
    model("iku", &["iu", "inuktitut"]),
    model("ind", &["id", "indonesian"])
        .scripts(LATIN)
        .paddle("latin")
        .sceptre(SceptreGroup::Latin),
    model("isl", &["is", "ice", "icelandic"]).sceptre(SceptreGroup::Latin),
    model("ita", &["it", "italian"])
        .scripts(LATIN)
        .paddle("latin")
        .sceptre(SceptreGroup::Latin),
    model("ita_old", &[]),
    model("jav", &["jv", "javanese"]),
    model("jpn", &["ja", "japanese", "japan"])
        .scripts(&[Script::Han, Script::Kana])
        .paddle("japan")
        .sceptre(SceptreGroup::Japanese),
    model("jpn_vert", &["jpn-vert"])
        .paddle("japan")
        .sceptre(SceptreGroup::Japanese),
    model("kan", &["kn", "kannada"]).sceptre(SceptreGroup::Kannada),
    model("kat", &["ka", "geo", "georgian"]),
    model("kat_old", &[]),
    model("kaz", &["kk", "kazakh"]),
    model("khm", &["km", "khmer"]),
    model("kir", &["ky", "kyrgyz"]),
    model("kmr", &["ku", "kur", "kurdish"]).sceptre(SceptreGroup::Latin),
    model("kor", &["ko", "korean"])
        .scripts(&[Script::Hangul, Script::Han])
        .paddle("korean")
        .sceptre(SceptreGroup::Korean),
    model("kor_vert", &[]),
    model("lao", &["lo"]),
    model("lat", &["la"]).sceptre(SceptreGroup::Latin),
    model("lav", &["lv", "latvian"]).sceptre(SceptreGroup::Latin),
    model("lit", &["lt", "lithuanian"]).sceptre(SceptreGroup::Latin),
    model("ltz", &["lb", "luxembourgish"]),
    model("mal", &["ml", "malayalam"]),
    model("mar", &["mr", "marathi"])
        .scripts(DEVANAGARI)
        .paddle("devanagari"),
    model("mkd", &["mk", "mac", "macedonian"]),
    model("mlt", &["mt", "maltese"]).sceptre(SceptreGroup::Latin),
    model("mon", &["mn", "mongolian"]).sceptre(SceptreGroup::Cyrillic),
    model("mri", &["mi", "mao", "maori"]).sceptre(SceptreGroup::Latin),
    model("msa", &["ms", "may", "malay"])
        .paddle("latin")
        .sceptre(SceptreGroup::Latin),
    model("mya", &["my", "bur", "burmese"]),
    model("nep", &["ne", "nepali"]).scripts(DEVANAGARI).paddle("devanagari"),
    model("nld", &["nl", "dut", "dutch"])
        .scripts(LATIN)
        .paddle("latin")
        .sceptre(SceptreGroup::Latin),
    model("nor", &["no", "norwegian"])
        .paddle("latin")
        .sceptre(SceptreGroup::Latin),
    model("oci", &["oc", "occitan"]).sceptre(SceptreGroup::Latin),
    model("ori", &["or", "oriya", "odia"]),
    model("osd", &[]),
    model("pan", &["pa", "punjabi", "panjabi"]),
    model("pol", &["pl", "polish"])
        .scripts(LATIN)
        .paddle("latin")
        .sceptre(SceptreGroup::Latin),
    model("por", &["pt", "portuguese"])
        .scripts(LATIN)
        .paddle("latin")
        .sceptre(SceptreGroup::Latin),
    model("pus", &["ps", "pashto"]),
    model("que", &["qu", "quechua"]),
    model("ron", &["ro", "rum", "romanian"])
        .paddle("latin")
        .sceptre(SceptreGroup::Latin),
    model("rus", &["ru", "russian"])
        .scripts(CYRILLIC)
        .paddle("cyrillic")
        .sceptre(SceptreGroup::Cyrillic),
    model("san", &["sa", "sanskrit"]).paddle("devanagari"),
    model("sin", &["si", "sinhala"]),
    model("slk", &["sk", "slo", "slovak"])
        .paddle("latin")
        .sceptre(SceptreGroup::Latin),
    model("slv", &["sl", "slovenian"]).sceptre(SceptreGroup::Latin),
    model("snd", &["sd", "sindhi"]),
    model("spa", &["es", "spanish"])
        .scripts(LATIN)
        .paddle("latin")
        .sceptre(SceptreGroup::Latin),
    model("spa_old", &[]),
    model("sqi", &["sq", "alb", "albanian"]).sceptre(SceptreGroup::Latin),
    model("srp", &["sr", "serbian", "sr-cyrl", "srp-cyrl", "rs-cyrillic"])
        .scripts(CYRILLIC)
        .sceptre(SceptreGroup::Cyrillic),
    model("srp_latn", &["sr-latn", "srp-latn", "rs-latin"]).sceptre(SceptreGroup::Latin),
    model("sun", &["su", "sundanese"]),
    model("swa", &["sw", "swahili"]).sceptre(SceptreGroup::Latin),
    model("swe", &["sv", "swedish"])
        .scripts(LATIN)
        .paddle("latin")
        .sceptre(SceptreGroup::Latin),
    model("syr", &["syriac"]),
    model("tam", &["ta", "tamil"]).paddle("tamil"),
    model("tat", &["tt", "tatar"]),
    model("tel", &["te", "telugu"])
        .paddle("telugu")
        .sceptre(SceptreGroup::Telugu),
    model("tgk", &["tg", "tjk", "tajik"]).sceptre(SceptreGroup::Cyrillic),
    model("tha", &["th", "thai"]).scripts(&[Script::Thai]).paddle("thai"),
    model("tir", &["ti", "tigrinya"]),
    model("ton", &["to", "tongan"]),
    model("tur", &["tr", "turkish"])
        .scripts(LATIN)
        .paddle("latin")
        .sceptre(SceptreGroup::Latin),
    model("uig", &["ug", "uyghur"]),
    model("ukr", &["uk", "ukrainian"])
        .scripts(CYRILLIC)
        .paddle("cyrillic")
        .sceptre(SceptreGroup::Cyrillic),
    model("urd", &["ur", "urdu"]).scripts(ARABIC).paddle("arabic"),
    model("uzb", &["uz", "uzbek"]).sceptre(SceptreGroup::Latin),
    model("uzb_cyrl", &[]),
    model("vie", &["vi", "vietnamese"])
        .scripts(LATIN)
        .paddle("latin")
        .sceptre(SceptreGroup::Latin),
    model("yid", &["yi", "yiddish"]).scripts(HEBREW),
    model("yor", &["yo", "yoruba"]),
    family(&["latin"]).paddle("latin").sceptre(SceptreGroup::Latin),
    family(&["cyrillic"]).paddle("cyrillic").sceptre(SceptreGroup::Cyrillic),
    family(&["devanagari"]).paddle("devanagari"),
    family(&["pi", "pli"]).sceptre(SceptreGroup::Latin),
    family(&["abq"]).sceptre(SceptreGroup::Cyrillic),
    family(&["ady"]).sceptre(SceptreGroup::Cyrillic),
    family(&["kbd"]).sceptre(SceptreGroup::Cyrillic),
    family(&["ava"]).sceptre(SceptreGroup::Cyrillic),
    family(&["dar"]).sceptre(SceptreGroup::Cyrillic),
    family(&["inh"]).sceptre(SceptreGroup::Cyrillic),
    family(&["che"]).sceptre(SceptreGroup::Cyrillic),
    family(&["lbe"]).sceptre(SceptreGroup::Cyrillic),
    family(&["lez"]).sceptre(SceptreGroup::Cyrillic),
    family(&["tab"]).sceptre(SceptreGroup::Cyrillic),
];

/// Whether two spellings name the same language: case and `_` versus `-` do not matter.
fn same_name(left: &str, right: &str) -> bool {
    let fold = |byte: u8| if byte == b'_' { b'-' } else { byte.to_ascii_lowercase() };
    left.len() == right.len() && left.bytes().map(fold).eq(right.bytes().map(fold))
}

/// The table row that `name`, one language without a `+`, belongs to.
pub(crate) fn lookup(name: &str) -> Option<&'static OcrLanguage> {
    let name = name.trim();
    LANGUAGES
        .iter()
        .find(|language| language.names().any(|candidate| same_name(candidate, name)))
}

/// The traineddata name of `name`. A name the table does not know, such as a user-trained model,
/// is returned as it is.
#[cfg(any(
    test,
    feature = "ocr",
    feature = "ocr-wasm",
    feature = "ocr-pipeline",
    paddle_ocr,
    feature = "ocr-candle-paddleocr-vl",
    all(
        not(target_arch = "wasm32"),
        any(feature = "ocr-candle-glm", feature = "ocr-candle-deepseek", feature = "liter-llm")
    )
))]
pub(crate) fn tesseract_name(name: &str) -> &str {
    lookup(name).and_then(|language| language.tesseract).unwrap_or(name)
}

/// Every Tesseract model name in the table.
#[cfg(feature = "ocr")]
pub(crate) fn tesseract_names() -> impl Iterator<Item = &'static str> {
    LANGUAGES.iter().filter_map(|language| language.tesseract)
}

/// Every row of the table.
#[cfg(any(sceptre_ocr, test))]
pub(crate) fn all() -> &'static [OcrLanguage] {
    LANGUAGES
}

/// Whether a configured language list is exactly the default, English, in any of its spellings.
#[cfg(any(feature = "ocr", all(feature = "ocr-pipeline", feature = "pdf")))]
pub(crate) fn is_default_language(languages: &[String]) -> bool {
    matches!(languages, [only] if tesseract_name(only) == crate::core::config::ocr::DEFAULT_OCR_LANGUAGE)
}

fn is_wildcard(name: &str) -> bool {
    name == "*" || name.eq_ignore_ascii_case("all")
}

/// The individual languages of a configured list, whose entries may be `+`-joined. A blank entry
/// is skipped, but a blank part of a joined entry is kept and rejected.
fn split_names(names: &[String]) -> impl Iterator<Item = &str> {
    names
        .iter()
        .filter(|entry| !entry.trim().is_empty())
        .flat_map(|entry| entry.split('+'))
        .map(str::trim)
}

/// A user-trained model: any model name, accepted only when the caller supplies the models.
fn is_own_model(name: &str, has_tessdata_override: bool) -> bool {
    has_tessdata_override && crate::core::config::ocr::is_tesseract_language_name(name)
}

/// The error for a language `backend` cannot read.
pub(crate) fn unreadable(name: &str, backend: &str) -> XbergError {
    let mut message = format!("OCR language '{name}' cannot be read by backend '{backend}'");
    if lookup(name).is_none() {
        message
            .push_str(": use a Tesseract model name (such as 'eng' or 'chi_sim'), an ISO 639 code or an English name");
    }
    XbergError::validation(message)
}

/// Check that `backend` can read every language of `names`.
///
/// `has_tessdata_override` says that the caller supplies Tesseract models, so a model name the
/// table does not know is accepted for Tesseract. A backend that is not built in accepts every
/// language of the table.
pub(crate) fn check_for_backend(backend: &str, names: &[String], has_tessdata_override: bool) -> Result<()> {
    let builtin = canonical_builtin_name(backend);
    let reads = |name: &str| match builtin {
        Some(TESSERACT) => {
            is_wildcard(name)
                || lookup(name).is_some_and(|language| language.tesseract.is_some())
                || is_own_model(name, has_tessdata_override)
        }
        Some(PADDLE_OCR) => lookup(name).is_some_and(|language| language.paddle.is_some()),
        Some(SCEPTRE) => lookup(name).is_some_and(|language| language.sceptre.is_some()),
        _ => is_wildcard(name) || lookup(name).is_some(),
    };
    match split_names(names).find(|name| !reads(name)) {
        Some(name) => Err(unreadable(name, builtin.unwrap_or(backend))),
        None => Ok(()),
    }
}

/// Check that every language of `names` is one some backend knows, for a list that no single
/// backend reads.
pub(crate) fn check_known(names: &[String], has_tessdata_override: bool) -> Result<()> {
    match split_names(names)
        .find(|name| !is_wildcard(name) && lookup(name).is_none() && !is_own_model(name, has_tessdata_override))
    {
        Some(name) => Err(XbergError::validation(format!(
            "Unknown OCR language '{name}': use a Tesseract model name (such as 'eng' or 'chi_sim'), an ISO 639 \
             code or an English name"
        ))),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn message(backend: &str, name: &str) -> String {
        check_for_backend(backend, &list(&[name]), false)
            .expect_err("the language must be rejected")
            .to_string()
    }

    #[test]
    fn should_give_every_name_to_exactly_one_row() {
        for (index, language) in LANGUAGES.iter().enumerate() {
            for name in language.names() {
                let owners: Vec<usize> = LANGUAGES
                    .iter()
                    .enumerate()
                    .filter(|(_, other)| other.names().any(|candidate| same_name(candidate, name)))
                    .map(|(owner, _)| owner)
                    .collect();
                assert_eq!(owners, [index], "{name}");
            }
        }
    }

    #[test]
    fn should_resolve_every_alias_of_a_supported_language_on_each_backend() {
        for language in LANGUAGES {
            for name in language.names() {
                for spelling in [name.to_owned(), name.to_ascii_uppercase(), name.replace('-', "_")] {
                    let found = lookup(&spelling).unwrap_or_else(|| panic!("{spelling} must resolve"));
                    assert_eq!(found.tesseract, language.tesseract, "{spelling}");
                    assert_eq!(found.paddle, language.paddle, "{spelling}");
                    assert_eq!(found.sceptre, language.sceptre, "{spelling}");
                    for (backend, supported) in [
                        (TESSERACT, language.tesseract.is_some()),
                        (PADDLE_OCR, language.paddle.is_some()),
                        (SCEPTRE, language.sceptre.is_some()),
                        ("vlm", true),
                        ("candle-trocr", true),
                        ("my-backend", true),
                    ] {
                        assert_eq!(
                            check_for_backend(backend, &list(&[&spelling]), false).is_ok(),
                            supported,
                            "{backend} {spelling}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn should_keep_every_name_that_validation_or_a_backend_accepted_before() {
        let names = "en de fr es it pt nl pl ru zh ja ko bg cs da el et fi hu lt lv ro sk sl sv uk ar hi th tr vi \
            eng deu fra spa ita por nld pol rus zho jpn jpn_vert kor ces dan ell est fin hun lit lav ron slk slv swe \
            tur ch chinese_cht latin cyrillic english japanese korean telugu kannada chinese-simplified \
            simplified-chinese devanagari arabic af afr az aze bel be bul bs bos ca cat cy cym cze wel ger fre ga \
            fil gle hr hrv id ind is isl ice kk kaz ky kir mk mkd mac mn mon mi mri mao ms msa may mt mlt dut no \
            nor rum slo sq sqi alb sr srp sw swa tl tg tgk ukr uz uzb vie ku kur la lat oc oci pi pli te tel kn kan \
            abq ady kbd ava dar inh che lbe lez tab tjk ch_sim ch-sim rs_latin rs-latin rs_cyrillic rs-cyrillic \
            jpn-vert sr-latn srp-latn sr-cyrl srp-cyrl zh-cn zh-hans chi chs \
            chinese french german japan chi_sim chi_tra zh_tw zh_hant russian ukrainian belarusian thai greek \
            persian urdu fa fas ur urd hindi mr mar marathi sa san sanskrit ne nep nepali tamil ta tam spanish \
            italian portuguese dutch polish swedish danish norwegian finnish czech slovak croatian hungarian \
            romanian turkish indonesian malay vietnamese gre per he heb yi yid";
        for name in names.split_whitespace() {
            assert!(lookup(name).is_some(), "{name} must resolve");
        }
    }

    #[test]
    fn should_map_aliases_to_the_tesseract_model_name() {
        for (name, model) in [
            ("en", "eng"),
            ("German", "deu"),
            ("zh", "chi_sim"),
            ("zh_Hant", "chi_tra"),
            ("JPN_VERT", "jpn_vert"),
            ("my_font", "my_font"),
            ("script/Latin", "script/Latin"),
        ] {
            assert_eq!(tesseract_name(name), model, "{name}");
        }
    }

    #[test]
    fn should_reject_a_language_the_backend_cannot_read() {
        assert_eq!(
            message("paddleocr", "cat"),
            "Validation error: OCR language 'cat' cannot be read by backend 'paddle-ocr'"
        );
        assert_eq!(
            message(SCEPTRE, "tha"),
            "Validation error: OCR language 'tha' cannot be read by backend 'sceptre'"
        );
        assert_eq!(
            message(TESSERACT, "latin"),
            "Validation error: OCR language 'latin' cannot be read by backend 'tesseract'"
        );
        assert_eq!(
            message(TESSERACT, "xyz"),
            "Validation error: OCR language 'xyz' cannot be read by backend 'tesseract': use a Tesseract model name \
             (such as 'eng' or 'chi_sim'), an ISO 639 code or an English name"
        );
        assert!(check_for_backend(PADDLE_OCR, &list(&["ara"]), false).is_ok());
        assert!(check_for_backend(TESSERACT, &list(&["eng+deu", "all", "*", ""]), false).is_ok());
        assert!(check_for_backend(PADDLE_OCR, &list(&["eng+cat"]), false).is_err());
        assert!(check_for_backend(TESSERACT, &list(&["eng+"]), false).is_err());
    }

    #[test]
    fn should_accept_an_own_model_only_with_a_tessdata_override() {
        let own = list(&["my_font"]);
        assert!(check_for_backend(TESSERACT, &own, false).is_err());
        assert!(check_for_backend(TESSERACT, &own, true).is_ok());
        assert!(check_known(&own, false).is_err());
        assert!(check_known(&own, true).is_ok());
        assert!(check_for_backend(PADDLE_OCR, &own, true).is_err());

        let path = list(&["../x"]);
        assert!(check_for_backend(TESSERACT, &path, false).is_err());
        assert!(check_for_backend(TESSERACT, &path, true).is_err());
        assert!(check_known(&path, true).is_err());
    }
}

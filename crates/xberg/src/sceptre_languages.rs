//! Shared Sceptre Gen2 language-group routing.

use sceptre::Language;

use crate::ocr_language::SceptreGroup;

pub(crate) fn language_group(language: &str) -> Option<Language> {
    crate::ocr_language::lookup(language)
        .and_then(|language| language.sceptre)
        .map(model_of)
}

fn model_of(group: SceptreGroup) -> Language {
    match group {
        SceptreGroup::English => Language::English,
        SceptreGroup::Latin => Language::Latin,
        SceptreGroup::ChineseSimplified => Language::ChineseSimplified,
        SceptreGroup::Japanese => Language::Japanese,
        SceptreGroup::Korean => Language::Korean,
        SceptreGroup::Telugu => Language::Telugu,
        SceptreGroup::Kannada => Language::Kannada,
        SceptreGroup::Cyrillic => Language::Cyrillic,
    }
}

#[cfg(sceptre_ocr)]
pub(crate) fn language_group_name(language: Language) -> &'static str {
    match language {
        Language::English => "english",
        Language::Latin => "latin",
        Language::ChineseSimplified => "simplified_chinese",
        Language::Japanese => "japanese",
        Language::Korean => "korean",
        Language::Telugu => "telugu",
        Language::Kannada => "kannada",
        Language::Cyrillic => "cyrillic",
    }
}

#[cfg(any(sceptre_ocr, test))]
pub(crate) fn supported_language_aliases() -> Vec<&'static str> {
    let mut languages = crate::ocr_language::all()
        .iter()
        .filter(|language| language.sceptre.is_some())
        .flat_map(|language| language.names())
        .collect::<Vec<_>>();
    languages.sort_unstable();
    languages.dedup();
    languages
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_route_every_advertised_alias() {
        for alias in supported_language_aliases() {
            assert!(language_group(alias).is_some(), "{alias} must resolve");
        }
    }

    #[test]
    fn should_normalize_easyocr_script_tokens() {
        assert_eq!(language_group("CH_SIM"), Some(Language::ChineseSimplified));
        assert_eq!(language_group("rs_latin"), Some(Language::Latin));
        assert_eq!(language_group("rs-cyrillic"), Some(Language::Cyrillic));
    }

    #[test]
    fn should_keep_every_advertised_name() {
        let advertised = supported_language_aliases();
        let names = "english en eng latin af afr az aze bs bos cs ces cze cy cym wel da dan de deu ger es spa et est \
            fr fra fre ga gle hr hrv hu hun id ind is isl ice it ita ku kur la lat lt lit lv lav mi mri mao ms msa may \
            mt mlt nl nld dut no nor oc oci pi pli pl pol pt por ro ron rum rs-latin sr-latn srp-latn sk slk slo sl \
            slv sq sqi alb sv swe sw swa tl fil tr tur uz uzb vi vie chinese-simplified simplified-chinese ch-sim zh \
            zh-cn zh-hans zho chi chs japanese ja jpn jpn-vert korean ko kor telugu te tel kannada kn kan cyrillic ru \
            rus rs-cyrillic sr-cyrl srp-cyrl be bel bg bul uk ukr mn mon abq ady kbd ava dar inh che lbe lez tab tjk \
            tg tgk";
        for name in names.split_whitespace() {
            assert!(advertised.contains(&name), "{name} must stay advertised");
        }
    }

    #[test]
    fn should_reject_languages_without_gen2_models() {
        for language in ["ara", "cat", "kaz", "tam", "tha"] {
            assert_eq!(language_group(language), None, "{language} must be rejected");
        }
    }
}

use crate::text::redaction::patterns::{default_pattern_categories, scan_text, scan_text_in};
use crate::types::redaction::PiiCategory;

fn dobs(text: &str, countries: &[&str]) -> Vec<(usize, usize, String)> {
    let countries: Vec<String> = countries.iter().map(|c| (*c).to_string()).collect();
    scan_text_in(text, &[PiiCategory::DateOfBirth], &countries)
        .expect("supported countries")
        .into_iter()
        .map(|m| {
            assert_eq!(m.category, PiiCategory::DateOfBirth);
            (m.start, m.end, m.text)
        })
        .collect()
}

fn one(start: usize, end: usize, text: &str) -> Vec<(usize, usize, String)> {
    vec![(start, end, text.to_string())]
}

#[test]
fn numeric_dates_after_a_keyword_in_each_language() {
    assert_eq!(dobs("geboren am 12.03.1980", &[]), one(11, 21, "12.03.1980"));
    assert_eq!(dobs("né le 12/03/1980", &[]), one(7, 17, "12/03/1980"));
    assert_eq!(dobs("nato il 12-03-1980", &[]), one(8, 18, "12-03-1980"));
    assert_eq!(dobs("Date of birth: 1980-03-12", &[]), one(15, 25, "1980-03-12"));
    assert_eq!(dobs("Geboortedatum: 12-03-1980", &[]), one(15, 25, "12-03-1980"));
}

#[test]
fn written_dates_after_a_keyword() {
    assert_eq!(dobs("Date of birth: 12 March 1980", &[]), one(15, 28, "12 March 1980"));
    assert_eq!(dobs("born March 12, 1980", &[]), one(5, 19, "March 12, 1980"));
    assert_eq!(
        dobs("nacido el 12 de marzo de 1980", &[]),
        one(10, 29, "12 de marzo de 1980")
    );
    assert_eq!(dobs("дата рождения: 12 марта 1980", &[]), one(27, 45, "12 марта 1980"));
}

#[test]
fn cjk_dates_after_a_keyword() {
    assert_eq!(dobs("生年月日：1990年1月2日", &[]), one(15, 30, "1990年1月2日"));
    assert_eq!(dobs("出生年月日：1990年1月2日", &["CN"]), one(18, 33, "1990年1月2日"));
}

#[test]
fn a_date_without_a_keyword_is_not_reported() {
    assert_eq!(dobs("Invoice dated 12.03.1980", &[]), vec![]);
    assert_eq!(dobs("Meeting on 12 March 1980", &[]), vec![]);
    assert_eq!(dobs("2020-03-12", &[]), vec![]);
}

#[test]
fn a_keyword_does_not_reach_across_a_line_a_digit_or_a_sentence() {
    assert_eq!(dobs("born\n12.03.1980", &[]), vec![]);
    assert_eq!(dobs("born in 1950 and moved 12.03.1980", &[]), vec![]);
    assert_eq!(dobs("He was born. The invoice is dated 12.03.1980", &[]), vec![]);
    assert_eq!(dobs("unborn 12.03.1980", &[]), vec![]);
    assert_eq!(
        dobs("John was born in Boston, MA and signed on 12.03.1980", &[]),
        vec![]
    );
    assert_eq!(dobs("John was born in Boston and signed on 12.03.1980", &[]), vec![]);
}

#[test]
fn impossible_dates_are_not_reported() {
    assert_eq!(dobs("born 32.13.1980", &[]), vec![]);
    assert_eq!(dobs("born 12.03.1850", &[]), vec![]);
    assert_eq!(dobs("born 1980-13-12", &[]), vec![]);
    // Year-first written dates still enforce the day range.
    assert_eq!(dobs("született: 1980. március 32.", &["HU"]), vec![]);
    assert_eq!(
        dobs("született: 1980. március 31.", &["HU"]),
        one(12, 30, "1980. március 31.")
    );
    // The upper year bound is 2099, not the end of the 2100s.
    assert_eq!(dobs("born 12.03.2099", &[]), one(5, 15, "12.03.2099"));
    assert_eq!(dobs("born 12.03.2100", &[]), vec![]);
}

#[test]
fn countries_narrow_the_keyword_languages_but_english_stays() {
    assert_eq!(dobs("geboren 12.03.1980", &["NL"]), one(8, 18, "12.03.1980"));
    assert_eq!(dobs("geboren 12.03.1980", &["FR"]), vec![]);
    assert_eq!(dobs("né le 12/03/1980", &["DE"]), vec![]);
    assert_eq!(dobs("born 12.03.1980", &["FR"]), one(5, 15, "12.03.1980"));
}

#[test]
fn local_keywords_report_the_date_in_each_added_country() {
    let cases: &[(&str, &str, usize, usize, &str)] = &[
        ("datum narození: 12. 3. 1980", "CZ", 17, 28, "12. 3. 1980"),
        ("nar. 12.3.1980", "CZ", 5, 14, "12.3.1980"),
        ("dátum narodenia 12. marca 1980", "SK", 17, 31, "12. marca 1980"),
        ("дата на раждане: 12 март 1980", "BG", 30, 46, "12 март 1980"),
        ("ημερομηνία γέννησης: 12 Μαρτίου 1980", "GR", 39, 61, "12 Μαρτίου 1980"),
        ("ΗΜΕΡΟΜΗΝΙΑ ΓΕΝΝΗΣΗΣ: 12 ΜΑΡΤΙΟΥ 1980", "CY", 39, 61, "12 ΜΑΡΤΙΟΥ 1980"),
        ("datum rođenja: 12. ožujka 1980.", "HR", 16, 32, "12. ožujka 1980"),
        ("született: 1980. március 12.", "HU", 12, 30, "1980. március 12."),
        ("születési idő: 1980. 03. 12.", "HU", 18, 30, "1980. 03. 12"),
        ("născut la 12 martie 1980", "RO", 11, 25, "12 martie 1980"),
        ("datum rojstva: 12. marca 1980", "SI", 15, 29, "12. marca 1980"),
        ("gimė 1980 m. kovo 12 d.", "LT", 6, 24, "1980 m. kovo 12 d."),
        ("dzimis 1980. gada 12. martā", "LV", 7, 28, "1980. gada 12. martā"),
        ("sündinud 12. märts 1980", "EE", 10, 25, "12. märts 1980"),
        ("født den 12. marts 1980", "DK", 10, 24, "12. marts 1980"),
        ("data tat-twelid: 12 ta' Marzu 1980", "MT", 17, 34, "12 ta' Marzu 1980"),
        ("doğum tarihi: 12 Mart 1980", "TR", 15, 27, "12 Mart 1980"),
        ("DOĞUM TARİHİ: 12.03.1980", "TR", 17, 27, "12.03.1980"),
        ("תאריך לידה: 12 במרץ 1980", "IL", 21, 37, "12 במרץ 1980"),
        ("जन्म तिथि: 12 मार्च 1980", "IN", 27, 50, "12 मार्च 1980"),
        ("出生日期：1980年3月12日", "HK", 15, 31, "1980年3月12日"),
        ("fecha de nacimiento: 12/03/1980", "MX", 21, 31, "12/03/1980"),
        ("fecha de nacimiento: 12/03/1980", "AR", 21, 31, "12/03/1980"),
        ("nacido el 12 de marzo de 1980", "CL", 10, 29, "12 de marzo de 1980"),
        ("fecha de nacimiento: 12/03/1980", "CO", 21, 31, "12/03/1980"),
        ("né le 12/03/1980", "CA", 7, 17, "12/03/1980"),
        ("date of birth: 12/03/1980", "AU", 15, 25, "12/03/1980"),
    ];
    for (text, country, start, end, date) in cases {
        assert_eq!(dobs(text, &[country]), one(*start, *end, date), "{country}: {text}");
    }
}

#[test]
fn a_local_keyword_without_a_date_is_not_reported() {
    let cases: &[(&str, &str)] = &[
        ("datum narození: Praha", "CZ"),
        ("dátum narodenia: neznámy", "SK"),
        ("дата на раждане: неизвестна", "BG"),
        ("ημερομηνία γέννησης: άγνωστη", "GR"),
        ("datum rođenja: nepoznat", "HR"),
        ("született: Budapesten", "HU"),
        ("născut la Cluj", "RO"),
        ("datum rojstva: neznan", "SI"),
        ("gimė Vilniuje", "LT"),
        ("dzimis Rīgā", "LV"),
        ("sündinud Tallinnas", "EE"),
        ("født i København", "DK"),
        ("imwieled Malta", "MT"),
        ("doğum tarihi: bilinmiyor", "TR"),
        ("תאריך לידה: לא ידוע", "IL"),
        ("जन्म तिथि: अज्ञात", "IN"),
        ("出生日期：不詳", "HK"),
        ("fecha de nacimiento: desconocida", "MX"),
    ];
    for (text, country) in cases {
        assert_eq!(dobs(text, &[country]), vec![], "{country}: {text}");
    }
}

#[test]
fn a_local_date_without_a_keyword_is_not_reported() {
    let cases: &[(&str, &str)] = &[
        ("Factura 12/03/1980", "MX"),
        ("Faktura 12. 3. 1980", "CZ"),
        ("Számla 1980. március 12.", "HU"),
        ("Fatura 12 Mart 1980", "TR"),
        ("חשבונית 12 במרץ 1980", "IL"),
        ("बिल 12 मार्च 1980", "IN"),
        ("発行 1980年3月12日", "HK"),
        ("Rechnung 12 ta' Marzu 1980", "MT"),
        ("Sąskaita 1980 m. kovo 12 d.", "LT"),
        ("Rēķins 1980. gada 12. martā", "LV"),
        ("Arve 12. märts 1980", "EE"),
        ("Račun 12. ožujka 1980.", "HR"),
    ];
    for (text, country) in cases {
        assert_eq!(dobs(text, &[country]), vec![], "{country}: {text}");
    }
}

#[test]
fn spanish_keywords_follow_the_spanish_speaking_countries() {
    assert_eq!(dobs("fecha de nacimiento: 12/03/1980", &["ES"]).len(), 1);
    assert_eq!(dobs("fecha de nacimiento: 12/03/1980", &["FR"]), vec![]);
    assert_eq!(dobs("datum narození 12.3.1980", &["PL"]), vec![]);
}

#[test]
fn maltese_dob_matches_the_always_active_english_keywords() {
    assert_eq!(dobs("born 12.03.1980", &["MT"]), one(5, 15, "12.03.1980"));
    assert!(super::supported_countries().any(|code| code == "MT"));
}

#[test]
fn every_added_country_is_supported() {
    let supported: Vec<&str> = super::supported_countries().collect();
    for code in [
        "AR", "AU", "BG", "CA", "CL", "CO", "CY", "CZ", "DK", "EE", "GB", "GR", "HK", "HR", "HU", "IE", "IL", "IN",
        "LT", "LV", "MT", "MX", "NZ", "RO", "SG", "SI", "SK", "TR", "US", "ZA",
    ] {
        assert!(supported.contains(&code), "{code}");
    }
}

#[test]
fn date_of_birth_is_not_a_default_category() {
    assert!(!default_pattern_categories().contains(&PiiCategory::DateOfBirth));
    let found = scan_text("born 12.03.1980", &[]);
    assert!(found.iter().all(|m| m.category != PiiCategory::DateOfBirth));
}

#[test]
fn every_keyword_of_an_added_country_table_reports_its_date_for_that_country_only() {
    let tables: &[(&str, &[&str])] = &[
        ("CZ", &["datum narození", "narozena", "narozen", "nar."]),
        ("SK", &["dátum narodenia", "narodený", "narodená", "nar."]),
        ("BG", &["дата на раждане", "дата на рождение", "родена", "роден"]),
        (
            "GR",
            &[
                "ημερομηνία γέννησης",
                "ημερομηνία γεννήσεως",
                "ημερομηνια γεννησης",
                "ημ/νία γέννησης",
                "ημ. γέννησης",
                "γεννήθηκε",
                "γεννήθηκα",
                "γεννημένος",
                "γεννημένη",
            ],
        ),
        ("HR", &["datum rođenja", "datum rodjenja", "rođena", "rođen"]),
        (
            "HU",
            &[
                "születési dátum",
                "születési idő",
                "születésnap",
                "született",
                "szül. dátum",
                "szül. idő",
                "szül.",
            ],
        ),
        (
            "RO",
            &[
                "data nașterii",
                "data nasterii",
                "data naşterii",
                "născută",
                "născut",
                "nascuta",
                "nascut",
            ],
        ),
        ("SI", &["datum rojstva", "rojstni datum", "rojena", "rojen"]),
        ("LT", &["gimimo data", "gimęs", "gimusi", "gimė"]),
        ("LV", &["dzimšanas datums", "dzimis", "dzimusi"]),
        ("EE", &["sünniaeg", "sünnikuupäev", "sündinud"]),
        ("DK", &["fødselsdato", "fødselsdag", "født"]),
        ("MT", &["data tat-twelid", "data ta' twelid", "imwielda", "imwieled"]),
        (
            "TR",
            &["doğum tarihi", "dogum tarihi", "doğum tarİhİ", "doğum günü", "doğum"],
        ),
        (
            "IL",
            &[
                "תאריך לידה",
                "תאריך הלידה",
                "יום הולדת",
                "נולדה",
                "נולד",
                "تاريخ الميلاد",
                "تاريخ ميلاد",
                "من مواليد",
            ],
        ),
        (
            "IN",
            &[
                "जन्म तिथि",
                "जन्मतिथि",
                "जन्म दिनांक",
                "जन्म की तारीख",
                "जन्मदिन",
                "जन्म दिवस",
                "जन्मदिवस",
            ],
        ),
    ];
    for (country, keywords) in tables {
        for keyword in *keywords {
            let text = format!("{keyword} 12.03.1980");
            let start = keyword.len() + 1;
            assert_eq!(
                dobs(&text, &[country]),
                one(start, start + 10, "12.03.1980"),
                "{country}: {keyword}"
            );
            assert_eq!(dobs(&text, &["US"]), vec![], "US must not read {country}: {keyword}");
        }
    }
}

#[test]
fn every_month_name_of_an_added_language_completes_a_written_date() {
    let months: &[&str] = &[
        "ledna",
        "února",
        "března",
        "dubna",
        "května",
        "června",
        "července",
        "srpna",
        "září",
        "října",
        "listopadu",
        "prosince",
        "leden",
        "únor",
        "březen",
        "duben",
        "květen",
        "červen",
        "červenec",
        "srpen",
        "říjen",
        "listopad",
        "prosinec",
        "januára",
        "februára",
        "marec",
        "apríla",
        "mája",
        "júna",
        "júla",
        "augusta",
        "septembra",
        "októbra",
        "novembra",
        "decembra",
        "január",
        "február",
        "apríl",
        "máj",
        "jún",
        "júl",
        "október",
        "януари",
        "февруари",
        "март",
        "април",
        "май",
        "юни",
        "юли",
        "август",
        "септември",
        "октомври",
        "ноември",
        "декември",
        "ιανουαρίου",
        "φεβρουαρίου",
        "μαρτίου",
        "απριλίου",
        "μαΐου",
        "ιουνίου",
        "ιουλίου",
        "αυγούστου",
        "σεπτεμβρίου",
        "οκτωβρίου",
        "νοεμβρίου",
        "δεκεμβρίου",
        "ιανουαριου",
        "φεβρουαριου",
        "μαρτιου",
        "απριλιου",
        "μαιου",
        "ιουνιου",
        "ιουλιου",
        "αυγουστου",
        "σεπτεμβριου",
        "οκτωβριου",
        "νοεμβριου",
        "δεκεμβριου",
        "siječnja",
        "veljače",
        "ožujka",
        "travnja",
        "svibnja",
        "lipnja",
        "srpnja",
        "kolovoza",
        "rujna",
        "listopada",
        "studenoga",
        "studenog",
        "prosinca",
        "januarja",
        "februarja",
        "aprila",
        "junija",
        "julija",
        "avgusta",
        "oktobra",
        "március",
        "április",
        "május",
        "június",
        "július",
        "augusztus",
        "szeptember",
        "ianuarie",
        "februarie",
        "martie",
        "aprilie",
        "iunie",
        "iulie",
        "septembrie",
        "octombrie",
        "noiembrie",
        "decembrie",
        "sausio",
        "vasario",
        "kovo",
        "balandžio",
        "gegužės",
        "birželio",
        "liepos",
        "rugpjūčio",
        "rugsėjo",
        "spalio",
        "lapkričio",
        "gruodžio",
        "janvāra",
        "februāra",
        "marta",
        "aprīļa",
        "maija",
        "jūnija",
        "jūlija",
        "janvārī",
        "februārī",
        "martā",
        "aprīlī",
        "maijā",
        "jūnijā",
        "jūlijā",
        "augustā",
        "septembrī",
        "oktobrī",
        "novembrī",
        "decembrī",
        "jaanuar",
        "veebruar",
        "märts",
        "aprill",
        "juuni",
        "juuli",
        "august",
        "oktoober",
        "detsember",
        "jaanuaril",
        "veebruaril",
        "märtsil",
        "aprillil",
        "mail",
        "juunil",
        "juulil",
        "augustil",
        "septembril",
        "oktoobril",
        "novembril",
        "detsembril",
        "jaanuari",
        "veebruari",
        "märtsi",
        "aprilli",
        "augusti",
        "septembri",
        "oktoobri",
        "novembri",
        "detsembri",
        "marts",
        "jannar",
        "frar",
        "marzu",
        "mejju",
        "ġunju",
        "gunju",
        "lulju",
        "awwissu",
        "settembru",
        "ottubru",
        "novembru",
        "diċembru",
        "dicembru",
        "ocak",
        "şubat",
        "subat",
        "mart",
        "nisan",
        "mayıs",
        "mayis",
        "haziran",
        "temmuz",
        "ağustos",
        "agustos",
        "eylül",
        "eylul",
        "ekim",
        "ekİm",
        "kasım",
        "kasim",
        "aralık",
        "aralik",
        "ינואר",
        "פברואר",
        "מרץ",
        "אפריל",
        "מאי",
        "יוני",
        "יולי",
        "אוגוסט",
        "ספטמבר",
        "אוקטובר",
        "נובמבר",
        "דצמבר",
        "בינואר",
        "בפברואר",
        "במרץ",
        "באפריל",
        "במאי",
        "ביוני",
        "ביולי",
        "באוגוסט",
        "בספטמבר",
        "באוקטובר",
        "בנובמבר",
        "בדצמבר",
        "जनवरी",
        "फरवरी",
        "मार्च",
        "अप्रैल",
        "मई",
        "जून",
        "जुलाई",
        "अगस्त",
        "सितंबर",
        "सितम्बर",
        "अक्टूबर",
        "अक्तूबर",
        "नवंबर",
        "नवम्बर",
        "दिसंबर",
        "दिसम्बर",
    ];
    for month in months {
        let date = format!("12 {month} 1980");
        let text = format!("born {date}");
        assert_eq!(dobs(&text, &[]), one(5, 5 + date.len(), &date), "{month}");
    }
}

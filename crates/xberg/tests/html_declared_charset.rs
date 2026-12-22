//! An HTML page that is not UTF-8 must be read in the encoding it declares. The extractor decoded
//! every such page as UTF-8, so a `<meta charset>` or `<meta http-equiv>` declaration was ignored
//! and each non-ASCII character became U+FFFD. ~keep

#![cfg(feature = "html")]

use xberg::core::config::{ExtractionConfig, OutputFormat};

mod helpers;
use helpers::extract_bytes_document;

const TEXT: &str = "Café – it’s naïve";

fn page(head: &str) -> String {
    format!("<html><head>{head}</head><body><p>{TEXT}</p></body></html>")
}

async fn extract(bytes: &[u8]) -> (String, Vec<String>) {
    let config = ExtractionConfig {
        output_format: OutputFormat::Plain,
        ..Default::default()
    };
    let result = extract_bytes_document(bytes, "text/html", &config)
        .await
        .expect("the page extracts");
    let sources = result
        .processing_warnings
        .iter()
        .map(|warning| warning.source.to_string())
        .collect();
    (result.content, sources)
}

#[tokio::test]
async fn should_read_a_page_in_the_charset_its_meta_declares() {
    for head in [
        r#"<meta charset="windows-1252">"#,
        r#"<meta http-equiv="Content-Type" content="text/html; charset=iso-8859-1">"#,
        r#"<meta content="text/html; charset='windows-1252'" http-equiv="content-type">"#,
        r#"<meta http-equiv="Content-Type" content="text/html; charset=windows-1252;x=1">"#,
    ] {
        let bytes = encoding_rs::WINDOWS_1252.encode(&page(head)).0.into_owned();
        let (content, warnings) = extract(&bytes).await;
        assert_eq!(content.trim(), TEXT, "{head}");
        assert!(warnings.is_empty(), "{head}: no character was lost, got {warnings:?}");
    }

    let japanese = "<html><head><meta charset=\"shift_jis\"></head><body><p>日本語のテキスト</p></body></html>";
    let (content, _) = extract(&encoding_rs::SHIFT_JIS.encode(japanese).0).await;
    assert_eq!(content.trim(), "日本語のテキスト");
}

#[tokio::test]
async fn should_skip_commented_out_and_unsupported_charset_declarations() {
    for head in [
        r#"<!-- <meta charset=shift_jis> --><meta charset="windows-1252">"#,
        // A `>` inside a comment does not end it.
        r#"<!-- a > <meta charset=shift_jis> --><meta charset="windows-1252">"#,
        // As in the HTML standard's prescan, `<!-->` is a whole comment.
        r#"<!--><meta charset="windows-1252">"#,
        r#"<meta charset="x-no-such-charset"><meta charset="windows-1252">"#,
    ] {
        let bytes = encoding_rs::WINDOWS_1252.encode(&page(head)).0.into_owned();
        let (content, warnings) = extract(&bytes).await;
        assert_eq!(content.trim(), TEXT, "{head}");
        assert!(warnings.is_empty(), "{head}: no character was lost, got {warnings:?}");
    }
}

const KOREAN_BODY: &str = "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>t</title></head><body><p>똠방각하 회의 안내</p></body></html>";

/// Without `quality` the page below is decoded as UTF-8 and every Hangul syllable became U+FFFD. With `quality` the
/// detecting decoder already reads it, and the declaration is not consulted.
#[tokio::test]
async fn should_read_a_page_in_the_encoding_its_xml_declaration_names() {
    for declaration in [
        r#"<?xml version="1.0" encoding="euc-kr"?>"#,
        r#"<?xml version='1.0' encoding = 'ks_c_5601-1987' ?>"#,
        "<?xml version=\"1.0\"\n  encoding=\"EUC-KR\"\n?>",
    ] {
        let bytes = encoding_rs::EUC_KR
            .encode(&format!("{declaration}{KOREAN_BODY}"))
            .0
            .into_owned();
        let (content, warnings) = extract(&bytes).await;
        assert!(content.contains("똠방각하 회의 안내"), "{declaration}: {content}");
        assert!(
            warnings.is_empty(),
            "{declaration}: no character was lost, got {warnings:?}"
        );
    }

    // A `<meta>` declaration found by the prescan still wins over the XML declaration.
    let page = format!(
        r#"<?xml version="1.0" encoding="shift_jis"?><html><head><meta charset="windows-1252"></head><body><p>{TEXT}</p></body></html>"#
    );
    let (content, _) = extract(&encoding_rs::WINDOWS_1252.encode(&page).0).await;
    assert_eq!(content.trim(), TEXT);
}

/// A declaration whose decode loses characters never replaces what the page reads as without it, and one over a
/// page the decoder already reads without loss changes nothing.
#[tokio::test]
async fn should_not_let_a_wrong_xml_declaration_change_a_page() {
    let euc_kr = |label: &str| {
        encoding_rs::EUC_KR
            .encode(&format!(r#"<?xml version="1.0" encoding="{label}"?>{KOREAN_BODY}"#))
            .0
            .into_owned()
    };
    let mut stray_byte = br#"<?xml version="1.0" encoding="utf-8"?><p>caf"#.to_vec();
    stray_byte.extend_from_slice(b"\xE9 \xE2\x80\x93 na\xC3\xAFve \xE2\x80\x99</p>");
    // `true`: the declared decode loses characters, so the declaration is never used.
    let pages = [
        (euc_kr("utf-8"), true),
        (euc_kr("utf-16"), true),
        (euc_kr("iso-2022-kr"), true),
        (stray_byte, true),
        (euc_kr("iso-8859-1"), false),
        (euc_kr("x-user-defined"), false),
    ];
    for (page, declared_decode_is_lossy) in pages {
        let end = page.iter().position(|&byte| byte == b'>').unwrap() + 1;
        let label = String::from_utf8_lossy(&page[..end]).into_owned();
        let (with, with_warnings) = extract(&page).await;
        let (without, without_warnings) = extract(&page[end..]).await;
        if declared_decode_is_lossy || without_warnings.is_empty() {
            assert_eq!(with, without, "{label}");
            assert_eq!(with_warnings, without_warnings, "{label}");
        }
    }

    // `x-user-defined` is read as windows-1252, as for `<meta>`.
    let page = format!(r#"<?xml version="1.0" encoding="x-user-defined"?><p>{TEXT}</p>"#);
    let (content, warnings) = extract(&encoding_rs::WINDOWS_1252.encode(&page).0).await;
    assert_eq!(content.trim(), TEXT);
    assert!(warnings.is_empty(), "{warnings:?}");
}

/// A page that is mostly UTF-8 with a stray byte is read as UTF-8 with one warning, as it is without a declaration;
/// a declaration of a single-byte encoding never turns it into mojibake.
#[tokio::test]
async fn should_keep_a_mostly_utf8_page_with_a_stray_byte_whatever_its_xml_declaration_names() {
    for label in ["windows-1252", "iso-8859-1"] {
        let mut declared = format!(r#"<?xml version="1.0" encoding="{label}"?>"#).into_bytes();
        let mut body = br#"<p>caf"#.to_vec();
        body.extend_from_slice(b"\xE9 \xE2\x80\x93 na\xC3\xAFve \xE2\x80\x99</p>");
        declared.extend_from_slice(&body);
        let (with, with_warnings) = extract(&declared).await;
        let (without, without_warnings) = extract(&body).await;
        assert_eq!(with, without, "{label}");
        assert!(with.contains("na\u{ef}ve \u{2019}"), "{label}: {with}");
        assert_eq!(with_warnings.len(), 1, "{label}: {with_warnings:?}");
        assert_eq!(with_warnings, without_warnings, "{label}");
    }
}

#[tokio::test]
async fn should_ignore_an_xml_declaration_that_is_not_at_the_start_or_names_no_encoding() {
    for page in [
        format!(r#" <?xml version="1.0" encoding="shift_jis"?><p>{TEXT}</p>"#),
        format!(r#"<?xml version="1.0"?><p encoding="shift_jis">{TEXT}</p>"#),
        format!(r#"<?xml version="1.0" encoding=shift_jis?><p>{TEXT}</p>"#),
        format!(r#"<?xml version="1.0" encoding="shift jis"?><p>{TEXT}</p>"#),
    ] {
        let bytes = encoding_rs::WINDOWS_1252.encode(&page).0.into_owned();
        let (content, _) = extract(&bytes).await;
        let as_shift_jis = encoding_rs::SHIFT_JIS
            .decode(&encoding_rs::WINDOWS_1252.encode(TEXT).0)
            .0
            .into_owned();
        assert!(!content.contains(&as_shift_jis), "{page}: read as Shift_JIS: {content}");
    }
}

#[tokio::test]
async fn should_read_a_utf16_page_by_its_byte_order_mark() {
    let mut bytes = vec![0xFF, 0xFE];
    for unit in page("").encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }

    let (content, _) = extract(&bytes).await;

    assert_eq!(content.trim(), TEXT);
}

// As in the prescan, a declared UTF-16 is read as UTF-8 and x-user-defined as windows-1252.
#[tokio::test]
async fn should_read_declared_utf16_as_utf8_and_x_user_defined_as_windows_1252() {
    let text_bytes = encoding_rs::WINDOWS_1252.encode(TEXT).0;
    let bytes = encoding_rs::WINDOWS_1252
        .encode(&page(r#"<meta charset="utf-16">"#))
        .0
        .into_owned();
    let (content, warnings) = extract(&bytes).await;
    assert_eq!(content.trim(), String::from_utf8_lossy(&text_bytes));
    assert_eq!(warnings, ["html"]);

    let bytes = encoding_rs::WINDOWS_1252
        .encode(&page(r#"<meta charset="x-user-defined">"#))
        .0
        .into_owned();
    let (content, warnings) = extract(&bytes).await;
    assert_eq!(content.trim(), TEXT);
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[tokio::test]
async fn should_keep_reading_a_valid_utf8_page_as_utf8_whatever_it_declares() {
    let (content, warnings) = extract(page(r#"<meta charset="windows-1252">"#).as_bytes()).await;

    assert_eq!(content.trim(), TEXT);
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[tokio::test]
async fn should_find_charset_after_misleading_tags_and_attributes() {
    for head in [
        r#"<meta data-charset=shift_jis charset=windows-1252>"#,
        r#"<meta-data charset=shift_jis><meta charset=windows-1252>"#,
        r#"<meta:note charset=shift_jis><meta charset=windows-1252>"#,
        r#"<meta content="charset=shift_jis"><meta charset=windows-1252>"#,
        r#"<meta http-equiv=refresh content="charset=shift_jis"><meta charset=windows-1252>"#,
        r#"<meta data-extra=">" charset=windows-1252>"#,
        r#"<div data-x='<meta charset=shift_jis>'></div><meta charset=windows-1252>"#,
    ] {
        let bytes = encoding_rs::WINDOWS_1252.encode(&page(head)).0.into_owned();
        let (content, warnings) = extract(&bytes).await;
        assert_eq!(content.trim(), TEXT, "{head}");
        assert_eq!(warnings, Vec::<String>::new(), "{head}");
    }
}

#[tokio::test]
async fn should_prefer_direct_charset_in_either_attribute_order() {
    for head in [
        r#"<meta content="charset=shift_jis" http-equiv=content-type charset=windows-1252>"#,
        // A direct charset needs no `http-equiv`, also after a `content` pragma.
        r#"<meta content="charset=shift_jis" charset=windows-1252>"#,
        r#"<meta charset=windows-1252 http-equiv=content-type content="charset=shift_jis">"#,
        r#"<meta content="charset=shift_jis" charset=invalid http-equiv=content-type><meta charset=windows-1252>"#,
        r#"<meta charset=invalid content="charset=shift_jis" http-equiv=content-type><meta charset=windows-1252>"#,
    ] {
        let bytes = encoding_rs::WINDOWS_1252.encode(&page(head)).0.into_owned();
        let (content, warnings) = extract(&bytes).await;
        assert_eq!(content.trim(), TEXT, "{head}");
        assert_eq!(warnings, Vec::<String>::new(), "{head}");
    }
}

#[tokio::test]
async fn should_keep_first_duplicate_encoding_attributes() {
    for head in [
        r#"<meta charset=invalid charset=shift_jis><meta charset=windows-1252>"#,
        r#"<meta http-equiv=refresh HTTP-EQUIV=content-type content="charset=shift_jis"><meta charset=windows-1252>"#,
        concat!(
            r#"<meta http-equiv=content-type content="charset=invalid" CONTENT="charset=shift_jis">"#,
            "<meta charset=windows-1252>"
        ),
    ] {
        let bytes = encoding_rs::WINDOWS_1252.encode(&page(head)).0.into_owned();
        let (content, warnings) = extract(&bytes).await;
        assert_eq!(content.trim(), TEXT, "{head}");
        assert_eq!(warnings, Vec::<String>::new(), "{head}");
    }
}

/// Without `quality` an undeclared page is decoded lossily. With it the encoding is detected,
/// which `should_detect_the_encoding_of_an_undeclared_page_with_quality` covers.
#[cfg(not(feature = "quality"))]
#[tokio::test]
async fn should_keep_lossy_text_and_warning_without_eligible_charset() {
    let text_bytes = encoding_rs::WINDOWS_1252.encode(TEXT).0;
    let expected = String::from_utf8_lossy(&text_bytes);
    for head in [
        "<meta content='charset=windows-1252'>",
        "<meta http-equiv=refresh content='charset=windows-1252'>",
        "<meta data-charset=windows-1252>",
        "<meta charset='windows-1252 garbage'>",
        "<meta-data charset=windows-1252>",
        "<meta:note charset=windows-1252>",
        "<div data-x='<meta charset=windows-1252>'>",
        "<meta charset=invalid charset=windows-1252>",
    ] {
        let bytes = encoding_rs::WINDOWS_1252.encode(&page(head)).0.into_owned();
        assert!(std::str::from_utf8(&bytes).is_err(), "{head}");
        let (content, warnings) = extract(&bytes).await;
        assert_eq!(content.trim(), expected, "{head}");
        assert_eq!(warnings, ["html"], "{head}");
    }
}

#[tokio::test]
async fn should_finish_meta_attributes_before_the_prescan_limit() {
    const PRESCAN_BYTES: usize = 1024;
    let text_bytes = encoding_rs::WINDOWS_1252.encode(TEXT).0;
    let lossy = String::from_utf8_lossy(&text_bytes);
    for (prefix, suffix, eligible) in [
        ("<meta charset=\"windows-1252\">", "", true),
        ("<meta charset=\"windows-1252", "\">", false),
        ("<meta charset=windows-1252", ">", false),
        ("<meta charset=\"windows-1252\"", ">", false),
    ] {
        let mut html = " ".repeat(PRESCAN_BYTES - prefix.len());
        html.push_str(prefix);
        assert_eq!(html.len(), PRESCAN_BYTES);
        html.push_str(suffix);
        html.push_str(&format!("<p>{TEXT}</p>"));
        let bytes = encoding_rs::WINDOWS_1252.encode(&html).0.into_owned();
        let (content, warnings) = extract(&bytes).await;
        // With `quality` a page without an eligible declaration goes to the encoding detector,
        // whose guess for this short text is not pinned here (see
        // `should_ignore_ineligible_declarations_with_quality`).
        if !eligible && cfg!(feature = "quality") {
            continue;
        }
        assert_eq!(content.trim(), if eligible { TEXT } else { &lossy }, "{prefix}{suffix}");
        let expected_warnings: &[&str] = if eligible { &[] } else { &["html"] };
        assert_eq!(warnings, expected_warnings, "{prefix}{suffix}");
    }
}

const KOREAN: &str = "\u{AD6D}\u{BBFC}\u{AC74}\u{AC15}\u{BCF4}\u{D5D8}\u{ACF5}\u{B2E8}\u{C740} \u{C62C}\u{D574} \u{AC74}\u{AC15}\u{AC80}\u{C9C4} \u{B300}\u{C0C1}\u{C790}\u{C5D0}\u{AC8C} \u{C548}\u{B0B4}\u{BB38}\u{C744} \u{BCF4}\u{B0C8}\u{B2E4}. ";

/// A UTF-8 page with one stray byte keeps its multi-byte text, in both builds, instead of being
/// run through encoding detection that could read it as a single-byte encoding.
#[tokio::test]
async fn should_keep_utf8_text_when_a_page_has_one_stray_byte() {
    let body = KOREAN.repeat(4);
    let mut bytes = format!("<html><body><p>{body}</p><p>end").into_bytes();
    bytes.push(0xFF);
    bytes.extend_from_slice(b"</p></body></html>");

    let (content, warnings) = extract(&bytes).await;

    assert!(content.contains(body.trim()), "{content}");
    assert_eq!(warnings, ["html"]);
}

/// With `quality`, a page that declares no usable charset is decoded in its detected encoding,
/// as a browser does, instead of becoming U+FFFD. A Korean page saved as CP949 without its
/// HTTP `Content-Type` header is the common case. The declarations below are all ineligible
/// (no pragma, wrong attribute, malformed value), so each page falls through to detection; the
/// long Korean text keeps the detector's answer unambiguous.
#[cfg(feature = "quality")]
#[tokio::test]
async fn should_ignore_ineligible_declarations_with_quality() {
    let body = KOREAN.repeat(4);
    for head in [
        "",
        "<meta content='charset=shift_jis'>",
        "<meta data-charset=shift_jis>",
        "<meta charset='shift_jis garbage'>",
    ] {
        let html = format!("<html><head>{head}<title>\u{C548}\u{B0B4}</title></head><body><p>{body}</p></body></html>");
        let bytes = encoding_rs::EUC_KR.encode(&html).0.into_owned();
        assert!(std::str::from_utf8(&bytes).is_err(), "{head}");

        let (content, warnings) = extract(&bytes).await;

        assert_eq!(content.trim(), body.trim(), "{head}");
        assert_eq!(warnings, Vec::<String>::new(), "{head}");
    }
}

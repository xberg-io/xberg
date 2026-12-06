//! A header written as raw 8-bit bytes, without RFC 2047 encoded-words, is read in the charset the message's text
//! declares, as mail clients do for legacy Korean, Japanese and Chinese mail.

#![cfg(feature = "email")]

use xberg::core::config::ExtractionConfig;

mod helpers;
use helpers::extract_bytes_document_blocking;

const SUBJECT: &str = "회의 안내 (똠방각하)";
const NAME: &str = "홍길동";
const BODY: &str = "내일 오전 열 시에 모입니다.";

fn cp949(text: &str) -> Vec<u8> {
    encoding_rs::EUC_KR.encode(text).0.into_owned()
}

fn message(content_type: &[u8], body: &[u8]) -> Vec<u8> {
    let mut eml = b"From: ".to_vec();
    eml.extend(cp949(NAME));
    eml.extend_from_slice(b" <sender@example.com>\r\nTo: recipient@example.com\r\nSubject: ");
    eml.extend(cp949(SUBJECT));
    eml.extend_from_slice(b"\r\nMIME-Version: 1.0\r\n");
    eml.extend_from_slice(content_type);
    eml.extend_from_slice(b"\r\n\r\n");
    eml.extend_from_slice(body);
    eml
}

fn extract(eml: &[u8]) -> xberg::ExtractedDocument {
    extract_bytes_document_blocking(eml, "message/rfc822", &ExtractionConfig::default()).expect("the message extracts")
}

#[test]
fn should_read_raw_8bit_headers_in_the_charset_of_the_body() {
    for label in ["euc-kr", "ks_c_5601-1987", "\"EUC-KR\""] {
        let content_type = format!("Content-Type: text/plain; charset={label}");
        let result = extract(&message(content_type.as_bytes(), &cp949(BODY)));
        assert_eq!(result.metadata.subject.as_deref(), Some(SUBJECT), "{label}");
        assert_eq!(
            result.metadata.authors.as_deref(),
            Some(&[NAME.to_string()][..]),
            "{label}"
        );
        assert!(
            result.content.contains(&format!("Subject: {SUBJECT}")),
            "{label}: {}",
            result.content
        );
        assert!(result.content.contains(BODY), "{label}: {}", result.content);
    }
}

#[test]
fn should_read_raw_8bit_headers_in_the_charset_of_a_text_part() {
    let mut body = b"--XX\r\nContent-Type: text/plain; charset=ks_c_5601-1987\r\n\r\n".to_vec();
    body.extend(cp949(BODY));
    body.extend_from_slice(b"\r\n--XX--\r\n");
    let result = extract(&message(b"Content-Type: multipart/alternative; boundary=XX", &body));
    assert_eq!(result.metadata.subject.as_deref(), Some(SUBJECT));
    assert_eq!(result.metadata.authors.as_deref(), Some(&[NAME.to_string()][..]));
}

/// UTF-8 headers (RFC 6532) and headers whose bytes the declared charset cannot decode are read as before.
#[test]
fn should_keep_utf8_headers_and_undecodable_headers() {
    let mut utf8 = format!("From: {NAME} <sender@example.com>\r\nSubject: {SUBJECT}\r\n").into_bytes();
    utf8.extend_from_slice(b"Content-Type: text/plain; charset=euc-kr\r\n\r\n");
    utf8.extend(cp949(BODY));
    let result = extract(&utf8);
    assert_eq!(result.metadata.subject.as_deref(), Some(SUBJECT));
    assert_eq!(result.metadata.authors.as_deref(), Some(&[NAME.to_string()][..]));

    // 0xFF 0xFF is not EUC-KR, so the declared charset is not used for the headers.
    let undecodable = message(b"Content-Type: text/plain; charset=euc-kr", &cp949(BODY));
    let undecodable = [&undecodable[..6], b"\xFF\xFF ", &undecodable[6..]].concat();
    let result = extract(&undecodable);
    assert_ne!(result.metadata.subject.as_deref(), Some(SUBJECT));
    assert!(result.content.contains(BODY), "{}", result.content);
}

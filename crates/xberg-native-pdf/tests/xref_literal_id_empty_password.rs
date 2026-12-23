//! Regression tests for issue #4980: classic xref trailers whose literal `/ID`
//! (or in-place `/Encrypt` `/O` / `/U`) contains bytes that are not valid UTF-8
//! must still decrypt with the empty password.
//!
//! The fixtures are built here from ISO 32000-1 algorithms (MD5 key derivation,
//! RC4-128 and AES-128-CBC) rather than through the crate's own encryption code,
//! so a defect in key derivation cannot hide behind a matching fixture.

use md5::{Digest, Md5};
use xberg_native_pdf::document::PdfDocument;

const PAD: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08, 0x2E, 0x2E, 0x00,
    0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];
const PERMS: i32 = -4;
const EXPECTED_TEXT: &str = "The invoice total is forty two dollars";

const AES128_VERSION: &[u8] = b"/V 4 /R 4 /CF << /StdCF << /CFM /AESV2 /Length 16 >> >> /StmF /StdCF /StrF /StdCF";
const RC4_VERSION: &[u8] = b"/V 2 /R 3 /Length 128";

#[derive(Clone, Copy)]
enum Cipher {
    Rc4,
    Aes128,
}

#[derive(Clone, Copy)]
enum IdEncoding {
    Hex,
    LiteralRaw,
    LiteralRawAngles,
    LiteralOctalEscaped,
}

fn md5(parts: &[&[u8]]) -> Vec<u8> {
    let mut hasher = Md5::new();
    for part in parts {
        hasher.update(part);
    }
    hasher.finalize().to_vec()
}

fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut state: [u8; 256] = std::array::from_fn(|i| i as u8);
    let mut j = 0u8;
    for i in 0..256 {
        j = j.wrapping_add(state[i]).wrapping_add(key[i % key.len()]);
        state.swap(i, usize::from(j));
    }
    let (mut i, mut j) = (0u8, 0u8);
    data.iter()
        .map(|&byte| {
            i = i.wrapping_add(1);
            j = j.wrapping_add(state[usize::from(i)]);
            state.swap(usize::from(i), usize::from(j));
            byte ^ state[usize::from(state[usize::from(i)].wrapping_add(state[usize::from(j)]))]
        })
        .collect()
}

fn rounds(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = rc4(key, data);
    for round in 1..20u8 {
        let key: Vec<u8> = key.iter().map(|&b| b ^ round).collect();
        out = rc4(&key, &out);
    }
    out
}

fn aes128_cbc_pkcs7(key: &[u8], iv: &[u8], data: &[u8]) -> Vec<u8> {
    use aes::cipher::{BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
    let enc = cbc::Encryptor::<aes::Aes128>::new_from_slices(key, iv).expect("key/iv");
    let mut buf = vec![0u8; data.len() + 16];
    buf[..data.len()].copy_from_slice(data);
    enc.encrypt_padded::<Pkcs7>(&mut buf, data.len())
        .expect("encrypt")
        .to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

fn append_hex(out: &mut Vec<u8>, bytes: &[u8]) {
    out.push(b'<');
    out.extend_from_slice(hex(bytes).as_bytes());
    out.push(b'>');
}

/// Encode a PDF literal string, keeping non-UTF-8 bytes raw while escaping
/// syntax bytes, line breaks, and `>` (which would confuse the trailer
/// scanner when a binary O/U value happens to contain `>>`).
fn append_literal(out: &mut Vec<u8>, bytes: &[u8]) {
    out.push(b'(');
    for &byte in bytes {
        match byte {
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'(' => out.extend_from_slice(b"\\("),
            b')' => out.extend_from_slice(b"\\)"),
            b'\r' => out.extend_from_slice(b"\\015"),
            b'\n' => out.extend_from_slice(b"\\012"),
            b'>' => out.extend_from_slice(b"\\076"),
            _ => out.push(byte),
        }
    }
    out.push(b')');
}

/// Encode a PDF literal string, escaping syntax bytes and line breaks but
/// leaving `>` raw, so a `/ID` containing `>>` exercises the trailer scanner's
/// literal-string skipping.
fn append_literal_keeping_angles(out: &mut Vec<u8>, bytes: &[u8]) {
    out.push(b'(');
    for &byte in bytes {
        match byte {
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'(' => out.extend_from_slice(b"\\("),
            b')' => out.extend_from_slice(b"\\)"),
            b'\r' => out.extend_from_slice(b"\\015"),
            b'\n' => out.extend_from_slice(b"\\012"),
            _ => out.push(byte),
        }
    }
    out.push(b')');
}

fn append_octal_literal(out: &mut Vec<u8>, bytes: &[u8]) {
    out.push(b'(');
    for &byte in bytes {
        out.extend_from_slice(format!("\\{byte:03o}").as_bytes());
    }
    out.push(b')');
}

fn build_encrypted_pdf(cipher: Cipher, file_id: &[u8], id_encoding: IdEncoding, inline_encrypt: bool) -> Vec<u8> {
    let mut digest = md5(&[&PAD]);
    for _ in 0..50 {
        digest = md5(&[&digest]);
    }
    let owner = rounds(&digest, &PAD);
    let mut key = md5(&[&PAD, &owner, &PERMS.to_le_bytes(), file_id]);
    for _ in 0..50 {
        key = md5(&[&key]);
    }
    let mut user = rounds(&key, &md5(&[&PAD, file_id]));
    user.extend_from_slice(&[0u8; 16]);

    let object_ref = [4u8, 0, 0, 0, 0]; // object 4, generation 0
    let text = b"BT /F1 14 Tf 72 700 Td (The invoice total is forty two dollars) Tj ET";
    let (version, body) = match cipher {
        Cipher::Rc4 => {
            let object_key = md5(&[&key, &object_ref]);
            (RC4_VERSION, rc4(&object_key, text))
        }
        Cipher::Aes128 => {
            let object_key = md5(&[&key, &object_ref, b"sAlT"]);
            let mut body = vec![0u8; 16];
            body.extend_from_slice(&aes128_cbc_pkcs7(&object_key, &[0u8; 16], text));
            (AES128_VERSION, body)
        }
    };

    let mut encrypt_dict = Vec::new();
    encrypt_dict.extend_from_slice(b"<< /Filter /Standard ");
    encrypt_dict.extend_from_slice(version);
    encrypt_dict.extend_from_slice(b" /Length 128 /O ");
    append_literal(&mut encrypt_dict, &owner);
    encrypt_dict.extend_from_slice(b" /U ");
    append_literal(&mut encrypt_dict, &user);
    encrypt_dict.extend_from_slice(format!(" /P {PERMS} >>").as_bytes());

    let mut stream = format!("<< /Length {} >>\nstream\n", body.len()).into_bytes();
    stream.extend_from_slice(&body);
    stream.extend_from_slice(b"\nendstream");
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
          /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_vec(),
        stream,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
    ];
    let total_objects = if inline_encrypt { 5 } else { 6 };

    let mut out = b"%PDF-1.6\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    if !inline_encrypt {
        offsets.push(out.len());
        out.extend_from_slice(b"6 0 obj\n");
        out.extend_from_slice(&encrypt_dict);
        out.extend_from_slice(b"\nendobj\n");
    }

    let xref_offset = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", total_objects + 1).as_bytes());
    for offset in &offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R /Encrypt ", total_objects + 1).as_bytes());
    if inline_encrypt {
        out.extend_from_slice(&encrypt_dict);
    } else {
        out.extend_from_slice(b"6 0 R");
    }
    out.extend_from_slice(b" /ID [");
    for element in 0..2 {
        if element == 1 {
            out.push(b' ');
        }
        match id_encoding {
            IdEncoding::Hex => append_hex(&mut out, file_id),
            IdEncoding::LiteralRaw => append_literal(&mut out, file_id),
            IdEncoding::LiteralRawAngles => append_literal_keeping_angles(&mut out, file_id),
            IdEncoding::LiteralOctalEscaped => append_octal_literal(&mut out, file_id),
        }
    }
    out.extend_from_slice(format!("] >>\nstartxref\n{xref_offset}\n%%EOF\n").as_bytes());
    out
}

fn assert_extracts(pdf: Vec<u8>) {
    let doc = PdfDocument::from_bytes(pdf).expect("parse PDF");
    let text = doc.extract_text(0).expect("extract text with empty password");
    assert!(text.contains(EXPECTED_TEXT), "extracted text = {text:?}");
}

const HIGH_ID: [u8; 16] = [
    0xF0, 0xF1, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xF9, 0xFA, 0xFB, 0xFC, 0xFD, 0xFE, 0xFF,
];
const ASCII_ID: &[u8; 16] = b"ABCDEFGHIJKLMNOP";
const ANGLE_ID: &[u8; 16] = b"AB>>CD>>EF>>GH>>";

#[test]
fn rc4_empty_password_hex_id_extracts() {
    assert_extracts(build_encrypted_pdf(Cipher::Rc4, &HIGH_ID, IdEncoding::Hex, false));
}

#[test]
fn rc4_empty_password_literal_ascii_id_extracts() {
    assert_extracts(build_encrypted_pdf(
        Cipher::Rc4,
        ASCII_ID,
        IdEncoding::LiteralRaw,
        false,
    ));
}

#[test]
fn rc4_empty_password_literal_high_id_extracts() {
    assert_extracts(build_encrypted_pdf(
        Cipher::Rc4,
        &HIGH_ID,
        IdEncoding::LiteralRaw,
        false,
    ));
}

#[test]
fn aes128_empty_password_hex_id_extracts() {
    assert_extracts(build_encrypted_pdf(Cipher::Aes128, &HIGH_ID, IdEncoding::Hex, false));
}

#[test]
fn aes128_empty_password_literal_ascii_id_extracts() {
    assert_extracts(build_encrypted_pdf(
        Cipher::Aes128,
        ASCII_ID,
        IdEncoding::LiteralRaw,
        false,
    ));
}

#[test]
fn aes128_empty_password_literal_high_id_extracts() {
    assert_extracts(build_encrypted_pdf(
        Cipher::Aes128,
        &HIGH_ID,
        IdEncoding::LiteralRaw,
        false,
    ));
}

#[test]
fn aes128_empty_password_octal_escaped_high_id_extracts() {
    assert_extracts(build_encrypted_pdf(
        Cipher::Aes128,
        &HIGH_ID,
        IdEncoding::LiteralOctalEscaped,
        false,
    ));
}

#[test]
fn rc4_empty_password_inline_encrypt_literal_keys_extracts() {
    assert_extracts(build_encrypted_pdf(Cipher::Rc4, &HIGH_ID, IdEncoding::LiteralRaw, true));
}

#[test]
fn aes128_empty_password_inline_encrypt_literal_keys_extracts() {
    assert_extracts(build_encrypted_pdf(
        Cipher::Aes128,
        &HIGH_ID,
        IdEncoding::LiteralRaw,
        true,
    ));
}

#[test]
fn rc4_empty_password_literal_id_with_raw_double_angle_extracts() {
    assert_extracts(build_encrypted_pdf(
        Cipher::Rc4,
        ANGLE_ID,
        IdEncoding::LiteralRawAngles,
        false,
    ));
}

#[test]
fn aes128_empty_password_literal_id_with_raw_double_angle_extracts() {
    assert_extracts(build_encrypted_pdf(
        Cipher::Aes128,
        ANGLE_ID,
        IdEncoding::LiteralRawAngles,
        false,
    ));
}

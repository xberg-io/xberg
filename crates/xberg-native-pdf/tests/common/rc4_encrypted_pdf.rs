//! RC4-encrypted fixtures built from ISO 32000-1 §7.6.3 (algorithms 1, 2, 4 and 5) with the
//! hash and cipher written here, not through the crate's own key derivation.

use md5::{Digest, Md5};

const PADDING: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08, 0x2E, 0x2E, 0x00,
    0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];
const FILE_ID: [u8; 16] = [0x11; 16];
const OWNER_ENTRY: [u8; 32] = [0x22; 32];
const PERMISSIONS: i32 = -4;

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
        .map(|byte| {
            i = i.wrapping_add(1);
            j = j.wrapping_add(state[usize::from(i)]);
            state.swap(usize::from(i), usize::from(j));
            let index = state[usize::from(i)].wrapping_add(state[usize::from(j)]);
            byte ^ state[usize::from(index)]
        })
        .collect()
}

/// File key and `/U` for an empty user password.
fn keys(revision: u32, key_len: usize, encrypt_metadata: bool) -> (Vec<u8>, Vec<u8>) {
    let clear_metadata: &[u8] = if revision >= 4 && !encrypt_metadata {
        &[0xFF; 4]
    } else {
        &[]
    };
    let mut hash = md5(&[
        &PADDING,
        &OWNER_ENTRY,
        &PERMISSIONS.to_le_bytes(),
        &FILE_ID,
        clear_metadata,
    ]);
    for _ in 0..50 {
        hash = md5(&[&hash[..key_len]]);
    }
    let key = hash[..key_len].to_vec();
    let mut user = rc4(&key, &md5(&[&PADDING, &FILE_ID]));
    for round in 1..=19u8 {
        let round_key: Vec<u8> = key.iter().map(|byte| byte ^ round).collect();
        user = rc4(&round_key, &user);
    }
    user.resize(32, 0);
    (key, user)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

pub struct Stream<'a> {
    pub dictionary: &'a str,
    pub data: &'a [u8],
    pub encrypted: bool,
}

/// Objects are numbered from 1: `dictionaries` first, then `streams`, then `/Encrypt`.
/// `encrypt_entries` is the part of the encryption dictionary that names the handler version.
pub fn build(
    encrypt_entries: &str,
    revision: u32,
    key_len: usize,
    encrypt_metadata: bool,
    dictionaries: &[&str],
    streams: &[Stream<'_>],
) -> Vec<u8> {
    let (key, user) = keys(revision, key_len, encrypt_metadata);
    let mut pdf = b"%PDF-1.6\n".to_vec();
    let mut offsets = vec![0usize];
    let mut push = |pdf: &mut Vec<u8>, body: &[u8]| {
        let id = offsets.len();
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    };
    for dictionary in dictionaries {
        push(&mut pdf, dictionary.as_bytes());
    }
    for (index, stream) in streams.iter().enumerate() {
        let id = (dictionaries.len() + index + 1) as u32;
        let data = if stream.encrypted {
            let object_key = md5(&[&key, &id.to_le_bytes()[..3], &[0, 0]]);
            rc4(&object_key[..(key_len + 5).min(16)], stream.data)
        } else {
            stream.data.to_vec()
        };
        let mut body = format!("<< {} /Length {} >>\nstream\n", stream.dictionary, data.len()).into_bytes();
        body.extend_from_slice(&data);
        body.extend_from_slice(b"\nendstream");
        push(&mut pdf, &body);
    }
    let encrypt_id = dictionaries.len() + streams.len() + 1;
    let encrypt = format!(
        "<< /Filter /Standard {encrypt_entries} /R {revision} /O <{}> /U <{}> /P {PERMISSIONS} >>",
        hex(&OWNER_ENTRY),
        hex(&user)
    );
    push(&mut pdf, encrypt.as_bytes());

    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len()).as_bytes());
    for offset in &offsets[1..] {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R /Encrypt {encrypt_id} 0 R /ID [<{id}> <{id}>] >>\nstartxref\n{xref}\n%%EOF\n",
            offsets.len(),
            id = hex(&FILE_ID)
        )
        .as_bytes(),
    );
    pdf
}

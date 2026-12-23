//! OLE2-wrapped WordPerfect input: the container is parsed by librevenge, which
//! sees attacker-controlled block chains. The files are built here, so no corpus
//! is needed.

#![cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]

use xberg_libwpd::{WpdError, WpdEvent};

const SECTOR: usize = 512;
const END_OF_CHAIN: u32 = 0xffff_fffe;
const FREE: u32 = 0xffff_ffff;
const FAT_SECTOR: u32 = 0xffff_fffd;
/// Streams of this size or more live in regular sectors, not in the mini stream.
const STREAM_LEN: usize = 4096;

/// A WP 5.x document: the 16-byte header followed by plain text.
fn wp5_document() -> Vec<u8> {
    let mut doc = vec![0xff, b'W', b'P', b'C'];
    doc.extend_from_slice(&16u32.to_le_bytes());
    doc.extend_from_slice(&[0x01, 0x0a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    doc.extend_from_slice(b"container text");
    doc.resize(STREAM_LEN, b' ');
    doc
}

fn directory_entry(name: &str, kind: u8, child: u32, start: u32, size: u32) -> [u8; 128] {
    let mut entry = [0u8; 128];
    let (slots, _) = entry.as_chunks_mut::<2>();
    for (slot, unit) in slots.iter_mut().zip(name.encode_utf16()) {
        *slot = unit.to_le_bytes();
    }
    let name_bytes = u16::try_from((name.encode_utf16().count() + 1) * 2).expect("short name");
    entry[64..66].copy_from_slice(&name_bytes.to_le_bytes());
    entry[66] = kind;
    entry[67] = 1;
    entry[68..72].copy_from_slice(&FREE.to_le_bytes());
    entry[72..76].copy_from_slice(&FREE.to_le_bytes());
    entry[76..80].copy_from_slice(&child.to_le_bytes());
    entry[116..120].copy_from_slice(&start.to_le_bytes());
    entry[120..124].copy_from_slice(&size.to_le_bytes());
    entry
}

/// An OLE2 file holding `wp5_document` as `PerfectOffice_MAIN`: sector 0 is the
/// FAT, sector 1 the directory, sectors 2..=9 the stream. The directory chain
/// continues through `directory_tail` sectors that lie past the end of the file.
fn ole_file(directory_tail: u32) -> Vec<u8> {
    let mut header = vec![0u8; SECTOR];
    header[..8].copy_from_slice(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]);
    header[24..26].copy_from_slice(&0x003eu16.to_le_bytes());
    header[26..28].copy_from_slice(&3u16.to_le_bytes());
    header[28..30].copy_from_slice(&0xfffeu16.to_le_bytes());
    header[30..32].copy_from_slice(&9u16.to_le_bytes());
    header[32..34].copy_from_slice(&6u16.to_le_bytes());
    header[44..48].copy_from_slice(&1u32.to_le_bytes()); // FAT sector count
    header[48..52].copy_from_slice(&1u32.to_le_bytes()); // first directory sector
    header[56..60].copy_from_slice(&4096u32.to_le_bytes()); // mini stream cutoff
    header[60..64].copy_from_slice(&END_OF_CHAIN.to_le_bytes());
    header[68..72].copy_from_slice(&END_OF_CHAIN.to_le_bytes());
    header[76..].fill(0xff);
    header[76..80].copy_from_slice(&0u32.to_le_bytes());

    let mut fat = [FREE; SECTOR / 4];
    fat[0] = FAT_SECTOR;
    fat[1] = END_OF_CHAIN;
    for sector in 2..9u32 {
        fat[sector as usize] = sector + 1;
    }
    fat[9] = END_OF_CHAIN;
    let mut last = 1;
    for sector in 10..10 + directory_tail {
        fat[last] = sector;
        fat[sector as usize] = END_OF_CHAIN;
        last = sector as usize;
    }

    let mut directory = Vec::with_capacity(SECTOR);
    directory.extend_from_slice(&directory_entry("Root Entry", 5, 1, END_OF_CHAIN, 0));
    directory.extend_from_slice(&directory_entry("PerfectOffice_MAIN", 2, FREE, 2, STREAM_LEN as u32));
    directory.resize(SECTOR, 0);

    let mut file = header;
    file.extend(fat.iter().flat_map(|entry| entry.to_le_bytes()));
    file.extend(directory);
    file.extend(wp5_document());
    file
}

#[test]
fn should_extract_the_document_inside_a_well_formed_ole_container() {
    let document = xberg_libwpd::extract_document(&ole_file(0)).expect("well-formed container");

    let text: String = document
        .events
        .iter()
        .filter_map(|event| match event {
            WpdEvent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(text.contains("container"), "unexpected text: {text:?}");
}

#[test]
fn should_reject_an_ole_container_whose_directory_chain_is_longer_than_the_file() {
    let result = xberg_libwpd::extract_document(&ole_file(100));

    assert!(matches!(result, Err(WpdError::UnsupportedFormat)), "got {result:?}");
}

/// librevenge 0.0.7 sizes chains from the file, so a cut file yields no partial text.
#[test]
fn should_reject_a_truncated_ole_container() {
    let mut file = ole_file(0);
    file.pop();

    let result = xberg_libwpd::extract_document(&file);

    assert!(matches!(result, Err(WpdError::UnsupportedFormat)), "got {result:?}");
}

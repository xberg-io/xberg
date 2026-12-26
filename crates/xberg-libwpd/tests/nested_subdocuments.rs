//! Limits on WP 6 sub-documents that refer to further sub-documents. The inputs are built
//! here, so no corpus is needed.

#![cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]

use xberg_libwpd::WpdEvent;

const TEXT_PACKET: u8 = 0x08;
const COMMENT_PACKET: u8 = 0x1b;
/// Where the index header starts, and where its first index record does.
const INDEX_HEADER: usize = 32;
const INDICES: usize = INDEX_HEADER + 14;
const INDEX_RECORD: usize = 14;

/// The character group that anchors the comment described by packet `comment`.
fn comment_anchor(comment: u16) -> Vec<u8> {
    let mut group = vec![0xd4, 0x1d, 13, 0, 0x80, 1];
    group.extend_from_slice(&comment.to_le_bytes());
    group.extend_from_slice(&[0, 0, 13, 0, 0xd4]);
    group
}

/// A WP 6.1 document with `levels` comments, each nested in the text of the one before it.
/// Every level but the last anchors the next one `references` times; the last holds `x`.
fn nested_comments(levels: u16, references: usize) -> Vec<u8> {
    let mut packets: Vec<(u8, Vec<u8>)> = Vec::new();
    for level in 0..levels {
        let comment = 2 * level + 1;
        let mut description = vec![1, 0];
        description.extend_from_slice(&(comment + 1).to_le_bytes());
        description.push(0);
        packets.push((COMMENT_PACKET, description));

        let body = if level + 1 == levels {
            b"x".to_vec()
        } else {
            comment_anchor(comment + 2).repeat(references)
        };
        let mut text = vec![1, 0, 0, 0, 0, 0];
        text.extend_from_slice(&(body.len() as u32).to_le_bytes());
        text.extend_from_slice(&body);
        packets.push((TEXT_PACKET, text));
    }

    let data_start = INDICES + INDEX_RECORD * packets.len();
    let document_offset = data_start + packets.iter().map(|(_, data)| data.len()).sum::<usize>();
    let document = comment_anchor(1);
    let length = document_offset + document.len();

    let mut file = vec![0xff, b'W', b'P', b'C'];
    file.extend_from_slice(&(document_offset as u32).to_le_bytes());
    file.extend_from_slice(&[0x01, 0x0a, 0x02, 0x01, 0, 0]);
    file.extend_from_slice(&(INDEX_HEADER as u16).to_le_bytes());
    file.resize(20, 0);
    file.extend_from_slice(&(length as u32).to_le_bytes());
    file.resize(INDEX_HEADER + 2, 0);
    file.extend_from_slice(&(packets.len() as u16 + 1).to_le_bytes());
    file.resize(INDICES, 0);

    let mut offset = data_start;
    for (kind, data) in &packets {
        file.extend_from_slice(&[0, *kind, 1, 0, 0, 0]);
        file.extend_from_slice(&(data.len() as u32).to_le_bytes());
        file.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += data.len();
    }
    for (_, data) in &packets {
        file.extend_from_slice(data);
    }
    file.extend_from_slice(&document);
    file
}

fn innermost_texts(data: &[u8]) -> usize {
    let document = xberg_libwpd::extract_document(data).expect("WP6 document");
    document
        .events
        .iter()
        .filter(|event| matches!(event, WpdEvent::Text(text) if text == "x"))
        .count()
}

#[test]
fn should_read_sub_documents_nested_up_to_the_depth_limit() {
    assert_eq!(innermost_texts(&nested_comments(64, 1)), 1);
}

#[test]
fn should_reject_sub_documents_nested_past_the_depth_limit() {
    assert!(xberg_libwpd::extract_document(&nested_comments(65, 1)).is_err());
}

#[test]
fn should_bound_the_work_done_for_repeated_references() {
    // The number of sub-document parses is capped.
    assert!(innermost_texts(&nested_comments(20, 2)) <= 2000);
}

#[test]
fn should_skip_packets_once_their_declared_sizes_exceed_the_file() {
    let mut file = nested_comments(1, 1);
    assert_eq!(innermost_texts(&file), 1);
    // The comment's description now claims the whole file, so the text packet listed
    // after it no longer fits.
    let length = file.len() as u32;
    file[INDICES + 6..INDICES + 10].copy_from_slice(&length.to_le_bytes());

    assert_eq!(innermost_texts(&file), 0);
}

#[test]
fn should_reject_a_document_with_more_events_or_text_than_allowed() {
    let file = nested_comments(1, 1);
    let events = xberg_libwpd::extract_document(&file)
        .expect("WP6 document")
        .events
        .len();

    assert!(xberg_libwpd::extract_document_with_limits(&file, usize::MAX, 1_000).is_ok());
    assert!(matches!(
        xberg_libwpd::extract_document_with_limits(&file, usize::MAX, 0),
        Err(xberg_libwpd::WpdError::LimitExceeded)
    ));
    assert!(matches!(
        xberg_libwpd::extract_document_with_limits(&file, events - 1, usize::MAX),
        Err(xberg_libwpd::WpdError::LimitExceeded)
    ));
}

use super::*;

#[test]
fn publisher_decodes_utf16_and_checks_the_utf8_limit_before_appending() {
    let bytes: Vec<u8> = "é\r界".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let exact = crate::security::SecurityLimits {
        max_content_size: 6,
        ..Default::default()
    };
    let mut budget = SecurityBudget::from_limits(&exact);
    assert_eq!(
        decode_quill_text(bytes.as_slice(), bytes.len(), &mut budget).unwrap(),
        "é\n界"
    );
    let short = crate::security::SecurityLimits {
        max_content_size: 5,
        ..exact
    };
    let mut budget = SecurityBudget::from_limits(&short);
    assert!(matches!(
        decode_quill_text(bytes.as_slice(), bytes.len(), &mut budget),
        Err(XbergError::Security { .. })
    ));
}

#[test]
fn publisher_rejects_an_incomplete_utf16_character() {
    let mut budget = SecurityBudget::with_defaults();
    assert!(matches!(
        decode_quill_text(0xd800u16.to_le_bytes().as_slice(), 2, &mut budget),
        Err(XbergError::Parsing { .. })
    ));
}

#[test]
fn publisher_reads_only_the_directory_and_the_selected_text() {
    struct TrackedStream {
        cursor: Cursor<Vec<u8>>,
        reads: Vec<Range<usize>>,
    }

    impl Read for TrackedStream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let start = self.cursor.position() as usize;
            let count = self.cursor.read(buf)?;
            self.reads.push(start..start + count);
            Ok(count)
        }
    }

    impl Seek for TrackedStream {
        fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
            self.cursor.seek(position)
        }
    }

    let directory_end = QUILL_HEADER_LEN + 2 * DESCRIPTOR_LEN;
    let mut bytes = vec![0; 4096];
    bytes[..8].copy_from_slice(b"CHNKINK ");
    bytes[0x1a..0x1c].copy_from_slice(&2u16.to_le_bytes());
    bytes[0x1c..0x20].copy_from_slice(&u32::MAX.to_le_bytes());
    let text: Vec<u8> = "A🌳\rB".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let text_start = 2048;
    let text_end = text_start + text.len();
    let offset_length = [
        (b"STSH", 512u32, 1024u32),
        (b"TEXT", text_start as u32, text.len() as u32),
    ];
    for (entry, (kind, offset, length)) in bytes[QUILL_HEADER_LEN..directory_end]
        .chunks_mut(DESCRIPTOR_LEN)
        .zip(offset_length)
    {
        entry[..2].copy_from_slice(&(DESCRIPTOR_LEN as u16).to_le_bytes());
        entry[2..6].copy_from_slice(kind);
        entry[12..16].copy_from_slice(kind);
        entry[16..20].copy_from_slice(&offset.to_le_bytes());
        entry[20..24].copy_from_slice(&length.to_le_bytes());
    }
    bytes[text_start..text_end].copy_from_slice(&text);
    let stream_len = bytes.len();
    let mut stream = TrackedStream {
        cursor: Cursor::new(bytes),
        reads: Vec::new(),
    };
    let mut budget = SecurityBudget::with_defaults();
    assert_eq!(read_quill_text(&mut stream, stream_len, &mut budget).unwrap(), "A🌳\nB");
    assert_eq!(
        stream.reads.iter().map(Range::len).sum::<usize>(),
        directory_end + text.len()
    );
    assert!(
        stream
            .reads
            .iter()
            .all(|range| { range.end <= directory_end || (range.start >= text_start && range.end <= text_end) })
    );

    stream.cursor.set_position(0);
    stream.reads.clear();
    let limits = crate::security::SecurityLimits {
        max_content_size: 1,
        ..Default::default()
    };
    let mut budget = SecurityBudget::from_limits(&limits);
    assert!(matches!(
        read_quill_text(&mut stream, stream_len, &mut budget),
        Err(XbergError::Security { .. })
    ));
    // The failed append read the first ASCII unit and the following surrogate pair.
    assert_eq!(stream.reads.iter().map(Range::len).sum::<usize>(), directory_end + 6);
    assert_eq!(stream.cursor.position(), (text_start + 6) as u64);
}

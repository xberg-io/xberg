//! Read playback flags that Symphonia's ISO media track API does not expose.

/// A single shared scan limit across the three fixed levels of atom headers.
const MAX_ATOMS: usize = 4096;
const PLAYBACK_FLAGS: u8 = 0x03; // Track enabled (bit 0) and in movie (bit 1).

/// Enables the preference only for the same leading QuickTime brand as MIME
/// detection. An absent or inconclusive preference leaves selection to the reader.
pub(super) fn playback_audio_ids(bytes: &[u8]) -> Option<Vec<u32>> {
    let mut budget = MAX_ATOMS;
    let mut top = bytes;
    let (kind, brand) = next_atom(&mut top, &mut budget)?;
    if kind != b"ftyp" || !brand.starts_with(b"qt  ") {
        return None;
    }
    let movie = direct_child(top, &mut budget, b"moov")?;
    let mut children = movie;
    let mut ids = Vec::new();
    while !children.is_empty() {
        let (kind, track) = next_atom(&mut children, &mut budget)?;
        if kind != b"trak" {
            continue;
        }
        let header = direct_child(track, &mut budget, b"tkhd")?;
        // tkhd is a FullBox: version and three flags bytes precede creation
        // and modification times, which are u32 in v0 and u64 in v1.
        let id_start = match *header.first()? {
            0 => 12,
            1 => 20,
            _ => return None,
        };
        let id = u32::from_be_bytes(header.get(id_start..id_start + 4)?.try_into().ok()?);
        if header[3] & PLAYBACK_FLAGS != PLAYBACK_FLAGS {
            continue;
        }
        let media = direct_child(track, &mut budget, b"mdia")?;
        let handler = direct_child(media, &mut budget, b"hdlr")?;
        // After the FullBox prefix, ISO BMFF has a predefined field and
        // QuickTime has a component type. Both put the media subtype next.
        if handler.get(8..12)? == b"soun" {
            ids.push(id);
        }
    }
    ids.sort_unstable();
    (!ids.is_empty()).then_some(ids)
}

fn direct_child<'a>(mut bytes: &'a [u8], budget: &mut usize, wanted: &[u8; 4]) -> Option<&'a [u8]> {
    while !bytes.is_empty() {
        let (kind, body) = next_atom(&mut bytes, budget)?;
        if kind == wanted {
            return Some(body);
        }
    }
    None
}

fn next_atom<'a>(bytes: &mut &'a [u8], budget: &mut usize) -> Option<(&'a [u8], &'a [u8])> {
    *budget = budget.checked_sub(1)?;
    let size = u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?);
    let kind = bytes.get(4..8)?;
    // ISO media atom sizes include the header. Size 1 has a 64-bit size
    // field. Size 0 consumes the remaining bytes of the enclosing slice.
    let (size, header) = match size {
        0 => (bytes.len(), 8),
        1 => (
            usize::try_from(u64::from_be_bytes(bytes.get(8..16)?.try_into().ok()?)).ok()?,
            16,
        ),
        size => (usize::try_from(size).ok()?, 8),
    };
    let body = bytes.get(header..size)?;
    *bytes = bytes.get(size..)?;
    Some((kind, body))
}

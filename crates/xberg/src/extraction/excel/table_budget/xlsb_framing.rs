//! Validate backend-consumed BIFF12 framing before its record buffer can grow.

use super::preflight_budget;
use std::io::{BufReader, Read, Seek};

use super::SecurityLimits;
use crate::extraction::ooxml::rels::parse_relationships_with;
use crate::{Result, XbergError};

fn framing_error(error: impl std::fmt::Display) -> XbergError {
    XbergError::validation(format!("Invalid XLSB record framing: {error}"))
}

pub(in crate::extraction::excel) fn validate_xlsb_parts<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    limits: &SecurityLimits,
) -> Result<()> {
    let mut paths = ahash::AHashSet::from_iter([
        "xl/workbook.bin".to_string(),
        "xl/styles.bin".to_string(),
        "xl/sharedstrings.bin".to_string(),
    ]);
    collect_sheet_paths(archive, limits, &mut paths)?;
    for index in 0..archive.len() {
        let member = archive.by_index(index).map_err(framing_error)?;
        let name = member.name().map_err(framing_error)?;
        let normalized = name.replace('\\', "/").to_ascii_lowercase();
        if !paths.contains(&normalized) {
            continue;
        }
        drop(name);
        let size = member.size();
        validate_records(BufReader::new(member), size, limits)?;
    }
    Ok(())
}

fn collect_sheet_paths<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    limits: &SecurityLimits,
    paths: &mut ahash::AHashSet<String>,
) -> Result<()> {
    // ~keep Calamine resolves only this exact relationships member, then lowercases/backslash-normalizes target lookup.
    let Ok(member) = archive.by_name("xl/_rels/workbook.bin.rels") else {
        return Ok(());
    };
    let mut bytes = Vec::new();
    member
        .take((limits.max_archive_size as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(framing_error)?;
    if bytes.len() > limits.max_archive_size {
        return Err(framing_error("relationships exceed archive size"));
    }
    let xml = std::str::from_utf8(&bytes).map_err(framing_error)?;
    let mut budget = preflight_budget(limits);
    let relationships = parse_relationships_with(xml, || budget.step())?;
    if let Some(error) = relationships.error {
        return Err(framing_error(error));
    }
    for relationship in relationships.entries {
        let path = format!("xl/{}", relationship.target);
        if matches!(
            path.split('/').nth(1),
            Some("worksheets" | "chartsheets" | "dialogsheets")
        ) {
            paths.insert(path.replace('\\', "/").to_ascii_lowercase());
        }
    }
    Ok(())
}

fn read_byte(reader: &mut impl Read, remaining: &mut u64) -> Result<u8> {
    let mut byte = [0u8];
    reader.read_exact(&mut byte).map_err(framing_error)?;
    *remaining = remaining
        .checked_sub(1)
        .ok_or_else(|| framing_error("record exceeds member size"))?;
    Ok(byte[0])
}

fn validate_records(mut reader: impl Read, mut remaining: u64, limits: &SecurityLimits) -> Result<()> {
    let mut budget = preflight_budget(limits);
    while remaining > 0 {
        budget.step()?;
        let kind = read_byte(&mut reader, &mut remaining)?;
        if kind & 0x80 != 0 {
            read_byte(&mut reader, &mut remaining)?;
        }
        let mut byte = read_byte(&mut reader, &mut remaining)?;
        let mut length = u64::from(byte & 0x7f);
        for shift in 1..4 {
            if byte & 0x80 == 0 {
                break;
            }
            byte = read_byte(&mut reader, &mut remaining)?;
            length += u64::from(byte & 0x7f) << (7 * shift);
        }
        // ~keep Calamine resizes a Vec to this length before read_exact discovers a truncated payload.
        if length > remaining {
            return Err(framing_error("declared payload exceeds remaining member bytes"));
        }
        if length > limits.max_content_size as u64 {
            return Err(framing_error("record buffer exceeds configured content size"));
        }
        let copied = std::io::copy(&mut reader.by_ref().take(length), &mut std::io::sink()).map_err(framing_error)?;
        if copied != length {
            return Err(framing_error("truncated record payload"));
        }
        remaining -= length;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    #[test]
    fn should_bound_xlsb_record_buffers_at_the_content_limit_gh2296() {
        let record = [0x80, 1, 5, 1, 2, 3, 4, 5];
        let low = SecurityLimits {
            max_content_size: 4,
            ..Default::default()
        };
        assert!(
            validate_records(Cursor::new(record), record.len() as u64, &low)
                .unwrap_err()
                .to_string()
                .contains("record buffer exceeds")
        );
        let exact = SecurityLimits {
            max_content_size: 5,
            ..Default::default()
        };
        validate_records(Cursor::new(record), record.len() as u64, &exact).unwrap();
    }

    #[test]
    fn should_reject_truncated_xlsb_framing_without_buffer_growth_gh2296() {
        for record in [&[0x80][..], &[1, 0x80][..], &[1, 5, 1][..]] {
            assert!(validate_records(Cursor::new(record), record.len() as u64, &SecurityLimits::default()).is_err());
        }
    }

    fn relationships_archive(relationships: &str) -> zip::ZipArchive<Cursor<Vec<u8>>> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file("xl/_rels/workbook.bin.rels", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(relationships.as_bytes()).unwrap();
        zip::ZipArchive::new(Cursor::new(writer.finish().unwrap().into_inner())).unwrap()
    }

    #[test]
    fn should_collect_escaped_sheet_targets_and_reject_damaged_or_oversized_relationships() {
        let whole = r#"<Relationships><Relationship Id="a" Target="worksheets/A&amp;B.bin"/><Relationship Id="b" Target="theme/theme1.xml"/></Relationships>"#;
        let mut paths = ahash::AHashSet::new();
        collect_sheet_paths(
            &mut relationships_archive(whole),
            &SecurityLimits::default(),
            &mut paths,
        )
        .unwrap();
        assert_eq!(paths, ahash::AHashSet::from_iter(["xl/worksheets/a&b.bin".to_string()]));

        let damaged = r#"<Relationships><Relationship Id="a" Target="worksheets/sheet1.bin"/>"#;
        let error = collect_sheet_paths(
            &mut relationships_archive(damaged),
            &SecurityLimits::default(),
            &mut paths,
        )
        .unwrap_err();
        assert!(error.to_string().contains("Invalid XLSB record framing"), "{error}");

        let limits = SecurityLimits {
            max_archive_size: whole.len() - 1,
            ..Default::default()
        };
        let error = collect_sheet_paths(&mut relationships_archive(whole), &limits, &mut paths).unwrap_err();
        assert!(
            error.to_string().contains("relationships exceed archive size"),
            "{error}"
        );
    }

    #[test]
    fn should_not_parse_unrelated_vba_compound_members_as_biff12_gh2296() {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file("xl/workbook.bin", options).unwrap();
        writer.write_all(&[1, 1, 7]).unwrap();
        writer.start_file("xl/vbaProject.bin", options).unwrap();
        writer.write_all(&[0xd0, 0xcf, 0x11, 0xe0]).unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        validate_xlsb_parts(&mut archive, &SecurityLimits::default()).unwrap();
    }
}

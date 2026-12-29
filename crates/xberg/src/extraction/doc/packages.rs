//! Main-story OLE Package references in the Word binary format.

use super::{SubdocumentText, images};
use crate::extractors::security::SecurityBudget;
use crate::{Result, XbergError};
use std::collections::BTreeSet;

/// Only an exhausted optional scan can be discarded. Cancellation and other
/// errors must still reach the caller.
pub(super) fn iteration_limit(error: &XbergError) -> bool {
    use crate::extractors::security::SecurityError;
    matches!(
        error,
        XbergError::Security { source: Some(source), .. }
            if matches!(source.downcast_ref::<SecurityError>(), Some(SecurityError::TooManyIterations { .. }))
    )
}

const FIELD_TABLE_PAIR: usize = 16;

fn integer(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?))
}

fn properties(mut bytes: &[u8]) -> Option<(bool, Option<i32>)> {
    let (mut special, mut ole, mut object, mut location) = (false, false, false, None);
    while !bytes.is_empty() {
        let opcode = u16::from_le_bytes(bytes.get(..2)?.try_into().ok()?);
        bytes = &bytes[2..];
        let length = match opcode {
            0x0855 | 0x080a | 0x0856 => 1,
            // Bold and italic are independent direct formatting toggles.
            0x0835 | 0x0836 => 1,
            0x6a03 => 4,
            _ => return None,
        };
        let operand = bytes.get(..length)?;
        match opcode {
            0x0855 => special = operand == [1],
            0x080a => ole = operand == [1],
            0x0856 => object = operand == [1],
            0x6a03 => location = Some(i32::from_le_bytes(operand.try_into().ok()?)),
            _ => {}
        }
        bytes = &bytes[length..];
    }
    Some((special, location.filter(|_| ole && object)))
}

/// Prove references in a single unmodified piece. Its zero Prm guarantees that
/// piece formatting cannot override the CHPX character properties.
pub(super) fn live_ids(
    word: &[u8],
    table: &[u8],
    piece: &[u8],
    text: &SubdocumentText,
    budget: &mut SecurityBudget,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> Result<Vec<i32>> {
    if piece.len() != 16 || integer(piece, 0) != Some(0) || piece[14..16] != [0, 0] {
        return Ok(Vec::new());
    }
    let Some(raw_fc) = integer(piece, 10).filter(|fc| fc & 0x8000_0000 == 0) else {
        return Ok(Vec::new());
    };
    let (base_fc, width) = if raw_fc & 0x4000_0000 == 0 {
        (raw_fc, 2)
    } else {
        let doubled = raw_fc & 0x3fff_ffff;
        if doubled % 2 != 0 {
            return Ok(Vec::new());
        }
        (doubled / 2, 1)
    };
    let Some(fields) =
        images::fib_table(word, table, FIELD_TABLE_PAIR).filter(|data| data.len() > 4 && (data.len() - 4) % 6 == 0)
    else {
        return Ok(Vec::new());
    };
    let count = (fields.len() - 4) / 6;
    let (positions, records) = fields.split_at((count + 1) * 4);
    let mut source = text.main.chars().zip(&text.main_cps).zip(&text.main_fc_ends).peekable();
    let mut depth = 0;
    let mut embed = false;
    let mut has_separator = false;
    let mut object = None;
    let mut ids = Vec::new();
    let mut seen = BTreeSet::new();
    for (index, record) in records.chunks_exact(2).enumerate() {
        budget.step().map_err(XbergError::from)?;
        let cp = integer(positions, index * 4).unwrap_or_default();
        if integer(positions, (index + 1) * 4).is_none_or(|next| cp >= next) {
            return Ok(Vec::new());
        }
        while source.peek().is_some_and(|((_, source_cp), _)| **source_cp < cp) {
            budget.step().map_err(XbergError::from)?;
            source.next();
        }
        let Some(((character, &source_cp), &fc_end)) = source.next() else {
            return Ok(Vec::new());
        };
        let marker = record[0] & 0x1f;
        let expected_end = cp
            .checked_add(1)
            .and_then(|cp| cp.checked_mul(width))
            .and_then(|fc| base_fc.checked_add(fc));
        if source_cp != cp || character as u32 != u32::from(marker) || expected_end != Some(fc_end) {
            return Ok(Vec::new());
        }
        match marker {
            0x13 => {
                if depth == 0 {
                    embed = record[1] == 0x3a && is_special(word, table, fc_end, budget)?;
                    has_separator = false;
                    object = None;
                } else {
                    crate::core::diagnostics::push_warning(
                        warnings,
                        super::DOC_WARNING_SOURCE,
                        "Skipped DOC embedded Package extraction because the main story contains nested fields",
                    );
                    return Ok(Vec::new());
                }
                depth += 1;
                if depth > budget.depth_limit() {
                    return Ok(Vec::new());
                }
            }
            0x14 if depth > 0 => {
                if depth == 1 {
                    if has_separator {
                        return Ok(Vec::new());
                    }
                    has_separator = true;
                    if embed
                        && let Some((bytes, start, end)) =
                            images::character_properties(word, table, fc_end, budget, true)?
                        && start.checked_add(width) == Some(end)
                        && end == fc_end
                        && let Some((true, id)) = properties(bytes)
                    {
                        object = id;
                    }
                }
            }
            0x15 if depth > 0 => {
                depth -= 1;
                if depth == 0
                    && record[1] & 0x02 == 0
                    && let Some(id) = object.filter(|_| embed)
                    && is_special(word, table, fc_end, budget)?
                    && seen.insert(id)
                {
                    ids.push(id);
                }
            }
            _ => return Ok(Vec::new()),
        }
    }
    if depth != 0 {
        ids.clear();
    }
    Ok(ids)
}

fn is_special(word: &[u8], table: &[u8], fc: u32, budget: &mut SecurityBudget) -> Result<bool> {
    Ok(images::character_properties(word, table, fc, budget, true)?
        .and_then(|(bytes, _, _)| properties(bytes))
        .is_some_and(|(special, _)| special))
}

pub(super) fn read_packages(
    compound: &mut cfb::CompoundFile<std::io::Cursor<&[u8]>>,
    ids: Vec<i32>,
    config: &crate::core::config::ExtractionConfig,
    limits: &crate::extractors::security::SecurityLimits,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> Result<Vec<(String, Vec<u8>, String)>> {
    use crate::core::diagnostics::push_warning;
    use crate::extraction::ole::{OleReader, read_ole_package_stream};

    let mut reader = OleReader::new(limits.max_archive_size);
    let limit = config.max_embedded_file_bytes.unwrap_or(limits.max_archive_size as u64);
    let mut packages = Vec::new();
    let mut candidates = 0;
    for id in ids {
        crate::cancellation::check_cancelled(config.runtime.cancel_token.as_ref())?;
        let path = format!("/ObjectPool/_{id}/Package");
        let Ok(entry) = compound.entry(&path) else { continue };
        if !entry.is_stream() || entry.len() == 0 {
            continue;
        }
        if candidates == limits.max_files_in_archive {
            push_warning(
                warnings,
                super::DOC_WARNING_SOURCE,
                "DOC embedded Package count exceeds the configured limit",
            );
            break;
        }
        candidates += 1;
        let cap = limit.min(limits.max_archive_size as u64);
        let Some(length) = usize::try_from(entry.len()).ok().filter(|len| *len as u64 <= cap) else {
            push_warning(
                warnings,
                super::DOC_WARNING_SOURCE,
                format!("Skipped '{path}': embedded file exceeds the configured byte limit"),
            );
            continue;
        };
        if let Some(budget) = &config.runtime.archive_budget
            && let Err(error) = budget.charge_decompressed(length)
        {
            crate::cancellation::check_cancelled(config.runtime.cancel_token.as_ref())?;
            push_warning(
                warnings,
                super::DOC_WARNING_SOURCE,
                format!("Skipped '{path}': shared embedded Package byte budget exceeded ({error})"),
            );
            continue;
        }
        let package = read_ole_package_stream(compound, &path, &mut reader, config);
        crate::cancellation::check_cancelled(config.runtime.cancel_token.as_ref())?;
        match package {
            Some((bytes, mime)) => packages.push((path, bytes, mime)),
            None => push_warning(
                warnings,
                super::DOC_WARNING_SOURCE,
                format!("Skipped '{path}': embedded Package could not be read or identified"),
            ),
        }
    }
    Ok(packages)
}

#[cfg(test)]
mod tests {
    use crate::core::config::ExtractionConfig;
    use crate::extractors::doc::DocExtractor;
    use crate::plugins::InternalDocumentExtractor;
    use std::io::{Cursor, Write};

    #[derive(Clone, Copy)]
    enum Fields {
        Duplicate,
        Distinct,
        Nested,
    }

    fn document(prm: u16, fields: Fields) -> Vec<u8> {
        use super::super::tests::{
            TestPiece, build_doc_ole, build_fib, build_plc_pcd, build_table_stream, test_rg_fc_lcb_offset, write_u32,
        };
        let text = match fields {
            Fields::Nested => "Parent \x13 EMBED \x14first\x15 \x13 EMBED \x14second \x13 EMBED \x14nested\x15\x15\r",
            _ => "Parent \x13 EMBED \x14first\x15 \x13 EMBED \x14second\x15 \x13 EMBED \x14third\x15\r",
        };
        let units: Vec<_> = text.encode_utf16().collect();
        let mut word = build_fib(2048, units.len() as u32, 0, 0, 0);
        let pairs = test_rg_fc_lcb_offset();
        word[pairs - 2..pairs].copy_from_slice(&0x005du16.to_le_bytes());
        for (index, unit) in units.iter().enumerate() {
            word[1024 + index * 2..1026 + index * 2].copy_from_slice(&unit.to_le_bytes());
        }
        let mut piece = build_plc_pcd(&[TestPiece {
            cp_start: 0,
            cp_end: units.len() as u32,
            fc_raw: 1024,
        }]);
        piece[14..16].copy_from_slice(&prm.to_le_bytes());
        let mut table = build_table_stream(&mut word, &piece);
        write_u32(&mut table, 9, piece.len() as u32);
        let markers: Vec<_> = units
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, u)| (0x13..=0x15).contains(u))
            .collect();
        let plc = table.len();
        for (cp, _) in &markers {
            table.extend_from_slice(&(*cp as u32).to_le_bytes());
        }
        table.extend_from_slice(&(units.len() as u32).to_le_bytes());
        let mut separator = 0;
        let mut ends = 0;
        let mut runs = vec![1024u32];
        let mut offsets = Vec::new();
        for (cp, marker) in markers {
            let value = match marker {
                0x13 => 0x3a,
                0x15 => {
                    ends += 1;
                    if ends == 3 { 0x82 } else { 0x80 }
                }
                _ => 0,
            };
            table.extend_from_slice(&[marker as u8, value]);
            let fc = 1024 + cp as u32 * 2;
            if runs.last().copied() != Some(fc) {
                runs.push(fc);
                offsets.push(0);
            }
            runs.push(fc + 2);
            offsets.push(if marker == 0x14 {
                separator += 1;
                match (fields, separator) {
                    (_, 3) => 88,
                    (Fields::Distinct, 2) => 104,
                    _ => 72,
                }
            } else {
                64
            });
        }
        runs.push(1024 + units.len() as u32 * 2);
        offsets.push(0);
        write_u32(&mut word, pairs + 16 * 8, plc as u32);
        write_u32(&mut word, pairs + 16 * 8 + 4, (table.len() - plc) as u32);
        let bte = table.len();
        for value in [runs[0], *runs.last().unwrap(), 3] {
            table.extend_from_slice(&value.to_le_bytes());
        }
        write_u32(&mut word, pairs + 12 * 8, bte as u32);
        write_u32(&mut word, pairs + 12 * 8 + 4, 12);
        let page = &mut word[1536..2048];
        for (index, value) in runs.iter().enumerate() {
            write_u32(page, index * 4, *value);
        }
        page[runs.len() * 4..runs.len() * 4 + offsets.len()].copy_from_slice(&offsets);
        page[511] = offsets.len() as u8;
        page[128..132].copy_from_slice(&[3, 0x55, 0x08, 1]);
        for (offset, id) in [(144, -17i32), (176, 21), (208, 23)] {
            page[offset..offset + 15].copy_from_slice(&[18, 0x55, 8, 1, 0x35, 8, 1, 0x0a, 8, 1, 0x56, 8, 1, 3, 0x6a]);
            page[offset + 15..offset + 19].copy_from_slice(&id.to_le_bytes());
        }

        let bytes = build_doc_ole(&word, &table);
        let mut compound = cfb::CompoundFile::open(Cursor::new(bytes)).unwrap();
        compound.create_storage("/ObjectPool").unwrap();
        for (id, payload) in [
            (-17, "Live child text"),
            (21, "Zombie child text"),
            (22, "Unreferenced child text"),
            (23, "Second child text"),
        ] {
            let storage = format!("/ObjectPool/_{id}");
            compound.create_storage(&storage).unwrap();
            compound
                .create_stream(format!("{storage}/Package"))
                .unwrap()
                .write_all(payload.as_bytes())
                .unwrap();
        }
        compound.into_inner().into_inner()
    }

    #[tokio::test]
    async fn extracts_only_live_doc_package_once() {
        let config = ExtractionConfig::default();
        let extract = async |bytes: &[u8], config: &ExtractionConfig| {
            DocExtractor::new()
                .extract_content(bytes, "application/msword", config)
                .await
                .unwrap()
        };
        let live_bytes = document(0, Fields::Duplicate);
        let live = extract(&live_bytes, &config).await;
        let children = live.children.as_ref().unwrap();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].path, "/ObjectPool/_-17/Package");
        assert_eq!(children[0].result.content.trim(), "Live child text");

        #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
        {
            let mut file = tempfile::NamedTempFile::new().unwrap();
            file.write_all(&live_bytes).unwrap();
            let from_path = DocExtractor::new()
                .extract_path(file.path(), "application/msword", &config)
                .await
                .unwrap();
            let children = from_path.children.unwrap();
            assert_eq!(children.len(), 1);
            assert_eq!(children[0].result.content.trim(), "Live child text");
        }

        let overrides = document(2, Fields::Duplicate);
        let disabled = ExtractionConfig {
            max_archive_depth: 0,
            ..config.clone()
        };
        let limited = ExtractionConfig {
            max_embedded_file_bytes: Some(1),
            ..config.clone()
        };
        for (bytes, config) in [(&overrides, &config), (&live_bytes, &disabled), (&live_bytes, &limited)] {
            let doc = extract(bytes, config).await;
            assert!(doc.children.is_none());
            assert_eq!(
                doc.elements.iter().map(|element| &element.text).collect::<Vec<_>>(),
                live.elements.iter().map(|element| &element.text).collect::<Vec<_>>(),
            );
        }
    }
    #[tokio::test]
    async fn warns_once_when_nested_fields_prevent_doc_package_extraction() {
        let bytes = document(0, Fields::Nested);
        let doc = DocExtractor::new()
            .extract_content(&bytes, "application/msword", &ExtractionConfig::default())
            .await
            .unwrap();
        assert!(doc.children.is_none());
        assert!(doc.elements.iter().any(|element| element.text.contains("Parent")));
        assert_eq!(
            doc.processing_warnings
                .iter()
                .filter(|warning| warning.source == "doc" && warning.message.contains("contains nested fields"))
                .count(),
            1,
        );
    }

    #[tokio::test]
    async fn keeps_doc_parent_and_first_package_when_shared_byte_budget_is_exhausted() {
        let bytes = document(0, Fields::Distinct);
        let extractor = DocExtractor::new();
        let full = extractor
            .extract_content(&bytes, "application/msword", &ExtractionConfig::default())
            .await
            .unwrap();
        assert_eq!(full.children.as_ref().unwrap().len(), 2);

        let config = ExtractionConfig {
            security_limits: Some(crate::extractors::security::SecurityLimits {
                max_archive_size: 20,
                ..Default::default()
            }),
            ..Default::default()
        };
        let limited = extractor
            .extract_content(&bytes, "application/msword", &config)
            .await
            .unwrap();
        let children = limited.children.unwrap();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].result.content.trim(), "Live child text");
        assert_eq!(
            limited.elements.iter().map(|element| &element.text).collect::<Vec<_>>(),
            full.elements.iter().map(|element| &element.text).collect::<Vec<_>>(),
        );
        assert!(limited.processing_warnings.iter().any(|warning| {
            warning.source == "doc"
                && warning.message.contains("/ObjectPool/_23/Package")
                && warning.message.contains("shared embedded Package byte budget")
        }));
    }

    #[test]
    fn only_nonempty_package_streams_count_toward_the_file_limit() {
        use super::read_packages;
        use crate::extractors::security::SecurityLimits;

        let mut compound = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        compound.create_storage("/ObjectPool").unwrap();
        for id in [1, 2, 3] {
            compound.create_storage(format!("/ObjectPool/_{id}")).unwrap();
        }
        compound.create_stream("/ObjectPool/_1/Package").unwrap();
        for id in [2, 3] {
            compound
                .create_stream(format!("/ObjectPool/_{id}/Package"))
                .unwrap()
                .write_all(b"Example package text")
                .unwrap();
        }
        compound.flush().unwrap();
        let bytes = compound.into_inner().into_inner();
        let mut compound = cfb::CompoundFile::open(Cursor::new(bytes.as_slice())).unwrap();
        let limits = SecurityLimits {
            max_files_in_archive: 1,
            ..Default::default()
        };
        let config = ExtractionConfig::default();
        let mut warnings = Vec::new();
        let packages = read_packages(&mut compound, vec![0, 1, 2], &config, &limits, &mut warnings).unwrap();
        assert_eq!(packages.len(), 1);
        assert_eq!(packages[0].0, "/ObjectPool/_2/Package");
        assert!(warnings.is_empty());

        let packages = read_packages(&mut compound, vec![0, 1, 2, 3], &config, &limits, &mut warnings).unwrap();
        assert_eq!(packages.len(), 1);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].message.contains("Package count"));
    }

    #[test]
    fn retains_parent_when_only_the_optional_package_scan_exhausts_iterations() {
        use crate::extractors::security::SecurityLimits;

        let bytes = document(0, Fields::Distinct);
        let config = ExtractionConfig::default();
        let extract = |max_iterations: usize, with_packages: bool| {
            let limits = SecurityLimits {
                max_iterations,
                ..Default::default()
            };
            super::super::extract_doc(&bytes, None, &limits, true, None, with_packages.then_some(&config))
        };
        // Find the exact budget needed by the parent parser without the optional scan.
        let (mut low, mut high) = (0, 100_000);
        assert!(extract(high, false).is_ok());
        while low < high {
            let middle = low + (high - low) / 2;
            if extract(middle, false).is_ok() {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        let parent = extract(low, false).unwrap();
        let scanned = extract(low, true).unwrap();
        assert_eq!(scanned.text.content, parent.text.content);
        assert!(scanned.packages.is_empty());
        assert!(scanned.text.processing_warnings.iter().any(|warning| {
            warning.source == "doc"
                && warning.message.contains("Package extraction")
                && warning.message.contains("iteration limit")
        }));
        assert!(!super::iteration_limit(&crate::XbergError::Cancelled));
    }
}

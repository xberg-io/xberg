//! Format dispatch and read entry points (file/bytes -> parsed workbook) for the
//! Excel/ODS extraction module, split out of `excel.rs` to keep that file under the
//! line-count limit.

use super::*;
use crate::extraction::package::Package;
#[cfg(feature = "office")]
use crate::extraction::package::optional;
use crate::utils::xml_utils::{is_xml_part, package_xml_to_utf8};
use std::fs::File;
use std::io::{BufReader, SeekFrom};

/// The error for a workbook that is encrypted.
fn encrypted_workbook(format: &str) -> XbergError {
    XbergError::encrypted(
        format,
        format!("the {format} workbook is encrypted; encrypted workbooks are not supported"),
    )
}

/// The error for a workbook calamine could not open: `Encrypted` when it reports a password,
/// `Parsing` otherwise.
fn workbook_open_error(is_password: bool, format: &str, message: String) -> XbergError {
    if is_password {
        encrypted_workbook(format)
    } else {
        XbergError::parsing(message)
    }
}

#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn validate_legacy_xls_container<R: Read + Seek>(
    mut reader: R,
    format: &str,
    limits: &SecurityLimits,
) -> Result<SkippedSheets> {
    let container_size = reader.seek(std::io::SeekFrom::End(0))?;
    reader.seek(std::io::SeekFrom::Start(0))?;
    let mut compound = cfb::OpenOptions::new()
        .open_with(reader)
        .map_err(|error| XbergError::validation(format!("Invalid XLS compound container: {error}")))?;
    let configured_limit = limits.max_archive_size as u64;

    for entry in compound.walk().filter(|entry| entry.is_stream()) {
        let declared_size = entry.len();
        if declared_size > configured_limit {
            return Err(XbergError::validation(format!(
                "XLS stream declares {declared_size} bytes, which exceeds the configured limit of \
                 {configured_limit} bytes (SecurityLimits::max_archive_size)"
            )));
        }
        if declared_size > container_size {
            return Err(XbergError::validation(format!(
                "XLS stream declares {declared_size} bytes, which exceeds the {container_size}-byte container"
            )));
        }
    }

    let stream_name = if compound.is_stream("/Workbook") {
        "/Workbook"
    } else {
        "/Book"
    };
    if compound.is_stream(stream_name) {
        let mut workbook = compound.open_stream(stream_name)?;
        // Checked first: the budget scan would fail on the ciphertext of the sheet records. ~keep
        if biff_globals_have_file_pass(&mut workbook)? {
            return Err(encrypted_workbook(format));
        }
        workbook.seek(std::io::SeekFrom::Start(0))?;
        return super::table_budget::validate_xls(&mut workbook, limits);
    }
    Ok(SkippedSheets::default())
}

/// Whether the workbook globals substream holds a FILEPASS record (MS-XLS 2.4.117). Record headers
/// stay plaintext in an encrypted workbook. The record's presence is what counts: its first field
/// is zero for BIFF8 XOR obfuscation.
#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn biff_globals_have_file_pass(reader: &mut (impl Read + Seek)) -> Result<bool> {
    const BIFF_FILE_PASS: u16 = 0x002F;
    const BIFF_EOF: u16 = 0x000A;

    let mut header = [0u8; 4];
    loop {
        match reader.read_exact(&mut header) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
            Err(error) => return Err(error.into()),
        }
        match u16::from_le_bytes([header[0], header[1]]) {
            BIFF_FILE_PASS => return Ok(true),
            BIFF_EOF => return Ok(false),
            _ => reader.seek(std::io::SeekFrom::Current(i64::from(u16::from_le_bytes([
                header[2], header[3],
            ]))))?,
        };
    }
}

#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn is_row_only_dimension_ref(value: &[u8]) -> bool {
    let mut parts = value.split(|byte| *byte == b':');
    let Some(start) = parts.next() else { return false };
    let Some(end) = parts.next() else { return false };
    parts.next().is_none()
        && [start, end]
            .iter()
            .all(|part| !part.is_empty() && part.iter().all(|byte| byte.is_ascii_digit() || *byte == b'$'))
}

#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn row_only_dimension(event: &quick_xml::events::BytesStart<'_>) -> Result<bool> {
    if event.local_name().as_ref() != "dimension" {
        return Ok(false);
    }
    for attribute in event.attributes().with_checks(false) {
        let attribute = attribute.map_err(|error| XbergError::parsing(format!("Invalid worksheet XML: {error}")))?;
        if attribute.key.as_ref() == "ref" {
            return Ok(is_row_only_dimension_ref(attribute.value.as_ref().as_bytes()));
        }
    }
    Ok(false)
}

/// Whether the worksheet declares a row-only `<dimension>`. `<dimension>` precedes `<sheetData>` in the
/// worksheet schema, so the scan stops at whichever comes first instead of walking the cell data.
#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn has_row_only_dimension(xml: &[u8]) -> Result<bool> {
    use quick_xml::events::Event;

    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        match reader
            .read_event_into(&mut buffer)
            .map_err(|error| XbergError::parsing(format!("Invalid worksheet XML: {error}")))?
        {
            Event::Start(ref start) | Event::Empty(ref start) => match start.local_name().as_ref() {
                "dimension" => return row_only_dimension(start),
                "sheetData" => return Ok(false),
                _ => {}
            },
            Event::Eof => return Ok(false),
            _ => {}
        }
    }
}

#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn remove_row_only_xlsx_dimensions(xml: &[u8]) -> Result<(Vec<u8>, bool)> {
    use quick_xml::events::Event;

    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut writer = quick_xml::Writer::new(Vec::with_capacity(xml.len()));
    let mut buffer = Vec::new();
    let mut changed = false;

    loop {
        buffer.clear();
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| XbergError::parsing(format!("Invalid worksheet XML: {error}")))?;
        match event {
            Event::Empty(ref start) if row_only_dimension(start)? => changed = true,
            Event::Start(ref start) if row_only_dimension(start)? => {
                let name = start.name().into_inner().to_owned();
                reader
                    .read_to_end(quick_xml::name::QName(&name))
                    .map_err(|error| XbergError::parsing(format!("Invalid worksheet XML: {error}")))?;
                changed = true;
            }
            Event::Eof => break,
            event => writer
                .write_event(event)
                .map_err(|error| XbergError::parsing(format!("Failed to normalize worksheet XML: {error}")))?,
        }
    }

    Ok((writer.into_inner(), changed))
}

#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn remove_ods_row_whitespace(xml: &[u8]) -> Result<(Vec<u8>, bool)> {
    use quick_xml::events::Event;

    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut writer = quick_xml::Writer::new(Vec::with_capacity(xml.len()));
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    let mut row_depth = None;
    let mut changed = false;

    loop {
        buffer.clear();
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| XbergError::parsing(format!("Invalid ODS content XML: {error}")))?;
        match &event {
            Event::Start(start) => {
                depth += 1;
                if start.local_name().as_ref() == "table-row" {
                    row_depth = Some(depth);
                }
            }
            Event::End(end) => {
                if end.local_name().as_ref() == "table-row" && row_depth == Some(depth) {
                    row_depth = None;
                }
                depth = depth.saturating_sub(1);
            }
            Event::Text(text)
                if row_depth == Some(depth) && text.as_ref().bytes().all(|byte| byte.is_ascii_whitespace()) =>
            {
                changed = true;
                continue;
            }
            Event::Eof => break,
            _ => {}
        }
        writer
            .write_event(event.into_owned())
            .map_err(|error| XbergError::parsing(format!("Failed to normalize ODS content XML: {error}")))?;
    }

    Ok((writer.into_inner(), changed))
}

#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn read_zip_member_bounded<R: Read + Seek>(
    reader: &mut R,
    header_start: u64,
    compressed_size: u64,
    crc32: u32,
    limit: usize,
    member_name: &str,
) -> Result<Vec<u8>> {
    let read_limit = u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1);
    reader.seek(std::io::SeekFrom::Start(header_start))?;
    let options = zip::read::ZipReadOptions::new()
        .override_compressed_size(compressed_size)
        .override_uncompressed_size(read_limit)
        .override_crc(crc32);
    let mut member = zip::read::read_zipfile_from_stream_with_options(reader, options)
        .map_err(|error| XbergError::parsing(format!("Invalid spreadsheet ZIP entry '{member_name}': {error}")))?
        .ok_or_else(|| XbergError::parsing(format!("Missing spreadsheet ZIP entry '{member_name}'")))?;
    let mut bytes = Vec::new();
    member.by_ref().take(read_limit).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(XbergError::validation(format!(
            "Spreadsheet ZIP member '{member_name}' exceeds the configured {limit}-byte archive limit"
        )));
    }
    Ok(bytes)
}

/// Rewrite a spreadsheet ZIP, replacing the entries `transform` returns `Some` for.
///
/// Every entry is still read through the bounded reader so the size limits and CRC checks apply to the
/// whole archive, but only changed parts are kept; the rest are copied compressed from the source.
#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn rewrite_spreadsheet_zip(
    data: &[u8],
    limits: &SecurityLimits,
    mut transform: impl FnMut(&str, &[u8]) -> Result<Option<Vec<u8>>>,
) -> Result<Option<Vec<u8>>> {
    let archive = zip::ZipArchive::new(Cursor::new(data))
        .map_err(|error| XbergError::parsing(format!("Invalid spreadsheet ZIP: {error}")))?;
    let mut entry_metadata = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        let entry = archive
            .by_index_data(index)
            .map_err(|error| XbergError::parsing(format!("Invalid spreadsheet ZIP entry: {error}")))?;
        let name = entry
            .name()
            .map_err(|error| XbergError::parsing(format!("Invalid spreadsheet ZIP entry name: {error}")))?
            .into_owned();
        entry_metadata.push((
            name,
            entry.is_dir(),
            entry.header_start(),
            entry.compressed_size(),
            entry.crc32(),
        ));
    }
    let mut reader = archive.into_inner();
    let mut replacements: Vec<Option<Vec<u8>>> = Vec::with_capacity(entry_metadata.len());
    let mut actual_contents_size = 0usize;
    let mut changed = false;
    for (name, is_dir, header_start, compressed_size, crc32) in &entry_metadata {
        if *is_dir {
            replacements.push(None);
            continue;
        }
        let contents = read_zip_member_bounded(
            &mut reader,
            *header_start,
            *compressed_size,
            *crc32,
            limits.max_archive_size,
            name,
        )?;
        actual_contents_size = actual_contents_size
            .checked_add(contents.len())
            .ok_or_else(|| XbergError::validation("Spreadsheet ZIP aggregate size overflow".to_owned()))?;
        if actual_contents_size > limits.max_archive_size {
            return Err(XbergError::validation(format!(
                "Spreadsheet ZIP actual contents total {actual_contents_size} bytes, which exceeds the configured \
                 aggregate limit of {} bytes (SecurityLimits::max_archive_size)",
                limits.max_archive_size
            )));
        }
        let replacement = transform(name, &contents)?;
        changed |= replacement.is_some();
        replacements.push(replacement);
    }
    if !changed {
        return Ok(None);
    }

    write_spreadsheet_zip(data, entry_metadata.iter().map(|entry| entry.0.as_str()), replacements).map(Some)
}

#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn write_spreadsheet_zip<'a>(
    data: &[u8],
    names: impl Iterator<Item = &'a str>,
    replacements: Vec<Option<Vec<u8>>>,
) -> Result<Vec<u8>> {
    use std::io::Write as _;

    let mut source = zip::ZipArchive::new(Cursor::new(data))
        .map_err(|error| XbergError::parsing(format!("Invalid spreadsheet ZIP: {error}")))?;
    let mut rewritten = Vec::with_capacity(data.len());
    {
        let mut writer = zip::ZipWriter::new(Cursor::new(&mut rewritten));
        for (index, (name, replacement)) in names.zip(replacements).enumerate() {
            match replacement {
                Some(contents) => {
                    let options =
                        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
                    writer.start_file(name, options).map_err(|error| {
                        XbergError::parsing(format!("Failed to rewrite spreadsheet ZIP entry: {error}"))
                    })?;
                    writer.write_all(&contents)?;
                }
                None => {
                    let entry = source
                        .by_index_raw(index)
                        .map_err(|error| XbergError::parsing(format!("Invalid spreadsheet ZIP entry: {error}")))?;
                    writer.raw_copy_file(entry).map_err(|error| {
                        XbergError::parsing(format!("Failed to copy spreadsheet ZIP entry: {error}"))
                    })?;
                }
            }
        }
        writer
            .finish()
            .map_err(|error| XbergError::parsing(format!("Failed to finish spreadsheet ZIP: {error}")))?;
    }
    Ok(rewritten)
}

#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn changed_only((contents, changed): (Vec<u8>, bool)) -> Option<Vec<u8>> {
    changed.then_some(contents)
}

#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn normalize_xlsx_dimensions(data: &[u8], limits: &SecurityLimits) -> Result<Option<Vec<u8>>> {
    rewrite_spreadsheet_zip(data, limits, |name, contents| {
        if name.starts_with("xl/worksheets/") && name.ends_with(".xml") {
            remove_row_only_xlsx_dimensions(contents).map(changed_only)
        } else if super::table_budget::is_shared_strings_part(name) {
            super::table_budget::remove_unique_count(contents).map(changed_only)
        } else {
            Ok(None)
        }
    })
}

/// Rewrite a workbook without its `uniqueCount` attributes; an input where that removes nothing is an error rather
/// than a fallback to the original, which calamine would size from the overstated count.
#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn drop_overstated_shared_string_counts(data: &[u8], limits: &SecurityLimits) -> Result<Vec<u8>> {
    normalize_xlsx_dimensions(data, limits)?.ok_or_else(|| {
        XbergError::parsing("Could not drop the overstated shared-string count from the workbook".to_owned())
    })
}

#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn has_row_only_xlsx_dimensions<R: Read + Seek>(archive: zip::ZipArchive<R>, limits: &SecurityLimits) -> Result<bool> {
    let mut worksheets = Vec::new();
    for index in 0..archive.len() {
        let entry = archive
            .by_index_data(index)
            .map_err(|error| XbergError::parsing(format!("Invalid XLSX ZIP entry: {error}")))?;
        let name = entry
            .name()
            .map_err(|error| XbergError::parsing(format!("Invalid XLSX ZIP entry name: {error}")))?
            .into_owned();
        if !name.starts_with("xl/worksheets/") || !name.ends_with(".xml") {
            continue;
        }
        worksheets.push((name, entry.header_start(), entry.compressed_size(), entry.crc32()));
    }
    let mut reader = archive.into_inner();
    for (name, header_start, compressed_size, crc32) in worksheets {
        let contents = read_zip_member_bounded(
            &mut reader,
            header_start,
            compressed_size,
            crc32,
            limits.max_archive_size,
            &name,
        )?;
        if has_row_only_dimension(&contents)? {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn drop_skipped_ods_sheets(data: &[u8], limits: &SecurityLimits, skipped: &SkippedSheets) -> Result<Option<Vec<u8>>> {
    if skipped.is_empty() {
        return Ok(None);
    }
    rewrite_spreadsheet_zip(data, limits, |name, contents| {
        if name == "content.xml" {
            super::table_budget::drop_skipped_ods_sheets(contents, skipped, limits).map(changed_only)
        } else {
            Ok(None)
        }
    })
}

#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn normalize_ods_row_whitespace(data: &[u8], limits: &SecurityLimits) -> Result<Option<Vec<u8>>> {
    rewrite_spreadsheet_zip(data, limits, |name, contents| {
        if name == "content.xml" {
            remove_ods_row_whitespace(contents).map(changed_only)
        } else {
            Ok(None)
        }
    })
}

/// The workbook with its UTF-16 XML parts rewritten as UTF-8, `None` when it has none.
///
/// Calamine and the streaming checks that run before it read a part as UTF-8 only, so the package
/// is converted once instead of in each reader. The converted package passes the same size limits
/// as any other input when it is read.
#[cfg(any(feature = "excel", feature = "excel-wasm"))]
pub(crate) fn utf16_parts_to_utf8(data: &[u8], limits: &SecurityLimits) -> Result<Option<Vec<u8>>> {
    if !needs_utf8_conversion(Cursor::new(data), limits)? {
        return Ok(None);
    }
    if data.len() > limits.max_archive_size {
        return Err(XbergError::validation(
            "Spreadsheet file exceeds the configured archive size".to_string(),
        ));
    }
    rewrite_utf16_parts(data, limits)
}

/// [`utf16_parts_to_utf8`] for a workbook that is read into memory only if it has to be converted.
#[cfg(any(feature = "excel", feature = "excel-wasm"))]
pub(crate) fn utf16_file_parts_to_utf8<R: Read + Seek>(
    mut reader: R,
    limits: &SecurityLimits,
) -> Result<Option<Vec<u8>>> {
    if !needs_utf8_conversion(&mut reader, limits)? {
        return Ok(None);
    }
    reader.rewind()?;
    rewrite_utf16_parts(&read_bounded_spreadsheet_bytes(reader, limits)?, limits)
}

/// Whether the input is a package with a UTF-16 XML part, validated before any part is inflated in
/// full. A legacy OLE workbook is not a package, even when it embeds one.
#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn needs_utf8_conversion<R: Read + Seek>(mut reader: R, limits: &SecurityLimits) -> Result<bool> {
    const ZIP_SIGNATURE: [u8; 4] = *b"PK\x03\x04";

    let mut signature = [0u8; ZIP_SIGNATURE.len()];
    if reader.read_exact(&mut signature).is_err() || signature != ZIP_SIGNATURE {
        return Ok(false);
    }
    reader.rewind()?;
    // An archive that cannot be opened or has too many entries is reported by the validation that follows.
    let Ok(mut archive) = zip::ZipArchive::new(reader) else {
        return Ok(false);
    };
    if archive.len() > limits.max_files_in_archive || !has_utf16_part(&mut archive) {
        return Ok(false);
    }
    validate_spreadsheet_archive(&mut archive, "", limits, &mut false)?;
    Ok(true)
}

#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn rewrite_utf16_parts(data: &[u8], limits: &SecurityLimits) -> Result<Option<Vec<u8>>> {
    rewrite_spreadsheet_zip(data, limits, |name, contents| {
        Ok((is_xml_part(name) && starts_with_utf16_bom(contents)).then(|| package_xml_to_utf8(contents.to_vec())))
    })
}

#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn has_utf16_part<R: Read + Seek>(archive: &mut zip::ZipArchive<R>) -> bool {
    (0..archive.len()).any(|index| {
        let Ok(mut part) = archive.by_index(index) else {
            return false;
        };
        let mut start = [0u8; 2];
        part.name().is_ok_and(|name| is_xml_part(&name))
            && part.read_exact(&mut start).is_ok()
            && starts_with_utf16_bom(&start)
    })
}

#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn starts_with_utf16_bom(contents: &[u8]) -> bool {
    contents.starts_with(&[0xFF, 0xFE]) || contents.starts_with(&[0xFE, 0xFF])
}

/// Read a workbook that [`utf16_file_parts_to_utf8`] converted, by the extension of the file it came from.
pub(crate) fn read_converted_spreadsheet_file(
    file_path: &str,
    data: &[u8],
    limits: &SecurityLimits,
    options: SpreadsheetOptions,
) -> Result<ExcelReadResult> {
    let lower_path = file_path.to_lowercase();
    match [".xlsx", ".xlsm", ".xltm", ".xlam", ".xlsb", ".ods"]
        .into_iter()
        .find(|extension| lower_path.ends_with(extension))
    {
        Some(extension) => read_excel_bytes_with_options(data, extension, limits, options),
        None => read_detected_spreadsheet_bytes(data, limits, options),
    }
}

/// Reject a ZIP-backed spreadsheet (XLSX/XLSM/XLTM/XLAM/XLSB/ODS) whose ZIP central
/// directory declares more entries than the caller's configured
/// `SecurityLimits::max_files_in_archive`, or whose declared aggregate uncompressed
/// size or compression ratio exceeds `SecurityLimits::max_archive_size` /
/// `max_compression_ratio` (`ZipBombValidator`).
///
/// `calamine::Xlsx`/`Xlsb`/`Ods` own the `zip::ZipArchive` internally end-to-end
/// (`Reader::new` opens it and immediately reads workbook/style/shared-string parts
/// before returning) and never expose the archive, an entry count, or per-entry
/// sizes, so none of these limits can be enforced from inside calamine's read path.
/// This checks central-directory limits before validating local-header consistency
/// and non-overlapping entries, ahead of the calamine open and without decompressing
/// any payload. It errors out rather than truncating, matching the DOCX/PPTX top-level containers
/// (`extraction::package::Package`,
/// `extraction::pptx::container::check_entry_count` +
/// `extractors::security::ZipBombValidator`): a workbook depends on specific named
/// parts (`xl/workbook.xml`, `xl/_rels/workbook.xml.rels`, per-sheet XML) that cannot
/// survive an arbitrary truncation of the ZIP's central directory.
///
/// The entry-count check runs first and keeps its own specific error message
/// (existing tests assert on it); `ZipBombValidator::validate` also re-checks entry
/// count using the same `limits.max_files_in_archive`, which is a no-op here since
/// the explicit check above already returned on that condition, but keeps this
/// function equivalent to calling the validator directly.
///
/// Skips ZIP validation only when a legacy `.xls`/`.xla` input has the OLE compound-file
/// signature. An embedded ZIP can otherwise make `ZipArchive` accept the outer OLE bytes,
/// then fail while resolving a member against the wrong container (#1938). Modern spreadsheet
/// extensions retain ZIP validation even when their bytes begin with an OLE signature.
#[cfg(any(feature = "excel", feature = "excel-wasm"))]
fn validate_zip_container<R: Read + Seek>(
    mut reader: R,
    file_extension: &str,
    limits: &SecurityLimits,
    shared_strings_overstated: &mut bool,
) -> Result<SkippedSheets> {
    const OLE_SIGNATURE: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

    let initial_position = reader.stream_position()?;
    let mut signature = [0u8; OLE_SIGNATURE.len()];
    let has_ole_signature = reader.read_exact(&mut signature).is_ok() && signature == OLE_SIGNATURE;
    reader.seek(std::io::SeekFrom::Start(initial_position))?;

    let extension = file_extension.to_ascii_lowercase();
    if matches!(extension.as_str(), ".xls" | ".xla") && has_ole_signature {
        return validate_legacy_xls_container(reader, extension.trim_start_matches('.'), limits);
    }

    let mut archive = match zip::ZipArchive::new(reader) {
        Ok(archive) => archive,
        Err(_) => return Ok(SkippedSheets::default()),
    };
    validate_spreadsheet_archive(&mut archive, &extension, limits, shared_strings_overstated)
}

fn validate_spreadsheet_archive<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    extension: &str,
    limits: &SecurityLimits,
    shared_strings_overstated: &mut bool,
) -> Result<SkippedSheets> {
    if archive.len() > limits.max_files_in_archive {
        return Err(XbergError::validation(format!(
            "Spreadsheet ZIP archive declares {} entries, which exceeds the configured limit of {} \
             (SecurityLimits::max_files_in_archive); reduce the archive's entry count or raise the limit",
            archive.len(),
            limits.max_files_in_archive
        )));
    }
    crate::extractors::security::ZipBombValidator::new(limits.clone()).validate(archive)?;
    archive.validate_header_consistency().map_err(|error| {
        XbergError::security_with_source(format!("Invalid spreadsheet ZIP header consistency: {error}"), error)
    })?;
    if extension == ".xlsb" {
        super::table_budget::validate_xlsb_parts(archive, limits)?;
    }
    if matches!(extension, ".xlsx" | ".xlsm" | ".xltm" | ".xlam") {
        *shared_strings_overstated = super::table_budget::validate_xlsx_string_parts(archive, limits)?;
    }
    if extension == ".ods" {
        // The probe cuts an over-limit manifest short, so the limit is checked first. ~keep
        check_ods_manifest_size(archive, limits.max_content_size)?;
        // Checked first: the budget scan would fail on the ciphertext of `content.xml`. ~keep
        if crate::core::mime::odf_content_is_encrypted(archive, limits.max_content_size as u64) {
            return Err(encrypted_workbook("ods"));
        }
        return super::table_budget::validate_ods(archive, limits);
    }
    Ok(SkippedSheets::default())
}

/// A limit error when `META-INF/manifest.xml` is over `max` bytes. A manifest that is absent or
/// cannot be read is left to the reader of the workbook.
fn check_ods_manifest_size<R: Read + Seek>(archive: &mut zip::ZipArchive<R>, max: usize) -> Result<()> {
    let Ok(manifest) = archive.by_name("META-INF/manifest.xml") else {
        return Ok(());
    };
    let ceiling = (max as u64).saturating_add(1);
    match std::io::copy(&mut manifest.take(ceiling), &mut std::io::sink()) {
        Ok(size) if size > max as u64 => Err(crate::extractors::security::SecurityError::ContentTooLarge {
            size: size as usize,
            max,
        }
        .into()),
        _ => Ok(()),
    }
}

pub(crate) fn is_xlsx_family_path(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, extension)| {
        ["xlsx", "xlsm", "xltm"]
            .iter()
            .any(|candidate| extension.eq_ignore_ascii_case(candidate))
    })
}

#[cfg(test)]
pub(crate) fn read_excel_file(file_path: &str, limits: &SecurityLimits) -> Result<ExcelReadResult> {
    read_excel_file_with_options(file_path, limits, SpreadsheetOptions::default())
}

pub(crate) fn read_excel_file_with_options(
    file_path: &str,
    limits: &SecurityLimits,
    options: SpreadsheetOptions,
) -> Result<ExcelReadResult> {
    if is_xlsx_family_path(file_path) {
        return read_xlsx_family_file_with_options(&mut BufReader::new(File::open(file_path)?), limits, options);
    }
    let lower_path = file_path.to_lowercase();
    let supported_extension = [".xlam", ".xla", ".xlsb", ".ods"]
        .iter()
        .any(|extension| lower_path.ends_with(extension));
    if !supported_extension {
        // ~keep Never enter calamine's eager auto-detection constructors before format-specific guards (#2296).
        return read_detected_spreadsheet_file(file_path, limits, options);
    }
    let warnings: Vec<ProcessingWarning> = Vec::new();

    let mut shared_strings_overstated = false;
    #[cfg(any(feature = "excel", feature = "excel-wasm"))]
    let skipped = {
        let check_file = std::fs::File::open(file_path)?;
        let file_extension = Path::new(file_path)
            .extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| format!(".{extension}"))
            .unwrap_or_default();
        validate_zip_container(
            std::io::BufReader::new(check_file),
            &file_extension,
            limits,
            &mut shared_strings_overstated,
        )?
    };
    #[cfg(not(any(feature = "excel", feature = "excel-wasm")))]
    let skipped = {
        let _ = limits;
        SkippedSheets::default()
    };

    #[cfg(feature = "office")]
    let office_metadata = if lower_path.ends_with(".xlam") {
        optional(extract_xlsx_office_metadata_from_file(file_path, limits))?
    } else if lower_path.ends_with(".ods") {
        optional(extract_ods_office_metadata_from_file(file_path, limits))?
    } else {
        None
    };

    #[cfg(not(feature = "office"))]
    let office_metadata: Option<HashMap<String, String>> = None;

    if lower_path.ends_with(".xlam") {
        if shared_strings_overstated {
            let data = read_bounded_spreadsheet_file(file_path, limits)?;
            let data = drop_overstated_shared_string_counts(&data, limits)?;
            return read_xlam_bytes(&data, office_metadata, warnings, limits, options);
        }
        return read_xlam_file(file_path, office_metadata, warnings, limits, options);
    }
    if lower_path.ends_with(".xla") {
        if options.final_view {
            let data = read_bounded_spreadsheet_file(file_path, limits)?;
            return read_xla_bytes(&data, office_metadata, warnings, limits, &skipped, options);
        }
        return read_xla_file(file_path, office_metadata, warnings, limits, &skipped, options);
    }
    if lower_path.ends_with(".xlsb") {
        return read_xlsb_file(file_path, office_metadata, warnings, limits, options);
    }
    if lower_path.ends_with(".ods") {
        return read_ods_file(file_path, office_metadata, warnings, limits, &skipped, options);
    }

    read_detected_spreadsheet_file(file_path, limits, options)
}

fn read_bounded_spreadsheet_file(file_path: &str, limits: &SecurityLimits) -> Result<Vec<u8>> {
    read_bounded_spreadsheet(&mut BufReader::new(File::open(file_path)?), limits)
}

fn read_bounded_spreadsheet(reader: &mut BufReader<File>, limits: &SecurityLimits) -> Result<Vec<u8>> {
    if reader.get_ref().metadata()?.len() > limits.max_archive_size as u64 {
        return Err(XbergError::validation(
            "Spreadsheet file exceeds the configured archive size".to_string(),
        ));
    }
    read_bounded_spreadsheet_bytes(reader, limits)
}

fn read_bounded_spreadsheet_bytes(reader: impl Read, limits: &SecurityLimits) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    reader
        .take((limits.max_archive_size as u64).saturating_add(1))
        .read_to_end(&mut data)?;
    if data.len() > limits.max_archive_size {
        return Err(XbergError::validation(
            "Spreadsheet file exceeds the configured archive size".to_string(),
        ));
    }
    Ok(data)
}

fn read_detected_spreadsheet_file(
    file_path: &str,
    limits: &SecurityLimits,
    options: SpreadsheetOptions,
) -> Result<ExcelReadResult> {
    read_detected_spreadsheet_bytes(&read_bounded_spreadsheet_file(file_path, limits)?, limits, options)
}

fn read_detected_spreadsheet_bytes(
    data: &[u8],
    limits: &SecurityLimits,
    options: SpreadsheetOptions,
) -> Result<ExcelReadResult> {
    const OLE_SIGNATURE: &[u8] = &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    let extension = if data.starts_with(OLE_SIGNATURE) {
        ".xls"
    } else {
        let mut archive = zip::ZipArchive::new(Cursor::new(data))
            .map_err(|error| XbergError::parsing(format!("Cannot detect spreadsheet format: {error}")))?;
        if archive.by_name("mimetype").is_ok() {
            ".ods"
        } else if archive.by_name("xl/workbook.bin").is_ok() {
            ".xlsb"
        } else {
            ".xlsx"
        }
    };
    read_excel_bytes_with_options(data, extension, limits, options)
}

// Only the unix-gated spreadsheet_compatibility tests call it.
#[cfg(all(test, unix))]
pub(crate) fn read_xlsx_family_file(reader: &mut BufReader<File>, limits: &SecurityLimits) -> Result<ExcelReadResult> {
    read_xlsx_family_file_with_options(reader, limits, SpreadsheetOptions::default())
}

pub(crate) fn read_xlsx_family_file_with_options(
    reader: &mut BufReader<File>,
    limits: &SecurityLimits,
    options: SpreadsheetOptions,
) -> Result<ExcelReadResult> {
    read_xlsx_family(reader, limits, options, |reader| {
        // Keep the buffering and input-size limits of the correction path.
        let bytes = read_bounded_spreadsheet(reader, limits)?;
        normalize_xlsx_dimensions(&bytes, limits)?
            .ok_or_else(|| {
                XbergError::parsing("Failed to normalize XLSX worksheet dimensions or shared-string counts".to_owned())
            })
            .map(Some)
    })
}

/// The OOXML sidecars come from the original archive, even if Calamine needs a
/// corrected copy of the workbook. The ZIP directory is also used for the dimension scan.
fn read_xlsx_family<R: Read + Seek>(
    reader: &mut R,
    limits: &SecurityLimits,
    options: SpreadsheetOptions,
    normalize: impl FnOnce(&mut R) -> Result<Option<Vec<u8>>>,
) -> Result<ExcelReadResult> {
    use super::package_metadata::{
        extract_xlsx_comments_from_archive, extract_xlsx_revisions_from_archive, has_xlsx_sidecars,
        hidden_sheet_comment_parts,
    };

    let mut archive = zip::ZipArchive::new(&mut *reader)
        .map_err(|error| XbergError::parsing(format!("Invalid XLSX ZIP: {error}")))?;
    // XLSX, XLSM and XLTM use the same archive and string-part checks.
    let mut shared_strings_overstated = false;
    validate_spreadsheet_archive(&mut archive, ".xlsx", limits, &mut shared_strings_overstated)?;

    #[cfg(feature = "office")]
    let (office_metadata, archive) =
        super::package_metadata::extract_validated_xlsx_office_metadata(archive, limits)?;
    #[cfg(not(feature = "office"))]
    let office_metadata = None;
    let has_sidecars = has_xlsx_sidecars(&archive);
    let mut warnings = Vec::new();
    // Visibility reads share the configured member and archive limits. Return the archive
    // afterwards for the separate dimension scan.
    let mut package = Package::validated(archive, limits);
    let visibility = if options.final_view {
        Some(super::final_view::read_xlsx_visibility(&mut package, &mut warnings))
    } else {
        None
    };
    let archive = package.into_archive();
    let needs_normalization = shared_strings_overstated || has_row_only_xlsx_dimensions(archive, limits)?;
    reader.seek(SeekFrom::Start(0))?;

    let normalized = if needs_normalization { normalize(reader)? } else { None };
    if shared_strings_overstated && normalized.is_none() {
        return Err(XbergError::parsing(
            "Could not drop the overstated shared-string count from the workbook".to_owned(),
        ));
    }
    let mut result = if let Some(normalized) = normalized {
        parse_xlsx_workbook(
            Cursor::new(normalized),
            office_metadata,
            &mut warnings,
            limits,
            options,
            visibility.as_ref(),
        )?
    } else {
        parse_xlsx_workbook(
            &mut *reader,
            office_metadata,
            &mut warnings,
            limits,
            options,
            visibility.as_ref(),
        )?
    };
    // Read optional sidecars from the original input once the workbook has passed validation.
    if has_sidecars
        && reader.rewind().is_ok()
        && let Ok(archive) = zip::ZipArchive::new(reader)
    {
        let mut package = Package::validated(archive, limits);
        result.revisions = extract_xlsx_revisions_from_archive(&mut package)?;
        if !options.skip_comments {
            let excluded = if options.skip_hidden_sheets {
                hidden_sheet_comment_parts(package.archive_mut(), limits.max_archive_size)
            } else {
                Some(Default::default())
            };
            match excluded {
                Some(excluded) => {
                    if let Some(comments) = extract_xlsx_comments_from_archive(&mut package, &excluded)? {
                        result.metadata.insert("comments".to_owned(), comments);
                    }
                }
                None => {
                    if extract_xlsx_comments_from_archive(&mut package, &Default::default())?.is_some() {
                        push_warning(
                            &mut warnings,
                            "excel",
                            "Could not tell which cell comments belong to hidden sheets; no cell comments \
                             were extracted"
                                .to_owned(),
                        );
                    }
                }
            }
        }
    }
    Ok((result, warnings))
}

fn parse_xlsx_workbook<R: Read + Seek>(
    reader: R,
    office_metadata: Option<HashMap<String, String>>,
    warnings: &mut Vec<ProcessingWarning>,
    limits: &SecurityLimits,
    options: SpreadsheetOptions,
    visibility: Option<&XlsxVisibilityHints>,
) -> Result<ExcelWorkbook> {
    let mut workbook = calamine::Xlsx::new(reader).map_err(|e| {
        let is_password = matches!(e, calamine::XlsxError::Password);
        workbook_open_error(is_password, "xlsx", format!("Failed to parse XLSX: {e}"))
    })?;
    let skipped = super::table_budget::validate_xlsx(&mut workbook, limits)?;
    process_xlsx_workbook(
        workbook,
        office_metadata,
        warnings,
        &skipped,
        options,
        visibility,
        limits.max_content_size,
    )
}

/// Read a `.xlam` add-in file via the XLSX reader; on failure return an empty workbook with
/// a warning instead of failing the whole read (an add-in commonly carries no sheet data
/// worth extracting, so a parse failure here is not fatal).
fn read_xlam_file(
    file_path: &str,
    office_metadata: Option<HashMap<String, String>>,
    mut warnings: Vec<ProcessingWarning>,
    limits: &SecurityLimits,
    options: SpreadsheetOptions,
) -> Result<ExcelReadResult> {
    let file = std::fs::File::open(file_path)?;
    match calamine::Xlsx::new(std::io::BufReader::new(file)) {
        Ok(mut workbook) => {
            let skipped = super::table_budget::validate_xlsx(&mut workbook, limits)?;
            let result = process_xlsx_workbook(
                workbook,
                office_metadata,
                &mut warnings,
                &skipped,
                options,
                None,
                limits.max_content_size,
            )?;
            Ok((result, warnings))
        }
        Err(calamine::XlsxError::Password) => Err(encrypted_workbook("xlam")),
        Err(e) => {
            push_warning(
                &mut warnings,
                "excel",
                format!("Workbook could not be parsed as XLSX and no sheets were extracted ({e})"),
            );
            Ok((
                ExcelWorkbook {
                    sheets: vec![],
                    metadata: office_metadata.unwrap_or_default(),
                    revisions: None,
                },
                warnings,
            ))
        }
    }
}

/// Read a legacy `.xla` add-in file via the XLS reader, with the same
/// fall-back-to-empty-workbook-on-parse-failure behavior as [`read_xlam_file`].
fn read_xla_file(
    file_path: &str,
    office_metadata: Option<HashMap<String, String>>,
    mut warnings: Vec<ProcessingWarning>,
    limits: &SecurityLimits,
    skipped: &SkippedSheets,
    options: SpreadsheetOptions,
) -> Result<ExcelReadResult> {
    if !skipped.is_empty() {
        // The skipped sheets are dropped by rewriting the input, so the file is read once under the
        // archive-size bound and that buffer is validated again and parsed.
        return read_excel_bytes_with_options(
            &read_bounded_spreadsheet_file(file_path, limits)?,
            ".xla",
            limits,
            options,
        );
    }
    let file = std::fs::File::open(file_path)?;
    match calamine::Xls::new(std::io::BufReader::new(file)) {
        Ok(workbook) => {
            let result = process_workbook(
                workbook,
                office_metadata,
                &mut warnings,
                skipped,
                options,
                None,
                limits.max_content_size,
            )?;
            Ok((result, warnings))
        }
        Err(calamine::XlsError::Password) => Err(encrypted_workbook("xla")),
        Err(e) => {
            push_warning(
                &mut warnings,
                "excel",
                format!("Workbook could not be parsed as XLS and no sheets were extracted ({e})"),
            );
            Ok((
                ExcelWorkbook {
                    sheets: vec![],
                    metadata: office_metadata.unwrap_or_default(),
                    revisions: None,
                },
                warnings,
            ))
        }
    }
}

/// Read a `.xlsb` binary workbook file.
fn read_xlsb_file(
    file_path: &str,
    office_metadata: Option<HashMap<String, String>>,
    mut warnings: Vec<ProcessingWarning>,
    limits: &SecurityLimits,
    options: SpreadsheetOptions,
) -> Result<ExcelReadResult> {
    let file = std::fs::File::open(file_path)?;
    let mut workbook = calamine::Xlsb::new(std::io::BufReader::new(file)).map_err(|e| {
        let is_password = matches!(e, calamine::XlsbError::Password);
        workbook_open_error(is_password, "xlsb", format!("Failed to parse XLSB: {e}"))
    })?;
    let skipped = super::table_budget::validate_xlsb(&mut workbook, limits)?;
    let result = process_workbook(
        workbook,
        office_metadata,
        &mut warnings,
        &skipped,
        options,
        None,
        limits.max_content_size,
    )?;
    Ok((result, warnings))
}

#[cfg(test)]
pub(crate) fn read_excel_bytes(data: &[u8], file_extension: &str, limits: &SecurityLimits) -> Result<ExcelReadResult> {
    read_excel_bytes_with_options(data, file_extension, limits, SpreadsheetOptions::default())
}

pub(crate) fn read_excel_bytes_with_options(
    data: &[u8],
    file_extension: &str,
    limits: &SecurityLimits,
    options: SpreadsheetOptions,
) -> Result<ExcelReadResult> {
    let extension = file_extension.to_ascii_lowercase();
    if matches!(extension.as_str(), ".xlsx" | ".xlsm" | ".xltm") {
        return read_xlsx_family(&mut Cursor::new(data), limits, options, |_| {
            normalize_xlsx_dimensions(data, limits)
        });
    }
    let warnings = Vec::new();

    let mut shared_strings_overstated = false;
    #[cfg(any(feature = "excel", feature = "excel-wasm"))]
    let skipped = validate_zip_container(Cursor::new(data), &extension, limits, &mut shared_strings_overstated)?;
    #[cfg(not(any(feature = "excel", feature = "excel-wasm")))]
    let skipped = {
        let _ = limits;
        SkippedSheets::default()
    };

    #[cfg(feature = "office")]
    let office_metadata = match extension.as_str() {
        ".xlam" => optional(extract_xlsx_office_metadata_from_bytes(data, limits))?,
        ".ods" => optional(extract_ods_office_metadata_from_bytes(data, limits))?,
        _ => None,
    };

    #[cfg(not(feature = "office"))]
    let office_metadata: Option<HashMap<String, String>> = None;

    match extension.as_str() {
        ".xlam" if shared_strings_overstated => {
            let data = drop_overstated_shared_string_counts(data, limits)?;
            read_xlam_bytes(&data, office_metadata, warnings, limits, options)
        }
        ".xlam" => read_xlam_bytes(data, office_metadata, warnings, limits, options),
        ".xls" => read_xls_bytes(data, office_metadata, warnings, limits, &skipped, options),
        ".xla" => read_xla_bytes(data, office_metadata, warnings, limits, &skipped, options),
        ".xlsb" => read_xlsb_bytes(data, office_metadata, warnings, limits, options),
        ".ods" => read_ods_bytes(data, office_metadata, warnings, limits, &skipped, options),
        _ => Err(XbergError::parsing(format!(
            "Unsupported file extension: {}",
            file_extension
        ))),
    }
}

/// Read `.xlam` bytes: the byte-slice counterpart of [`read_xlam_file`].
fn read_xlam_bytes(
    data: &[u8],
    office_metadata: Option<HashMap<String, String>>,
    mut warnings: Vec<ProcessingWarning>,
    limits: &SecurityLimits,
    options: SpreadsheetOptions,
) -> Result<ExcelReadResult> {
    let cursor = Cursor::new(data);
    match calamine::Xlsx::new(cursor) {
        Ok(mut workbook) => {
            let skipped = super::table_budget::validate_xlsx(&mut workbook, limits)?;
            let result = process_xlsx_workbook(
                workbook,
                office_metadata,
                &mut warnings,
                &skipped,
                options,
                None,
                limits.max_content_size,
            )?;
            Ok((result, warnings))
        }
        Err(calamine::XlsxError::Password) => Err(encrypted_workbook("xlam")),
        Err(e) => {
            push_warning(
                &mut warnings,
                "excel",
                format!("Workbook could not be parsed as XLSX and no sheets were extracted ({e})"),
            );
            Ok((
                ExcelWorkbook {
                    sheets: vec![],
                    metadata: office_metadata.unwrap_or_default(),
                    revisions: None,
                },
                warnings,
            ))
        }
    }
}

/// Read `.xls` bytes (no add-in fallback — see [`read_xla_bytes`] for the add-in variant).
fn read_xls_bytes(
    data: &[u8],
    office_metadata: Option<HashMap<String, String>>,
    mut warnings: Vec<ProcessingWarning>,
    limits: &SecurityLimits,
    skipped: &SkippedSheets,
    options: SpreadsheetOptions,
) -> Result<ExcelReadResult> {
    let rewritten = super::table_budget::drop_skipped_xls_sheets(data, skipped, limits)?;
    let effective = rewritten.as_deref().unwrap_or(data);
    let hints = read_xls_final_view_hints(effective, limits, options, &mut warnings);
    let cursor = Cursor::new(effective);
    let workbook = calamine::Xls::new(cursor).map_err(|e| {
        let is_password = matches!(e, calamine::XlsError::Password);
        workbook_open_error(is_password, "xls", format!("Failed to parse XLS: {e}"))
    })?;
    if let Some(error) = skipped.name_collision_error(&workbook.sheet_names()) {
        return Err(error);
    }
    let result = process_workbook(
        workbook,
        office_metadata,
        &mut warnings,
        skipped,
        options,
        hints.as_ref(),
        limits.max_content_size,
    )?;
    Ok((result, warnings))
}

fn read_xls_final_view_hints(
    data: &[u8],
    limits: &SecurityLimits,
    options: SpreadsheetOptions,
    warnings: &mut Vec<ProcessingWarning>,
) -> Option<XlsWorkbookHints> {
    if !options.final_view {
        return None;
    }
    match super::final_view::read_xls_hints(data, limits) {
        Ok(hints) => Some(hints),
        Err(error) => {
            push_warning(
                warnings,
                "excel_final_view",
                format!("Final-view visibility could not be read from the XLS workbook ({error})"),
            );
            None
        }
    }
}

/// Read `.xla` bytes: the byte-slice counterpart of [`read_xla_file`].
fn read_xla_bytes(
    data: &[u8],
    office_metadata: Option<HashMap<String, String>>,
    mut warnings: Vec<ProcessingWarning>,
    limits: &SecurityLimits,
    skipped: &SkippedSheets,
    options: SpreadsheetOptions,
) -> Result<ExcelReadResult> {
    let rewritten = super::table_budget::drop_skipped_xls_sheets(data, skipped, limits)?;
    let effective = rewritten.as_deref().unwrap_or(data);
    let hints = read_xls_final_view_hints(effective, limits, options, &mut warnings);
    let cursor = Cursor::new(effective);
    match calamine::Xls::new(cursor) {
        Ok(workbook) => {
            if let Some(error) = skipped.name_collision_error(&workbook.sheet_names()) {
                return Err(error);
            }
            let result = process_workbook(
                workbook,
                office_metadata,
                &mut warnings,
                skipped,
                options,
                hints.as_ref(),
                limits.max_content_size,
            )?;
            Ok((result, warnings))
        }
        Err(calamine::XlsError::Password) => Err(encrypted_workbook("xla")),
        Err(e) => {
            push_warning(
                &mut warnings,
                "excel",
                format!("Workbook could not be parsed as XLS and no sheets were extracted ({e})"),
            );
            Ok((
                ExcelWorkbook {
                    sheets: vec![],
                    metadata: office_metadata.unwrap_or_default(),
                    revisions: None,
                },
                warnings,
            ))
        }
    }
}

/// Read `.xlsb` bytes: the byte-slice counterpart of [`read_xlsb_file`].
fn read_xlsb_bytes(
    data: &[u8],
    office_metadata: Option<HashMap<String, String>>,
    mut warnings: Vec<ProcessingWarning>,
    limits: &SecurityLimits,
    options: SpreadsheetOptions,
) -> Result<ExcelReadResult> {
    let cursor = Cursor::new(data);
    let mut workbook = calamine::Xlsb::new(cursor).map_err(|e| {
        let is_password = matches!(e, calamine::XlsbError::Password);
        workbook_open_error(is_password, "xlsb", format!("Failed to parse XLSB: {e}"))
    })?;
    let skipped = super::table_budget::validate_xlsb(&mut workbook, limits)?;
    let result = process_workbook(
        workbook,
        office_metadata,
        &mut warnings,
        &skipped,
        options,
        None,
        limits.max_content_size,
    )?;
    Ok((result, warnings))
}

fn read_ods_bytes(
    data: &[u8],
    office_metadata: Option<HashMap<String, String>>,
    mut warnings: Vec<ProcessingWarning>,
    limits: &SecurityLimits,
    skipped: &SkippedSheets,
    options: SpreadsheetOptions,
) -> Result<ExcelReadResult> {
    let rewritten = drop_skipped_ods_sheets(data, limits, skipped)?;
    let data = rewritten.as_deref().unwrap_or(data);
    let cursor = Cursor::new(data);
    match calamine::Ods::new(cursor) {
        Ok(workbook) => {
            let result = process_workbook(
                workbook,
                office_metadata,
                &mut warnings,
                skipped,
                options,
                None,
                limits.max_content_size,
            )?;
            Ok((result, warnings))
        }
        Err(calamine::OdsError::Password) => Err(encrypted_workbook("ods")),
        Err(original_error) => {
            let Some(normalized) = normalize_ods_row_whitespace(data, limits)? else {
                return Err(XbergError::parsing(format!("Failed to parse ODS: {original_error}")));
            };
            let workbook = calamine::Ods::new(Cursor::new(normalized))
                .map_err(|error| XbergError::parsing(format!("Failed to parse ODS: {error}")))?;
            let result = process_workbook(
                workbook,
                office_metadata,
                &mut warnings,
                skipped,
                options,
                None,
                limits.max_content_size,
            )?;
            Ok((result, warnings))
        }
    }
}

fn read_ods_file(
    file_path: &str,
    office_metadata: Option<HashMap<String, String>>,
    mut warnings: Vec<ProcessingWarning>,
    limits: &SecurityLimits,
    skipped: &SkippedSheets,
    options: SpreadsheetOptions,
) -> Result<ExcelReadResult> {
    if !skipped.is_empty() {
        return read_excel_bytes_with_options(
            &read_bounded_spreadsheet_file(file_path, limits)?,
            ".ods",
            limits,
            options,
        );
    }
    let file = std::fs::File::open(file_path)?;
    match calamine::Ods::new(std::io::BufReader::new(file)) {
        Ok(workbook) => {
            let result = process_workbook(
                workbook,
                office_metadata,
                &mut warnings,
                skipped,
                options,
                None,
                limits.max_content_size,
            )?;
            Ok((result, warnings))
        }
        Err(calamine::OdsError::Password) => Err(encrypted_workbook("ods")),
        Err(original_error) => {
            let bytes = read_bounded_spreadsheet_file(file_path, limits)?;
            let Some(normalized) = normalize_ods_row_whitespace(&bytes, limits)? else {
                return Err(XbergError::parsing(format!("Failed to parse ODS: {original_error}")));
            };
            let workbook = calamine::Ods::new(Cursor::new(normalized))
                .map_err(|error| XbergError::parsing(format!("Failed to parse ODS: {error}")))?;
            let result = process_workbook(
                workbook,
                office_metadata,
                &mut warnings,
                skipped,
                options,
                None,
                limits.max_content_size,
            )?;
            Ok((result, warnings))
        }
    }
}

#[cfg(all(test, any(feature = "excel", feature = "excel-wasm")))]
mod zip_header_consistency_tests {
    use super::validate_zip_container;
    use crate::extractors::security::SecurityLimits;
    use std::borrow::Cow;
    use std::io::{Cursor, Write};

    const LOCAL_HEADER_BYTES: usize = 30;
    const CENTRAL_HEADER_BYTES: usize = 46;
    const END_RECORD_BYTES: usize = 22;
    const MAX_FIXTURE_BYTES: usize = 4096;

    fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, contents) in entries {
            writer.start_file(*name, options).expect("start synthetic ZIP entry");
            writer.write_all(contents).expect("write synthetic ZIP payload");
        }
        let bytes = writer.finish().expect("finish synthetic ZIP").into_inner();
        assert!(bytes.len() <= MAX_FIXTURE_BYTES, "synthetic archive exceeded its bound");
        bytes
    }

    fn read_u16(bytes: &[u8], offset: usize) -> usize {
        usize::from(u16::from_le_bytes(
            bytes[offset..offset + 2].try_into().expect("ZIP u16 field"),
        ))
    }

    fn read_u32(bytes: &[u8], offset: usize) -> usize {
        usize::try_from(u32::from_le_bytes(
            bytes[offset..offset + 4].try_into().expect("ZIP u32 field"),
        ))
        .expect("ZIP fixture offset fits usize")
    }

    fn write_u32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn entry_offsets(bytes: &[u8]) -> Vec<(usize, usize)> {
        let end = bytes.len() - END_RECORD_BYTES;
        assert_eq!(&bytes[end..end + 4], b"PK\x05\x06");
        assert_eq!(read_u16(bytes, end + 20), 0);
        let count = read_u16(bytes, end + 10);
        let mut central = read_u32(bytes, end + 16);
        let mut offsets = Vec::with_capacity(count);
        for _ in 0..count {
            assert_eq!(&bytes[central..central + 4], b"PK\x01\x02");
            let local = read_u32(bytes, central + 42);
            assert_eq!(&bytes[local..local + 4], b"PK\x03\x04");
            assert_eq!(read_u16(bytes, local + 6) & 8, 0);
            offsets.push((local, central));
            central += CENTRAL_HEADER_BYTES
                + read_u16(bytes, central + 28)
                + read_u16(bytes, central + 30)
                + read_u16(bytes, central + 32);
        }
        assert_eq!(central, end);
        offsets
    }

    fn neighboring_entries() -> Vec<u8> {
        stored_zip(&[("entry-a.txt", b"alpha"), ("entry-b.txt", b"beta")])
    }

    fn assert_rejected(bytes: &[u8], reason: &str, expected_entries: usize) {
        let parsed = zip::ZipArchive::new(Cursor::new(bytes));
        assert!(
            parsed.is_ok(),
            "fixture constructor rejected the archive before existing validation: {parsed:?}"
        );
        let mut archive = parsed.expect("constructor success checked above");
        assert_eq!(archive.len(), expected_entries, "unexpected retained entry count");
        for index in 0..archive.len() {
            let entry = archive
                .by_index_raw(index)
                .expect("fixture raw entry must remain readable");
            assert_eq!(
                entry.compressed_size(),
                entry.size(),
                "fixture payload must remain Stored"
            );
        }
        for (local, central) in entry_offsets(bytes) {
            for (local_field, central_field) in [
                (local + 14, central + 16),
                (local + 18, central + 20),
                (local + 22, central + 24),
            ] {
                assert_eq!(
                    read_u32(bytes, local_field),
                    read_u32(bytes, central_field),
                    "fixture LFH/CDFH checksum and size metadata must match"
                );
            }
        }
        let error = validate_zip_container(Cursor::new(bytes), ".xlsx", &SecurityLimits::default(), &mut false)
            .expect_err("constructor-readable inconsistent ZIP must be rejected before spreadsheet parsing");
        assert!(
            error.to_string().contains(reason),
            "expected {reason:?}, received {error}"
        );
    }

    #[test]
    fn should_accept_consistent_zip_headers_for_utf8_and_cp437_names() {
        let mut bytes = stored_zip(&[("a.txt", b"alpha"), ("données.txt", b"beta")]);
        let offsets = entry_offsets(&bytes);
        assert_eq!(offsets.len(), 2);
        let (local, central) = offsets[0];
        assert_eq!(read_u16(&bytes, local + 6) & (1 << 11), 0);
        bytes[local + LOCAL_HEADER_BYTES] = 0x82;
        bytes[central + CENTRAL_HEADER_BYTES] = 0x82;
        let mut archive = zip::ZipArchive::new(Cursor::new(&bytes)).expect("open consistent neighbor");
        {
            let entry = archive.by_index(0).expect("read CP437 neighbor");
            assert!(matches!(entry.name().expect("decode CP437 name"), Cow::Owned(name) if name == "é.txt"));
        }
        {
            let entry = archive.by_index(1).expect("read UTF-8 neighbor");
            assert!(matches!(
                entry.name().expect("decode UTF-8 name"),
                Cow::Borrowed("données.txt")
            ));
        }
        validate_zip_container(Cursor::new(bytes), ".xlsx", &SecurityLimits::default(), &mut false)
            .expect("matching local and central headers must pass existing spreadsheet validation");
    }

    #[test]
    fn should_reject_mismatched_local_and_central_zip_names() {
        let mut bytes = neighboring_entries();
        let offsets = entry_offsets(&bytes);
        assert_eq!(offsets.len(), 2);
        let (local, central) = offsets[0];
        assert_eq!(read_u16(&bytes, local + 26), b"entry-z.txt".len());
        assert_eq!(read_u16(&bytes, central + 28), b"entry-a.txt".len());
        bytes[local + LOCAL_HEADER_BYTES..local + LOCAL_HEADER_BYTES + b"entry-z.txt".len()]
            .copy_from_slice(b"entry-z.txt");
        assert_ne!(
            &bytes[local + LOCAL_HEADER_BYTES..local + LOCAL_HEADER_BYTES + b"entry-z.txt".len()],
            &bytes[central + CENTRAL_HEADER_BYTES..central + CENTRAL_HEADER_BYTES + b"entry-a.txt".len()]
        );
        assert_rejected(&bytes, "filename mismatch", 2);
    }

    #[test]
    fn should_reject_duplicate_central_directory_names() {
        let mut bytes = neighboring_entries();
        let offsets = entry_offsets(&bytes);
        assert_eq!(offsets.len(), 2);
        let (local, central) = offsets[1];
        assert_eq!(read_u16(&bytes, local + 26), b"entry-a.txt".len());
        assert_eq!(read_u16(&bytes, central + 28), b"entry-a.txt".len());
        bytes[local + LOCAL_HEADER_BYTES..local + LOCAL_HEADER_BYTES + b"entry-a.txt".len()]
            .copy_from_slice(b"entry-a.txt");
        bytes[central + CENTRAL_HEADER_BYTES..central + CENTRAL_HEADER_BYTES + b"entry-a.txt".len()]
            .copy_from_slice(b"entry-a.txt");
        let (_, first_central) = offsets[0];
        assert_eq!(
            &bytes[first_central + CENTRAL_HEADER_BYTES..first_central + CENTRAL_HEADER_BYTES + b"entry-a.txt".len()],
            &bytes[central + CENTRAL_HEADER_BYTES..central + CENTRAL_HEADER_BYTES + b"entry-a.txt".len()]
        );
        assert_rejected(&bytes, "duplicate file names", 1);
    }

    #[test]
    fn should_reject_overlapping_zip_entries_after_header_consistency() {
        let mut bytes = neighboring_entries();
        let offsets = entry_offsets(&bytes);
        assert_eq!(offsets.len(), 2);
        let (local, central) = offsets[0];
        let data_start = local + LOCAL_HEADER_BYTES + read_u16(&bytes, local + 26) + read_u16(&bytes, local + 28);
        let overlapping_payload = &bytes[data_start..offsets[1].0 + 1];
        let size = u32::try_from(overlapping_payload.len()).expect("small overlap fixture");
        let probe = stored_zip(&[("probe", overlapping_payload)]);
        let archive = zip::ZipArchive::new(Cursor::new(probe)).expect("read probe checksum");
        let crc = archive.by_index_data(0).expect("probe metadata").crc32();
        // ~keep Both headers describe the actual overlapping payload, isolating overlap from CRC/size mismatch.
        for (checksum, compressed, uncompressed) in [
            (local + 14, local + 18, local + 22),
            (central + 16, central + 20, central + 24),
        ] {
            write_u32(&mut bytes, checksum, crc);
            write_u32(&mut bytes, compressed, size);
            write_u32(&mut bytes, uncompressed, size);
        }
        assert_eq!(
            data_start + usize::try_from(size).expect("small fixture size"),
            offsets[1].0 + 1
        );
        assert_rejected(&bytes, "overlapping entries", 2);
    }

    #[test]
    fn should_enforce_archive_limits_before_zip_header_consistency() {
        let mut bytes = neighboring_entries();
        let offsets = entry_offsets(&bytes);
        assert_eq!(offsets.len(), 2);
        let (local, central) = offsets[0];
        let name = b"entry-z.txt";
        assert_eq!(read_u16(&bytes, local + 26), name.len());
        assert_eq!(read_u16(&bytes, central + 28), name.len());
        bytes[local + LOCAL_HEADER_BYTES..local + LOCAL_HEADER_BYTES + name.len()].copy_from_slice(name);
        assert_ne!(
            &bytes[local + LOCAL_HEADER_BYTES..local + LOCAL_HEADER_BYTES + name.len()],
            &bytes[central + CENTRAL_HEADER_BYTES..central + CENTRAL_HEADER_BYTES + name.len()]
        );
        let mut archive = zip::ZipArchive::new(Cursor::new(&bytes)).expect("read mismatched fixture");
        assert_eq!(archive.len(), 2);
        for (index, size) in [5, 4].into_iter().enumerate() {
            let entry = archive.by_index_raw(index).expect("read mismatched fixture metadata");
            assert_eq!((entry.compressed_size(), entry.size()), (size, size));
        }
        for (limits, expected) in [
            (
                SecurityLimits {
                    max_files_in_archive: 1,
                    ..Default::default()
                },
                "Spreadsheet ZIP archive declares 2 entries",
            ),
            (
                SecurityLimits {
                    max_archive_size: 1,
                    ..Default::default()
                },
                "Archive too large: 5 bytes (max: 1 bytes)",
            ),
        ] {
            let error = validate_zip_container(Cursor::new(&bytes), ".xlsx", &limits, &mut false)
                .expect_err("configured limit must reject the inconsistent archive first");
            assert!(
                error.to_string().contains(expected),
                "expected {expected:?}, received {error}"
            );
        }
    }
}

#[cfg(all(test, any(feature = "excel", feature = "excel-wasm")))]
mod dimension_detection_tests {
    use super::*;
    use std::io::Write as _;

    #[test]
    fn detects_a_row_only_dimension_before_sheet_data() {
        let xml = br#"<worksheet><dimension ref="1:2"/><sheetData/></worksheet>"#;
        assert!(has_row_only_dimension(xml).unwrap());
    }

    #[test]
    fn ignores_a_cell_range_dimension() {
        let xml = br#"<worksheet><dimension ref="A1:B2"/><sheetData/></worksheet>"#;
        assert!(!has_row_only_dimension(xml).unwrap());
    }

    #[test]
    fn stops_at_sheet_data_without_reading_the_cells() {
        let xml = br#"<worksheet><sheetData><row><c></row></worksheet"#;
        assert!(!has_row_only_dimension(xml).unwrap());
    }

    #[test]
    fn rewrite_copies_unchanged_entries_compressed_and_stores_changed_ones() {
        let filler = "unchanged ".repeat(500);
        let mut buffer = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(Cursor::new(&mut buffer));
            let deflated =
                zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            writer.start_file("xl/other.xml", deflated).unwrap();
            writer.write_all(filler.as_bytes()).unwrap();
            writer.start_file("xl/worksheets/sheet1.xml", deflated).unwrap();
            writer
                .write_all(br#"<worksheet><dimension ref="1:2"/><sheetData/></worksheet>"#)
                .unwrap();
            writer.finish().unwrap();
        }
        let limits = SecurityLimits::default();
        let rewritten = normalize_xlsx_dimensions(&buffer, &limits)
            .unwrap()
            .expect("dimension removed");

        let mut before = zip::ZipArchive::new(Cursor::new(&buffer)).unwrap();
        let mut after = zip::ZipArchive::new(Cursor::new(&rewritten)).unwrap();
        let (other_before, other_after) = (
            before.by_name("xl/other.xml").unwrap().compressed_size(),
            after.by_name("xl/other.xml").unwrap().compressed_size(),
        );
        assert_eq!(other_after, other_before);
        assert_eq!(
            after.by_name("xl/other.xml").unwrap().compression(),
            zip::CompressionMethod::Deflated
        );
        let mut sheet = after.by_name("xl/worksheets/sheet1.xml").unwrap();
        assert_eq!(sheet.compression(), zip::CompressionMethod::Stored);
        let mut text = String::new();
        std::io::Read::read_to_string(&mut sheet, &mut text).unwrap();
        assert!(!text.contains("dimension"), "{text}");
    }
}

#[cfg(all(test, any(feature = "excel", feature = "excel-wasm")))]
mod encrypted_workbook_tests {
    use super::{read_excel_bytes, validate_spreadsheet_archive};
    use crate::XbergError;
    use crate::extractors::security::SecurityLimits;
    use std::io::{Cursor, Write};

    fn assert_encrypted(data: &[u8], extension: &str, expected: &str) {
        let error = read_excel_bytes(data, extension, &SecurityLimits::default()).unwrap_err();

        assert!(
            matches!(&error, XbergError::Encrypted { format, .. } if format == expected),
            "{extension}: {error:?}"
        );
    }

    #[test]
    fn a_biff_workbook_with_a_file_pass_record_is_encrypted() {
        // BOF for BIFF8 workbook globals, FILEPASS with XOR/RC4 encryption, EOF. ~keep
        let mut stream = vec![0x09, 0x08, 0x10, 0x00, 0x00, 0x06, 0x05, 0x00];
        stream.extend_from_slice(&[0; 12]);
        stream.extend_from_slice(&[0x2f, 0x00, 0x02, 0x00, 0x01, 0x00]);
        stream.extend_from_slice(&[0x0a, 0x00, 0x00, 0x00]);
        let mut compound = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        compound.create_stream("/Workbook").unwrap().write_all(&stream).unwrap();
        compound.flush().unwrap();

        assert_encrypted(&compound.into_inner().into_inner(), ".xls", "xls");
    }

    #[test]
    fn a_biff_workbook_with_encrypted_sheet_records_is_encrypted() {
        fn record(kind: u16, data: &[u8]) -> Vec<u8> {
            let length = u16::try_from(data.len()).unwrap();
            [&kind.to_le_bytes()[..], &length.to_le_bytes(), data].concat()
        }
        let bof = |substream: u8| record(0x0809, &[0, 6, substream, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);

        // FILEPASS with encryption type 0 (XOR) and type 1 (RC4). ~keep
        for encryption_type in [0u8, 1] {
            let file_pass = record(0x002f, &[encryption_type, 0, 0x34, 0x12, 0x78, 0x56]);
            // BOUNDSHEET: sheet offset, visibility, type, name "S". ~keep
            let mut bound_sheet = record(0x0085, &[0, 0, 0, 0, 0, 0, 1, 0, b'S']);
            let globals_end = record(0x000a, &[]);
            let sheet_start = bof(0x05).len() + file_pass.len() + bound_sheet.len() + globals_end.len();
            bound_sheet[4..8].copy_from_slice(&u32::try_from(sheet_start).unwrap().to_le_bytes());

            // DIMENSIONS as ciphertext: first row 9, last row 2, columns 1 to 4. ~keep
            let dimensions = record(0x0200, &[9, 0, 0, 0, 2, 0, 0, 0, 1, 0, 4, 0, 0, 0]);
            let stream = [bof(0x05), file_pass, bound_sheet, globals_end, bof(0x10), dimensions].concat();
            let mut compound = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
            compound.create_stream("/Workbook").unwrap().write_all(&stream).unwrap();
            compound.flush().unwrap();
            let data = compound.into_inner().into_inner();

            assert_encrypted(&data, ".xls", "xls");
            assert_encrypted(&data, ".xla", "xla");
        }
    }

    #[test]
    fn an_over_limit_ods_manifest_is_a_security_error() {
        let manifest = format!(
            r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"/>{}"#,
            " ".repeat(64 * 1024)
        );
        let content = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"/>"#;
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in [
            ("mimetype", "application/vnd.oasis.opendocument.spreadsheet"),
            ("META-INF/manifest.xml", manifest.as_str()),
            ("content.xml", content),
        ] {
            let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            zip.start_file(name, stored).unwrap();
            zip.write_all(bytes.as_bytes()).unwrap();
        }
        let data = zip.finish().unwrap().into_inner();
        let validate = |max_content_size| {
            let limits = SecurityLimits {
                max_content_size,
                ..Default::default()
            };
            let mut archive = zip::ZipArchive::new(Cursor::new(data.as_slice())).unwrap();
            validate_spreadsheet_archive(&mut archive, ".ods", &limits, &mut false)
        };

        assert!(validate(128 * 1024).is_ok());
        let error = validate(32 * 1024).expect_err("the manifest is over the limit");
        assert!(matches!(error, XbergError::Security { .. }), "{error}");
        assert!(error.to_string().contains("32768"), "{error}");
    }

    #[test]
    fn a_spreadsheet_with_encrypted_content_is_encrypted() {
        let manifest = r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">
            <manifest:file-entry manifest:full-path="content.xml"><manifest:encryption-data/></manifest:file-entry>
        </manifest:manifest>"#;
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in [
            ("mimetype", &b"application/vnd.oasis.opendocument.spreadsheet"[..]),
            ("META-INF/manifest.xml", manifest.as_bytes()),
            ("content.xml", &[0x00, 0x9c, 0x3e][..]),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }

        assert_encrypted(&zip.finish().unwrap().into_inner(), ".ods", "ods");
    }
}

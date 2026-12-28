//! Names of the keys extractors write into `Metadata::additional` and the extractor metadata
//! maps that feed it.
//!
//! The strings are part of the public extraction output, so renaming one breaks consumers.

// Every producer is feature-gated, so a narrow build leaves some keys unused. ~keep
#![allow(dead_code)]

pub(crate) const APPLICATION: &str = "application";
pub(crate) const APPLICATION_VERSION: &str = "application_version";
pub(crate) const AUTHOR: &str = "author";
pub(crate) const AUTHORS: &str = "authors";
pub(crate) const AUTO_ROTATED: &str = crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY;
pub(crate) const CATEGORY: &str = "category";
pub(crate) const CELL_COUNT: &str = "cell_count";
pub(crate) const CELLS: &str = "cells";
pub(crate) const CHARACTER_COUNT: &str = "character_count";
pub(crate) const COMPANY: &str = "company";
pub(crate) const CONTENT_STATUS: &str = "content_status";
pub(crate) const COPYRIGHT: &str = "copyright";
pub(crate) const CREATED_AT: &str = "created_at";
pub(crate) const CREATED_BY: &str = "created_by";
pub(crate) const CREATOR_APP: &str = "creator_app";
pub(crate) const CUE_COUNT: &str = "cue_count";
pub(crate) const DATA_FORMAT: &str = "data_format";
pub(crate) const DATE: &str = "date";
pub(crate) const DATE_CREATED: &str = "dateCreated";
pub(crate) const DATE_MODIFIED: &str = "dateModified";
pub(crate) const DESCRIPTION: &str = "description";
pub(crate) const DURATION: &str = "duration";
pub(crate) const EDITING_CYCLES: &str = "editing_cycles";
pub(crate) const EDITING_DURATION: &str = "editing_duration";
pub(crate) const ENTRIES: &str = "entries";
pub(crate) const EXTRACTION_METHOD: &str = "extraction_method";
pub(crate) const FEED_URLS: &str = "feed_urls";
pub(crate) const FIELD_COUNT: &str = "field_count";
pub(crate) const FILES: &str = "files";
pub(crate) const GENERATOR: &str = "generator";
pub(crate) const GEOJSON_SUMMARIZED: &str = "geojson_summarized";
pub(crate) const HEADING_LEVEL: &str = "heading_level";
pub(crate) const HIDDEN_SLIDES: &str = "hidden_slides";
pub(crate) const IMAGE_COUNT: &str = "image_count";
pub(crate) const INITIAL_CREATOR: &str = "initial_creator";
pub(crate) const KERNELSPEC: &str = "kernelspec";
pub(crate) const KEYWORDS: &str = "keywords";
pub(crate) const KMZ_MAIN_DOCUMENT: &str = "kmz_main_document";
pub(crate) const LANGUAGE: &str = "language";
pub(crate) const LANGUAGE_INFO: &str = "language_info";
pub(crate) const LANGUAGE_MIMETYPE: &str = "language_mimetype";
pub(crate) const LANGUAGE_NAME: &str = "language_name";
pub(crate) const LANGUAGE_VERSION: &str = "language_version";
pub(crate) const LAST_AUTHOR: &str = "last_author";
pub(crate) const LINE_COUNT: &str = "line_count";
pub(crate) const MEAN_TEXT_CONF: &str = "mean_text_conf";
pub(crate) const MESSAGE_COUNT: &str = "message_count";
pub(crate) const MODIFIED_AT: &str = "modified_at";
pub(crate) const MODIFIED_BY: &str = "modified_by";
pub(crate) const NBFORMAT: &str = "nbformat";
pub(crate) const NBFORMAT_MINOR: &str = "nbformat_minor";
pub(crate) const NOTES_COUNT: &str = "notes_count";
pub(crate) const OCR_FRAMES_READ: &str = "ocr_frames_read";
pub(crate) const ORGANIZATION: &str = "organization";
pub(crate) const ORIENTATION_DEGREES: &str = crate::ocr_metadata_keys::OCR_ORIENTATION_DEGREES_METADATA_KEY;
pub(crate) const OWNER_EMAIL: &str = "ownerEmail";
pub(crate) const OWNER_NAME: &str = "ownerName";
pub(crate) const PAGE_COUNT: &str = "page_count";
pub(crate) const PAGE_LABELS: &str = "page_labels";
pub(crate) const PARAGRAPH_COUNT: &str = "paragraph_count";
pub(crate) const PDF_BACKEND: &str = "pdf_backend";
pub(crate) const PRESENTATION_FORMAT: &str = "presentation_format";
pub(crate) const PSM: &str = "psm";
pub(crate) const PUBLISHER: &str = "publisher";
pub(crate) const REVISION: &str = "revision";
pub(crate) const SLIDE_COUNT: &str = "slide_count";
pub(crate) const SLIDE_TITLES: &str = "slide_titles";
pub(crate) const SPEAKER_NOTES: &str = "speaker_notes";
pub(crate) const SUBJECT: &str = "subject";
pub(crate) const SUMMARY: &str = "summary";
pub(crate) const TABLE_COUNT: &str = "table_count";
pub(crate) const TEMPLATE: &str = "template";
pub(crate) const TITLE: &str = "title";
pub(crate) const TOTAL_EDITING_TIME_MINUTES: &str = "total_editing_time_minutes";
pub(crate) const VERSION: &str = "version";
pub(crate) const WORD_COUNT: &str = "word_count";

/// A creation date whose source text is not a date.
pub(crate) const SOURCE_DATE: &str = "source_date";
/// A modification date whose source text is not a date.
pub(crate) const SOURCE_MODIFIED_DATE: &str = "source_modified_date";

/// Prefix of the keys for AsciiDoc document attributes.
pub(crate) const ASCIIDOC_PREFIX: &str = "asciidoc_";
/// Prefix of the keys for user-defined office document properties.
pub(crate) const CUSTOM_PREFIX: &str = "custom_";
/// Prefix of the keys for Org directives.
pub(crate) const DIRECTIVE_PREFIX: &str = "directive_";
/// Prefix of the keys for reStructuredText fields without a key of their own.
pub(crate) const FIELD_PREFIX: &str = "field_";

/// Whether `key` steers the pipeline, so a key taken from a document must not be copied under it.
pub(crate) fn is_reserved_metadata_key(key: &str) -> bool {
    key == EXTRACTION_METHOD || key.starts_with("xberg:")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_reserve_only_the_keys_that_steer_the_pipeline() {
        for key in [EXTRACTION_METHOD, "xberg:internal:anything", "xberg:"] {
            assert!(is_reserved_metadata_key(key), "{key}");
        }
        for key in [TITLE, "xberg", "extraction_method_note", ""] {
            assert!(!is_reserved_metadata_key(key), "{key}");
        }
    }

    const PRODUCER_DIRECTORIES: [&str; 2] = ["extractors", "extraction"];

    /// `source` without its `#[cfg(test)]` items. Relies on rustfmt: an item with a body ends
    /// at the first closing brace with the attribute's indentation.
    fn without_test_items(source: &str) -> String {
        let mut kept = String::new();
        let mut lines = source.lines();
        while let Some(line) = lines.next() {
            let attribute = line.trim_start();
            if !(attribute.starts_with("#[cfg(test)]") || attribute.starts_with("#[cfg(all(test")) {
                kept.push_str(line);
                kept.push('\n');
                continue;
            }
            let closing = format!("{}}}", &line[..line.len() - attribute.len()]);
            let item = lines.by_ref().find(|next| !next.trim_start().starts_with("#["));
            if item.is_some_and(|item| !item.trim_end().ends_with([';', '}', ','])) {
                lines
                    .by_ref()
                    .find(|next| next.trim_end().trim_end_matches(';') == closing);
            }
        }
        kept
    }

    /// The one-based lines of the metadata map inserts whose key is written as a literal.
    fn literal_key_lines(source: &str) -> Vec<usize> {
        const WRAPPERS: [&str; 6] = [
            "std::borrow::",
            "Cow::Borrowed(",
            "Cow::Owned(",
            "Cow::from(",
            "String::from(",
            "format!(",
        ];
        source
            .match_indices(".insert(")
            .filter(|(position, call)| {
                let receiver = source[..*position].trim_end();
                if !(receiver.ends_with("additional") || receiver.ends_with("metadata_map")) {
                    return false;
                }
                let mut key = source[position + call.len()..].trim_start();
                while let Some(inner) = WRAPPERS.iter().find_map(|wrapper| key.strip_prefix(wrapper)) {
                    key = inner.trim_start();
                }
                key.starts_with('"')
            })
            .map(|(position, _)| source[..position].lines().count().max(1))
            .collect()
    }

    fn rust_sources(directory: &std::path::Path, files: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(directory).expect("source directory must be readable") {
            let path = entry.expect("source entry must be readable").path();
            let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
            if name.contains("test") {
                continue;
            }
            if path.is_dir() {
                rust_sources(&path, files);
            } else if name.ends_with(".rs") {
                files.push(path);
            }
        }
    }

    #[test]
    fn should_find_literal_keys_in_every_call_shape_outside_tests() {
        let source = r#"fn produce() {
    additional.insert("a".into(), value);
    metadata
        .additional
        .insert(
            std::borrow::Cow::Borrowed("b"),
            value,
        );
    metadata_map.insert(format!("custom_{key}"), value);
    additional.insert(Cow::Borrowed(TITLE), value);
    other.insert("c", value);
}

#[cfg(test)]
mod tests {
    fn check() {
        additional.insert("d".into(), value);
    }
}

#[cfg(test)]
mod more_tests;

fn after() {
    additional.insert(Cow::Owned("e".to_string()), value);
}
"#;
        let checked = without_test_items(source);
        let found: Vec<&str> = literal_key_lines(&checked)
            .into_iter()
            .map(|line| checked.lines().nth(line - 1).unwrap_or_default().trim())
            .collect();
        assert_eq!(
            found,
            [
                r#"additional.insert("a".into(), value);"#,
                ".insert(",
                r#"metadata_map.insert(format!("custom_{key}"), value);"#,
                r#"additional.insert(Cow::Owned("e".to_string()), value);"#,
            ]
        );
    }

    #[test]
    fn extractors_should_name_every_metadata_key_with_a_constant() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        for directory in PRODUCER_DIRECTORIES {
            rust_sources(&root.join(directory), &mut files);
        }
        assert!(files.len() > 100, "only {} files scanned", files.len());

        let mut literals = Vec::new();
        for path in &files {
            let source = std::fs::read_to_string(path).expect("source file must be readable");
            for line in literal_key_lines(&without_test_items(&source)) {
                literals.push(format!("{} (near line {line} without test items)", path.display()));
            }
        }
        literals.sort();
        assert!(
            literals.is_empty(),
            "name these keys in types/metadata_keys.rs:\n  {}",
            literals.join("\n  ")
        );
    }
}

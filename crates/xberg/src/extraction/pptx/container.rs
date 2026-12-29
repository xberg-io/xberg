//! PPTX container and ZIP archive management.
//!
//! This module handles opening PPTX files, reading files from the ZIP archive,
//! finding slide paths, and iterating through slides.

use bytes::Bytes;
use std::collections::HashMap;
use std::io::{Cursor, Read, Seek};
use std::path::Path;
use zip::ZipArchive;

use super::elements::{Slide, SlideElement};
use super::image_handling::get_full_image_path;
use super::parser::MAX_SHAPE_NESTING;
use super::slide_order::{SlideOrder, is_slide_part, resolve_slide_order};
use crate::core::diagnostics::push_warning;
use crate::error::{Result, XbergError};
use crate::extraction::package::{Package, optional};
use crate::extractors::security::SecurityLimits;
use crate::types::ProcessingWarning;
use crate::utils::xml_utils::{is_xml_part, package_xml_to_utf8};

pub(super) struct PptxContainer<R: Read + Seek> {
    pub(super) package: Package<R>,
    slides: SlideOrder,
}

impl PptxContainer<std::fs::File> {
    /// `limits` is the caller's configured `SecurityLimits` (see
    /// `PptxExtractionOptions::security_limits`), not hardcoded ceilings.
    ///
    /// `check_entry_count` and `ZipBombValidator::validate` (inside [`Package::new`]) both run
    /// here, once per open. They are not redundant: `check_entry_count` produces the specific
    /// entry-count error message existing callers assert on, while `ZipBombValidator`
    /// additionally bounds aggregate declared uncompressed size and compression ratio,
    /// neither of which PPTX checked before (GH gap: PPTX had no ratio/size check at
    /// all, unlike ODT/ODP -- see `extractors::odt`/`extractors::odp`).
    pub(super) fn open<P: AsRef<Path>>(path: P, limits: &SecurityLimits) -> Result<Self> {
        // IO errors must bubble up unchanged - file access issues need user reports ~keep
        let file = std::fs::File::open(path)?;

        let archive = match ZipArchive::new(file) {
            Ok(arc) => arc,
            Err(zip::result::ZipError::Io(io_err)) => return Err(io_err.into()), // Bubble up IO errors ~keep
            Err(e) => {
                return Err(XbergError::parsing(format!(
                    "Failed to read PPTX archive (invalid format): {}",
                    e
                )));
            }
        };
        check_entry_count(&archive, limits.max_files_in_archive)?;
        let mut package = Package::new(archive, limits)?;

        let slides = Self::find_slides(&mut package)?;

        Ok(Self { package, slides })
    }
}

impl<'a> PptxContainer<Cursor<&'a [u8]>> {
    /// `limits` is the caller's configured `SecurityLimits` (see
    /// `PptxExtractionOptions::security_limits`), not hardcoded ceilings.
    ///
    /// See `PptxContainer::open` (the file-based constructor above) for why both
    /// `check_entry_count` and `ZipBombValidator::validate` run here.
    pub(super) fn from_bytes(data: &'a [u8], limits: &SecurityLimits) -> Result<Self> {
        let cursor = Cursor::new(data);

        let archive = match ZipArchive::new(cursor) {
            Ok(arc) => arc,
            Err(zip::result::ZipError::Io(io_err)) => return Err(io_err.into()), // Bubble up IO errors ~keep
            Err(e) => {
                return Err(XbergError::parsing(format!(
                    "Failed to read PPTX archive (invalid format): {}",
                    e
                )));
            }
        };
        check_entry_count(&archive, limits.max_files_in_archive)?;
        let mut package = Package::new(archive, limits)?;

        let slides = Self::find_slides(&mut package)?;

        Ok(Self { package, slides })
    }
}

/// Reject an archive that declares more entries than the caller's configured limit.
///
/// Unlike the OOXML embedded-object path (`extraction::ooxml_embedded`), which can
/// truncate a list of independent embedded files and preserve partial results, the
/// top-level container cannot: slide/relationship resolution depends on specific named
/// parts (`ppt/presentation.xml`, `ppt/_rels/...`) that may not survive an arbitrary
/// truncation of the ZIP's central directory. Erroring out here matches the DOCX
/// container, whose [`Package::open`] rejects the same excess.
fn check_entry_count<R: Read + Seek>(archive: &ZipArchive<R>, max_entries: usize) -> Result<()> {
    if archive.len() > max_entries {
        return Err(XbergError::validation(format!(
            "PPTX archive contains {} entries, exceeds configured limit of {}",
            archive.len(),
            max_entries
        )));
    }
    Ok(())
}

/// The bytes of a part, with an XML part converted to the UTF-8 its parsers expect.
fn part_contents(path: &str, contents: Vec<u8>) -> Vec<u8> {
    if is_xml_part(path) {
        package_xml_to_utf8(contents)
    } else {
        contents
    }
}

impl<R: Read + Seek> PptxContainer<R> {
    pub(super) fn slide_paths(&self) -> &[String] {
        &self.slides.paths
    }

    /// `p:sldId/@id` to the 1-indexed position of that slide in [`Self::slide_paths`].
    pub(super) fn slide_id_positions(&self) -> &HashMap<u32, u32> {
        &self.slides.id_positions
    }

    /// The warnings raised while ordering the slides; a second call returns none.
    pub(super) fn take_slide_order_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.slides.warnings)
    }

    pub(super) fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        Self::read_part(&mut self.package, path)
    }

    pub(super) fn get_slide_rels_path(&self, slide_path: &str) -> String {
        super::image_handling::get_slide_rels_path(slide_path)
    }

    fn find_slides(package: &mut Package<R>) -> Result<SlideOrder> {
        let presentation = optional(Self::read_part(package, "ppt/presentation.xml"))?;
        let rels = optional(Self::read_part(package, "ppt/_rels/presentation.xml.rels"))?;
        let part_names = package
            .archive_mut()
            .file_names()
            .filter_map(std::result::Result::ok)
            .filter(|name| is_slide_part(name))
            .map(|name| name.into_owned())
            .collect();
        Ok(resolve_slide_order(
            presentation.as_deref(),
            rels.as_deref(),
            part_names,
        ))
    }

    fn read_part(package: &mut Package<R>, path: &str) -> Result<Vec<u8>> {
        package
            .read_member(path)?
            .map(|contents| part_contents(path, contents))
            .ok_or_else(|| XbergError::parsing("File not found in archive".to_string()))
    }
}

pub(super) struct SlideIterator<R: Read + Seek> {
    container: PptxContainer<R>,
    current_index: usize,
    total_slides: usize,
    /// Image parts already read, by part path, so a part shown many times is read once and its
    /// bytes are shared.
    images: ahash::AHashMap<String, Bytes>,
}

impl<R: Read + Seek> SlideIterator<R> {
    pub(super) fn new(container: PptxContainer<R>) -> Self {
        let total_slides = container.slide_paths().len();
        Self {
            container,
            current_index: 0,
            total_slides,
            images: ahash::AHashMap::new(),
        }
    }

    pub(super) fn slide_count(&self) -> usize {
        self.total_slides
    }

    /// The package, for the reads that follow the slide loop.
    pub(super) fn container_mut(&mut self) -> &mut PptxContainer<R> {
        &mut self.container
    }

    /// Read and parse the next slide, skipping (and warning about) any slide
    /// whose XML part could not be read or parsed rather than aborting the
    /// whole presentation for one bad slide (#91).
    pub(super) fn next_slide(&mut self, warnings: &mut Vec<ProcessingWarning>) -> Result<Option<Slide>> {
        while self.current_index < self.total_slides {
            let slide_path = self.container.slide_paths()[self.current_index].clone();
            let slide_number = (self.current_index + 1) as u32;
            self.current_index += 1;

            let xml_data = match self.container.read_file(&slide_path) {
                Ok(data) => data,
                Err(error @ XbergError::Security { .. }) => return Err(error),
                Err(e) => {
                    push_warning(
                        warnings,
                        "pptx",
                        format!(
                            "Could not read slide {} ('{}'): {}; slide content was not extracted",
                            slide_number, slide_path, e
                        ),
                    );
                    continue;
                }
            };

            let rels_path = self.container.get_slide_rels_path(&slide_path);
            let rels_data = optional(self.container.read_file(&rels_path))?;

            let mut slide = match Slide::from_xml(slide_number, &xml_data, rels_data.as_deref()) {
                Ok(slide) => slide,
                Err(e) => {
                    push_warning(
                        warnings,
                        "pptx",
                        format!(
                            "Could not parse slide {} ('{}'): {}; slide content was not extracted",
                            slide_number, slide_path, e
                        ),
                    );
                    continue;
                }
            };

            if slide.nesting_truncated {
                push_warning(
                    warnings,
                    "pptx",
                    format!(
                        "Slide shapes are nested deeper than {MAX_SHAPE_NESTING} levels; the text below that \
                         depth was kept without its structure"
                    ),
                );
            }

            Self::resolve_graphic_frame_text(
                &mut self.container,
                &mut slide.elements,
                &slide.rel_targets,
                &slide_path,
                warnings,
            )?;

            return Ok(Some(slide));
        }

        Ok(None)
    }

    /// Resolve chart and SmartArt/diagram text that lives in a separate ZIP
    /// part, referenced from the slide only by relationship ID (#80). Failures
    /// to read or parse the referenced part are surfaced as warnings rather
    /// than silently dropping the chart/diagram's text.
    fn resolve_graphic_frame_text(
        container: &mut PptxContainer<R>,
        elements: &mut [SlideElement],
        rel_targets: &ahash::AHashMap<String, String>,
        slide_path: &str,
        warnings: &mut Vec<ProcessingWarning>,
    ) -> Result<()> {
        for elem in elements.iter_mut() {
            match elem {
                SlideElement::Chart(chart_ref, _) => {
                    let Some(target) = rel_targets.get(&chart_ref.rel_id) else {
                        continue;
                    };
                    let full_path = get_full_image_path(slide_path, target);
                    match container.read_file(&full_path) {
                        Ok(bytes) => match super::parser::parse_chart_text(&bytes) {
                            Ok((text, unpositioned)) => {
                                chart_ref.resolved_text = text;
                                if unpositioned {
                                    push_warning(
                                        warnings,
                                        "pptx",
                                        format!(
                                            "Chart part '{}' has more than {} blank points; later values may not \
                                             match their categories",
                                            full_path,
                                            super::parser::MAX_BLANK_POINTS
                                        ),
                                    );
                                }
                            }
                            Err(e) => push_warning(
                                warnings,
                                "pptx",
                                format!(
                                    "Could not parse chart part '{}': {}; chart text was not extracted",
                                    full_path, e
                                ),
                            ),
                        },
                        Err(error @ XbergError::Security { .. }) => return Err(error),
                        Err(e) => push_warning(
                            warnings,
                            "pptx",
                            format!(
                                "Could not read chart part '{}': {}; chart text was not extracted",
                                full_path, e
                            ),
                        ),
                    }
                }
                SlideElement::SmartArt(diagram_ref, _) => {
                    let Some(target) = rel_targets.get(&diagram_ref.rel_id) else {
                        continue;
                    };
                    let full_path = get_full_image_path(slide_path, target);
                    match container.read_file(&full_path) {
                        Ok(bytes) => match super::parser::parse_diagram_text(&bytes) {
                            Ok(text) => diagram_ref.resolved_text = text,
                            Err(e) => push_warning(
                                warnings,
                                "pptx",
                                format!(
                                    "Could not parse SmartArt data part '{}': {}; diagram text was not extracted",
                                    full_path, e
                                ),
                            ),
                        },
                        Err(error @ XbergError::Security { .. }) => return Err(error),
                        Err(e) => push_warning(
                            warnings,
                            "pptx",
                            format!(
                                "Could not read SmartArt data part '{}': {}; diagram text was not extracted",
                                full_path, e
                            ),
                        ),
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) fn get_slide_images(&mut self, slide: &Slide) -> Result<HashMap<String, Bytes>> {
        let mut image_data = HashMap::new();

        for img_ref in &slide.images {
            let slide_path = &self.container.slide_paths()[slide.slide_number as usize - 1];
            let full_path = get_full_image_path(slide_path, &img_ref.target);

            let data = match self.images.get(&full_path) {
                Some(data) => data.clone(),
                None => {
                    let Some(data) = optional(self.container.read_file(&full_path))? else {
                        continue;
                    };
                    let data = Bytes::from(data);
                    self.images.insert(full_path, data.clone());
                    data
                }
            };
            image_data.insert(img_ref.id.clone(), data);
        }

        Ok(image_data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Build a minimal ZIP with `entry_count` empty files, none of them PPTX parts.
    /// The archive is invalid as a presentation, so these tests exercise only the
    /// entry-count gate that runs before any slide/relationship lookup.
    fn build_zip_with_entries(entry_count: usize) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);
        for i in 0..entry_count {
            zip.start_file(format!("file_{}.txt", i), options).unwrap();
            zip.write_all(b"").unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    /// GH#639: PPTX had no entry-count check at all, so this fails against the
    /// unfixed code (open() never returns an error here, regardless of `max_entries`).
    #[test]
    fn test_from_bytes_rejects_too_many_entries_under_configured_limit() {
        let data = build_zip_with_entries(5);
        let limits = SecurityLimits {
            max_files_in_archive: 3,
            ..Default::default()
        };
        let result = PptxContainer::from_bytes(&data, &limits);
        assert!(
            result.is_err(),
            "5 entries must be rejected against a configured limit of 3"
        );
        let err_msg = result.err().unwrap().to_string();
        assert!(
            err_msg.contains('5') && err_msg.contains('3'),
            "error should mention actual and configured limit counts, got: {}",
            err_msg
        );
    }

    /// Sibling of the rejection test above: the same entry count under a limit
    /// that comfortably fits it must pass the gate (and fail later, harmlessly,
    /// on slide discovery since this fixture has no real PPTX parts).
    #[test]
    fn test_check_entry_count_allows_entries_within_configured_limit() {
        let data = build_zip_with_entries(5);
        let cursor = Cursor::new(data);
        let archive = ZipArchive::new(cursor).unwrap();
        assert!(
            check_entry_count(&archive, 10).is_ok(),
            "5 entries must pass against a configured limit of 10"
        );
    }

    #[test]
    fn a_member_over_the_configured_limit_is_a_security_error() {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("ppt/slides/oversized.bin", options).unwrap();
        zip.write_all(&[b'x'; 65]).unwrap();
        let data = zip.finish().unwrap().into_inner();

        let limits = SecurityLimits {
            max_content_size: 64,
            ..Default::default()
        };
        let mut container = PptxContainer::from_bytes(&data, &limits).expect("the archive opens");

        let error = container.read_file("ppt/slides/oversized.bin").unwrap_err();

        assert!(matches!(error, XbergError::Security { .. }), "{error:?}");
    }

    /// One slide that links a chart, a diagram, a picture, notes and a comment.
    fn deck_with_every_optional_part() -> Vec<u8> {
        let slide = r#"<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:cSld><p:spTree>
            <p:graphicFrame><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" r:id="rId2"/></a:graphicData></a:graphic></p:graphicFrame>
            <p:graphicFrame><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/diagram"><dgm:relIds xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram" r:dm="rId3"/></a:graphicData></a:graphic></p:graphicFrame>
            <p:pic><p:blipFill><a:blip r:embed="rId4"/></p:blipFill></p:pic>
        </p:spTree></p:cSld></p:sld>"#;
        let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
            <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="../charts/chart1.xml"/>
            <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/diagramData" Target="../diagrams/data1.xml"/>
            <Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/image1.png"/>
            <Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide1.xml"/>
            <Relationship Id="rId6" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="../comments/comment1.xml"/>
        </Relationships>"#;
        crate::extraction::pptx::tests::build_single_slide_pptx(
            slide,
            Some(rels),
            &[
                ("ppt/charts/chart1.xml", b"<chartSpace/>"),
                ("ppt/diagrams/data1.xml", b"<dataModel/>"),
                ("ppt/media/image1.png", b"\x89PNG"),
                ("ppt/notesSlides/notesSlide1.xml", b"<notes/>"),
                ("ppt/comments/comment1.xml", b"<cmLst/>"),
                ("ppt/commentAuthors.xml", b"<cmAuthorLst/>"),
                ("ppt/authors.xml", b"<authorLst/>"),
                ("docProps/custom.xml", b"<Properties/>"),
            ],
        )
    }

    #[test]
    fn an_oversized_part_of_a_deck_is_a_security_error() {
        use crate::extraction::package::test_support::{pad_member, tight_limits};
        use crate::extraction::pptx::{PptxExtractionOptions, extract_pptx_from_bytes};

        let deck = deck_with_every_optional_part();
        let options = PptxExtractionOptions {
            security_limits: tight_limits(),
            ..Default::default()
        };
        let extract = |data: &[u8]| extract_pptx_from_bytes(data, &options, &mut Vec::new());
        let intact = extract(&deck).expect("the deck reads under the limit");
        assert_eq!(intact.images.len(), 1);

        let mut parts = vec![
            "ppt/presentation.xml",
            "ppt/_rels/presentation.xml.rels",
            "ppt/slides/slide1.xml",
            "ppt/slides/_rels/slide1.xml.rels",
            "ppt/charts/chart1.xml",
            "ppt/diagrams/data1.xml",
            "ppt/media/image1.png",
            "ppt/notesSlides/notesSlide1.xml",
            "ppt/comments/comment1.xml",
            "ppt/commentAuthors.xml",
            "ppt/authors.xml",
        ];
        if cfg!(feature = "office") {
            parts.extend(["docProps/core.xml", "docProps/app.xml", "docProps/custom.xml"]);
        }
        for part in parts {
            let result = extract(&pad_member(&deck, part));
            assert!(
                matches!(result, Err(XbergError::Security { .. })),
                "{part}: {:?}",
                result.map(|extraction| extraction.content)
            );
        }
    }
}

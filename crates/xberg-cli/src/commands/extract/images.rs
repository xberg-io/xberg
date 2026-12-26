//! Writing extracted images to disk.

use anyhow::{Context, Result};
use std::path::Path;
use xberg::{ExtractedDocument, ExtractedImage};

/// The file name of `image`: the `image_{index}.{format}` the renderers put in their
/// `![](image_N.ext)` references, after `prefix`.
pub(super) fn image_file_name(prefix: &str, image: &ExtractedImage) -> String {
    format!("{prefix}image_{}.{}", image.image_index, image.format)
}

/// Give the images of the `number`th document of a batch names of their own, since `image_index`
/// restarts in every document, and point the document's references at those names. Returns the
/// prefix to write the images with.
pub(super) fn namespace_batch_images(document: &mut ExtractedDocument, number: usize) -> String {
    let prefix = format!("doc{number}_");
    let names: Vec<String> = document
        .images
        .iter()
        .flatten()
        .filter(|image| !image.data.is_empty())
        .map(|image| image_file_name("", image))
        .collect();
    if !names.is_empty() {
        rewrite_references(document, &names, &prefix);
    }
    prefix
}

/// Put `prefix` before every reference to one of `names`, and move the byte offsets into
/// `content` by what was inserted before them.
fn rewrite_references(document: &mut ExtractedDocument, names: &[String], prefix: &str) {
    let inserted = insert_prefix(&mut document.content, names, prefix);
    let shift = |offset: &mut usize| {
        *offset += prefix.len() * inserted.iter().filter(|position| **position < *offset).count();
    };
    for chunk in document.chunks.iter_mut().flatten() {
        shift(&mut chunk.metadata.byte_start);
        shift(&mut chunk.metadata.byte_end);
        insert_prefix(&mut chunk.content, names, prefix);
    }
    let boundaries = document
        .metadata
        .pages
        .as_mut()
        .and_then(|pages| pages.boundaries.as_mut());
    for boundary in boundaries.into_iter().flatten() {
        shift(&mut boundary.byte_start);
        shift(&mut boundary.byte_end);
    }
    for page in document.pages.iter_mut().flatten() {
        insert_prefix(&mut page.content, names, prefix);
    }
    for element in document.elements.iter_mut().flatten() {
        insert_prefix(&mut element.text, names, prefix);
    }
}

/// Insert `prefix` before each of `names` where it stands as a link target or a quoted value, as
/// Markdown, Djot, HTML and JSON output write it. Returns where the insertions fell in the old text.
fn insert_prefix(text: &mut String, names: &[String], prefix: &str) -> Vec<usize> {
    let mut positions: Vec<usize> = names
        .iter()
        .flat_map(|name| {
            text.match_indices(name.as_str()).filter_map(|(start, _)| {
                let before = &text[..start];
                let opens = before.ends_with("](") || before.ends_with('"');
                let closes = text[start + name.len()..].starts_with([')', '"', ' ']);
                (opens && closes).then_some(start)
            })
        })
        .collect();
    positions.sort_unstable();
    positions.dedup();
    for &position in positions.iter().rev() {
        text.insert_str(position, prefix);
    }
    positions
}

/// Write extracted images to `output_dir` under [`image_file_name`].
///
/// Images with empty data (placeholder `.bin` entries) are skipped — they have no bytes to write.
pub(super) fn write_extracted_images(images: &[ExtractedImage], output_dir: &Path, prefix: &str) -> Result<()> {
    for img in images {
        if img.data.is_empty() {
            continue;
        }
        let dest = output_dir.join(image_file_name(prefix, img));
        std::fs::write(&dest, &img.data).with_context(|| format!("Failed to write image file '{}'", dest.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use std::borrow::Cow;
    use tempfile::tempdir;

    fn make_image(index: u32, format: &'static str, data: &[u8]) -> ExtractedImage {
        ExtractedImage {
            data: Bytes::copy_from_slice(data),
            format: Cow::Borrowed(format),
            image_index: index,
            ..Default::default()
        }
    }

    #[test]
    fn write_extracted_images_creates_files_with_correct_names() {
        let dir = tempdir().unwrap();
        let images = vec![
            make_image(0, "png", b"\x89PNG\r\n"),
            make_image(1, "jpeg", b"\xff\xd8\xff"),
        ];

        write_extracted_images(&images, dir.path(), "").unwrap();

        assert!(dir.path().join("image_0.png").exists());
        assert!(dir.path().join("image_1.jpeg").exists());
        assert_eq!(std::fs::read(dir.path().join("image_0.png")).unwrap(), b"\x89PNG\r\n");
    }

    #[test]
    fn write_extracted_images_skips_empty_data() {
        let dir = tempdir().unwrap();
        let images = vec![make_image(0, "bin", b"")];

        write_extracted_images(&images, dir.path(), "").unwrap();

        assert!(
            !dir.path().join("image_0.bin").exists(),
            "empty-data image must not be written"
        );
    }

    #[test]
    fn write_extracted_images_uses_image_index_not_position() {
        let dir = tempdir().unwrap();
        let images = vec![make_image(3, "png", b"abc"), make_image(7, "png", b"def")];

        write_extracted_images(&images, dir.path(), "").unwrap();

        assert!(dir.path().join("image_3.png").exists());
        assert!(dir.path().join("image_7.png").exists());
        assert!(!dir.path().join("image_0.png").exists());
        assert!(!dir.path().join("image_1.png").exists());
    }

    #[test]
    fn batch_documents_keep_their_own_images_and_references() {
        let dir = tempdir().unwrap();
        let reference = "![](image_0.png)";
        let document = |data: &[u8]| {
            let mut document = ExtractedDocument::default();
            document.content = format!("a {reference} b image_0.png {reference}");
            document.images = Some(vec![make_image(0, "png", data)]);
            document
        };
        let mut documents = [document(b"first"), document(b"second")];

        for (index, document) in documents.iter_mut().enumerate() {
            let prefix = namespace_batch_images(document, index + 1);
            write_extracted_images(document.images.as_deref().unwrap(), dir.path(), &prefix).unwrap();
        }

        assert_eq!(std::fs::read(dir.path().join("doc1_image_0.png")).unwrap(), b"first");
        assert_eq!(std::fs::read(dir.path().join("doc2_image_0.png")).unwrap(), b"second");
        assert_eq!(
            documents[1].content,
            "a ![](doc2_image_0.png) b image_0.png ![](doc2_image_0.png)"
        );
    }

    #[test]
    fn rewritten_references_move_the_byte_offsets_after_them() {
        let mut document = ExtractedDocument::default();
        document.content = "![](image_0.png) tail".to_string();
        document.images = Some(vec![make_image(0, "png", b"x")]);
        document.metadata.pages = Some(xberg::PageStructure {
            total_count: 1,
            unit_type: xberg::PageUnitType::Page,
            boundaries: Some(vec![xberg::PageBoundary {
                byte_start: 0,
                byte_end: document.content.len(),
                page_number: 1,
            }]),
            pages: None,
        });

        namespace_batch_images(&mut document, 1);

        let boundary = &document.metadata.pages.unwrap().boundaries.unwrap()[0];
        assert_eq!((boundary.byte_start, boundary.byte_end), (0, document.content.len()));
    }
}

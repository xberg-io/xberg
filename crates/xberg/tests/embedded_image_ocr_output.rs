#![cfg(all(feature = "ocr", feature = "tokio-runtime"))]
#![cfg(any(feature = "html", feature = "hwpx", feature = "office", feature = "notebook"))]

mod helpers;

use std::sync::{Arc, Mutex};

#[cfg(any(feature = "hwpx", feature = "office"))]
use std::io::{Cursor, Write};

use async_trait::async_trait;
use helpers::extract_bytes_document;
use xberg::core::config::{ExtractionConfig, OcrConfig, OutputFormat};
use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};
use xberg::types::ExtractedDocument;

const OCR_TEXT: &str = "FIXED EMBEDDED IMAGE OCR TEXT";
#[cfg(any(feature = "hwpx", feature = "office"))]
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89\x00\x00\x00\nIDATx\x9cc\x00\x01\x00\x00\x05\x00\x01\r\n-\xb4\x00\x00\x00\x00IEND\xaeB`\x82";
#[cfg(any(feature = "html", feature = "office", feature = "notebook"))]
const PNG_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACklEQVR4nGMAAQAABQABDQottAAAAABJRU5ErkJggg==";

type ObservedImageDimensions = Arc<Mutex<Vec<(u32, u32)>>>;

struct FixedTextOcrBackend {
    name: &'static str,
    observed_dimensions: Option<ObservedImageDimensions>,
}

#[async_trait]
impl OcrBackend for FixedTextOcrBackend {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }

    fn supports_language(&self, _: &str) -> bool {
        true
    }

    async fn process_image(&self, image: &[u8], _: &OcrConfig) -> xberg::Result<ExtractedDocument> {
        if let Some(observed) = &self.observed_dimensions {
            let dimensions = image
                .get(0..24)
                .filter(|header| header.starts_with(b"\x89PNG\r\n\x1a\n"))
                .map(|header| {
                    (
                        u32::from_be_bytes(header[16..20].try_into().unwrap()),
                        u32::from_be_bytes(header[20..24].try_into().unwrap()),
                    )
                })
                .unwrap_or_default();
            observed.lock().unwrap().push(dimensions);
        }
        let mut document = ExtractedDocument::default();
        document.content = OCR_TEXT.to_string();
        Ok(document)
    }
}

impl Plugin for FixedTextOcrBackend {
    fn name(&self) -> &str {
        self.name
    }

    fn version(&self) -> String {
        "0.0.0".to_string()
    }

    fn initialize(&self) -> xberg::Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> xberg::Result<()> {
        Ok(())
    }
}

struct BackendGuard(&'static str);

impl Drop for BackendGuard {
    fn drop(&mut self) {
        let _ = unregister_ocr_backend(self.0);
    }
}

fn register_backend(name: &'static str) -> BackendGuard {
    register_ocr_backend(Arc::new(FixedTextOcrBackend {
        name,
        observed_dimensions: None,
    }))
    .expect("fixed OCR backend must register");
    BackendGuard(name)
}

#[cfg(all(feature = "archives", feature = "pdf", feature = "office"))]
fn register_backend_with_dimensions(name: &'static str, observed_dimensions: ObservedImageDimensions) -> BackendGuard {
    register_ocr_backend(Arc::new(FixedTextOcrBackend {
        name,
        observed_dimensions: Some(observed_dimensions),
    }))
    .expect("fixed OCR backend must register");
    BackendGuard(name)
}

fn config(backend: &str, output_format: OutputFormat) -> ExtractionConfig {
    ExtractionConfig {
        output_format,
        ocr: Some(OcrConfig {
            backend: backend.to_string(),
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    }
}

fn assert_ocr_text_once(content: &str) {
    assert_eq!(content.matches(OCR_TEXT).count(), 1, "content was {content:?}");
}

#[cfg(feature = "html")]
#[tokio::test]
async fn html_markup_outputs_should_render_inline_image_ocr_text_once() {
    const BACKEND: &str = "html-inline-image-fixed-ocr";
    let _guard = register_backend(BACKEND);
    let html = format!(
        r#"<html><body><p>Stock list</p><img alt="label" src="data:image/png;base64,{PNG_BASE64}"></body></html>"#
    );

    for output_format in [OutputFormat::Markdown, OutputFormat::Djot] {
        let result = extract_bytes_document(html.as_bytes(), "text/html", &config(BACKEND, output_format))
            .await
            .expect("HTML extraction with embedded-image OCR must succeed");

        assert_ocr_text_once(&result.content);
        assert!(result.metadata.ocr_used, "HTML image OCR marks ocr_used");
        assert_eq!(
            result.extraction_method,
            Some(xberg::types::ExtractionMethod::Mixed),
            "HTML has native text beside the OCR picture"
        );
    }
}

#[cfg(feature = "office")]
fn odp_picture_only() -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut archive = zip::ZipWriter::new(Cursor::new(&mut bytes));
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        archive.start_file("mimetype", stored).unwrap();
        archive
            .write_all(b"application/vnd.oasis.opendocument.presentation")
            .unwrap();
        archive
            .start_file("content.xml", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive
            .write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
 xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
 xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
 xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0"
 xmlns:xlink="http://www.w3.org/1999/xlink">
 <office:body><office:presentation><draw:page draw:name="page1">
  <draw:frame svg:x="1cm" svg:y="1cm" svg:width="4cm" svg:height="4cm">
   <draw:image xlink:href="Pictures/p.png" xlink:type="simple"/>
  </draw:frame>
 </draw:page></office:presentation></office:body>
</office:document-content>"#,
            )
            .unwrap();
        archive
            .start_file("META-INF/manifest.xml", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive
            .write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">
 <manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.presentation"/>
 <manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>
 <manifest:file-entry manifest:full-path="Pictures/p.png" manifest:media-type="image/png"/>
</manifest:manifest>"#,
            )
            .unwrap();
        archive
            .start_file("Pictures/p.png", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(PNG).unwrap();
        archive.finish().unwrap();
    }
    bytes
}

#[cfg(feature = "office")]
fn docx_with_picture(native_text: Option<&str>) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut archive = zip::ZipWriter::new(Cursor::new(&mut bytes));
        let options = zip::write::SimpleFileOptions::default();
        archive.start_file("[Content_Types].xml", options).unwrap();
        archive
            .write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
 <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
 <Default Extension="xml" ContentType="application/xml"/>
 <Default Extension="png" ContentType="image/png"/>
 <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#,
            )
            .unwrap();
        archive.start_file("_rels/.rels", options).unwrap();
        archive
            .write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#,
            )
            .unwrap();
        let native = native_text
            .map(|text| format!(r#"<w:p><w:r><w:t>{text}</w:t></w:r></w:p>"#))
            .unwrap_or_default();
        let document = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
 xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
 xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
 xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"
 xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
 <w:body>{native}<w:p><w:r><w:drawing><wp:inline><wp:extent cx="914400" cy="914400"/>
 <wp:docPr id="1" name="Picture 1"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
 <pic:pic><pic:blipFill><a:blip r:embed="rId5"/></pic:blipFill></pic:pic>
 </a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p></w:body>
</w:document>"#
        );
        archive.start_file("word/document.xml", options).unwrap();
        archive.write_all(document.as_bytes()).unwrap();
        archive.start_file("word/_rels/document.xml.rels", options).unwrap();
        archive
            .write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/image1.png"/>
</Relationships>"#,
            )
            .unwrap();
        archive.start_file("word/media/image1.png", options).unwrap();
        archive.write_all(PNG).unwrap();
        archive.finish().unwrap();
    }
    bytes
}

#[cfg(feature = "office")]
fn docx_with_emf(text: &str) -> Vec<u8> {
    fn record(kind: u32, payload: &[u8]) -> Vec<u8> {
        let mut bytes = kind.to_le_bytes().to_vec();
        bytes.extend_from_slice(&((payload.len() + 8) as u32).to_le_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut payload = vec![0u8; 68];
    payload[36..40].copy_from_slice(&(wide.len() as u32).to_le_bytes());
    payload[40..44].copy_from_slice(&76u32.to_le_bytes());
    payload.extend(wide.iter().flat_map(|value| value.to_le_bytes()));
    payload.resize(payload.len().next_multiple_of(4), 0);
    let mut emf = vec![0u8; 88];
    emf[0..4].copy_from_slice(&1u32.to_le_bytes());
    emf[4..8].copy_from_slice(&88u32.to_le_bytes());
    emf[40..44].copy_from_slice(b" EMF");
    emf[44..48].copy_from_slice(&0x0001_0000u32.to_le_bytes());
    emf[52..56].copy_from_slice(&3u32.to_le_bytes());
    emf[56..58].copy_from_slice(&16u16.to_le_bytes());
    emf.extend(record(84, &payload));
    emf.extend(record(14, &[0u8; 12]));
    let size = emf.len() as u32;
    emf[48..52].copy_from_slice(&size.to_le_bytes());

    let mut bytes = Vec::new();
    {
        let mut archive = zip::ZipWriter::new(Cursor::new(&mut bytes));
        let options = zip::write::SimpleFileOptions::default();
        archive.start_file("[Content_Types].xml", options).unwrap();
        archive
            .write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
 <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
 <Default Extension="xml" ContentType="application/xml"/>
 <Default Extension="emf" ContentType="image/x-emf"/>
 <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#,
            )
            .unwrap();
        archive.start_file("_rels/.rels", options).unwrap();
        archive
            .write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#,
            )
            .unwrap();
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
 xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
 xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
 xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"
 xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
 <w:body><w:p><w:r><w:drawing><wp:inline><wp:extent cx="914400" cy="914400"/>
 <wp:docPr id="1" name="p"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
 <pic:pic><pic:blipFill><a:blip r:embed="rId5"/></pic:blipFill></pic:pic>
 </a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p></w:body>
</w:document>"#;
        archive.start_file("word/document.xml", options).unwrap();
        archive.write_all(document.as_bytes()).unwrap();
        archive.start_file("word/_rels/document.xml.rels", options).unwrap();
        archive
            .write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/p.emf"/>
</Relationships>"#,
            )
            .unwrap();
        archive.start_file("word/media/p.emf", options).unwrap();
        archive.write_all(&emf).unwrap();
        archive.finish().unwrap();
    }
    bytes
}

#[cfg(feature = "office")]
#[tokio::test]
async fn metafile_text_does_not_report_ocr() {
    let text = "SILVER HERON FROM VECTOR RECORDS";
    let result = extract_bytes_document(
        &docx_with_emf(text),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        &config("tesseract", OutputFormat::Plain),
    )
    .await
    .expect("DOCX with EMF text extraction must succeed");
    assert_eq!(result.content.trim(), text);
    assert!(!result.metadata.ocr_used, "metafile records are native text");
    assert_eq!(result.extraction_method, Some(xberg::types::ExtractionMethod::Native));
}

#[cfg(feature = "office")]
#[tokio::test]
async fn picture_only_odp_and_docx_report_ocr_used_and_ocr_method() {
    const BACKEND: &str = "office-picture-only-fixed-ocr";
    let _guard = register_backend(BACKEND);
    for (bytes, mime, name) in [
        (
            odp_picture_only(),
            "application/vnd.oasis.opendocument.presentation",
            "odp",
        ),
        (
            docx_with_picture(None),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "docx",
        ),
    ] {
        let result = extract_bytes_document(&bytes, mime, &config(BACKEND, OutputFormat::Plain))
            .await
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_ocr_text_once(&result.content);
        assert!(result.metadata.ocr_used, "{name}: OCR text must set ocr_used");
        assert_eq!(
            result.extraction_method,
            Some(xberg::types::ExtractionMethod::Ocr),
            "{name}: picture-only OCR extraction"
        );
    }
}

#[cfg(feature = "office")]
#[tokio::test]
async fn odp_and_docx_with_native_text_and_ocr_picture_report_mixed() {
    const BACKEND: &str = "office-mixed-picture-fixed-ocr";
    let _guard = register_backend(BACKEND);
    let odp = {
        let mut bytes = Vec::new();
        let mut archive = zip::ZipWriter::new(Cursor::new(&mut bytes));
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        archive.start_file("mimetype", stored).unwrap();
        archive
            .write_all(b"application/vnd.oasis.opendocument.presentation")
            .unwrap();
        archive
            .start_file("content.xml", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:xlink="http://www.w3.org/1999/xlink">
<office:body><office:presentation><draw:page draw:name="page1">
<draw:frame><draw:text-box><text:p>Native slide text</text:p></draw:text-box></draw:frame>
<draw:frame svg:x="1cm" svg:y="1cm" svg:width="4cm" svg:height="4cm"><draw:image xlink:href="Pictures/p.png" xlink:type="simple"/></draw:frame>
</draw:page></office:presentation></office:body></office:document-content>"#,
        ).unwrap();
        archive
            .start_file("Pictures/p.png", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(PNG).unwrap();
        archive.finish().unwrap();
        bytes
    };
    for (bytes, mime, name) in [
        (odp, "application/vnd.oasis.opendocument.presentation", "odp"),
        (
            docx_with_picture(Some("Native document text")),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "docx",
        ),
    ] {
        let result = extract_bytes_document(&bytes, mime, &config(BACKEND, OutputFormat::Plain))
            .await
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_ocr_text_once(&result.content);
        assert!(result.metadata.ocr_used, "{name}");
        assert_eq!(
            result.extraction_method,
            Some(xberg::types::ExtractionMethod::Mixed),
            "{name}"
        );
    }
}

#[cfg(feature = "office")]
#[tokio::test]
async fn epub_markup_outputs_should_render_spine_image_ocr_text_once() {
    const BACKEND: &str = "epub-spine-image-fixed-ocr";
    let _guard = register_backend(BACKEND);

    let epub = epub_with_inline_image();
    for output_format in [OutputFormat::Markdown, OutputFormat::Djot] {
        let result = extract_bytes_document(&epub, "application/epub+zip", &config(BACKEND, output_format))
            .await
            .expect("EPUB extraction with embedded-image OCR must succeed");

        assert_ocr_text_once(&result.content);
    }
}

#[cfg(feature = "office")]
#[tokio::test]
async fn fictionbook_markdown_should_render_binary_image_ocr_text_once() {
    const BACKEND: &str = "fictionbook-binary-image-fixed-ocr";
    let _guard = register_backend(BACKEND);
    let fictionbook = format!(
        r##"<FictionBook><body><section><p>Stock list</p><image l:href="#label.png"/></section></body><binary id="label.png" content-type="image/png">{PNG_BASE64}</binary></FictionBook>"##
    );

    let result = extract_bytes_document(
        fictionbook.as_bytes(),
        "application/x-fictionbook+xml",
        &config(BACKEND, OutputFormat::Markdown),
    )
    .await
    .expect("FictionBook extraction with embedded-image OCR must succeed");

    assert_ocr_text_once(&result.content);
}

#[cfg(feature = "office")]
#[tokio::test]
async fn rtf_outputs_should_render_primary_property_group_image_ocr_text_once() {
    const BACKEND: &str = "rtf-property-image-fixed-ocr";
    let _guard = register_backend(BACKEND);
    let image_hex = hex::encode(PNG);
    let rtf = format!(
        concat!(
            r"{{\rtf1 Stock list\par ",
            r"{{\*\shppict{{\pict{{\*\picprop{{\sp{{\sn wzDescription}}{{\sv label}}}}}}",
            r"\pngblip {0}}}}}",
            "\\\r\n  ",
            r"{{\nonshppict{{\pict\pngblip {0}}}}}",
            r"\par }}"
        ),
        image_hex
    );

    for output_format in [
        OutputFormat::Plain,
        OutputFormat::Markdown,
        OutputFormat::Djot,
        OutputFormat::Html,
    ] {
        let result = extract_bytes_document(rtf.as_bytes(), "application/rtf", &config(BACKEND, output_format))
            .await
            .expect("RTF extraction with embedded-image OCR must succeed");

        assert_ocr_text_once(&result.content);
    }
}

#[cfg(feature = "hwpx")]
#[tokio::test]
async fn hwpx_outputs_should_render_extensionless_image_reference_ocr_text_once() {
    const BACKEND: &str = "hwpx-extensionless-image-fixed-ocr";
    let _guard = register_backend(BACKEND);
    let hwpx = hwpx_with_extensionless_image_reference();

    for output_format in [
        OutputFormat::Plain,
        OutputFormat::Markdown,
        OutputFormat::Djot,
        OutputFormat::Html,
    ] {
        let result = extract_bytes_document(&hwpx, "application/haansofthwpx", &config(BACKEND, output_format))
            .await
            .expect("HWPX extraction with embedded-image OCR must succeed");

        assert_ocr_text_once(&result.content);
    }
}

#[cfg(feature = "notebook")]
#[tokio::test]
async fn jupyter_outputs_should_render_attachment_and_output_ocr_text_once_each() {
    const BACKEND: &str = "jupyter-images-fixed-ocr";
    let _guard = register_backend(BACKEND);
    let notebook = serde_json::json!({
        "cells": [
            {
                "cell_type": "markdown",
                "metadata": {},
                "source": [
                    "![inline](data:image/png;base64,",
                    PNG_BASE64,
                    ")\n\n![label](attachment:label.png)"
                ],
                "attachments": {"label.png": {"image/png": PNG_BASE64}}
            },
            {
                "cell_type": "code",
                "execution_count": 1,
                "metadata": {},
                "source": ["show()"],
                "outputs": [{
                    "output_type": "display_data",
                    "metadata": {},
                    "data": {"image/png": PNG_BASE64}
                }]
            }
        ],
        "metadata": {},
        "nbformat": 4,
        "nbformat_minor": 5
    });

    let notebook = serde_json::to_vec(&notebook).expect("notebook must serialize");
    for output_format in [
        OutputFormat::Plain,
        OutputFormat::Markdown,
        OutputFormat::Djot,
        OutputFormat::Html,
    ] {
        let result = extract_bytes_document(&notebook, "application/x-ipynb+json", &config(BACKEND, output_format))
            .await
            .expect("Jupyter extraction with embedded-image OCR must succeed");

        assert_eq!(
            result.content.matches(OCR_TEXT).count(),
            3,
            "content was {:?}",
            result.content
        );
    }
}
#[cfg(feature = "office")]
fn epub_with_inline_image() -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut archive = zip::ZipWriter::new(Cursor::new(&mut bytes));
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        archive.start_file("mimetype", stored).unwrap();
        archive.write_all(b"application/epub+zip").unwrap();
        for (path, content) in [
            (
                "META-INF/container.xml",
                br#"<?xml version="1.0"?><container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#.as_slice(),
            ),
            (
                "OEBPS/content.opf",
                br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier>id</dc:identifier><dc:title>Stock</dc:title><dc:language>en</dc:language></metadata><manifest><item id="c1" href="chapter.xhtml" media-type="application/xhtml+xml"/><item id="p1" href="label.png" media-type="image/png"/></manifest><spine><itemref idref="c1"/></spine></package>"#.as_slice(),
            ),
            (
                "OEBPS/chapter.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>Stock list</p><img src="label.png"/></body></html>"#.as_slice(),
            ),
        ] {
            archive.start_file(path, zip::write::SimpleFileOptions::default()).unwrap();
            archive.write_all(content).unwrap();
        }
        archive
            .start_file("OEBPS/label.png", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(PNG).unwrap();
        archive.finish().unwrap();
    }
    bytes
}

#[cfg(feature = "hwpx")]
fn hwpx_with_extensionless_image_reference() -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut archive = zip::ZipWriter::new(Cursor::new(&mut bytes));
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        archive.start_file("mimetype", stored).unwrap();
        archive.write_all(b"application/hwp+zip").unwrap();

        for (path, content) in [
            (
                "Contents/content.hpf",
                br#"<?xml version="1.0" encoding="UTF-8"?>
<opf:package xmlns:opf="http://www.idpf.org/2007/opf">
  <opf:manifest>
    <opf:item id="section0" href="Contents/section0.xml" media-type="application/xml"/>
    <opf:item id="BIN0001" href="BinData/BIN0001.png" media-type="image/png"/>
  </opf:manifest>
  <opf:spine><opf:itemref idref="section0"/></opf:spine>
</opf:package>"#
                    .as_slice(),
            ),
            (
                "Contents/section0.xml",
                br#"<?xml version="1.0" encoding="UTF-8"?>
<hp:sec xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph"
        xmlns:hc="http://www.hancom.co.kr/hwpml/2011/core">
  <hp:p><hp:run><hp:t>Stock list</hp:t><hp:pic><hc:img binaryItemIDRef="BIN0001"/></hp:pic></hp:run></hp:p>
</hp:sec>"#
                    .as_slice(),
            ),
        ] {
            archive
                .start_file(path, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(content).unwrap();
        }
        archive
            .start_file("BinData/BIN0001.png", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(PNG).unwrap();
        archive.finish().unwrap();
    }
    bytes
}

#[cfg(all(feature = "archives", feature = "pdf", feature = "office"))]
fn pdf_with_native_text_and_picture() -> Vec<u8> {
    use lopdf::{Document, Object, Stream, dictionary};

    let mut document = Document::with_version("1.7");
    let pages = document.new_object_id();
    let font = document.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    let image = document.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => 220, "Height" => 160,
            "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8,
        },
        vec![0; 220 * 160 * 3],
    ));
    let paint = b"BT /F1 12 Tf 20 250 Td (This document contains enough native text to establish a usable text layer.) Tj 0 -18 Td (The picture is a separate embedded object and not a scanned page.) Tj ET q 110 0 0 80 20 100 cm /Im0 Do Q";
    let content = document.add_object(Stream::new(dictionary! {}, paint.to_vec()));
    let page = document.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages,
        "MediaBox" => vec![Object::Integer(0), Object::Integer(0), Object::Integer(400), Object::Integer(300)],
        "Contents" => content, "Resources" => dictionary! { "Font" => dictionary! { "F1" => font }, "XObject" => dictionary! { "Im0" => image } },
    });
    document.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1 }),
    );
    let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    document.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

#[cfg(all(feature = "archives", feature = "pdf", feature = "office"))]
fn archive_with_members(members: &[(&str, &[u8])]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut archive = zip::ZipWriter::new(Cursor::new(&mut bytes));
    for (name, body) in members {
        archive
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(body).unwrap();
    }
    archive.finish().unwrap();
    bytes
}

#[cfg(all(feature = "archives", feature = "pdf", feature = "office"))]
#[tokio::test]
async fn archive_member_image_ocr_follows_mime_rules_including_nested_archives() {
    use std::collections::HashMap;
    use xberg::core::config::ImageExtractionConfig;

    const BACKEND: &str = "archive-member-image-ocr-fixed";
    const DOCX: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
    let _guard = register_backend(BACKEND);
    let pdf = pdf_with_native_text_and_picture();
    let docx = docx_with_picture(Some("Native document text"));
    let nested = archive_with_members(&[("inner.docx", &docx)]);
    let archive = archive_with_members(&[("a.bin", &pdf), ("b.docx", &docx), ("nested.zip", &nested)]);

    for (fallback, rules, expected) in [
        (true, vec![], (true, true, true)),
        (
            true,
            vec![("application/pdf", false), ("application/zip", false)],
            (false, true, true),
        ),
        (
            false,
            vec![("application/docx", true), ("application/zip", true)],
            (false, true, true),
        ),
        (false, vec![("application/zip", true)], (false, false, false)),
        (
            true,
            vec![("application/pdf", true), (DOCX, false)],
            (true, false, false),
        ),
    ] {
        let config = ExtractionConfig {
            images: Some(ImageExtractionConfig {
                run_ocr_on_images: fallback,
                archive_member_image_ocr: rules
                    .into_iter()
                    .map(|(mime, enabled)| (mime.to_string(), enabled))
                    .collect::<HashMap<_, _>>(),
                ..Default::default()
            }),
            ocr_near_empty_fallback: Some(false),
            ocr_scanned_page_quality_gate: Some(false),
            ..config(BACKEND, OutputFormat::Plain)
        };
        let result = extract_bytes_document(&archive, "application/zip", &config)
            .await
            .expect("extract archive");
        let member = |name: &str| {
            result
                .children
                .iter()
                .find(|entry| entry.path == name)
                .expect("member exists")
        };
        let inner = member("nested.zip")
            .result
            .children
            .iter()
            .find(|entry| entry.path == "inner.docx")
            .expect("nested member exists");
        let has_ocr = |content: &str| content.contains(OCR_TEXT);
        assert_eq!(
            (
                has_ocr(&member("a.bin").result.content),
                has_ocr(&member("b.docx").result.content),
                has_ocr(&inner.result.content)
            ),
            expected,
            "fallback={fallback}, config={:?}",
            config.images.as_ref().unwrap().archive_member_image_ocr
        );
    }
}

#[cfg(all(feature = "archives", feature = "pdf", feature = "office"))]
#[tokio::test]
async fn archive_member_rule_can_disable_explicit_inline_pdf_ocr() {
    use std::collections::HashMap;
    use xberg::core::config::{ImageExtractionConfig, PdfConfig};

    const BACKEND: &str = "archive-inline-pdf-image-ocr-fixed";
    let _guard = register_backend(BACKEND);
    let pdf = pdf_with_native_text_and_picture();
    let archive = archive_with_members(&[("a.pdf", &pdf)]);

    for enabled in [true, false] {
        let config = ExtractionConfig {
            ocr_embedded_images: Some(false),
            pdf_options: Some(PdfConfig {
                ocr_inline_images: true,
                ..Default::default()
            }),
            images: Some(ImageExtractionConfig {
                extract_images: true,
                archive_member_image_ocr: HashMap::from([("application/pdf".to_string(), enabled)]),
                ..Default::default()
            }),
            ocr_near_empty_fallback: Some(false),
            ocr_scanned_page_quality_gate: Some(false),
            ..config(BACKEND, OutputFormat::Plain)
        };
        let result = extract_bytes_document(&archive, "application/zip", &config)
            .await
            .expect("extract archive");
        let [member] = result.children.as_slice() else {
            panic!("expected a single PDF member");
        };
        assert!(
            !member.result.images.is_empty(),
            "expected the PDF picture to be extracted"
        );
        assert_eq!(
            member.result.images.iter().any(|picture| {
                picture
                    .ocr_result
                    .as_ref()
                    .is_some_and(|ocr| ocr.content.contains(OCR_TEXT))
            }),
            enabled,
        );
    }
}

#[cfg(all(feature = "archives", feature = "pdf", feature = "office"))]
#[tokio::test]
async fn archive_member_inline_ocr_veto_preserves_native_pdf_text_and_image_extraction() {
    use std::collections::HashMap;
    use xberg::core::config::{ImageExtractionConfig, PdfConfig};

    const BACKEND: &str = "archive-inline-pdf-geometry-fixed";
    let observed_dimensions = Arc::new(Mutex::new(Vec::new()));
    let _guard = register_backend_with_dimensions(BACKEND, observed_dimensions.clone());
    let pdf = pdf_with_native_text_and_picture();
    let archive = archive_with_members(&[("a.pdf", &pdf)]);
    let mut native_read: Option<(String, Vec<_>)> = None;

    for (member_rule, expected_reads) in [(None, 0), (Some(false), 0), (Some(true), 1)] {
        observed_dimensions.lock().unwrap().clear();
        let config = ExtractionConfig {
            ocr_embedded_images: Some(false),
            pdf_options: Some(PdfConfig {
                ocr_inline_images: member_rule.is_some(),
                ..Default::default()
            }),
            images: Some(ImageExtractionConfig {
                extract_images: true,
                archive_member_image_ocr: member_rule.map_or_else(HashMap::new, |enabled| {
                    HashMap::from([("application/pdf".to_string(), enabled)])
                }),
                ..Default::default()
            }),
            ocr_near_empty_fallback: Some(false),
            ocr_scanned_page_quality_gate: Some(false),
            ..config(BACKEND, OutputFormat::Plain)
        };
        let result = extract_bytes_document(&archive, "application/zip", &config)
            .await
            .expect("extract archive");
        let [member] = result.children.as_slice() else {
            panic!("expected a single PDF member");
        };
        assert!(
            member
                .result
                .content
                .contains("This document contains enough native text"),
            "native body text must remain available when inline OCR is vetoed"
        );
        assert!(
            member
                .result
                .content
                .contains("The picture is a separate embedded object"),
            "native text after the picture must remain available when inline OCR is vetoed"
        );
        assert!(
            !member.result.images.is_empty(),
            "the public image extraction request remains active"
        );
        let reads = observed_dimensions.lock().unwrap();
        assert_eq!(
            reads.len(),
            expected_reads,
            "the PDF image OCR callback must follow the member rule"
        );
        for &(width, height) in reads.iter() {
            assert!(width > 0 && height > 0, "OCR input must be a decoded image");
            let aspect = f64::from(width) / f64::from(height);
            assert!(
                (1.35..1.40).contains(&aspect),
                "only the 220x160 PDF picture may be read, got {width}x{height}"
            );
        }
        drop(reads);
        let content = &member.result.content;
        let pictures: Vec<_> = member
            .result
            .images
            .iter()
            .map(|picture| (picture.data.clone(), picture.width, picture.height, picture.page_number))
            .collect();
        if let Some((expected_text, expected_pictures)) = &native_read {
            assert_eq!(
                &pictures, expected_pictures,
                "member rule must preserve the extracted pictures"
            );
            if member_rule == Some(true) {
                let native_body = content
                    .strip_suffix(&format!("\n\n{OCR_TEXT}"))
                    .expect("enabled inline OCR must append one separate block to the native body");
                // Structured Plain output can join physical lines within a native paragraph.
                assert!(
                    native_body.split_whitespace().eq(expected_text.split_whitespace()),
                    "the enabled read must retain every native token in order"
                );
            } else {
                assert_eq!(content, expected_text, "the veto must preserve the exact native body");
                assert_eq!(
                    member.result.extraction_method,
                    Some(xberg::types::ExtractionMethod::Native)
                );
            }
        } else {
            assert!(!content.contains(OCR_TEXT));
            assert_eq!(
                member.result.extraction_method,
                Some(xberg::types::ExtractionMethod::Native)
            );
            native_read = Some((content.clone(), pictures));
        }
    }
}

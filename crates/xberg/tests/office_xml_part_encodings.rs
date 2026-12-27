//! An XML part of an office package may start with a UTF-8 byte order mark or be stored as UTF-16
//! (ECMA-376 Part 2 allows both encodings). Each test extracts a package whose parts are plain
//! UTF-8, stores one part at a time in another encoding, and expects the same result.

#![cfg(all(feature = "office", feature = "excel"))]

mod helpers;
use helpers::{extract_bytes_document_blocking, extract_uri_document_blocking};

use std::io::{Cursor, Write};
use std::panic::AssertUnwindSafe;
use xberg::core::config::{ContentFilterConfig, ExtractionConfig, PageConfig, SpreadsheetConfig};
use xberg::extractors::security::SecurityLimits;
use zip::write::{SimpleFileOptions, ZipWriter};

const WML: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const RELS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PACKAGE_RELS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const CONTENT_TYPES: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const PML: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const DML: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const SML: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const ODF: &str = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xlink="http://www.w3.org/1999/xlink""#;

const DOCX_MIME: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
const PPTX_MIME: &str = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
const XLSX_MIME: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
const ODT_MIME: &str = "application/vnd.oasis.opendocument.text";
const ODP_MIME: &str = "application/vnd.oasis.opendocument.presentation";
const ODS_MIME: &str = "application/vnd.oasis.opendocument.spreadsheet";
const XLSM_MIME: &str = "application/vnd.ms-excel.sheet.macroEnabled.12";
const XLTM_MIME: &str = "application/vnd.ms-excel.template.macroEnabled.12";
const XLAM_MIME: &str = "application/vnd.ms-excel.addin.macroEnabled.12";
const XLSB_MIME: &str = "application/vnd.ms-excel.sheet.binary.macroEnabled.12";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Encoding {
    Utf8Bom,
    /// A UTF-8 byte order mark on a part without an XML declaration.
    Utf8BomNoDeclaration,
    Utf16Le,
    Utf16Be,
}

const ENCODINGS: [Encoding; 4] = [
    Encoding::Utf8Bom,
    Encoding::Utf8BomNoDeclaration,
    Encoding::Utf16Le,
    Encoding::Utf16Be,
];

type Parts = Vec<(&'static str, String)>;

const DECLARATION: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;

fn encode(xml: &str, encoding: Encoding) -> Vec<u8> {
    let utf16 = || {
        format!("\u{FEFF}{xml}")
            .replace("encoding=\"UTF-8\"", "encoding=\"UTF-16\"")
            .encode_utf16()
            .collect::<Vec<_>>()
    };
    match encoding {
        Encoding::Utf8Bom => format!("\u{FEFF}{xml}").into_bytes(),
        Encoding::Utf8BomNoDeclaration => {
            let body = xml.strip_prefix(DECLARATION).expect("every XML part is declared");
            format!("\u{FEFF}{body}").into_bytes()
        }
        Encoding::Utf16Le => utf16().into_iter().flat_map(u16::to_le_bytes).collect(),
        Encoding::Utf16Be => utf16().into_iter().flat_map(u16::to_be_bytes).collect(),
    }
}

fn package(parts: &Parts, encoding_of: impl Fn(&str) -> Option<Encoding>) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, body) in parts {
        zip.start_file(*name, SimpleFileOptions::default()).expect("zip entry");
        let bytes = if *name == "mimetype" {
            body.clone().into_bytes()
        } else {
            let xml = format!("{DECLARATION}{body}");
            match encoding_of(name) {
                Some(encoding) => encode(&xml, encoding),
                None => xml.into_bytes(),
            }
        };
        zip.write_all(&bytes).expect("zip write");
    }
    zip.finish().expect("zip finish").into_inner()
}

fn config() -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        content_filter: Some(ContentFilterConfig {
            include_headers: true,
            include_footers: true,
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// Everything the caller sees of one extraction.
fn extract(bytes: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<serde_json::Value, String> {
    let document = extract_bytes_document_blocking(bytes, mime_type, config).map_err(|error| error.to_string())?;
    serde_json::to_value(document).map_err(|error| error.to_string())
}

/// Extract `parts` with one part, then with every part, in each encoding, and collect what differs
/// from the UTF-8 package. `markers` must all be in the UTF-8 result, so each part is really read.
fn assert_encodings_read_alike(label: &str, parts: &Parts, mime_type: &str, markers: &[&str]) {
    assert_encodings_read_alike_with(label, parts, mime_type, markers, &config());
}

fn assert_encodings_read_alike_with(
    label: &str,
    parts: &Parts,
    mime_type: &str,
    markers: &[&str],
    config: &ExtractionConfig,
) {
    let expected = extract(&package(parts, |_| None), mime_type, config).expect("the UTF-8 package extracts");
    let expected_text = expected.to_string();
    for marker in markers {
        assert!(
            expected_text.contains(marker),
            "{label}: {marker:?} missing from {expected_text}"
        );
    }

    let mut failures = Vec::new();
    for encoding in ENCODINGS {
        let names = parts.iter().map(|(name, _)| *name).filter(|name| *name != "mimetype");
        for target in names.map(Some).chain([None]) {
            let bytes = package(parts, |name| {
                target.is_none_or(|target| target == name).then_some(encoding)
            });
            let part = target.unwrap_or("every part");
            match std::panic::catch_unwind(AssertUnwindSafe(|| extract(&bytes, mime_type, config))) {
                Ok(Ok(actual)) if actual == expected => {}
                Ok(Ok(_)) => failures.push(format!("{encoding:?} {part}: different output")),
                Ok(Err(error)) => failures.push(format!("{encoding:?} {part}: {error}")),
                Err(_) => failures.push(format!("{encoding:?} {part}: panicked")),
            }
        }
    }
    assert!(failures.is_empty(), "{label}:\n{}", failures.join("\n"));
}

/// A DOCX that reaches every part the extractor reads, with WordprocessingML bound to `p`.
fn docx_parts(p: &str) -> Parts {
    let ns = format!(r#"xmlns:{p}="{WML}" xmlns:r="{RELS}""#);
    let para = |text: &str| format!("<{p}:p><{p}:r><{p}:t>{text}</{p}:t></{p}:r></{p}:p>");
    let rel = |id: u32, kind: &str, target: &str| {
        format!(r#"<Relationship Id="rId{id}" Type="{RELS}/{kind}" Target="{target}"/>"#)
    };
    let mut parts = vec![
        (
            "[Content_Types].xml",
            format!(
                r#"<Types xmlns="{CONTENT_TYPES}"><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="{DOCX_MIME}.main+xml"/></Types>"#
            ),
        ),
        (
            "_rels/.rels",
            format!(
                r#"<Relationships xmlns="{PACKAGE_RELS}">{}</Relationships>"#,
                rel(1, "officeDocument", "word/document.xml")
            ),
        ),
        (
            "word/_rels/document.xml.rels",
            format!(
                r#"<Relationships xmlns="{PACKAGE_RELS}">{}{}{}{}</Relationships>"#,
                rel(1, "header", "header1.xml"),
                rel(2, "footer", "footer1.xml"),
                rel(3, "settings", "settings.xml"),
                rel(4, "header", "header2.xml"),
            ),
        ),
        (
            "word/document.xml",
            format!(
                r#"<{p}:document {ns}><{p}:body><{p}:p><{p}:pPr><{p}:pStyle {p}:val="Kapitel"/></{p}:pPr><{p}:r><{p}:t>Überschrift</{p}:t></{p}:r></{p}:p><{p}:p><{p}:pPr><{p}:numPr><{p}:ilvl {p}:val="0"/><{p}:numId {p}:val="1"/></{p}:numPr></{p}:pPr><{p}:r><{p}:t>Körper ä</{p}:t></{p}:r><{p}:r><{p}:footnoteReference {p}:id="2"/></{p}:r><{p}:r><{p}:endnoteReference {p}:id="2"/></{p}:r><{p}:r><{p}:commentReference {p}:id="0"/></{p}:r></{p}:p><{p}:p><{p}:r><{p}:pict><v:shape xmlns:v="urn:schemas-microsoft-com:vml"><v:textbox><{p}:txbxContent>{}</{p}:txbxContent></v:textbox></v:shape></{p}:pict></{p}:r></{p}:p><{p}:sectPr><{p}:headerReference {p}:type="default" r:id="rId1"/><{p}:headerReference {p}:type="even" r:id="rId4"/><{p}:footerReference {p}:type="default" r:id="rId2"/></{p}:sectPr></{p}:body></{p}:document>"#,
                para("Textfeld ö")
            ),
        ),
        (
            "word/styles.xml",
            format!(
                r#"<{p}:styles {ns}><{p}:style {p}:type="paragraph" {p}:styleId="Kapitel"><{p}:name {p}:val="heading 1"/><{p}:pPr><{p}:outlineLvl {p}:val="0"/></{p}:pPr></{p}:style></{p}:styles>"#
            ),
        ),
        (
            "word/numbering.xml",
            format!(
                r#"<{p}:numbering {ns}><{p}:abstractNum {p}:abstractNumId="0"><{p}:lvl {p}:ilvl="0"><{p}:start {p}:val="7"/><{p}:numFmt {p}:val="decimal"/><{p}:lvlText {p}:val="Nr. %1:"/></{p}:lvl></{p}:abstractNum><{p}:num {p}:numId="1"><{p}:abstractNumId {p}:val="0"/></{p}:num></{p}:numbering>"#
            ),
        ),
        (
            "word/settings.xml",
            format!("<{p}:settings {ns}><{p}:evenAndOddHeaders/></{p}:settings>"),
        ),
        (
            "word/theme/theme1.xml",
            format!(r#"<a:theme xmlns:a="{DML}" name="Büro"><a:themeElements/></a:theme>"#),
        ),
        (
            "docProps/core.xml",
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Kerntitel é</dc:title></cp:coreProperties>"#.to_owned(),
        ),
        (
            "docProps/app.xml",
            r#"<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties"><Application>Anwendung é</Application></Properties>"#.to_owned(),
        ),
        (
            "docProps/custom.xml",
            r#"<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/custom-properties" xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes"><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="Eigen"><vt:lpwstr>Eigenwert é</vt:lpwstr></property></Properties>"#.to_owned(),
        ),
    ];
    let body = |root: &str, inner: String| format!("<{p}:{root} {ns}>{inner}</{p}:{root}>");
    parts.push(("word/header1.xml", body("hdr", para("Kopfzeile é"))));
    parts.push(("word/header2.xml", body("hdr", para("Gerade Kopfzeile é"))));
    parts.push(("word/footer1.xml", body("ftr", para("Fußzeile é"))));
    for (name, root, element, text) in [
        ("word/footnotes.xml", "footnotes", "footnote", "Fußnote é"),
        ("word/endnotes.xml", "endnotes", "endnote", "Endnote é"),
    ] {
        let note = format!(r#"<{p}:{element} {p}:id="2">{}</{p}:{element}>"#, para(text));
        parts.push((name, body(root, note)));
    }
    let comment = format!(
        r#"<{p}:comment {p}:id="0" {p}:author="Prüfer">{}</{p}:comment>"#,
        para("Kommentar é")
    );
    parts.push(("word/comments.xml", body("comments", comment)));
    parts
}

const DOCX_MARKERS: [&str; 13] = [
    "Überschrift",
    "Körper ä",
    "Textfeld ö",
    "Nr. 7:",
    "Kopfzeile é",
    "Gerade Kopfzeile é",
    "Fußzeile é",
    "Fußnote é",
    "Endnote é",
    "Kommentar é",
    "Kerntitel é",
    "Anwendung é",
    "Eigenwert é",
];

/// The parser rewrites element names when WordprocessingML has another prefix than `w`. That
/// rewrite cut the part at offsets that did not count the byte order mark, so the XML declaration
/// lost its `?>` and the extraction failed.
#[test]
fn docx_parts_with_another_prefix_read_alike_in_every_encoding() {
    assert_encodings_read_alike("docx x:", &docx_parts("x"), DOCX_MIME, &DOCX_MARKERS);
}

#[test]
fn docx_parts_with_the_usual_prefix_read_alike_in_every_encoding() {
    assert_encodings_read_alike("docx w:", &docx_parts("w"), DOCX_MIME, &DOCX_MARKERS);
}

#[test]
fn pptx_parts_read_alike_in_every_encoding() {
    let ns = format!(r#"xmlns:p="{PML}" xmlns:a="{DML}" xmlns:r="{RELS}""#);
    let shape = |text: &str| {
        format!(
            r#"<p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr id="2" name="T"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>"#
        )
    };
    let parts: Parts = vec![
        (
            "[Content_Types].xml",
            format!(
                r#"<Types xmlns="{CONTENT_TYPES}"><Override PartName="/ppt/presentation.xml" ContentType="{PPTX_MIME}.main+xml"/></Types>"#
            ),
        ),
        (
            "ppt/presentation.xml",
            format!(
                r#"<p:presentation {ns}><p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst><p:extLst><p:ext uri="{{521415D9-36F7-43E2-AB2F-B90AF26B5E84}}"><p14:sectionLst xmlns:p14="http://schemas.microsoft.com/office/powerpoint/2010/main"><p14:section name="Abschnitt é" id="{{00000000-0000-0000-0000-000000000001}}"><p14:sectionSldIdLst><p14:sectionSldId id="256"/></p14:sectionSldIdLst></p14:section></p14:sectionLst></p:ext></p:extLst></p:presentation>"#
            ),
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            format!(
                r#"<Relationships xmlns="{PACKAGE_RELS}"><Relationship Id="rId1" Type="{RELS}/slide" Target="slides/slide1.xml"/></Relationships>"#
            ),
        ),
        ("ppt/slides/slide1.xml", format!("<p:sld {ns}>{}</p:sld>", shape("Folie é"))),
        (
            "ppt/slides/_rels/slide1.xml.rels",
            format!(
                r#"<Relationships xmlns="{PACKAGE_RELS}"><Relationship Id="rId1" Type="{RELS}/notesSlide" Target="../notesSlides/notesSlide1.xml"/><Relationship Id="rId2" Type="{RELS}/comments" Target="../comments/comment1.xml"/></Relationships>"#
            ),
        ),
        (
            "ppt/notesSlides/notesSlide1.xml",
            format!("<p:notes {ns}>{}</p:notes>", shape("Notiz é")),
        ),
        (
            "ppt/commentAuthors.xml",
            format!(r#"<p:cmAuthorLst {ns}><p:cmAuthor id="0" name="Prüfer"/></p:cmAuthorLst>"#),
        ),
        (
            "ppt/comments/comment1.xml",
            format!(
                r#"<p:cmLst {ns}><p:cm authorId="0" idx="1"><p:pos x="0" y="0"/><p:text>Kommentar é</p:text></p:cm></p:cmLst>"#
            ),
        ),
        (
            "docProps/core.xml",
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Kerntitel é</dc:title></cp:coreProperties>"#.to_owned(),
        ),
    ];
    assert_encodings_read_alike(
        "pptx",
        &parts,
        PPTX_MIME,
        &[
            "Folie é",
            "Notiz é",
            "Abschnitt é",
            "Prüfer",
            "Kommentar é",
            "Kerntitel é",
        ],
    );
}

fn xlsx_parts() -> Parts {
    vec![
        (
            "[Content_Types].xml",
            format!(
                r#"<Types xmlns="{CONTENT_TYPES}"><Override PartName="/xl/workbook.xml" ContentType="{XLSX_MIME}.main+xml"/></Types>"#
            ),
        ),
        (
            "_rels/.rels",
            format!(
                r#"<Relationships xmlns="{PACKAGE_RELS}"><Relationship Id="rId1" Type="{RELS}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
            ),
        ),
        (
            "xl/workbook.xml",
            format!(
                r#"<workbook xmlns="{SML}" xmlns:r="{RELS}"><sheets><sheet name="Blatt é" sheetId="1" r:id="rId1"/></sheets></workbook>"#
            ),
        ),
        (
            "xl/_rels/workbook.xml.rels",
            format!(
                r#"<Relationships xmlns="{PACKAGE_RELS}"><Relationship Id="rId1" Type="{RELS}/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="{RELS}/sharedStrings" Target="sharedStrings.xml"/><Relationship Id="rId3" Type="{RELS}/styles" Target="styles.xml"/></Relationships>"#
            ),
        ),
        (
            "xl/worksheets/sheet1.xml",
            format!(
                r#"<worksheet xmlns="{SML}"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row><row r="2" hidden="1"><c r="A2" t="s"><v>2</v></c></row><row r="3"><c r="A3" s="1"><v>45292</v></c><c r="B3"><v>12</v></c></row></sheetData></worksheet>"#
            ),
        ),
        (
            "xl/worksheets/_rels/sheet1.xml.rels",
            format!(
                r#"<Relationships xmlns="{PACKAGE_RELS}"><Relationship Id="rId1" Type="{RELS}/table" Target="../tables/table1.xml"/></Relationships>"#
            ),
        ),
        (
            "xl/tables/table1.xml",
            format!(
                r#"<table xmlns="{SML}" id="1" name="T" displayName="T" ref="A1:B3"><tableColumns count="2"><tableColumn id="1" name="Spalte é"/><tableColumn id="2" name="Wert é"/></tableColumns></table>"#
            ),
        ),
        (
            "xl/sharedStrings.xml",
            format!(
                r#"<sst xmlns="{SML}" count="3" uniqueCount="3"><si><t>Spalte é</t></si><si><t>Wert é</t></si><si><t>Versteckt é</t></si></sst>"#
            ),
        ),
        (
            "xl/styles.xml",
            format!(
                r#"<styleSheet xmlns="{SML}"><cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="14" applyNumberFormat="1"/></cellXfs></styleSheet>"#
            ),
        ),
        (
            "xl/comments1.xml",
            format!(
                r#"<comments xmlns="{SML}"><authors><author>A</author></authors><commentList><comment ref="A1" authorId="0"><text><t>Kommentar é</t></text></comment></commentList></comments>"#
            ),
        ),
        (
            "docProps/core.xml",
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Kerntitel é</dc:title></cp:coreProperties>"#.to_owned(),
        ),
    ]
}

#[test]
fn xlsx_parts_read_alike_in_every_encoding() {
    assert_encodings_read_alike(
        "xlsx",
        &xlsx_parts(),
        XLSX_MIME,
        &[
            "Blatt é",
            "Spalte é",
            "Wert é",
            "Versteckt é",
            "2024",
            "Kommentar é",
            "Kerntitel é",
        ],
    );
    let final_view = ExtractionConfig {
        spreadsheet_options: Some(SpreadsheetConfig { final_view: true }),
        ..config()
    };
    assert_encodings_read_alike_with(
        "xlsx final view",
        &xlsx_parts(),
        XLSX_MIME,
        &["Blatt é", "Spalte é"],
        &final_view,
    );
}

#[test]
fn ods_parts_read_alike_in_every_encoding() {
    assert_encodings_read_alike("ods", &ods_parts(), ODS_MIME, &["Blatt é", "Zelle é", "Kerntitel é"]);
}

fn ods_parts() -> Parts {
    vec![
        ("mimetype", ODS_MIME.to_owned()),
        (
            "content.xml",
            format!(
                r#"<office:document-content {ODF}><office:body><office:spreadsheet><table:table table:name="Blatt é"><table:table-row><table:table-cell office:value-type="string"><text:p>Zelle é</text:p></table:table-cell><table:table-cell office:value-type="string"><text:p>Wert</text:p></table:table-cell></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#
            ),
        ),
        ("meta.xml", odf_meta()),
        ("META-INF/manifest.xml", odf_manifest(ODS_MIME)),
    ]
}

/// Spreadsheets read from a path take another route than spreadsheets read from bytes.
#[test]
fn spreadsheet_files_read_alike_in_every_encoding() {
    for (parts, extension, mime_type, marker) in [
        (xlsx_parts(), ".xlsx", XLSX_MIME, "Wert é"),
        (xlsx_parts(), ".xlsm", XLSM_MIME, "Wert é"),
        (xlsx_parts(), ".xltm", XLTM_MIME, "Wert é"),
        (xlsx_parts(), ".xlam", XLAM_MIME, "Wert é"),
        (ods_parts(), ".ods", ODS_MIME, "Zelle é"),
    ] {
        let expected = read_file(&package(&parts, |_| None), extension, mime_type);
        assert!(expected.contains(marker), "{extension}: {expected}");
        for encoding in ENCODINGS {
            let bytes = package(&parts, |_| Some(encoding));
            assert_eq!(
                read_file(&bytes, extension, mime_type),
                expected,
                "{extension} {encoding:?}"
            );
        }
    }
}

fn read_file(bytes: &[u8], extension: &str, mime_type: &str) -> String {
    let mut file = tempfile::Builder::new()
        .suffix(extension)
        .tempfile()
        .expect("temp file");
    file.write_all(bytes).expect("temp file write");
    extract_uri_document_blocking(file.path(), Some(mime_type), &config())
        .unwrap_or_else(|error| panic!("{extension}: {error}"))
        .content
}

/// An XLSB package keeps its relationships and content types as XML beside the binary parts.
#[test]
fn xlsb_xml_parts_read_alike_in_every_encoding() {
    let source = std::fs::read(helpers::get_test_file_path("xlsx/test_xlsb.xlsb")).expect("the XLSB test document");
    let reencoded = |encoding: Encoding| {
        let mut archive = zip::ZipArchive::new(Cursor::new(&source)).expect("zip archive");
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let mut converted = 0;
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).expect("zip entry");
            let name = entry.name().expect("entry name").into_owned();
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut bytes).expect("zip read");
            if name.ends_with(".xml") || name.ends_with(".rels") {
                let xml = String::from_utf8(bytes).expect("UTF-8 part");
                let xml = xml.trim_start_matches('\u{FEFF}');
                // `encode` strips the fixture declaration, which these parts do not share.
                bytes = match encoding {
                    Encoding::Utf8Bom | Encoding::Utf8BomNoDeclaration => format!("\u{FEFF}{xml}").into_bytes(),
                    Encoding::Utf16Le | Encoding::Utf16Be => encode(xml, encoding),
                };
                converted += 1;
            }
            zip.start_file(name, SimpleFileOptions::default()).expect("zip entry");
            zip.write_all(&bytes).expect("zip write");
        }
        assert!(converted > 0, "no XML part was converted");
        zip.finish().expect("zip finish").into_inner()
    };
    let expected = read_file(&source, ".xlsb", XLSB_MIME);
    assert!(!expected.is_empty());
    let expected_from_bytes = extract(&source, XLSB_MIME, &config()).expect("the XLSB package extracts");
    for encoding in ENCODINGS {
        let bytes = reencoded(encoding);
        assert_eq!(read_file(&bytes, ".xlsb", XLSB_MIME), expected, "{encoding:?}");
        assert_eq!(
            extract(&bytes, XLSB_MIME, &config()).expect("the re-encoded package extracts"),
            expected_from_bytes,
            "{encoding:?}"
        );
    }
}

/// UTF-16 text grows when it becomes UTF-8, so the converted package is checked against the limit
/// again: this one is under it as UTF-16 (about 200 kB) and over it as UTF-8 (about 300 kB).
#[test]
fn utf16_workbook_that_outgrows_the_archive_limit_is_rejected() {
    let mut parts = xlsx_parts();
    let (_, shared_strings) = parts
        .iter_mut()
        .find(|(name, _)| *name == "xl/sharedStrings.xml")
        .expect("shared strings part");
    shared_strings.push_str(&format!("<!--{}-->", "\u{4E16}".repeat(100_000)));
    let config = ExtractionConfig {
        security_limits: Some(SecurityLimits {
            max_archive_size: 250_000,
            ..Default::default()
        }),
        ..config()
    };

    let error = extract(&package(&parts, |_| Some(Encoding::Utf16Le)), XLSX_MIME, &config)
        .expect_err("the converted package is over the limit");

    assert!(error.contains("(max: 250000 bytes)"), "{error}");
}

fn odf_meta() -> String {
    format!(
        "<office:document-meta {ODF}><office:meta><dc:title>Kerntitel é</dc:title></office:meta></office:document-meta>"
    )
}

fn odf_manifest(mime_type: &str) -> String {
    format!(
        r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"><manifest:file-entry manifest:full-path="/" manifest:media-type="{mime_type}"/></manifest:manifest>"#
    )
}

#[test]
fn odt_parts_read_alike_in_every_encoding() {
    let parts: Parts = vec![
        ("mimetype", ODT_MIME.to_owned()),
        (
            "content.xml",
            format!(
                r#"<office:document-content {ODF}><office:body><office:text><text:p>Körper é</text:p><text:p><draw:frame><draw:object xlink:href="./Object 1"/></draw:frame></text:p></office:text></office:body></office:document-content>"#
            ),
        ),
        (
            "Object 1/content.xml",
            r#"<math xmlns="http://www.w3.org/1998/Math/MathML"><mi>q</mi><mo>=</mo><mn>42</mn></math>"#.to_owned(),
        ),
        (
            "styles.xml",
            format!(
                r#"<office:document-styles {ODF}><office:master-styles><style:master-page style:name="Standard"><style:header><text:p>Kopfzeile é</text:p></style:header></style:master-page></office:master-styles></office:document-styles>"#
            ),
        ),
        ("meta.xml", odf_meta()),
        ("META-INF/manifest.xml", odf_manifest(ODT_MIME)),
    ];
    assert_encodings_read_alike(
        "odt",
        &parts,
        ODT_MIME,
        &["Körper é", "42", "Kopfzeile é", "Kerntitel é"],
    );
}

#[test]
fn odp_parts_read_alike_in_every_encoding() {
    let parts: Parts = vec![
        ("mimetype", ODP_MIME.to_owned()),
        (
            "content.xml",
            format!(
                r#"<office:document-content {ODF}><office:body><office:presentation><draw:page draw:name="S1"><draw:frame><draw:text-box><text:p>Folie é</text:p></draw:text-box></draw:frame></draw:page></office:presentation></office:body></office:document-content>"#
            ),
        ),
        (
            "styles.xml",
            format!(
                r#"<office:document-styles {ODF}><office:master-styles><style:master-page style:name="Standard"><draw:frame><draw:text-box><text:p>Vorlage é</text:p></draw:text-box></draw:frame></style:master-page></office:master-styles></office:document-styles>"#
            ),
        ),
        ("meta.xml", odf_meta()),
        ("META-INF/manifest.xml", odf_manifest(ODP_MIME)),
    ];
    assert_encodings_read_alike("odp", &parts, ODP_MIME, &["Folie é", "Vorlage é", "Kerntitel é"]);
}

/// The content type of the main part tells a template from a document.
#[test]
fn package_type_is_detected_in_every_encoding() {
    // `infer` answers for a package with more parts before the content types are read.
    let mut parts = docx_parts("w");
    parts.retain(|(name, _)| ["[Content_Types].xml", "word/document.xml"].contains(name));
    parts[0].1 = parts[0].1.replace("document.main+xml", "template.main+xml");
    for encoding in [None].into_iter().chain(ENCODINGS.map(Some)) {
        let bytes = package(&parts, |name| encoding.filter(|_| name == "[Content_Types].xml"));
        assert_eq!(
            xberg::core::mime::detect_mime_type_from_bytes(&bytes).expect("the package type is known"),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.template",
            "{encoding:?}"
        );
    }
}

/// UTF-16 with an unpaired surrogate is not text: the part must fail, not lose characters.
#[test]
fn docx_with_malformed_utf16_is_rejected() {
    let parts = docx_parts("w");
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, body) in &parts {
        zip.start_file(*name, SimpleFileOptions::default()).expect("zip entry");
        let xml = format!("{DECLARATION}{body}");
        let bytes = if *name == "word/document.xml" {
            let mut bytes = encode(&xml, Encoding::Utf16Le);
            bytes.extend([0x00, 0xD8]);
            bytes
        } else {
            xml.into_bytes()
        };
        zip.write_all(&bytes).expect("zip write");
    }
    let bytes = zip.finish().expect("zip finish").into_inner();
    extract(&bytes, DOCX_MIME, &config()).expect_err("malformed UTF-16 must not extract");
}

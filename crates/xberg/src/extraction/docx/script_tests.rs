use super::{Paragraph, Run, parse_document};
#[cfg(feature = "tokio-runtime")]
use crate::core::config::{ExtractionConfig, OutputFormat};
use crate::extractors::security::{SecurityBudget, SecurityLimits};
use std::io::{Cursor, Write};

const WORD_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
#[cfg(feature = "tokio-runtime")]
const DOCX_MIME: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

fn script_run(text: &str, script: &str) -> Run {
    Run {
        text: text.into(),
        superscript: script == "superscript",
        subscript: script == "subscript",
        ..Default::default()
    }
}

fn xml_run(text: &str, script: &str) -> String {
    format!(r#"<w:r><w:rPr><w:vertAlign w:val="{script}"/></w:rPr><w:t xml:space="preserve">{text}</w:t></w:r>"#)
}

fn value_runs() -> String {
    format!(
        "{}{}{}{}{}{}",
        xml_run("7,2 x 10", "baseline"),
        xml_run("9", "superscript"),
        xml_run("/l; H", "baseline"),
        xml_run("2", "subscript"),
        xml_run("O", "baseline"),
        xml_run("", "superscript"),
    )
}

fn docx_package(body: &str, notes: bool) -> Vec<u8> {
    docx_package_with_notes(body, notes.then(value_runs).as_deref())
}

fn docx_package_with_notes(body: &str, note_runs: Option<&str>) -> Vec<u8> {
    let notes = note_runs.is_some();
    let document = format!(r#"<w:document xmlns:w="{WORD_NS}"><w:body>{body}<w:sectPr/></w:body></w:document>"#);
    let note_body = format!("<w:p>{}</w:p>", note_runs.unwrap_or_default());
    let footnotes =
        format!(r#"<w:footnotes xmlns:w="{WORD_NS}"><w:footnote w:id="2">{note_body}</w:footnote></w:footnotes>"#);
    let endnotes =
        format!(r#"<w:endnotes xmlns:w="{WORD_NS}"><w:endnote w:id="2">{note_body}</w:endnote></w:endnotes>"#);
    let mut types = String::from(
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>"#,
    );
    let mut parts = vec![("word/document.xml", document)];
    if notes {
        parts.extend([("word/footnotes.xml", footnotes), ("word/endnotes.xml", endnotes)]);
    }
    let mut relationships =
        String::from(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#);
    for (index, (path, _)) in parts.iter().enumerate() {
        let kind = ["document", "footnotes", "endnotes"][index];
        let content_kind = if index == 0 { "document.main" } else { kind };
        types.push_str(&format!(
            r#"<Override PartName="/{path}" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.{content_kind}+xml"/>"#
        ));
        if index > 0 {
            relationships.push_str(&format!(
                r#"<Relationship Id="rId{index}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{kind}.xml"/>"#
            ));
        }
    }
    types.push_str("</Types>");
    relationships.push_str("</Relationships>");
    parts.extend([
        ("[Content_Types].xml", types),
        ("word/_rels/document.xml.rels", relationships),
        ("_rels/.rels", String::from(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#)),
    ]);
    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (path, content) in parts {
        archive
            .start_file(path, zip::write::FileOptions::<()>::default())
            .unwrap();
        archive.write_all(content.as_bytes()).unwrap();
    }
    archive.finish().unwrap().into_inner()
}

#[test]
fn should_render_issue_2275_scripts_on_individual_runs_as_html_tags() {
    for (script, expected) in [
        ("superscript", "<sup>9</sup>"),
        ("subscript", "<sub>9</sub>"),
        ("baseline", "9"),
    ] {
        assert_eq!(script_run("9", script).to_markdown(), expected, "{script}");
        assert_eq!(script_run("", script).to_markdown(), "", "empty {script}");
    }
}

#[test]
fn should_keep_issue_2275_adjacent_script_boundaries() {
    let cases = [
        ("baseline", "", ""),
        ("superscript", "<sup>", "</sup>"),
        ("subscript", "<sub>", "</sub>"),
    ];
    let mut checked = 0;
    for (first, first_open, first_close) in cases {
        for (second, second_open, second_close) in cases {
            let mut paragraph = Paragraph::new();
            paragraph.runs = vec![
                script_run("10", "baseline"),
                script_run("1", first),
                script_run("2", second),
                script_run("/l", "baseline"),
            ];
            let expected = if first == second {
                format!("10{first_open}12{first_close}/l")
            } else {
                format!("10{first_open}1{first_close}{second_open}2{second_close}/l")
            };
            assert_eq!(paragraph.to_text(), "1012/l");
            assert_eq!(paragraph.runs_to_markdown(), expected, "{first} to {second}");
            checked += 1;
        }
    }
    assert_eq!(checked, 9);
}

#[test]
fn should_keep_issue_2275_scripts_inside_bold_italic_links() {
    let mut paragraph = Paragraph::new();
    paragraph.runs = vec![
        script_run("10", "baseline"),
        script_run("9", "superscript"),
        script_run("/l", "baseline"),
    ];
    for run in &mut paragraph.runs {
        run.bold = true;
        run.italic = true;
        run.hyperlink_url = Some("https://example.com/value".into());
    }
    assert_eq!(
        paragraph.runs_to_markdown(),
        "[***10<sup>9</sup>/l***](https://example.com/value)"
    );
    assert_eq!(
        paragraph.runs[1].to_markdown(),
        "[***<sup>9</sup>***](https://example.com/value)"
    );
}

#[test]
fn should_keep_issue_2275_scripts_when_inner_formatting_changes() {
    let mut paragraph = Paragraph::new();
    paragraph.runs = vec![
        script_run("10", "baseline"),
        script_run("1", "superscript"),
        script_run("2", "superscript"),
        script_run("3", "superscript"),
        script_run("/l", "baseline"),
    ];
    paragraph.runs[2].underline = true;
    paragraph.runs[3].strikethrough = true;
    for run in &mut paragraph.runs {
        run.bold = true;
    }
    assert_eq!(paragraph.runs_to_markdown(), "**10<sup>1<u>2</u>~~3~~</sup>/l**");
    let (text, math, scripts) = paragraph.runs_to_markdown_with_annotations();
    assert_eq!(text, "**10123/l**");
    assert!(math.is_empty());
    assert_eq!(
        scripts,
        [
            crate::types::builder::underline(5, 6),
            crate::types::builder::strikethrough(6, 7),
            crate::types::builder::superscript(4, 7)
        ]
    );
    assert_eq!(&text[4..7], "123");
}

#[test]
fn should_annotate_issue_3505_scripts_instead_of_writing_markers() {
    let mut paragraph = Paragraph::new();
    paragraph.runs = vec![
        script_run("7,2 x 10", "baseline"),
        script_run("9", "superscript"),
        script_run("/l; H", "baseline"),
        script_run("2", "subscript"),
        script_run("O", "baseline"),
        script_run("", "superscript"),
    ];
    let (text, math, scripts) = paragraph.runs_to_markdown_with_annotations();
    assert_eq!(text, "7,2 x 109/l; H2O");
    assert!(math.is_empty());
    assert_eq!(
        scripts,
        [
            crate::types::builder::superscript(8, 9),
            crate::types::builder::subscript(14, 15)
        ]
    );
}

#[test]
fn should_keep_issue_2275_scripts_in_parsed_note_definitions() {
    let bytes = docx_package(
        "<w:p><w:r><w:footnoteReference w:id=\"2\"/></w:r><w:r><w:endnoteReference w:id=\"2\"/></w:r></w:p>",
        true,
    );
    let document = parse_document(&bytes, &mut SecurityBudget::with_defaults(), &SecurityLimits::default()).unwrap();
    assert_eq!(document.footnotes.len(), 1);
    assert_eq!(document.endnotes.len(), 1);
    assert_eq!(document.footnotes[0].paragraphs[0].runs.len(), 6);
    assert!(document.footnotes[0].paragraphs[0].runs[1].superscript);
    assert!(document.endnotes[0].paragraphs[0].runs[3].subscript);
    let definitions: Vec<_> = document
        .to_markdown(false)
        .lines()
        .filter(|line| line.starts_with("[^1]:") || line.starts_with("[^2]:"))
        .map(str::to_owned)
        .collect();
    assert_eq!(
        definitions,
        [
            "[^1]: 7,2 x 10<sup>9</sup>/l; H<sub>2</sub>O",
            "[^2]: 7,2 x 10<sup>9</sup>/l; H<sub>2</sub>O"
        ]
    );
}

#[cfg(feature = "tokio-runtime")]
async fn extract_package(body: &str, output_format: OutputFormat) -> crate::types::extraction::ExtractedDocument {
    extract_configured(&docx_package(body, false), output_format, false).await
}

#[cfg(feature = "tokio-runtime")]
async fn extract_configured(
    package: &[u8],
    output_format: OutputFormat,
    escape_markdown: bool,
) -> crate::types::extraction::ExtractedDocument {
    let config = ExtractionConfig {
        output_format,
        escape_markdown,
        use_cache: false,
        ..Default::default()
    };
    crate::core::extractor::extract_bytes(package, DOCX_MIME, &config)
        .await
        .unwrap()
}

#[cfg(feature = "tokio-runtime")]
fn table_body(cell: &str) -> String {
    format!(
        "<w:tbl><w:tr><w:tc><w:p><w:r><w:t>Value</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:tc><w:p>{cell}</w:p></w:tc></w:tr></w:tbl>"
    )
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn should_write_issue_3505_docx_table_scripts_as_body_tags() {
    let expected = "| Value |\n| --- |\n| 7,2 x 10<sup>9</sup>/l; H<sub>2</sub>O |";
    for escape_markdown in [false, true] {
        let package = docx_package(&table_body(&value_runs()), false);
        let result = extract_configured(&package, OutputFormat::Markdown, escape_markdown).await;
        assert_eq!(result.tables.len(), 1);
        assert_eq!(result.tables[0].cells.len(), 2);
        assert_eq!(result.tables[0].cells[1], ["7,2 x 109/l; H2O"]);
        assert_eq!(
            crate::table_to_markdown(&result.tables[0]).trim(),
            expected,
            "escape {escape_markdown}"
        );
        assert_eq!(result.content.trim(), expected, "escape {escape_markdown}");
    }
    let plain = extract_package(&table_body(&value_runs()), OutputFormat::Plain).await;
    assert!(plain.content.contains("7,2 x 109/l; H2O"), "{}", plain.content);
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn should_render_issue_3541_annotated_table_markdown_with_the_configured_escaping() {
    let cell = format!("{}{}", xml_run("f(x) - #1 H", "baseline"), xml_run("2", "subscript"));
    let package = docx_package(&table_body(&cell), false);
    let mut rows = Vec::new();
    for escape_markdown in [false, true] {
        let result = extract_configured(&package, OutputFormat::Markdown, escape_markdown).await;
        let content_row = result
            .content
            .lines()
            .find(|line| line.contains("H<sub>"))
            .map(str::to_owned);
        let table_row = crate::table_to_markdown(&result.tables[0])
            .lines()
            .find(|line| line.contains("H<sub>"))
            .map(str::to_owned);
        assert!(content_row.is_some(), "escape {escape_markdown}: {}", result.content);
        rows.push((content_row, table_row));
    }
    assert_eq!(rows[0].0.as_deref(), Some("| f(x) - #1 H<sub>2</sub> |"));
    assert_ne!(
        rows[0].0, rows[1].0,
        "the fixture must render differently with escaping"
    );
    assert_eq!(
        rows[0].1, rows[1].0,
        "table_to_markdown writes the default escaping whatever the configuration"
    );
    assert_eq!(rows[0].1, rows[1].1);
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn should_keep_issue_3505_source_typed_script_tags_in_cells_as_text() {
    let cell = format!(
        "{}{}",
        xml_run("&lt;sub&gt;x&lt;/sub&gt; H", "baseline"),
        xml_run("2", "subscript")
    );
    let result = extract_package(&table_body(&cell), OutputFormat::Markdown).await;
    assert_eq!(result.tables[0].cells[1], ["<sub>x</sub> H2"]);
    assert_eq!(
        result.content.trim(),
        "| Value |\n| --- |\n| \\<sub>x\\</sub> H<sub>2</sub> |"
    );
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn should_write_issue_3505_docx_note_scripts_as_body_tags() {
    let package = docx_package(
        "<w:p><w:r><w:t>See</w:t></w:r><w:r><w:footnoteReference w:id=\"2\"/></w:r><w:r><w:endnoteReference w:id=\"2\"/></w:r></w:p>",
        true,
    );
    for escape_markdown in [false, true] {
        let result = extract_configured(&package, OutputFormat::Markdown, escape_markdown).await;
        let definition = "7,2 x 10<sup>9</sup>/l; H<sub>2</sub>O";
        assert_eq!(
            result.content.trim(),
            format!("See[^1][^2]\n\n[^1]:\n    {definition}\n\n[^2]:\n    {definition}"),
            "escape {escape_markdown}"
        );
    }
    let plain = extract_configured(&package, OutputFormat::Plain, false).await;
    assert!(plain.content.contains("7,2 x 109/l; H2O"), "{}", plain.content);
    assert!(
        !plain.content.contains("^9^") && !plain.content.contains("~2~"),
        "{}",
        plain.content
    );
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn should_keep_issue_2275_body_markdown_control() {
    let result = extract_package(&format!("<w:p>{}</w:p>", value_runs()), OutputFormat::Markdown).await;
    assert_eq!(result.content.trim(), "7,2 x 10<sup>9</sup>/l; H<sub>2</sub>O");
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn should_keep_issue_2275_plain_text_control() {
    let result = extract_package(&format!("<w:p>{}</w:p>", value_runs()), OutputFormat::Plain).await;
    assert_eq!(result.content.trim(), "7,2 x 109/l; H2O");
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn should_keep_issue_2275_scripts_in_docx_heading_markdown() {
    let body = format!(
        "<w:p><w:pPr><w:pStyle w:val=\"Heading1\"/></w:pPr>{}</w:p>",
        value_runs()
    );
    let result = extract_package(&body, OutputFormat::Markdown).await;
    assert_eq!(result.content.trim(), "# 7,2 x 10<sup>9</sup>/l; H<sub>2</sub>O");
}

#[cfg(feature = "tokio-runtime")]
fn table_rows(rows: &[&str]) -> String {
    let rows: String = rows.iter().map(|row| format!("<w:tr>{row}</w:tr>")).collect();
    format!("<w:tbl>{rows}</w:tbl>")
}

#[cfg(feature = "tokio-runtime")]
fn cell(properties: &str, runs: &str) -> String {
    format!("<w:tc><w:tcPr>{properties}</w:tcPr><w:p>{runs}</w:p></w:tc>")
}

#[cfg(feature = "tokio-runtime")]
async fn table_markdown_rows(body: &str, output_format: OutputFormat) -> (Vec<Vec<String>>, Vec<String>) {
    let result = extract_package(body, output_format).await;
    let rows = result
        .content
        .lines()
        .filter(|line| line.starts_with('|'))
        .map(str::to_owned)
        .collect();
    (result.tables[0].cells.clone(), rows)
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn should_write_issue_3505_docx_table_scripts_as_djot_markers() {
    let (cells, rows) = table_markdown_rows(&table_body(&value_runs()), OutputFormat::Djot).await;
    assert_eq!(cells[1], ["7,2 x 109/l; H2O"]);
    assert_eq!(rows, ["| Value |", "| --- |", "| 7,2 x 10^9^/l; H~2~O |"]);
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn should_keep_issue_3505_math_and_a_script_in_one_cell_coverage() {
    let math = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:r><m:t>x</m:t></m:r></m:oMath>"#;
    let runs = format!("{}{math}{}", xml_run("a ", "baseline"), xml_run("2", "superscript"));
    let (cells, rows) = table_markdown_rows(&table_body(&runs), OutputFormat::Markdown).await;
    assert_eq!(cells[1], ["a $x$2"]);
    assert_eq!(rows[2], "| a $x$<sup>2</sup> |");
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn should_place_issue_3505_scripts_in_merged_table_cells_coverage() {
    let body = table_rows(&[
        &cell(
            r#"<w:gridSpan w:val="2"/>"#,
            &format!("{}{}", xml_run("H", "baseline"), xml_run("2", "subscript")),
        ),
        &format!(
            "{}{}",
            cell(
                r#"<w:vMerge w:val="restart"/>"#,
                &format!("{}{}", xml_run("10", "baseline"), xml_run("9", "superscript"))
            ),
            cell("", &xml_run("b", "baseline"))
        ),
        &format!(
            "{}{}",
            cell("<w:vMerge/>", ""),
            cell(
                "",
                &format!("{}{}", xml_run("c", "baseline"), xml_run("3", "subscript"))
            )
        ),
    ]);
    let (cells, rows) = table_markdown_rows(&body, OutputFormat::Markdown).await;
    assert_eq!(cells, [vec!["H2", ""], vec!["109", "b"], vec!["", "c3"]]);
    assert_eq!(
        rows,
        [
            "| H<sub>2</sub> |  |",
            "| --- | --- |",
            "| 10<sup>9</sup> | b |",
            "|  | c<sub>3</sub> |"
        ]
    );
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn should_keep_issue_3505_scripts_after_multibyte_text_and_at_trimmed_cell_edges_coverage() {
    let runs = format!(
        "{}{}{}{}{}",
        xml_run(" ", "superscript"),
        xml_run(" 9", "superscript"),
        xml_run("é€10", "baseline"),
        xml_run("2 ", "subscript"),
        xml_run(" ", "subscript"),
    );
    let (cells, rows) = table_markdown_rows(&table_body(&runs), OutputFormat::Markdown).await;
    assert_eq!(cells[1], ["9é€102"]);
    assert_eq!(rows[2], "| <sup>9</sup>é€10<sub>2</sub> |");
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn should_escape_issue_3505_literal_djot_markers_beside_cell_scripts() {
    let runs = format!(
        "{}{}{}",
        xml_run("~5 mg H", "baseline"),
        xml_run("2", "subscript"),
        xml_run("O ^ \\ `a~b`", "baseline")
    );
    let (_, rows) = table_markdown_rows(&table_body(&runs), OutputFormat::Djot).await;
    assert_eq!(rows[2], "| \\~5 mg H~2~O \\^ \\\\ `a~b` |");
}

#[cfg(feature = "tokio-runtime")]
fn formatted_runs() -> String {
    let run = |properties: &str, text: &str| {
        format!(r#"<w:r><w:rPr>{properties}</w:rPr><w:t xml:space="preserve">{text}</w:t></w:r>"#)
    };
    [
        run("", "a "),
        run(r#"<w:u w:val="single"/>"#, "u"),
        run("", " "),
        run("<w:strike/>", "s"),
        run("", " "),
        run(r#"<w:u w:val="single"/>"#, "v"),
        run(r#"<w:u w:val="single"/><w:vertAlign w:val="superscript"/>"#, "2"),
    ]
    .concat()
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn should_write_issue_3541_docx_table_underline_and_strikethrough_unescaped() {
    let package = docx_package(&table_body(&formatted_runs()), false);
    for escape_markdown in [false, true] {
        let result = extract_configured(&package, OutputFormat::Markdown, escape_markdown).await;
        assert_eq!(result.tables[0].cells[1], ["a u s v2"], "escape {escape_markdown}");
        let rows: Vec<_> = result.content.lines().filter(|line| line.starts_with('|')).collect();
        assert_eq!(
            rows[2], "| a <u>u</u> ~~s~~ <u>v</u><u><sup>2</sup></u> |",
            "escape {escape_markdown}"
        );
        assert_eq!(
            crate::table_to_markdown(&result.tables[0]).lines().nth(2),
            Some("| a <u>u</u> ~~s~~ <u>v</u><u><sup>2</sup></u> |"),
            "escape {escape_markdown}"
        );
    }
    let (_, rows) = table_markdown_rows(&table_body(&formatted_runs()), OutputFormat::Djot).await;
    assert_eq!(rows[2], "| a [u]{.underline} {-s-} [v]{.underline}^[2]{.underline}^ |");
    let struck = r#"<w:r><w:rPr><w:strike/></w:rPr><w:t>a-}b{-c</w:t></w:r>"#;
    let (cells, rows) = table_markdown_rows(&table_body(struck), OutputFormat::Djot).await;
    assert_eq!(cells[1], ["a-}b{-c"]);
    assert_eq!(rows[2], "| {-a\\-}b\\{-c-} |");
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn should_write_issue_3541_docx_note_underline_and_strikethrough_unescaped() {
    let package = docx_package_with_notes(
        "<w:p><w:r><w:t>See</w:t></w:r><w:r><w:footnoteReference w:id=\"2\"/></w:r></w:p>",
        Some(&formatted_runs()),
    );
    for escape_markdown in [false, true] {
        let result = extract_configured(&package, OutputFormat::Markdown, escape_markdown).await;
        let definition = "a <u>u</u> ~~s~~ <u>v</u><u><sup>2</sup></u>";
        assert_eq!(
            result.content.trim(),
            format!("See[^1]\n\n[^1]:\n    {definition}\n\n[^2]:\n    {definition}"),
            "escape {escape_markdown}"
        );
    }
}

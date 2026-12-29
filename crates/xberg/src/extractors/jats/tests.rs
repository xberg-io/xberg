use super::*;
use elements::extract_jats_metadata;

fn jats_metadata(jats: &str) -> metadata::JatsMetadataExtracted {
    extract_jats_metadata(jats, &mut SecurityBudget::with_defaults()).expect("Metadata extraction failed")
}

fn jats_document(jats: &str) -> InternalDocument {
    build_jats_internal_document(jats, &mut SecurityBudget::with_defaults()).expect("parse")
}

#[test]
fn should_validate_skipped_metadata_table_cells_like_read_cells() {
    let xml = "<td>CO<sub>2</sub><p>first<![CDATA[ second ]]></p><break/>tail</td><td>after</td>";
    for (max_content_size, expected_ok) in [(2, false), (100, true)] {
        let limits = crate::extractors::security::SecurityLimits {
            max_content_size,
            ..Default::default()
        };
        let read_cell = |capture| {
            let mut reader = EntityReader::from_str(xml);
            assert!(matches!(reader.read_event(), Ok(Event::Start(_))));
            let mut budget = SecurityBudget::from_limits(&limits);
            let result = if capture {
                parser::extract_text_content(&mut reader, &mut budget).map(|_| ())
            } else {
                parser::skip_text_content(&mut reader, &mut budget)
            };
            (result.is_ok(), format!("{:?}", reader.read_event()))
        };
        let read = read_cell(true);
        let skipped = read_cell(false);
        assert_eq!(read.0, expected_ok);
        assert_eq!(skipped, read);
    }
}

fn element_texts(jats: &str) -> Vec<(String, String)> {
    let mut budget = SecurityBudget::with_defaults();
    build_jats_internal_document(jats, &mut budget)
        .expect("parse")
        .elements
        .iter()
        .map(|e| (format!("{:?}", e.kind), e.text.clone()))
        .collect()
}

#[tokio::test]
async fn should_compose_the_publication_date_from_its_parts() {
    for (parts, created_at, source_date) in [
        (
            "<day>5</day><month>3</month><year>2024</year>",
            Some("2024-03-05T00:00:00Z"),
            None,
        ),
        ("<year>2024</year>", None, Some("2024")),
    ] {
        let jats =
            format!("<article><front><article-meta><pub-date>{parts}</pub-date></article-meta></front></article>");
        let document = JatsExtractor::new()
            .extract_content(jats.as_bytes(), "application/x-jats+xml", &ExtractionConfig::default())
            .await
            .expect("extraction should succeed");

        assert_eq!(document.metadata.created_at.as_deref(), created_at, "{parts}");
        assert_eq!(
            document
                .metadata
                .additional
                .get("source_date")
                .and_then(|value| value.as_str()),
            source_date,
            "{parts}"
        );
    }
}

#[test]
fn should_keep_inline_markup_inside_the_word_it_belongs_to() {
    let jats = r#"<article><front><article-meta><title-group><article-title>Effects of CO<sub>2</sub> on <italic>E. coli</italic></article-title></title-group></article-meta></front>
<body><p>We studied H<sub>2</sub>O uptake<xref ref-type="bibr" rid="b1">1</xref> in
   <italic>vitro</italic> and <bold>in</bold> <bold>vivo</bold>.</p></body></article>"#;
    let texts = element_texts(jats);

    assert!(
        texts.iter().any(|(_, t)| t == "Effects of CO2 on E. coli"),
        "got: {texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|(_, t)| t == "We studied H2O uptake1 in vitro and in vivo."),
        "got: {texts:?}"
    );
}

#[test]
fn should_keep_block_and_line_break_boundaries_as_separators() {
    let jats = r#"<article><body><p><bold>first<break/>second</bold> and a list<list><list-item><p>item</p></list-item></list>after</p>
<table-wrap><table><tr><td>first<p>second</p></td><td>x</td></tr></table></table-wrap></body></article>"#;
    let mut budget = SecurityBudget::with_defaults();
    let doc = build_jats_internal_document(jats, &mut budget).expect("parse");
    let texts: Vec<&str> = doc.elements.iter().map(|e| e.text.as_str()).collect();
    let markdown = crate::rendering::render_markdown(&doc);

    assert!(texts.contains(&"first second and a list item after"), "got: {texts:?}");
    assert!(markdown.contains("| first second | x |"), "got: {markdown}");
}

#[test]
fn should_read_table_rows_outside_a_row_group() {
    let jats = r#"<article><body><table-wrap><table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr><tfoot><tr><td>Total</td><td>3</td></tr></tfoot></table></table-wrap></body></article>"#;
    let mut budget = SecurityBudget::with_defaults();
    let doc = build_jats_internal_document(jats, &mut budget).expect("parse");
    let markdown = crate::rendering::render_markdown(&doc);

    assert!(markdown.contains("| A | B |"), "got: {markdown}");
    assert!(markdown.contains("| 1 | 2 |"), "got: {markdown}");
    assert!(markdown.contains("| Total | 3 |"), "got: {markdown}");
}

const JATS_SELF_CLOSED_CELLS: &str = r#"<article><body><table-wrap><table><tr><th/><th>B</th><th>C</th></tr><tr><td>1</td><td/><td>3</td></tr><tr><td></td><td>5</td><td align="left"/></tr></table></table-wrap></body></article>"#;

#[test]
fn should_keep_the_column_of_a_self_closed_cell() {
    let expected = [["", "B", "C"], ["1", "", "3"], ["", "5", ""]];

    let mut budget = SecurityBudget::with_defaults();
    let doc = build_jats_internal_document(JATS_SELF_CLOSED_CELLS, &mut budget).expect("parse");
    assert_eq!(doc.tables[0].cells, expected);
}

#[test]
fn should_count_self_closed_cells_against_the_cell_limit() {
    let limits = crate::extractors::security::SecurityLimits {
        max_table_cells: 8,
        ..Default::default()
    };
    let mut budget = SecurityBudget::from_limits(&limits);
    assert!(build_jats_internal_document(JATS_SELF_CLOSED_CELLS, &mut budget).is_err());
}

/// Both passes over an article follow the configured cell limit, and each counts on its own.
#[tokio::test]
async fn should_apply_the_configured_cell_limit_to_the_whole_extraction() {
    let default_max = crate::extractors::security::SecurityLimits::default().max_table_cells;
    let row = "<td/>".repeat(default_max);
    let jats = format!("<article><body><table><tr><td>B</td>{row}</tr></table></body></article>");
    let config = |max_table_cells| ExtractionConfig {
        security_limits: Some(crate::extractors::security::SecurityLimits {
            max_table_cells,
            ..Default::default()
        }),
        ..Default::default()
    };
    let extractor = JatsExtractor::new();

    let doc = extractor
        .extract_content(jats.as_bytes(), "application/x-jats+xml", &config(default_max + 1))
        .await
        .expect("within the configured limit");
    assert_eq!(doc.tables[0].cells[0].len(), default_max + 1);

    let result = extractor
        .extract_content(jats.as_bytes(), "application/x-jats+xml", &config(default_max))
        .await;
    assert!(matches!(result, Err(crate::error::XbergError::Security { .. })));
}

/// A journal writes its equation inside the sentence that refers to it.
/// The paragraph reader consumed the whole `<p>`, so an article whose
/// mathematics is inline reported none of it.
#[test]
fn test_formula_inside_a_paragraph_reaches_the_formula_list() {
    let jats = r#"<article><body><sec><p>The value <inline-formula><alternatives>
<tex-math><![CDATA[J]]></tex-math>
<mml:math xmlns:mml="http://www.w3.org/1998/Math/MathML"><mml:mi>J</mml:mi></mml:math></alternatives></inline-formula> is the cost.</p></sec></body></article>"#;

    let mut budget = SecurityBudget::with_defaults();
    let doc = build_jats_internal_document(jats, &mut budget).expect("parse");

    let formulas: Vec<&str> = doc
        .elements
        .iter()
        .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Formula))
        .map(|e| e.text.as_str())
        .collect();
    assert_eq!(
        formulas,
        vec!["J"],
        "the inline equation is one of the document's formulas"
    );
}

#[test]
fn test_jats_extractor_plugin_interface() {
    let extractor = JatsExtractor::new();
    assert_eq!(extractor.name(), "jats-extractor");
    assert!(extractor.initialize().is_ok());
    assert!(extractor.shutdown().is_ok());
}

#[test]
fn test_jats_extractor_supported_mime_types() {
    let extractor = JatsExtractor::new();
    assert_eq!(extractor.supported_mime_types(), &["application/x-jats+xml"]);
}

#[test]
fn test_jats_extractor_priority() {
    let extractor = JatsExtractor::new();
    assert_eq!(extractor.priority(), 50);
}

#[test]
fn test_parse_simple_jats_article() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <front>
    <article-meta>
      <article-title>Test Article Title</article-title>
    </article-meta>
  </front>
  <body>
    <p>Test content paragraph.</p>
  </body>
</article>"#;

    assert_eq!(jats_metadata(jats).title, "Test Article Title");
    let texts: Vec<String> = element_texts(jats).into_iter().map(|(_, text)| text).collect();
    assert_eq!(texts, ["Test Article Title", "Test content paragraph."]);
}

#[test]
fn test_extract_jats_title() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <front>
    <article-meta>
      <article-title>Effects of Caffeine on Human Health</article-title>
    </article-meta>
  </front>
</article>"#;

    let metadata = jats_metadata(jats);
    assert_eq!(metadata.title, "Effects of Caffeine on Human Health");
}

#[test]
fn test_extract_jats_subtitle() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <front>
    <article-meta>
      <article-title>Main Title</article-title>
      <subtitle>A Systematic Review</subtitle>
    </article-meta>
  </front>
</article>"#;

    let metadata = jats_metadata(jats);
    assert_eq!(metadata.title, "Main Title");
    assert_eq!(metadata.subtitle, Some("A Systematic Review".to_string()));
}

#[test]
fn test_extract_jats_authors() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <front>
    <article-meta>
      <contrib-group>
        <contrib contrib-type="author">
          <name>
            <surname>Smith</surname>
            <given-names>John A.</given-names>
          </name>
        </contrib>
        <contrib contrib-type="author">
          <name>
            <surname>Johnson</surname>
            <given-names>Jane B.</given-names>
          </name>
        </contrib>
      </contrib-group>
    </article-meta>
  </front>
</article>"#;

    let metadata = jats_metadata(jats);
    assert_eq!(metadata.authors.len(), 2);
    assert!(metadata.authors[0].contains("Smith"));
    assert!(metadata.authors[1].contains("Johnson"));
}

#[test]
fn test_extract_jats_affiliations() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <front>
    <article-meta>
      <aff id="aff1">Department of Medicine, Harvard University, Cambridge, MA</aff>
      <aff id="aff2">Center for Health Research, Boston Medical Center, Boston, MA</aff>
    </article-meta>
  </front>
</article>"#;

    let metadata = jats_metadata(jats);
    assert_eq!(metadata.affiliations.len(), 2);
    assert!(metadata.affiliations[0].contains("Harvard"));
    assert!(metadata.affiliations[1].contains("Boston"));
}

#[test]
fn test_extract_jats_doi_and_pii() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <front>
    <article-meta>
      <article-id pub-id-type="doi">10.1371/journal.pmed.0020124</article-id>
      <article-id pub-id-type="pii">05-PLME-RA-0071R2</article-id>
    </article-meta>
  </front>
</article>"#;

    let metadata = jats_metadata(jats);
    assert_eq!(metadata.doi, Some("10.1371/journal.pmed.0020124".to_string()));
    assert_eq!(metadata.pii, Some("05-PLME-RA-0071R2".to_string()));
}

#[test]
fn test_extract_jats_keywords() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <front>
    <article-meta>
      <kwd-group>
        <kwd>caffeine</kwd>
        <kwd>meta-analysis</kwd>
        <kwd>systematic review</kwd>
      </kwd-group>
    </article-meta>
  </front>
</article>"#;

    let metadata = jats_metadata(jats);
    assert_eq!(metadata.keywords.len(), 3);
    assert!(metadata.keywords.contains(&"caffeine".to_string()));
    assert!(metadata.keywords.contains(&"meta-analysis".to_string()));
}

#[test]
fn test_extract_jats_publication_info() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <front>
    <article-meta>
      <pub-date pub-type="epub">
        <day>18</day>
        <month>04</month>
        <year>2005</year>
      </pub-date>
      <volume>2</volume>
      <issue>4</issue>
      <fpage>e124</fpage>
      <lpage>e132</lpage>
    </article-meta>
  </front>
</article>"#;

    let metadata = jats_metadata(jats);
    assert!(metadata.publication_date.is_some());
    assert_eq!(metadata.volume, Some("2".to_string()));
    assert_eq!(metadata.issue, Some("4".to_string()));
    assert!(metadata.pages.is_some());
}

#[test]
fn test_extract_jats_abstract() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <front>
    <article-meta>
      <abstract>
        <sec>
          <title>Background</title>
          <p>This is the background information of the study.</p>
        </sec>
        <sec>
          <title>Methods</title>
          <p>We used quantitative analysis to evaluate the hypothesis.</p>
        </sec>
      </abstract>
    </article-meta>
  </front>
</article>"#;

    let metadata = jats_metadata(jats);
    assert!(metadata.abstract_text.is_some());
    let abstract_text = metadata.abstract_text.expect("abstract_text should be present");
    assert!(abstract_text.contains("background"));
    assert!(abstract_text.contains("quantitative"));
}

#[test]
fn test_extract_jats_tables_basic() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <body>
    <table-wrap id="tbl1">
      <table>
        <thead>
          <tr>
            <th>Study</th>
            <th>Year</th>
          </tr>
        </thead>
        <tbody>
          <tr>
            <td>Study A</td>
            <td>2003</td>
          </tr>
          <tr>
            <td>Study B</td>
            <td>2004</td>
          </tr>
        </tbody>
      </table>
    </table-wrap>
  </body>
</article>"#;

    let tables = jats_document(jats).tables;
    assert_eq!(tables.len(), 1);
    assert_eq!(
        tables[0].cells,
        vec![vec!["Study", "Year"], vec!["Study A", "2003"], vec!["Study B", "2004"]]
    );
}

#[test]
fn test_extract_jats_corresponding_author() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <front>
    <article-meta>
      <author-notes>
        <corresp id="cor1">To whom correspondence should be addressed. E-mail: rwilliams@yale.edu</corresp>
      </author-notes>
    </article-meta>
  </front>
</article>"#;

    let metadata = jats_metadata(jats);
    assert!(metadata.corresponding_author.is_some());
    let corresp = metadata
        .corresponding_author
        .expect("corresponding_author should be present");
    assert!(corresp.contains("rwilliams"));
}

#[test]
fn test_extract_jats_section_hierarchy() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <front>
    <article-meta>
      <article-title>Article Title</article-title>
    </article-meta>
  </front>
  <body>
    <sec id="s1">
      <title>Introduction</title>
      <p>Intro content.</p>
    </sec>
    <sec id="s2">
      <title>Methods</title>
      <p>Methods content.</p>
    </sec>
    <sec id="s3">
      <title>Results</title>
      <p>Results content.</p>
    </sec>
  </body>
</article>"#;

    let texts: Vec<String> = element_texts(jats).into_iter().map(|(_, text)| text).collect();
    for heading in ["Introduction", "Methods", "Results"] {
        assert!(texts.iter().any(|text| text == heading), "missing {heading}: {texts:?}");
    }
}

#[test]
fn test_jats_extractor_full_metadata_extraction() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <front>
    <article-meta>
      <article-title>Sample Article</article-title>
      <contrib-group>
        <contrib contrib-type="author">
          <name>
            <surname>Smith</surname>
            <given-names>John</given-names>
          </name>
        </contrib>
      </contrib-group>
      <article-id pub-id-type="doi">10.1234/test</article-id>
      <kwd-group>
        <kwd>test</kwd>
      </kwd-group>
      <abstract>
        <p>Test abstract.</p>
      </abstract>
    </article-meta>
  </front>
  <body>
    <p>Sample content.</p>
  </body>
</article>"#;

    let metadata_extracted = jats_metadata(jats);
    assert_eq!(metadata_extracted.title, "Sample Article");
    assert_eq!(metadata_extracted.authors.len(), 1);
    assert_eq!(metadata_extracted.doi, Some("10.1234/test".to_string()));
    assert_eq!(metadata_extracted.keywords.len(), 1);
    assert!(metadata_extracted.abstract_text.is_some());
}

#[test]
fn test_jats_extractor_empty_article() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <front>
    <article-meta>
    </article-meta>
  </front>
  <body>
  </body>
</article>"#;

    assert!(jats_metadata(jats).title.is_empty());
    assert_eq!(element_texts(jats), Vec::<(String, String)>::new());
}

#[test]
fn test_extract_jats_journal_title() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <front>
    <article-meta>
      <article-title>Test Article</article-title>
      <journal-title>Nature Medicine</journal-title>
    </article-meta>
  </front>
</article>"#;

    let metadata = jats_metadata(jats);
    assert_eq!(metadata.journal_title, Some("Nature Medicine".to_string()));
}

#[test]
fn test_extract_jats_article_type() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article article-type="research-article">
  <front>
    <article-meta>
      <article-title>Test Article</article-title>
    </article-meta>
  </front>
</article>"#;

    let metadata = jats_metadata(jats);
    assert_eq!(metadata.article_type, Some("research-article".to_string()));
}

#[test]
fn test_extract_all_13_metadata_fields() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article article-type="research-article">
  <front>
    <article-meta>
      <article-title>Full Metadata Test</article-title>
      <subtitle>A Complete Example</subtitle>
      <contrib-group>
        <contrib contrib-type="author">
          <name>
            <surname>Author</surname>
            <given-names>First</given-names>
          </name>
        </contrib>
      </contrib-group>
      <aff>Department of Testing, Test University</aff>
      <article-id pub-id-type="doi">10.1234/full-test</article-id>
      <article-id pub-id-type="pii">TEST-001</article-id>
      <kwd-group>
        <kwd>testing</kwd>
        <kwd>metadata</kwd>
      </kwd-group>
      <pub-date pub-type="epub">
        <year>2024</year>
      </pub-date>
      <volume>5</volume>
      <issue>3</issue>
      <fpage>100</fpage>
      <lpage>110</lpage>
      <journal-title>Test Journal</journal-title>
      <abstract>
        <p>This is a test abstract for all metadata fields.</p>
      </abstract>
      <author-notes>
        <corresp>Correspondence: test@example.com</corresp>
      </author-notes>
    </article-meta>
  </front>
  <body>
    <p>Test content.</p>
  </body>
</article>"#;

    let metadata = jats_metadata(jats);

    assert_eq!(metadata.title, "Full Metadata Test");
    assert_eq!(metadata.subtitle, Some("A Complete Example".to_string()));
    assert_eq!(metadata.authors.len(), 1);
    assert!(metadata.authors[0].contains("Author"));
    assert_eq!(metadata.affiliations.len(), 1);
    assert!(metadata.affiliations[0].contains("Testing"));
    assert_eq!(metadata.doi, Some("10.1234/full-test".to_string()));
    assert_eq!(metadata.pii, Some("TEST-001".to_string()));
    assert_eq!(metadata.keywords.len(), 2);
    assert!(metadata.publication_date.is_some());
    assert_eq!(metadata.volume, Some("5".to_string()));
    assert_eq!(metadata.issue, Some("3".to_string()));
    assert!(metadata.pages.is_some());
    assert_eq!(metadata.journal_title, Some("Test Journal".to_string()));
    assert_eq!(metadata.article_type, Some("research-article".to_string()));
    assert!(metadata.abstract_text.is_some());
    assert!(metadata.corresponding_author.is_some());
}

#[test]
fn test_extract_jats_history_dates() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <front>
    <article-meta>
      <article-title>Test Article</article-title>
      <history>
        <date date-type="received">
          <day>15</day>
          <month>01</month>
          <year>2024</year>
        </date>
        <date date-type="accepted">
          <day>20</day>
          <month>03</month>
          <year>2024</year>
        </date>
      </history>
    </article-meta>
  </front>
</article>"#;

    let metadata = jats_metadata(jats);
    assert_eq!(metadata.history_dates.len(), 2);
    assert_eq!(metadata.history_dates[0].0, "received");
    assert!(metadata.history_dates[0].1.contains("2024"));
    assert_eq!(metadata.history_dates[1].0, "accepted");
}

#[test]
fn test_extract_jats_permissions() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <front>
    <article-meta>
      <article-title>Test Article</article-title>
      <permissions>
        <copyright-statement>Copyright 2024 The Authors</copyright-statement>
        <license>
          <license-p>This is an open-access article distributed under the CC BY 4.0 license.</license-p>
        </license>
      </permissions>
    </article-meta>
  </front>
</article>"#;

    let metadata = jats_metadata(jats);
    assert_eq!(
        metadata.copyright_statement,
        Some("Copyright 2024 The Authors".to_string())
    );
    assert!(metadata.license.is_some());
    assert!(
        metadata
            .license
            .expect("license should be present")
            .contains("CC BY 4.0")
    );
}

#[test]
fn test_extract_jats_inline_formula() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <front>
    <article-meta>
      <article-title>Formula Test</article-title>
    </article-meta>
  </front>
  <body>
    <p>The equation <inline-formula>E = mc^2</inline-formula> is famous.</p>
  </body>
</article>"#;

    let formulas: Vec<String> = jats_document(jats)
        .elements
        .into_iter()
        .filter(|element| matches!(element.kind, crate::types::internal::ElementKind::Formula))
        .map(|element| element.text)
        .collect();
    assert_eq!(formulas, ["E = mc^2"]);
}

#[test]
fn test_extract_jats_contributor_roles() {
    let jats = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <front>
    <article-meta>
      <article-title>Test Article</article-title>
      <contrib-group>
        <contrib contrib-type="author">
          <name>
            <surname>Smith</surname>
            <given-names>John</given-names>
          </name>
        </contrib>
        <contrib contrib-type="editor">
          <name>
            <surname>Jones</surname>
            <given-names>Mary</given-names>
          </name>
        </contrib>
      </contrib-group>
    </article-meta>
  </front>
</article>"#;

    let metadata = jats_metadata(jats);
    assert_eq!(metadata.contributor_roles.len(), 2);

    let author_role = metadata
        .contributor_roles
        .iter()
        .find(|(_, role)| role == "author")
        .expect("expected author role");
    assert!(author_role.0.contains("Smith"));

    let editor_role = metadata
        .contributor_roles
        .iter()
        .find(|(_, role)| role == "editor")
        .expect("expected editor role");
    assert!(editor_role.0.contains("Jones"));
}

#[test]
fn should_report_a_header_row_only_for_tables_that_mark_one() {
    let jats = "<article><body>\
        <table><thead><tr><td>a</td></tr></thead><tbody><tr><td>1</td></tr></tbody></table>\
        <table><tr><th>b</th></tr><tr><td>2</td></tr></table>\
        <table><tbody><tr><td>c</td></tr><tr><td>3</td></tr></tbody></table>\
        </body></article>";

    let headers: Vec<bool> = jats_document(jats)
        .tables
        .iter()
        .map(|table| table.has_header)
        .collect();

    assert_eq!(headers, [true, true, false]);
}

#[test]
fn should_keep_code_verse_terms_and_floating_figures() {
    let jats = r#"<article><body><sec><preformat>SELECT 1
  FROM t</preformat><code language="sql">SELECT 2</code><verse-group><verse-line>Roses</verse-line></verse-group>
<def-list><def-item><term>DNA</term><def><p>Acid</p></def></def-item></def-list></sec></body>
<floats-group><fig><label>Figure 1</label><caption><p>Floating</p></caption></fig></floats-group></article>"#;
    let document = jats_document(jats);
    let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
    let texts: Vec<&str> = texts.into_iter().filter(|text| !text.is_empty()).collect();

    assert_eq!(
        texts,
        [
            "SELECT 1\n  FROM t",
            "SELECT 2",
            "Roses",
            "DNA",
            "Acid",
            "Figure 1: Floating"
        ]
    );
}

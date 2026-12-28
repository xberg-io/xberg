//! Regression tests for inline markup in RST table cells and comments below list/field directives.

#![cfg(feature = "office")]

use xberg::core::config::ExtractionConfig;

mod helpers;
use helpers::extract_bytes_document;

/// Inline links, roles and literals inside simple-table cells read like the paragraph above.
#[tokio::test]
async fn should_render_inline_markup_in_rst_table_cells() {
    let rst = concat!(
        "See `the guide <https://example.com/guide>`_ and ``run()``.\n\n",
        "=======  ============================================\n",
        "Name     Where\n",
        "=======  ============================================\n",
        "guide    See `the guide <https://example.com/guide>`_\n",
        "call     Use ``run()`` and :code:`stop()`\n",
        "=======  ============================================\n",
    );
    let config = ExtractionConfig {
        output_format: xberg::core::config::OutputFormat::Markdown,
        use_cache: false,
        ..Default::default()
    };
    let result = extract_bytes_document(rst.as_bytes(), "text/x-rst", &config)
        .await
        .expect("RST table with inline markup should extract");

    assert_eq!(
        result.content,
        "See [the guide](https://example.com/guide) and `run()`.\n\n\
         | Name | Where |\n| --- | --- |\n\
         | guide | See [the guide](https://example.com/guide) |\n\
         | call | Use `run()` and `stop()` |\n"
    );
    let table = &result.tables[0];
    assert_eq!(
        table.cells,
        vec![
            vec!["Name".to_string(), "Where".to_string()],
            vec!["guide".to_string(), "See the guide".to_string()],
            vec!["call".to_string(), "Use run() and stop()".to_string()],
        ]
    );
    let urls: Vec<_> = table
        .cell_annotations
        .iter()
        .filter_map(|record| match &record.annotation.kind {
            xberg::types::AnnotationKind::Link { url, .. } => Some(url.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(urls, ["https://example.com/guide"]);
    let code_spans = table
        .cell_annotations
        .iter()
        .filter(|record| matches!(record.annotation.kind, xberg::types::AnnotationKind::Code))
        .count();
    assert_eq!(code_spans, 2, "both literals become code spans: {table:?}");
}

/// A comment below a directive, comment or target on a list item or field line stays hidden.
#[tokio::test]
async fn should_hide_a_comment_below_a_directive_on_a_list_item_or_field() {
    let cases = [
        "Start.\n\n- .. admonition:: See::\n\n     .. secretw\n\nOutro.\n",
        "Start.\n\n- .. note::\n\n   .. secretw\n\nOutro.\n",
        "Start.\n\n- .. note::\n     .. secretw\n\nOutro.\n",
        "Start.\n\n- .. _name: https://example.com::\n\n     .. secretw\n\nOutro.\n",
        "Start.\n\n:Field: .. note::\n\n   .. secretw\n\nOutro.\n",
        "Start.\n\n:Field: .. note::\n     .. secretw\n\nOutro.\n",
    ];
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    for rst in cases {
        let result = extract_bytes_document(rst.as_bytes(), "text/x-rst", &config)
            .await
            .expect("RST with directive and comment should extract");
        assert!(
            !result.content.contains("secretw"),
            "comment leaked for {rst:?}: {}",
            result.content
        );
        assert!(result.content.contains("Start.") && result.content.contains("Outro."));
    }
}
/// A note in a list item whose line text ends in `::` keeps a `..` line below it as literal text (#4888).
#[tokio::test]
async fn should_show_a_literal_dot_line_under_a_note_in_a_list_item() {
    let rst = "Start alpha.\n\n- .. note:: See::\n\n     .. secretone hidden\n\nOutro bravo.\n";
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    let result = extract_bytes_document(rst.as_bytes(), "text/x-rst", &config)
        .await
        .expect("RST with a literal line under a note should extract");
    assert!(
        result.content.contains(".. secretone hidden"),
        "literal line under a note was lost: {}",
        result.content
    );
    assert!(result.content.contains("Start alpha.") && result.content.contains("Outro bravo."));
}

/// Grid, list-table and CSV table cells read inline markup like simple table cells.
#[tokio::test]
async fn should_render_inline_markup_in_rst_grid_list_and_csv_table_cells() {
    let grid = concat!(
        "See `the guide <https://example.com/guide>`_ and ``run()``.\n\n",
        "+-------+------------------------------------------+\n",
        "| Name  | Where                                    |\n",
        "+=======+==========================================+\n",
        "| guide | See `the guide <https://example.com/guide>`_ |\n",
        "+-------+------------------------------------------+\n",
        "| call  | Use ``run()`` and :code:`stop()`          |\n",
        "+-------+------------------------------------------+\n",
    );
    let list_table = concat!(
        "See `the guide <https://example.com/guide>`_ and ``run()``.\n\n",
        ".. list-table::\n",
        "   :header-rows: 1\n\n",
        "   * - Name\n",
        "     - Where\n",
        "   * - guide\n",
        "     - See `the guide <https://example.com/guide>`_\n",
        "   * - call\n",
        "     - Use ``run()`` and :code:`stop()`\n",
    );
    let csv_table = concat!(
        "See `the guide <https://example.com/guide>`_ and ``run()``.\n\n",
        ".. csv-table::\n",
        "   :header: \"Name\", \"Where\"\n\n",
        "   \"guide\", \"See `the guide <https://example.com/guide>`_\"\n",
        "   \"call\", \"Use ``run()`` and :code:`stop()`\"\n",
    );
    let expected_content = concat!(
        "See [the guide](https://example.com/guide) and `run()`.\n\n",
        "| Name | Where |\n| --- | --- |\n",
        "| guide | See [the guide](https://example.com/guide) |\n",
        "| call | Use `run()` and `stop()` |\n",
    );
    let expected_cells = vec![
        vec!["Name".to_string(), "Where".to_string()],
        vec!["guide".to_string(), "See the guide".to_string()],
        vec!["call".to_string(), "Use run() and stop()".to_string()],
    ];
    let config = ExtractionConfig {
        output_format: xberg::core::config::OutputFormat::Markdown,
        use_cache: false,
        ..Default::default()
    };
    for (kind, rst) in [("grid", grid), ("list-table", list_table), ("csv-table", csv_table)] {
        let result = extract_bytes_document(rst.as_bytes(), "text/x-rst", &config)
            .await
            .unwrap_or_else(|error| panic!("{kind} table should extract: {error}"));
        assert_eq!(result.content, expected_content, "{kind}");
        assert_eq!(result.tables.len(), 1, "{kind}: {:?}", result.tables);
        let table = &result.tables[0];
        assert_eq!(table.cells, expected_cells, "{kind}");
        let urls: Vec<_> = table
            .cell_annotations
            .iter()
            .filter_map(|record| match &record.annotation.kind {
                xberg::types::AnnotationKind::Link { url, .. } => Some(url.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(urls, ["https://example.com/guide"], "{kind}");
        let code_spans = table
            .cell_annotations
            .iter()
            .filter(|record| matches!(record.annotation.kind, xberg::types::AnnotationKind::Code))
            .count();
        assert_eq!(code_spans, 2, "{kind}: {table:?}");
    }
}

/// Literal blocks and verbatim directives in list items and fields keep lines that look like comments.
#[tokio::test]
async fn should_keep_literal_and_code_directive_lines_that_look_like_comments() {
    let cases = [
        ("list literal", "Start.\n\n- Example::\n   .. literal line\n\nOutro.\n"),
        (
            "field literal",
            "Start.\n\n:Example: Code::\n   .. literal line\n\nOutro.\n",
        ),
        (
            "list code directive",
            "Start.\n\n- .. code-block:: rst\n     .. literal line\n\nOutro.\n",
        ),
        (
            "field code directive",
            "Start.\n\n:Example: .. code-block:: rst\n   .. literal line\n\nOutro.\n",
        ),
    ];
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    for (kind, rst) in cases {
        let result = extract_bytes_document(rst.as_bytes(), "text/x-rst", &config)
            .await
            .unwrap_or_else(|error| panic!("{kind} should extract: {error}"));
        assert!(
            result.content.contains(".. literal line"),
            "{kind} lost literal content: {}",
            result.content
        );
        assert!(result.content.contains("Start.") && result.content.contains("Outro."));
        if kind.starts_with("field") {
            let field = result
                .metadata
                .additional
                .get("field_example")
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            assert!(
                field.contains(".. literal line"),
                "{kind} metadata lost literal content: {:?}",
                result.metadata.additional
            );
        }
    }
}
/// A display equation inside an annotated RST table cell still reaches the formula list.
#[tokio::test]
async fn should_record_formula_in_an_annotated_rst_table_cell() {
    let rst = concat!(
        "=======  ==============================\n",
        "Name     Value\n",
        "=======  ==============================\n",
        "area     $$A=\\pi r^2$$ and **bold**\n",
        "=======  ==============================\n",
    );
    let config = ExtractionConfig {
        output_format: xberg::core::config::OutputFormat::Markdown,
        use_cache: false,
        ..Default::default()
    };
    let result = extract_bytes_document(rst.as_bytes(), "text/x-rst", &config)
        .await
        .expect("RST table with math and inline markup should extract");

    let formulas: Vec<_> = result.formulas.iter().map(|formula| formula.latex.as_str()).collect();
    assert!(
        formulas.contains(&r"A=\pi r^2"),
        "annotated RST table cell lost its formula: {formulas:?}"
    );
    assert!(
        result.tables[0]
            .cell_annotations
            .iter()
            .any(|record| matches!(record.annotation.kind, xberg::types::AnnotationKind::Bold)),
        "annotated RST table cell lost its bold mark: {:?}",
        result.tables[0].cell_annotations
    );
}

/// Nested literal and verbatim blocks keep lines that look like comments under a directive.
#[tokio::test]
async fn should_keep_nested_literal_and_code_blocks_under_a_directive() {
    let cases = [
        (
            "list code block",
            "Start.\n\n- .. note::\n     .. code-block:: rst\n        .. literal line\n     .. hidden\n\nOutro.\n",
            false,
        ),
        (
            "list literal block",
            "Start.\n\n- .. note::\n     Example::\n        .. literal line\n     .. hidden\n\nOutro.\n",
            false,
        ),
        (
            "field code block",
            "Start.\n\n:Example: .. note::\n     .. code-block:: rst\n        .. literal line\n     .. hidden\n\nOutro.\n",
            true,
        ),
        (
            "field literal block",
            "Start.\n\n:Example: .. note::\n     Example::\n        .. literal line\n     .. hidden\n\nOutro.\n",
            true,
        ),
    ];
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    for (kind, rst, is_field) in cases {
        let result = extract_bytes_document(rst.as_bytes(), "text/x-rst", &config)
            .await
            .unwrap_or_else(|error| panic!("{kind} should extract: {error}"));
        assert!(
            result.content.contains(".. literal line"),
            "{kind} lost literal block content: {}",
            result.content
        );
        assert!(
            !result.content.contains(".. hidden"),
            "{kind} kept a comment outside the literal block: {}",
            result.content
        );
        assert!(result.content.contains("Start.") && result.content.contains("Outro."));
        if is_field {
            let field = result
                .metadata
                .additional
                .get("field_example")
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            assert!(
                field.contains(".. literal line") && !field.contains(".. hidden"),
                "{kind} metadata wrong: {:?}",
                result.metadata.additional
            );
        }
    }
}

/// A multiline comment hides its deeper body, including lines that look like block starts.
#[tokio::test]
async fn should_hide_the_body_of_a_multiline_comment_in_a_continuation() {
    let rst = concat!(
        "Start.\n\n",
        "- .. note::\n",
        "     .. comment\n",
        "        hidden body::\n",
        "        .. literal leak\n",
        "     After comment.\n\n",
        "Outro.\n",
    );
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    let result = extract_bytes_document(rst.as_bytes(), "text/x-rst", &config)
        .await
        .expect("RST with multiline comment should extract");
    assert!(
        !result.content.contains("hidden body") && !result.content.contains(".. literal leak"),
        "multiline comment body leaked: {}",
        result.content
    );
    assert!(
        result.content.contains("After comment."),
        "content after the comment was lost: {}",
        result.content
    );
    assert!(result.content.contains("Start.") && result.content.contains("Outro."));
}

/// Continuation markers unwrap nested list and field markers before classifying content.
#[tokio::test]
async fn should_handle_nested_list_and_field_markers_in_continuations() {
    let field_with_list = concat!(
        "Start.\n\n",
        ":Example: .. note::\n",
        "     - .. code-block:: rst\n",
        "          .. literal line\n",
        "     - .. hidden\n",
        "        hidden body\n\n",
        "Outro.\n",
    );
    let list_with_field = concat!(
        "Start.\n\n",
        "- .. note::\n",
        "     :Block: .. code-block:: rst\n",
        "        .. literal line\n",
        "     :Hidden: .. hidden\n",
        "        hidden body\n\n",
        "Outro.\n",
    );
    let list_with_field_owner = concat!(
        "Start.\n\n",
        "- :Example: .. note::\n",
        "     .. hidden\n",
        "        hidden body\n\n",
        "Outro.\n",
    );
    let cases = [
        ("field with list marker", field_with_list, true),
        ("list with field marker", list_with_field, false),
        ("list owner with field marker", list_with_field_owner, false),
    ];
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    for (kind, rst, is_field) in cases {
        let result = extract_bytes_document(rst.as_bytes(), "text/x-rst", &config)
            .await
            .unwrap_or_else(|error| panic!("{kind} should extract: {error}"));
        if kind != "list owner with field marker" {
            assert!(
                result.content.contains(".. literal line"),
                "{kind} lost literal block content: {}",
                result.content
            );
        }
        assert!(
            !result.content.contains(".. hidden") && !result.content.contains("hidden body"),
            "{kind} kept a nested comment: {}",
            result.content
        );
        assert!(result.content.contains("Start.") && result.content.contains("Outro."));
        if is_field {
            let field = result
                .metadata
                .additional
                .get("field_example")
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            assert!(
                field.contains(".. literal line") && !field.contains(".. hidden") && !field.contains("hidden body"),
                "{kind} metadata wrong: {:?}",
                result.metadata.additional
            );
        }
    }
}

/// A blank line inside a comment body stays hidden until the comment dedents.
#[tokio::test]
async fn should_hide_a_multiline_comment_across_a_blank_line() {
    let list_comment = concat!(
        "Start.\n\n",
        "- .. note::\n",
        "     .. comment\n",
        "\n",
        "        hidden body::\n",
        "        .. literal leak\n",
        "     After comment.\n\n",
        "Outro.\n",
    );
    let field_comment = concat!(
        "Start.\n\n",
        ":Example: .. note::\n",
        "     .. comment\n",
        "\n",
        "        hidden body::\n",
        "        .. literal leak\n",
        "     After comment.\n\n",
        "Outro.\n",
    );
    let literal_after_comment = concat!(
        "Start.\n\n",
        "- .. note::\n",
        "     .. comment\n",
        "\n",
        "     Example::\n",
        "        .. literal line\n\n",
        "Outro.\n",
    );
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };

    for (kind, rst, is_field) in [("list", list_comment, false), ("field", field_comment, true)] {
        let result = extract_bytes_document(rst.as_bytes(), "text/x-rst", &config)
            .await
            .unwrap_or_else(|error| panic!("{kind} should extract: {error}"));
        assert!(
            !result.content.contains("hidden body") && !result.content.contains(".. literal leak"),
            "{kind} leaked a comment body across a blank line: {}",
            result.content
        );
        assert!(
            result.content.contains("After comment."),
            "{kind} lost content after the comment: {}",
            result.content
        );
        assert!(result.content.contains("Start.") && result.content.contains("Outro."));
        if is_field {
            let field = result
                .metadata
                .additional
                .get("field_example")
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            assert!(
                !field.contains("hidden body") && !field.contains(".. literal leak"),
                "{kind} metadata leaked a comment body: {:?}",
                result.metadata.additional
            );
            assert!(
                field.contains("After comment."),
                "{kind} metadata lost content after the comment: {:?}",
                result.metadata.additional
            );
        }
    }

    let result = extract_bytes_document(literal_after_comment.as_bytes(), "text/x-rst", &config)
        .await
        .expect("RST literal after a comment and blank line should extract");
    assert!(
        result.content.contains(".. literal line"),
        "literal block after a comment and blank line was lost: {}",
        result.content
    );
    assert!(result.content.contains("Start.") && result.content.contains("Outro."));
}

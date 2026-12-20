#[test]
fn test_chunk_empty_boundaries() {
    let config = ChunkingConfig {
        max_size: 30,
        overlap: 5,
        trim: true,
        chunker_type: ChunkerType::Text,
        ..Default::default()
    };
    let text = "Some text content here.";
    let boundaries: Vec<PageBoundary> = vec![];

    let result = chunk_text(text, &config, Some(&boundaries)).unwrap();
    assert_eq!(result.chunks.len(), 1);

    assert_eq!(result.chunks[0].metadata.first_page, None);
    assert_eq!(result.chunks[0].metadata.last_page, None);
}

#[test]
fn test_chunk_spanning_multiple_pages() {
    let config = ChunkingConfig {
        max_size: 50,
        overlap: 5,
        trim: false,
        chunker_type: ChunkerType::Text,
        ..Default::default()
    };
    let text = "0123456789 AAAAAAAAAA 1111111111 BBBBBBBBBB 2222222222";

    let boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: 20,
            page_number: 1,
        },
        PageBoundary {
            byte_start: 20,
            byte_end: 40,
            page_number: 2,
        },
        PageBoundary {
            byte_start: 40,
            byte_end: 54,
            page_number: 3,
        },
    ];

    let result = chunk_text(text, &config, Some(&boundaries)).unwrap();
    assert!(result.chunks.len() >= 2);

    for chunk in &result.chunks {
        assert!(chunk.metadata.first_page.is_some() || chunk.metadata.last_page.is_some());
    }
}

#[test]
fn test_chunk_text_with_invalid_boundary_range() {
    let config = ChunkingConfig {
        max_size: 30,
        overlap: 5,
        trim: true,
        chunker_type: ChunkerType::Text,
        ..Default::default()
    };
    let text = "Page one content here. Page two content.";

    let boundaries = vec![PageBoundary {
        byte_start: 10,
        byte_end: 5,
        page_number: 1,
    }];

    let result = chunk_text(text, &config, Some(&boundaries));
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(err.to_string().contains("Invalid boundary range"));
    assert!(err.to_string().contains("byte_start"));
}

#[test]
fn test_chunk_text_with_unsorted_boundaries() {
    let config = ChunkingConfig {
        max_size: 30,
        overlap: 5,
        trim: true,
        chunker_type: ChunkerType::Text,
        ..Default::default()
    };
    let text = "Page one content here. Page two content.";

    let boundaries = vec![
        PageBoundary {
            byte_start: 22,
            byte_end: 40,
            page_number: 2,
        },
        PageBoundary {
            byte_start: 0,
            byte_end: 21,
            page_number: 1,
        },
    ];

    let result = chunk_text(text, &config, Some(&boundaries));
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(err.to_string().contains("not sorted"));
    assert!(err.to_string().contains("boundaries"));
}

#[test]
fn test_chunk_text_with_overlapping_boundaries() {
    let config = ChunkingConfig {
        max_size: 30,
        overlap: 5,
        trim: true,
        chunker_type: ChunkerType::Text,
        ..Default::default()
    };
    let text = "Page one content here. Page two content.";

    let boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: 25,
            page_number: 1,
        },
        PageBoundary {
            byte_start: 20,
            byte_end: 40,
            page_number: 2,
        },
    ];

    let result = chunk_text(text, &config, Some(&boundaries));
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(err.to_string().contains("Overlapping"));
    assert!(err.to_string().contains("boundaries"));
}

#[test]
fn test_chunk_with_pages_basic() {
    let config = ChunkingConfig {
        max_size: 25,
        overlap: 5,
        trim: true,
        chunker_type: ChunkerType::Text,
        ..Default::default()
    };
    let text = "First page content here.Second page content here.Third page.";

    let boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: 24,
            page_number: 1,
        },
        PageBoundary {
            byte_start: 24,
            byte_end: 50,
            page_number: 2,
        },
        PageBoundary {
            byte_start: 50,
            byte_end: 60,
            page_number: 3,
        },
    ];

    let result = chunk_text(text, &config, Some(&boundaries)).unwrap();

    if !result.chunks.is_empty() {
        assert!(result.chunks[0].metadata.first_page.is_some());
    }
}

#[test]
fn test_chunk_with_pages_single_page_chunk() {
    let config = ChunkingConfig {
        max_size: 100,
        overlap: 10,
        trim: true,
        chunker_type: ChunkerType::Text,
        ..Default::default()
    };
    let text = "All content on single page fits in one chunk.";

    let boundaries = vec![PageBoundary {
        byte_start: 0,
        byte_end: 45,
        page_number: 1,
    }];

    let result = chunk_text(text, &config, Some(&boundaries)).unwrap();
    assert_eq!(result.chunks.len(), 1);
    assert_eq!(result.chunks[0].metadata.first_page, Some(1));
    assert_eq!(result.chunks[0].metadata.last_page, Some(1));
}

#[test]
fn test_chunk_with_pages_no_overlap() {
    let config = ChunkingConfig {
        max_size: 20,
        overlap: 0,
        trim: false,
        chunker_type: ChunkerType::Text,
        ..Default::default()
    };
    let text = "AAAAA BBBBB CCCCC DDDDD";

    let boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: 11,
            page_number: 1,
        },
        PageBoundary {
            byte_start: 11,
            byte_end: 23,
            page_number: 2,
        },
    ];

    let result = chunk_text(text, &config, Some(&boundaries)).unwrap();
    assert!(!result.chunks.is_empty());

    for chunk in &result.chunks {
        if let (Some(first), Some(last)) = (chunk.metadata.first_page, chunk.metadata.last_page) {
            assert!(first <= last);
        }
    }
}

#[test]
fn test_chunk_metadata_page_range_accuracy() {
    let config = ChunkingConfig {
        max_size: 30,
        overlap: 5,
        trim: true,
        chunker_type: ChunkerType::Text,
        ..Default::default()
    };
    let text = "Page One Content Here.Page Two.";

    let boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: 21,
            page_number: 1,
        },
        PageBoundary {
            byte_start: 21,
            byte_end: 31,
            page_number: 2,
        },
    ];

    let result = chunk_text(text, &config, Some(&boundaries)).unwrap();

    for chunk in &result.chunks {
        assert_eq!(chunk.metadata.byte_end - chunk.metadata.byte_start, chunk.content.len());
    }
}

/// Regression test for GitHub issue #439:
/// Chunk metadata reports wrong page numbers for documents with many pages.
/// The byte offset drift causes chunks near the end of the document to
/// reference pages far earlier than where their content actually resides.
#[test]
fn test_issue_439_chunk_page_metadata_many_pages() {
    let num_pages = 50;
    let mut full_text = String::new();
    let mut boundaries = Vec::new();

    for p in 1..=num_pages {
        let page_content = format!(
            "Page {} content. This is the text on page number {}. It has some words to fill space here. ",
            p, p
        );
        let start = full_text.len();
        full_text.push_str(&page_content);
        let end = full_text.len();
        boundaries.push(PageBoundary {
            byte_start: start,
            byte_end: end,
            page_number: p,
        });
    }

    let config = ChunkingConfig {
        max_size: 200,
        overlap: 50,
        trim: true,
        chunker_type: ChunkerType::Text,
        ..Default::default()
    };

    let result = chunk_text(&full_text, &config, Some(&boundaries)).unwrap();

    let last_chunk = result.chunks.last().unwrap();
    assert!(
        last_chunk.metadata.last_page.unwrap() >= num_pages - 2,
        "Last chunk should reference near the last page ({}), but got {:?}",
        num_pages,
        last_chunk.metadata.last_page
    );

    for (i, chunk) in result.chunks.iter().enumerate() {
        let actual_pos = full_text
            .find(&chunk.content)
            .expect("Chunk content must be a substring of the original text");
        let actual_page = boundaries
            .iter()
            .find(|b| actual_pos >= b.byte_start && actual_pos < b.byte_end)
            .map(|b| b.page_number);

        if let (Some(reported), Some(actual)) = (chunk.metadata.first_page, actual_page) {
            assert_eq!(
                reported, actual,
                "Chunk {} reports first_page={} but content starts on page {} \
                 (byte_start={}, actual_pos={})",
                i, reported, actual, chunk.metadata.byte_start, actual_pos
            );
        }
    }
}

/// Verify that chunk byte_start/byte_end match the actual position of the
/// chunk content within the original text.
#[test]
fn test_issue_439_chunk_byte_offsets_match_text_position() {
    let text = "Alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quebec romeo sierra tango uniform victor whiskey xray yankee zulu. ";
    let repeated = text.repeat(5);

    let boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: text.len(),
            page_number: 1,
        },
        PageBoundary {
            byte_start: text.len(),
            byte_end: text.len() * 2,
            page_number: 2,
        },
        PageBoundary {
            byte_start: text.len() * 2,
            byte_end: text.len() * 3,
            page_number: 3,
        },
        PageBoundary {
            byte_start: text.len() * 3,
            byte_end: text.len() * 4,
            page_number: 4,
        },
        PageBoundary {
            byte_start: text.len() * 4,
            byte_end: text.len() * 5,
            page_number: 5,
        },
    ];

    let config = ChunkingConfig {
        max_size: 80,
        overlap: 20,
        trim: true,
        chunker_type: ChunkerType::Text,
        ..Default::default()
    };

    let result = chunk_text(&repeated, &config, Some(&boundaries)).unwrap();

    for (i, chunk) in result.chunks.iter().enumerate() {
        let byte_start = chunk.metadata.byte_start;
        let byte_end = chunk.metadata.byte_end;
        assert!(
            byte_end <= repeated.len(),
            "Chunk {} byte_end ({}) exceeds text length ({})",
            i,
            byte_end,
            repeated.len()
        );
        assert_eq!(
            &repeated[byte_start..byte_end],
            chunk.content,
            "Chunk {} content doesn't match text at byte_start={}..byte_end={}",
            i,
            byte_start,
            byte_end
        );
    }
}

#[test]
fn test_chunk_page_range_boundary_edge_cases() {
    let config = ChunkingConfig {
        max_size: 10,
        overlap: 2,
        trim: false,
        chunker_type: ChunkerType::Text,
        ..Default::default()
    };
    let text = "0123456789ABCDEFGHIJ";

    let boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: 10,
            page_number: 1,
        },
        PageBoundary {
            byte_start: 10,
            byte_end: 20,
            page_number: 2,
        },
    ];

    let result = chunk_text(text, &config, Some(&boundaries)).unwrap();

    for chunk in &result.chunks {
        let on_page1 = chunk.metadata.byte_start < 10;
        let on_page2 = chunk.metadata.byte_end > 10;

        if on_page1 && on_page2 {
            assert_eq!(chunk.metadata.first_page, Some(1));
            assert_eq!(chunk.metadata.last_page, Some(2));
        } else if on_page1 {
            assert_eq!(chunk.metadata.first_page, Some(1));
        } else if on_page2 {
            assert_eq!(chunk.metadata.first_page, Some(2));
        }
    }
}

fn make_large_table(rows: usize) -> String {
    let mut s = "| Name | Value | Description |\n|------|-------|-------------|\n".to_string();
    for i in 0..rows {
        s.push_str(&format!(
            "| item{i} | {i} | Description of item {i} with some extra text |\n"
        ));
    }
    s
}

#[test]
fn table_repeat_header_prepends_to_continuation_chunks() {
    let markdown = make_large_table(40);
    let config = ChunkingConfig {
        max_size: 300,
        overlap: 0,
        trim: true,
        chunker_type: ChunkerType::Markdown,
        table_chunking: TableChunkingMode::RepeatHeader,
        ..Default::default()
    };
    let result = chunk_text(&markdown, &config, None).unwrap();
    assert!(result.chunks.len() > 1, "table must split into multiple chunks");

    for chunk in &result.chunks {
        let trimmed = chunk.content.trim_start();
        if trimmed.starts_with('|') {
            assert!(
                chunk.content.contains("|------|"),
                "chunk missing separator row (header must be prepended):\n{:?}",
                chunk.content,
            );
            assert!(
                chunk.content.contains("| Name | Value | Description |"),
                "chunk missing header row:\n{:?}",
                chunk.content,
            );
        }
    }
}

#[test]
fn table_split_mode_default_leaves_continuation_chunks_without_header() {
    let markdown = make_large_table(40);
    let config = ChunkingConfig {
        max_size: 300,
        overlap: 0,
        trim: true,
        chunker_type: ChunkerType::Markdown,
        ..Default::default()
    };
    let result = chunk_text(&markdown, &config, None).unwrap();
    assert!(result.chunks.len() > 1, "table must split into multiple chunks");

    let continuation_without_header = result.chunks.iter().skip(1).any(|c| {
        let t = c.content.trim_start();
        t.starts_with('|') && !c.content.contains("|------|")
    });
    assert!(
        continuation_without_header,
        "default Split mode must not inject headers into continuation chunks"
    );
}

#[test]
fn table_repeat_header_two_split_tables_each_get_own_header() {
    let table1 = "| Name | Value | Description |\n|------|-------|-------------|\n".to_string()
        + &"| item | val | some description text here |\n".repeat(30);
    let separator = "\n\n---\n\n";
    let table2 = "| Alpha | Beta | Gamma |\n|-------|------|-------|\n".to_string()
        + &"| alpha | beta | gamma value here |\n".repeat(30);
    let markdown = format!("{table1}{separator}{table2}");

    let config = ChunkingConfig {
        max_size: 300,
        overlap: 0,
        trim: true,
        chunker_type: ChunkerType::Markdown,
        table_chunking: TableChunkingMode::RepeatHeader,
        ..Default::default()
    };
    let result = chunk_text(&markdown, &config, None).unwrap();
    assert!(result.chunks.len() > 2, "both tables must produce multiple chunks");

    for chunk in &result.chunks {
        let trimmed = chunk.content.trim_start();
        if !trimmed.starts_with('|') {
            continue;
        }
        let mut lines = trimmed.lines();
        lines.next();
        let second = lines.next().unwrap_or("").trim();
        assert!(
            second.starts_with('|') && second.contains('-'),
            "table chunk missing separator on second line:\n{:?}",
            chunk.content,
        );
    }

    for chunk in &result.chunks {
        if chunk.content.contains("alpha") || chunk.content.contains("Alpha") {
            assert!(
                !chunk.content.contains("Name") || chunk.content.contains("Alpha"),
                "table2 chunk must not be contaminated with table1 header:\n{:?}",
                chunk.content,
            );
        }
    }
}

#[test]
fn table_repeat_header_text_chunker_is_unaffected() {
    let markdown = make_large_table(40);
    let config = ChunkingConfig {
        max_size: 300,
        overlap: 0,
        trim: true,
        chunker_type: ChunkerType::Text,
        table_chunking: TableChunkingMode::RepeatHeader,
        ..Default::default()
    };
    let result = chunk_text(&markdown, &config, None).unwrap();
    assert!(!result.chunks.is_empty());
}

#[test]
fn table_repeat_header_single_chunk_table_unchanged() {
    let markdown = "| Col1 | Col2 |\n|------|------|\n| A    | B    |\n| C    | D    |\n";
    let config = ChunkingConfig {
        max_size: 5000,
        overlap: 0,
        trim: true,
        chunker_type: ChunkerType::Markdown,
        table_chunking: TableChunkingMode::RepeatHeader,
        ..Default::default()
    };
    let result = chunk_text(markdown, &config, None).unwrap();
    assert_eq!(result.chunks.len(), 1, "small table must stay in one chunk");
    assert_eq!(
        result.chunks[0].content.matches("|------|").count(),
        1,
        "header must appear exactly once, not be duplicated"
    );
}

#[test]
fn table_repeat_header_with_overlap_prepends_header_to_continuation_chunks() {
    let markdown = make_large_table(40);
    let config = ChunkingConfig {
        max_size: 300,
        overlap: 50,
        trim: true,
        chunker_type: ChunkerType::Markdown,
        table_chunking: TableChunkingMode::RepeatHeader,
        ..Default::default()
    };
    let result = chunk_text(&markdown, &config, None).unwrap();
    assert!(
        result.chunks.len() > 2,
        "table must split into multiple chunks with overlap"
    );
    for chunk in &result.chunks {
        let lines: Vec<&str> = chunk.content.lines().filter(|l| !l.is_empty()).collect();
        if lines.first().is_some_and(|l| l.starts_with('|')) {
            let second_line_is_separator = lines
                .get(1)
                .is_some_and(|l| l.chars().all(|c| matches!(c, '|' | '-' | ' ')));
            assert!(
                second_line_is_separator,
                "table chunk must have separator on 2nd line; got:\n{}",
                chunk.content
            );
        }
    }
}

#[test]
fn table_repeat_header_oversized_header_does_not_panic() {
    let wide_cols: String = (0..20).map(|i| format!("| Column {i:02} ")).collect::<String>() + "|";
    let separator: String = (0..20).map(|_| "|----------").collect::<String>() + "|";
    let row: String = (0..20).map(|i| format!("| value  {i:02} ")).collect::<String>() + "|";
    let rows: String = (0..20).map(|_| format!("{row}\n")).collect::<String>();
    let markdown = format!("{wide_cols}\n{separator}\n{rows}");
    let config = ChunkingConfig {
        max_size: 50,
        overlap: 0,
        trim: true,
        chunker_type: ChunkerType::Markdown,
        table_chunking: TableChunkingMode::RepeatHeader,
        ..Default::default()
    };
    let result = chunk_text(&markdown, &config, None).unwrap();
    assert!(
        !result.chunks.is_empty(),
        "must produce chunks even with oversized header"
    );
}

/// A data row whose cell contains a lone dash (`| - |`) must NOT be treated
/// as a separator row and must NOT trigger spurious header injection.
#[test]
fn table_repeat_header_single_dash_data_cell_not_misidentified_as_separator() {
    let markdown = "| Item | Status |\n|------|--------|\n| foo  | - |\n| bar  | done |\n| baz  | :- |\n";
    let config = ChunkingConfig {
        max_size: 5000,
        overlap: 0,
        trim: true,
        chunker_type: ChunkerType::Markdown,
        table_chunking: TableChunkingMode::RepeatHeader,
        ..Default::default()
    };
    let result = chunk_text(markdown, &config, None).unwrap();
    assert_eq!(result.chunks.len(), 1, "small table must fit in one chunk");
    assert_eq!(
        result.chunks[0].content.matches("|------|").count(),
        1,
        "separator must appear exactly once — no spurious injection from data rows with dashes:\n{:?}",
        result.chunks[0].content,
    );
    assert!(
        result.chunks[0].content.contains("| foo  | - |"),
        "data row with lone-dash cell must be preserved:\n{:?}",
        result.chunks[0].content,
    );
    assert!(
        result.chunks[0].content.contains("| baz  | :- |"),
        "data row with colon-dash cell must be preserved:\n{:?}",
        result.chunks[0].content,
    );
}

/// A CRLF-input table whose rows are split across chunks must produce continuation
/// chunks where the injected header uses `\r\n` consistently with the body.
#[test]
fn table_repeat_header_crlf_input_header_uses_crlf_line_endings() {
    let header = "| Name | Value |\r\n|------|-------|\r\n";
    let data_rows: String = (0..40).map(|i| format!("| item{i:02} | {i:03} |\r\n")).collect();
    let markdown = format!("{header}{data_rows}");

    let config = ChunkingConfig {
        max_size: 200,
        overlap: 0,
        trim: true,
        chunker_type: ChunkerType::Markdown,
        table_chunking: TableChunkingMode::RepeatHeader,
        ..Default::default()
    };
    let result = chunk_text(&markdown, &config, None).unwrap();
    assert!(result.chunks.len() > 1, "CRLF table must split into multiple chunks");

    for (i, chunk) in result.chunks.iter().enumerate().skip(1) {
        let trimmed = chunk.content.trim_start();
        if !trimmed.starts_with('|') {
            continue;
        }
        assert!(
            chunk.content.contains("\r\n"),
            "continuation chunk {} must contain \\r\\n line endings from injected header, but got:\n{:?}",
            i,
            chunk.content,
        );
        assert!(
            chunk.content.contains("| Name | Value |\r\n"),
            "continuation chunk {} injected header row must end with \\r\\n, not \\n:\n{:?}",
            i,
            chunk.content,
        );
        assert!(
            chunk.content.contains("|-------|\r\n"),
            "continuation chunk {} injected separator must end with \\r\\n, not \\n:\n{:?}",
            i,
            chunk.content,
        );
    }
}

/// Tables using GFM alignment separators (`:---`, `---:`, `:---:`) must still be
/// correctly detected and their headers injected into continuation chunks.
#[test]
fn table_repeat_header_alignment_separators_are_detected_correctly() {
    let header = "| Left | Right | Center |\n|:-----|------:|:------:|\n";
    let data_rows: String = (0..40).map(|i| format!("| l{i:02} | r{i:02} | c{i:02} |\n")).collect();
    let markdown = format!("{header}{data_rows}");

    let config = ChunkingConfig {
        max_size: 200,
        overlap: 0,
        trim: true,
        chunker_type: ChunkerType::Markdown,
        table_chunking: TableChunkingMode::RepeatHeader,
        ..Default::default()
    };
    let result = chunk_text(&markdown, &config, None).unwrap();
    assert!(
        result.chunks.len() > 1,
        "alignment-separator table must split into multiple chunks"
    );

    for chunk in &result.chunks {
        let trimmed = chunk.content.trim_start();
        if !trimmed.starts_with('|') {
            continue;
        }
        assert!(
            chunk.content.contains("| Left | Right | Center |"),
            "alignment-separator table chunk missing header row:\n{:?}",
            chunk.content,
        );
        assert!(
            chunk.content.contains("|:-----|------:|:------:|"),
            "alignment-separator table chunk missing alignment separator row:\n{:?}",
            chunk.content,
        );
    }
}

fn assert_every_table_chunk_has_header(separator_line: &str, overlap: usize) {
    let long_row = vec!["news channel"; 20].join(" ");
    let short_rows: String = (1..=8).map(|i| format!("| Short {i} | Radio {i} |\n")).collect();
    let markdown = format!(
        "| Television | Radio |\n{separator_line}\n| {long_row} | Radio A |\n{short_rows}\nText after the table."
    );
    let config = ChunkingConfig {
        max_size: 200,
        overlap,
        trim: true,
        chunker_type: ChunkerType::Markdown,
        table_chunking: TableChunkingMode::RepeatHeader,
        ..Default::default()
    };
    let result = chunk_text(&markdown, &config, None).unwrap();
    let table_chunks: Vec<_> = result
        .chunks
        .iter()
        .filter(|c| c.content.contains("news channel") || c.content.contains("Short "))
        .collect();
    assert!(table_chunks.len() > 2, "table must be split: {:?}", result.chunks);
    for chunk in table_chunks {
        assert!(
            chunk.content.starts_with("| Television | Radio |\n| --- | --- |"),
            "table chunk lost its column names:\n{:?}",
            chunk.content,
        );
        assert_eq!(
            chunk.content.matches("| --- | --- |").count(),
            1,
            "separator duplicated:\n{:?}",
            chunk.content,
        );
    }
}

#[test]
fn table_repeat_header_separator_with_trailing_spaces_still_repeats_header() {
    assert_every_table_chunk_has_header("| --- | --- |  ", 0);
}

#[test]
fn table_repeat_header_overlap_chunk_starting_on_separator_line_gets_column_names() {
    for overlap in [20, 40, 100] {
        assert_every_table_chunk_has_header("| --- | --- |", overlap);
    }
}

#[test]
fn table_repeat_header_long_row_keeps_header_on_all_continuation_chunks() {
    let long_row = vec!["news channel"; 20].join(" ");
    let short_rows: String = (1..=8).map(|i| format!("| Short {i} | Radio {i} |\n")).collect();
    let markdown = format!(
        "Text before the table.\n\n| Television | Radio |\n| --- | --- |\n| {long_row} | Radio A |\n{short_rows}\nText after the table."
    );
    let config = ChunkingConfig {
        max_size: 200,
        overlap: 0,
        trim: true,
        chunker_type: ChunkerType::Markdown,
        table_chunking: TableChunkingMode::RepeatHeader,
        ..Default::default()
    };
    let result = chunk_text(&markdown, &config, None).unwrap();
    let expected_header = "| Television | Radio |\n| --- | --- |\n";

    assert_eq!(result.chunk_count, result.chunks.len());
    for (idx, chunk) in result.chunks.iter().enumerate() {
        assert_eq!(chunk.metadata.chunk_index, idx);
        assert_eq!(chunk.metadata.total_chunks, result.chunks.len());

        let is_prose = chunk.content == "Text before the table." || chunk.content == "Text after the table.";
        if is_prose {
            assert!(
                !chunk.content.contains("| Television | Radio |"),
                "prose chunk must not receive table header:\n{:?}",
                chunk.content,
            );
            continue;
        }

        assert!(
            chunk.content.starts_with(expected_header),
            "table chunk {idx} must start with repeated header:\n{:?}",
            chunk.content,
        );
        let body = &chunk.content[expected_header.len()..];
        assert!(
            !body.trim().is_empty(),
            "chunk {idx} must not be a header-only orphan:\n{:?}",
            chunk.content,
        );
    }

    assert!(
        result.chunks.iter().any(|c| c.content.contains("Radio A")),
        "tail of split long row must be present",
    );
    assert!(
        result.chunks.iter().any(|c| c.content.contains("Short 8")),
        "trailing short rows must be present",
    );
}

/// Regression test for #255: with `ChunkSizing::Tokenizer` pointed at a registered
/// [`crate::plugins::TokenizerBackend`], `token_count` must be populated from that
/// backend's count instead of staying `None` forever.
#[cfg(feature = "chunking-tokenizers")]
#[test]
fn test_token_count_populated_from_registered_tokenizer_backend() {
    use crate::plugins::registry::test_support::TokenizerRegistryGuard;
    use crate::plugins::{Plugin, TokenizerBackend, register_tokenizer_backend};
    use std::sync::Arc;

    struct WordCountTokenizer;
    impl Plugin for WordCountTokenizer {
        fn name(&self) -> &str {
            "chunking-core-word-count-tokenizer"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }
    impl TokenizerBackend for WordCountTokenizer {
        fn count_tokens(&self, text: &str) -> usize {
            text.split_whitespace().count()
        }
    }

    let _guard = TokenizerRegistryGuard::acquire();
    register_tokenizer_backend(Arc::new(WordCountTokenizer)).unwrap();

    let config = ChunkingConfig {
        max_size: 100,
        overlap: 0,
        trim: true,
        chunker_type: ChunkerType::Text,
        sizing: crate::core::config::ChunkSizing::Tokenizer {
            model: "chunking-core-word-count-tokenizer".to_string(),
            cache_dir: None,
        },
        ..Default::default()
    };
    let text = "one two three four five";
    let result = chunk_text(text, &config, None).unwrap();

    assert_eq!(result.chunks.len(), 1);
    assert_eq!(
        result.chunks[0].metadata.token_count,
        Some(5),
        "token_count must be populated from the registered tokenizer backend, not left None"
    );
}

/// Regression test for #3291: a tokenizer backend that adds special tokens to every
/// counted text reports more tokens than the text has bytes. Every chunk, counted
/// with that backend, must still fit `max_size`.
#[cfg(feature = "chunking-tokenizers")]
#[test]
fn test_tokenizer_backend_with_special_tokens_keeps_chunks_within_budget() {
    use crate::plugins::registry::test_support::TokenizerRegistryGuard;
    use crate::plugins::{Plugin, TokenizerBackend, register_tokenizer_backend};
    use std::sync::Arc;

    struct ByteCountTokenizer {
        name: String,
        special_tokens: usize,
    }
    impl Plugin for ByteCountTokenizer {
        fn name(&self) -> &str {
            &self.name
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }
    impl TokenizerBackend for ByteCountTokenizer {
        fn count_tokens(&self, text: &str) -> usize {
            if text.is_empty() {
                0
            } else {
                text.len() + self.special_tokens
            }
        }
    }

    const MAX_TOKENS: usize = 64;
    let text = (0..40_usize)
        .map(|i| {
            let digits: String = (0..64_usize)
                .map(|j| char::from_digit(((i * 7 + j) % 16) as u32, 16).unwrap())
                .collect();
            format!("{i:04x}:{digits}")
        })
        .collect::<Vec<_>>()
        .join("\n");

    let _guard = TokenizerRegistryGuard::acquire();
    for special_tokens in [0_usize, 2, 5] {
        let name = format!("chunking-core-byte-count-tokenizer-{special_tokens}");
        let backend = Arc::new(ByteCountTokenizer {
            name: name.clone(),
            special_tokens,
        });
        register_tokenizer_backend(backend.clone()).unwrap();

        for chunker_type in [ChunkerType::Text, ChunkerType::Markdown] {
            let config = ChunkingConfig {
                max_size: MAX_TOKENS,
                overlap: 8,
                trim: true,
                chunker_type,
                sizing: crate::core::config::ChunkSizing::Tokenizer {
                    model: name.clone(),
                    cache_dir: None,
                },
                ..Default::default()
            };
            let result = chunk_text(&text, &config, None).unwrap();

            assert!(
                result.chunks.len() > 1,
                "the text must be split for the budget to matter"
            );
            let over: Vec<(usize, &str)> = result
                .chunks
                .iter()
                .map(|chunk| (backend.count_tokens(&chunk.content), chunk.content.as_str()))
                .filter(|&(count, _)| count > MAX_TOKENS)
                .collect();
            assert!(
                over.is_empty(),
                "{special_tokens} special tokens, {chunker_type:?}: {} of {} chunks exceed {MAX_TOKENS} tokens: {over:?}",
                over.len(),
                result.chunks.len()
            );
        }
    }
}

/// `token_count` has no meaningful value for character-based sizing (the default);
/// it must stay `None` rather than being populated with a bogus count.
#[test]
fn test_token_count_stays_none_for_character_sizing() {
    let config = ChunkingConfig::default();
    let result = chunk_text("hello world", &config, None).unwrap();
    assert_eq!(result.chunks.len(), 1);
    assert_eq!(result.chunks[0].metadata.token_count, None);
}

/// Regression test for #211: heading-context-aware classification rules (e.g.
/// `is_schedule`, which inspects the *heading text*, not just the chunk body) are
/// dead at `build_chunks` time because `heading_context` is always `None` there —
/// it is only resolved afterward. After the fix, chunks must be reclassified using
/// the now-known `heading_context`.
#[test]
fn test_chunk_reclassified_after_heading_context_resolved() {
    let heading = "# Schedule 1";
    // No schedule/annex/appendix/exhibit keyword in the body itself, and not
    // matching any other higher-priority rule (heading/code/table/formula/
    // definitions/signature/operative-clause/party-list), so this body classifies
    // as `Unknown` on its own — only the heading context can make it `Schedule`.
    let body = "This paragraph states general provisions applicable under the arrangement.";
    let markdown = format!("{heading}\n\n{body}");

    // Small enough that the heading and body land in separate chunks, so the body
    // chunk's own content never starts with '#' (which would otherwise trip the
    // higher-priority `is_heading` rule instead of exercising `is_schedule`).
    let config = ChunkingConfig {
        max_size: body.len(),
        overlap: 0,
        trim: true,
        chunker_type: ChunkerType::Markdown,
        ..Default::default()
    };
    let result = chunk_text(&markdown, &config, None).unwrap();

    let body_chunk = result
        .chunks
        .iter()
        .find(|c| c.content.trim() == body)
        .unwrap_or_else(|| {
            panic!(
                "expected a chunk containing exactly the body text, got: {:?}",
                result.chunks
            )
        });

    assert!(
        body_chunk.metadata.heading_context.is_some(),
        "body chunk must have heading_context resolved"
    );
    assert_eq!(
        body_chunk.chunk_type,
        crate::types::ChunkType::Schedule,
        "chunk under a 'Schedule 1' heading must reclassify as Schedule once heading_context is known, got {:?}",
        body_chunk.chunk_type
    );
}

/// #3818: the cached `Arc<Tokenizer>` is passed to the sizer instead of deep-cloned per call;
/// chunk boundaries must be identical to those produced with an owned clone of the tokenizer.
#[cfg(feature = "chunking-tokenizers")]
#[test]
fn test_tokenizer_sizing_with_shared_arc_matches_owned_clone() {
    use crate::chunking::tokenizer_cache::seed_pretrained_for_test;
    use std::sync::Arc;

    const BERT: &[u8] = include_bytes!("../../testdata/bert-base-uncased.tokenizer.json");
    let model = "offline-bert-3818";
    // The shared `Bytes(BERT)` cache entry is borrowed by other tokenizer tests running in
    // parallel, so counting references to it would measure their activity, not this sizer. Seed
    // the unique pretrained key with its own tokenizer instead. ~keep
    let mut tokenizer = tokenizers::Tokenizer::from_bytes(BERT).expect("bundled tokenizer parses");
    tokenizer.with_truncation(None).unwrap();
    let tokenizer = Arc::new(tokenizer);
    seed_pretrained_for_test(model, Arc::clone(&tokenizer));
    let strong_before = Arc::strong_count(&tokenizer);

    let text = "The quick brown fox jumps over the lazy dog. ".repeat(40);
    let config = ChunkingConfig {
        max_size: 25,
        overlap: 3,
        trim: true,
        chunker_type: ChunkerType::Text,
        sizing: crate::core::config::ChunkSizing::Tokenizer {
            model: model.to_string(),
            cache_dir: None,
        },
        ..Default::default()
    };
    let result = chunk_text(&text, &config, None).unwrap();
    assert!(result.chunks.len() > 3, "text must split into several chunks");

    let owned_config = ChunkConfig::new(ChunkCapacity::new(config.max_size))
        .with_sizer((*tokenizer).clone())
        .with_overlap(config.overlap)
        .unwrap()
        .with_trim(config.trim);
    let expected = split_with_config(&text, &config.chunker_type, owned_config);
    let actual: Vec<&str> = result.chunks.iter().map(|c| c.content.as_str()).collect();
    assert_eq!(actual, expected);
    assert_eq!(
        Arc::strong_count(&tokenizer),
        strong_before,
        "sizer must not retain the Arc"
    );
}

#[cfg(feature = "chunking-tokenizers")]
mod token_sizes {
    use super::*;
    use crate::plugins::registry::test_support::TokenizerRegistryGuard;
    use crate::plugins::{Plugin, TokenizerBackend, register_tokenizer_backend};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingWordTokenizer {
        name: String,
        calls: AtomicUsize,
    }
    impl Plugin for CountingWordTokenizer {
        fn name(&self) -> &str {
            &self.name
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }
    impl TokenizerBackend for CountingWordTokenizer {
        fn count_tokens(&self, text: &str) -> usize {
            self.calls.fetch_add(1, Ordering::SeqCst);
            text.split_whitespace().count()
        }
    }

    const PROSE: &str = "Alpha beta gamma delta epsilon.\n\nZeta eta theta iota kappa lambda mu.\nNu xi omicron pi rho sigma tau upsilon phi chi psi omega.\n\nOne two three four five six seven eight nine ten eleven twelve.";
    const TABLE: &str = "# Data\n\n| name | value |\n|------|-------|\n| a | 1 |\n| b | 2 |\n| c | 3 |\n| d | 4 |\n| e | 5 |\n| f | 6 |\n\nClosing words after the table here.";

    fn config(name: &str, chunker_type: ChunkerType, trim: bool, overlap: usize, max: usize) -> ChunkingConfig {
        ChunkingConfig {
            max_size: max,
            overlap,
            trim,
            chunker_type,
            sizing: crate::core::config::ChunkSizing::Tokenizer {
                model: name.to_string(),
                cache_dir: None,
            },
            ..Default::default()
        }
    }

    fn register(name: &str) -> Arc<CountingWordTokenizer> {
        let backend = Arc::new(CountingWordTokenizer {
            name: name.to_string(),
            calls: AtomicUsize::new(0),
        });
        register_tokenizer_backend(backend.clone()).unwrap();
        backend
    }

    fn rows(result: &ChunkingResult) -> Vec<(String, usize, usize, Option<usize>)> {
        result
            .chunks
            .iter()
            .map(|c| {
                (
                    c.content.clone(),
                    c.metadata.byte_start,
                    c.metadata.byte_end,
                    c.metadata.token_count,
                )
            })
            .collect()
    }

    #[test]
    fn chunk_content_offsets_and_token_counts_are_pinned() {
        let _guard = TokenizerRegistryGuard::acquire();
        let name = "chunking-core-pinned-word-tokenizer";
        register(name);
        let mut cases = [
            ("text-trim-overlap", PROSE, config(name, ChunkerType::Text, true, 3, 8)),
            ("text-notrim", PROSE, config(name, ChunkerType::Text, false, 0, 8)),
            (
                "markdown-trim-overlap",
                PROSE,
                config(name, ChunkerType::Markdown, true, 2, 10),
            ),
            (
                "markdown-table",
                TABLE,
                config(name, ChunkerType::Markdown, true, 0, 12),
            ),
        ];
        cases[3].2.table_chunking = TableChunkingMode::RepeatHeader;
        let expected: [&str; 4] = [
            r##"[("Alpha beta gamma delta epsilon.", 0, 31, Some(5)), ("Zeta eta theta iota kappa lambda mu.", 33, 69, Some(7)), ("Nu xi omicron pi rho sigma tau upsilon", 70, 108, Some(8)), ("sigma tau upsilon phi chi psi omega.", 91, 127, Some(7)), ("One two three four five six seven eight", 129, 168, Some(8)), ("six seven eight nine ten eleven twelve.", 153, 192, Some(7))]"##,
            r##"[("Alpha beta gamma delta epsilon.\n\n", 0, 33, Some(5)), ("Zeta eta theta iota kappa lambda mu.\n", 33, 70, Some(7)), ("Nu xi omicron pi rho sigma tau upsilon ", 70, 109, Some(8)), ("phi chi psi omega.\n\n", 109, 129, Some(4)), ("One two three four five six seven eight ", 129, 169, Some(8)), ("nine ten eleven twelve.", 169, 192, Some(4))]"##,
            r##"[("Alpha beta gamma delta epsilon.", 0, 31, Some(5)), ("Zeta eta theta iota kappa lambda mu.", 33, 69, Some(7)), ("Nu xi omicron pi rho sigma tau upsilon phi chi", 70, 116, Some(10)), ("phi chi psi omega.", 109, 127, Some(4)), ("One two three four five six seven eight nine ten", 129, 177, Some(10)), ("nine ten eleven twelve.", 169, 192, Some(4))]"##,
            r##"[("# Data", 0, 6, Some(2)), ("| name | value |\n|------|-------|\n| a | 1 |", 8, 51, Some(11)), ("| name | value |\n|------|-------|\n| b | 2 |\n| c | 3 |", 52, 71, Some(16)), ("| name | value |\n|------|-------|\n| d | 4 |\n| e | 5 |", 72, 91, Some(16)), ("| name | value |\n|------|-------|\n| f | 6 |\n\nClosing words after the table here.", 92, 138, Some(17))]"##,
        ];
        for ((label, text, cfg), want) in cases.iter().zip(expected) {
            let result = chunk_text(text, cfg, None).unwrap();
            assert_eq!(format!("{:?}", rows(&result)), want, "{label}");
        }
    }

    #[test]
    fn chunks_are_not_sized_again_after_the_splitter_measured_them() {
        use crate::chunking::builder::{TokenizerBackendSizer, build_chunk_config};

        let _guard = TokenizerRegistryGuard::acquire();
        let name = "chunking-core-counting-word-tokenizer";
        let backend = register(name);
        for chunker_type in [ChunkerType::Text, ChunkerType::Markdown] {
            let cfg = config(name, chunker_type, true, 3, 8);

            backend.calls.store(0, Ordering::SeqCst);
            let chunk_config = build_chunk_config(cfg.max_size, cfg.overlap, cfg.trim)
                .unwrap()
                .with_sizer(TokenizerBackendSizer(backend.clone()));
            let split = split_with_config(PROSE, &chunker_type, chunk_config);
            let splitter_calls = backend.calls.load(Ordering::SeqCst);

            backend.calls.store(0, Ordering::SeqCst);
            let result = chunk_text(PROSE, &cfg, None).unwrap();
            let chunk_text_calls = backend.calls.load(Ordering::SeqCst);

            assert!(
                split.len() > 1,
                "{chunker_type:?}: the text must split into several chunks"
            );
            assert_eq!(result.chunks.len(), split.len(), "{chunker_type:?}");
            assert_eq!(
                chunk_text_calls,
                splitter_calls,
                "{chunker_type:?}: chunk_text sized the {} chunks again after the splitter measured them",
                split.len()
            );
        }
    }
}

mod table_header_injection {
    use super::*;

    const HEADER: &str = "| A | B |\n| --- | --- |\n";

    fn chunks_at(source: &str, ranges: &[(usize, usize)]) -> Vec<crate::types::Chunk> {
        let template = chunk_text("x", &ChunkingConfig::default(), None)
            .unwrap()
            .chunks
            .remove(0);
        ranges
            .iter()
            .map(|&(start, end)| {
                let mut chunk = template.clone();
                chunk.content = source[start..end].to_string();
                chunk.metadata.byte_start = start;
                chunk.metadata.byte_end = end;
                chunk
            })
            .collect()
    }

    /// Split `source` before each needle and return the chunk contents after header injection.
    fn inject(source: &str, cuts: &[&str]) -> Vec<String> {
        let mut bounds = vec![0];
        bounds.extend(cuts.iter().map(|cut| source.find(cut).unwrap()));
        bounds.push(source.len());
        let ranges: Vec<_> = bounds.windows(2).map(|w| (w[0], w[1])).collect();
        let mut chunks = chunks_at(source, &ranges);
        inject_table_headers(source, &mut chunks, None, &mut Vec::new());
        chunks.into_iter().map(|chunk| chunk.content).collect()
    }

    #[test]
    fn mid_row_tail_gets_the_header() {
        let source = format!("{HEADER}| one two | three |\n");
        assert_eq!(
            inject(&source, &["two"]),
            [format!("{HEADER}| one "), format!("{HEADER}two | three |\n")]
        );
    }

    #[test]
    fn prose_after_a_blank_line_gets_no_header() {
        let source = format!("{HEADER}| one | two |\n\nplain prose follows");
        assert_eq!(inject(&source, &["plain", "follows"])[1..], ["plain prose ", "follows"]);
    }

    #[test]
    fn prose_directly_below_the_table_gets_no_header() {
        let source = format!("{HEADER}| one | two |\nplain prose follows");
        assert_eq!(inject(&source, &["plain", "follows"])[1..], ["plain prose ", "follows"]);
    }

    #[test]
    fn pipe_prefixed_text_in_a_code_block_is_not_a_row() {
        let source = format!("{HEADER}| one | two |\n\n```\n| not a row |\n```\n");
        assert_eq!(inject(&source, &["| not"])[1], "| not a row |\n```\n");
    }

    #[test]
    fn crlf_rows_get_a_crlf_header() {
        let header = "| A | B |\r\n| --- | --- |\r\n";
        let source = format!("{header}| one two | three |\r\n| four | five |\r\n");
        assert_eq!(
            inject(&source, &["two", "| four"])[1..],
            [
                format!("{header}two | three |\r\n"),
                format!("{header}| four | five |\r\n")
            ]
        );
    }

    #[test]
    fn a_header_cut_before_its_separator_is_not_repeated() {
        let source = format!("{HEADER}| one | two |\n");
        assert_eq!(
            inject(&source, &["| ---", "| one"]),
            ["| A | B |\n", "| --- | --- |\n", "| one | two |\n"]
        );
    }

    #[test]
    fn a_header_cut_inside_its_separator_is_not_repeated() {
        let source = format!("{HEADER}| one | two |\n");
        assert_eq!(inject(&source, &["--- |\n", "| one"])[2], "| one | two |\n");
    }

    #[test]
    fn a_header_inside_a_chunk_that_began_with_prose_is_repeated() {
        let source = format!("Intro.\n\n{HEADER}| one two | three |\n");
        assert_eq!(inject(&source, &["two"])[1], format!("{HEADER}two | three |\n"));
    }

    #[test]
    fn a_header_only_table_does_not_leak_past_its_end() {
        let source = format!("{HEADER}\nprose in the same chunk.\n\n| orphan pipe text");
        assert_eq!(inject(&source, &["| orphan"])[1], "| orphan pipe text");
    }

    #[test]
    fn each_table_gets_its_own_header() {
        let other = "| C | D |\n| --- | --- |\n";
        let source = format!("{HEADER}| one | two |\n\n{other}| three four | five |\n");
        assert_eq!(inject(&source, &["| C", "four"])[2], format!("{other}four | five |\n"));
    }

    #[test]
    fn a_chunk_starting_on_the_newline_before_a_row_gets_the_header() {
        let source = format!("{HEADER}| one | two |\n  \n| three | four |\n");
        let cut = HEADER.len() - 1;
        let mut chunks = chunks_at(&source, &[(0, cut), (cut, source.len())]);
        inject_table_headers(&source, &mut chunks, None, &mut Vec::new());
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].content, format!("{HEADER}{}", &source[cut..]));
    }

    #[test]
    fn an_indented_table_gets_the_header() {
        let source = "  | A | B |\n  | --- | --- |\n  | one two | three |\n";
        let start = source.find("two").unwrap();
        let mut chunks = chunks_at(source, &[(2, start), (start, source.len())]);
        inject_table_headers(source, &mut chunks, None, &mut Vec::new());
        assert!(chunks[1].content.starts_with("| A | B |\n  | --- | --- |\ntwo"));
    }

    #[test]
    fn tables_without_leading_pipes_are_left_alone() {
        let source = "A | B\n--- | ---\none two | three\n";
        assert_eq!(inject(source, &["two"])[1], "two | three\n");
    }

    #[test]
    fn a_header_only_chunk_with_no_continuation_is_kept() {
        let source = format!("{HEADER}\nplain prose");
        assert_eq!(inject(&source, &["\nplain"]), [HEADER, "\nplain prose"]);
    }

    #[test]
    fn a_header_chunk_that_also_holds_prose_is_kept() {
        let source = format!("Intro.\n\n{HEADER}| one | two |\n");
        assert_eq!(
            inject(&source, &["| one"]),
            [format!("Intro.\n\n{HEADER}"), format!("{HEADER}| one | two |\n")]
        );
    }

    #[test]
    fn dropped_header_only_chunks_keep_sizes_changed_flags_and_indices_in_sync() {
        let other = "| C | D |\n| --- | --- |\n";
        let source = format!("{HEADER}| one | two |\n\nbetween\n\n{other}| three | four |\n");
        let bounds = [
            0,
            HEADER.len(),
            source.find("between").unwrap(),
            source.find(other).unwrap(),
            source.find("| three").unwrap(),
            source.len(),
        ];
        let ranges: Vec<_> = bounds.windows(2).map(|w| (w[0], w[1])).collect();
        let mut chunks = chunks_at(&source, &ranges);
        let mut sizes = vec![10, 11, 12, 13, 14];
        let mut changed = vec![false; 5];
        inject_table_headers(&source, &mut chunks, Some(&mut sizes), &mut changed);

        assert_eq!(
            chunks.iter().map(|c| c.content.clone()).collect::<Vec<_>>(),
            [
                format!("{HEADER}| one | two |\n\n"),
                "between\n\n".to_string(),
                format!("{other}| three | four |\n")
            ]
        );
        assert_eq!(sizes, [11, 12, 14]);
        assert_eq!(changed, [true, false, true]);
        for (idx, chunk) in chunks.iter().enumerate() {
            assert_eq!(chunk.metadata.chunk_index, idx);
            assert_eq!(chunk.metadata.total_chunks, 3);
        }
    }

    #[test]
    fn a_chunk_holding_only_the_separator_line_is_left_alone() {
        let source = format!("{HEADER}| one | two |\n");
        let separator = source.find("| ---").unwrap();
        let mut chunks = chunks_at(&source, &[(0, HEADER.len()), (separator, HEADER.len())]);
        inject_table_headers(&source, &mut chunks, None, &mut Vec::new());
        assert_eq!(chunks[1].content, "| --- | --- |\n");
    }

    #[test]
    fn an_overlap_chunk_that_already_holds_the_header_is_left_alone() {
        let source = format!("Intro.\n\n{HEADER}| one | two |\n");
        let rows = source.find("| one").unwrap();
        let mut chunks = chunks_at(&source, &[(0, rows), (2, source.len())]);
        inject_table_headers(&source, &mut chunks, None, &mut Vec::new());
        assert_eq!(chunks[1].content, source[2..]);
    }

    #[test]
    fn a_table_that_starts_on_a_list_marker_line_is_left_alone() {
        let source = "- | A | B |\n  | --- | --- |\n  | one two | three |\n";
        assert_eq!(inject(source, &["two"])[1], "two | three |\n");
    }

    #[test]
    fn a_separator_without_a_leading_pipe_is_repeated_as_written() {
        let source = "| A | B |\n--- | ---\n| one two | three |\n";
        assert_eq!(inject(source, &["two"])[1], "| A | B |\n--- | ---\ntwo | three |\n");
    }

    #[test]
    fn a_header_replacing_content_of_equal_length_is_flagged_as_changed() {
        // The chunk starts two bytes into the header row and the separator carries two trailing
        // spaces, so the source tail it replaces is exactly as long as the repeated header.
        let source = "| A | B |\n| --- | --- |  \n| one | two |\n";
        let body = source.find("| one").unwrap();
        let tail = source.find("A |").unwrap();
        let header_len = HEADER.len();
        assert_eq!(body - tail, header_len);
        let mut chunks = chunks_at(source, &[(0, body + 5), (tail, source.len())]);
        let mut sizes = vec![1, 2];
        let mut changed = vec![false; 2];
        inject_table_headers(source, &mut chunks, Some(&mut sizes), &mut changed);
        assert_eq!(chunks[1].content, format!("{HEADER}| one | two |\n"));
        assert_eq!(changed, [false, true]);
    }

    #[test]
    fn a_dropped_header_only_chunk_hands_its_first_page_to_the_continuation() {
        let source = format!("{HEADER}| one | two |\n");
        let mut chunks = chunks_at(&source, &[(0, HEADER.len()), (HEADER.len(), source.len())]);
        chunks[0].metadata.first_page = Some(1);
        chunks[1].metadata.first_page = Some(2);
        inject_table_headers(&source, &mut chunks, None, &mut Vec::new());
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].metadata.first_page, Some(1));

        let mut chunks = chunks_at(&source, &[(0, HEADER.len()), (HEADER.len(), source.len())]);
        chunks[0].metadata.first_page = Some(3);
        inject_table_headers(&source, &mut chunks, None, &mut Vec::new());
        assert_eq!(chunks[0].metadata.first_page, Some(3));
    }

    #[test]
    fn an_overlap_chunk_starting_on_the_header_row_is_left_alone() {
        let source = format!("{HEADER}| one | two |\n");
        let mut chunks = chunks_at(&source, &[(0, HEADER.len()), (0, source.len())]);
        inject_table_headers(&source, &mut chunks, None, &mut Vec::new());
        assert_eq!(
            chunks.iter().map(|c| c.content.as_str()).collect::<Vec<_>>(),
            [HEADER, source.as_str()]
        );
    }

    #[test]
    fn a_mid_row_split_inside_multi_byte_text_stays_on_char_boundaries() {
        let source = format!("{HEADER}| 日本語のテキスト | 中文文本 |\n");
        let cut = source.find("のテ").unwrap();
        let mut chunks = chunks_at(&source, &[(0, cut), (cut, source.len())]);
        inject_table_headers(&source, &mut chunks, None, &mut Vec::new());
        assert_eq!(chunks[1].content, format!("{HEADER}のテキスト | 中文文本 |\n"));
        for chunk in &chunks {
            assert!(source.is_char_boundary(chunk.metadata.byte_start));
            assert!(source.is_char_boundary(chunk.metadata.byte_end));
        }

        let config = ChunkingConfig {
            max_size: 30,
            overlap: 0,
            trim: true,
            chunker_type: ChunkerType::Markdown,
            table_chunking: TableChunkingMode::RepeatHeader,
            ..Default::default()
        };
        let long_row = "日本語のテキスト ".repeat(12);
        let source = format!("{HEADER}| {long_row}| 中文文本 |\n");
        let result = chunk_text(&source, &config, None).unwrap();
        assert!(result.chunks.len() > 2);
        for chunk in &result.chunks {
            assert!(source.is_char_boundary(chunk.metadata.byte_start));
            assert!(source.is_char_boundary(chunk.metadata.byte_end));
        }
    }

    #[test]
    fn a_header_wider_than_the_budget_is_never_repeated_in_part() {
        let rows: String = (0..6).map(|i| format!("| row{i} | v{i} |\n")).collect();
        let source = format!("{HEADER}{rows}");
        let config = ChunkingConfig {
            max_size: 8,
            overlap: 0,
            trim: true,
            chunker_type: ChunkerType::Markdown,
            table_chunking: TableChunkingMode::RepeatHeader,
            ..Default::default()
        };
        let result = chunk_text(&source, &config, None).unwrap();
        assert!(result.chunks.len() > 2);
        for chunk in &result.chunks {
            assert_eq!(
                chunk.content,
                source[chunk.metadata.byte_start..chunk.metadata.byte_end],
                "a chunk gained text that is not in the source"
            );
        }
    }

    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn a_header_only_chunk_is_dropped_and_token_counts_stay_in_sync() {
        use crate::plugins::registry::test_support::TokenizerRegistryGuard;
        use crate::plugins::{Plugin, TokenizerBackend, register_tokenizer_backend};

        struct Words;
        impl Plugin for Words {
            fn name(&self) -> &str {
                "chunking-core-header-only-drop-word-tokenizer"
            }
            fn version(&self) -> String {
                "1.0.0".to_string()
            }
            fn initialize(&self) -> crate::Result<()> {
                Ok(())
            }
            fn shutdown(&self) -> crate::Result<()> {
                Ok(())
            }
        }
        impl TokenizerBackend for Words {
            fn count_tokens(&self, text: &str) -> usize {
                text.split_whitespace().count()
            }
        }

        let _guard = TokenizerRegistryGuard::acquire();
        register_tokenizer_backend(std::sync::Arc::new(Words)).unwrap();
        let markdown = format!(
            "{HEADER}| one | two |\n| three | four |\n| five | six |\n\nClosing remarks follow the table and are long enough to stand alone."
        );
        let config = ChunkingConfig {
            max_size: 12,
            overlap: 0,
            trim: true,
            chunker_type: ChunkerType::Markdown,
            table_chunking: TableChunkingMode::RepeatHeader,
            sizing: crate::core::config::ChunkSizing::Tokenizer {
                model: "chunking-core-header-only-drop-word-tokenizer".to_string(),
                cache_dir: None,
            },
            ..Default::default()
        };
        let result = chunk_text(&markdown, &config, None).unwrap();
        assert!(result.chunks.len() > 1);
        for chunk in &result.chunks {
            assert_ne!(
                chunk.content.trim_end(),
                HEADER.trim_end(),
                "header-only chunk survived"
            );
            assert_eq!(
                chunk.metadata.token_count,
                Some(chunk.content.split_whitespace().count()),
                "{:?}",
                chunk.content
            );
        }
    }

    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn token_counts_match_the_final_content_after_a_header_only_chunk_is_dropped() {
        use crate::plugins::registry::test_support::TokenizerRegistryGuard;
        use crate::plugins::{Plugin, TokenizerBackend, register_tokenizer_backend};

        struct Words;
        impl Plugin for Words {
            fn name(&self) -> &str {
                "chunking-core-header-drop-word-tokenizer"
            }
            fn version(&self) -> String {
                "1.0.0".to_string()
            }
            fn initialize(&self) -> crate::Result<()> {
                Ok(())
            }
            fn shutdown(&self) -> crate::Result<()> {
                Ok(())
            }
        }
        impl TokenizerBackend for Words {
            fn count_tokens(&self, text: &str) -> usize {
                text.split_whitespace().count()
            }
        }

        let _guard = TokenizerRegistryGuard::acquire();
        register_tokenizer_backend(std::sync::Arc::new(Words)).unwrap();
        let long_row = vec!["news"; 60].join(" ");
        let markdown = format!("{HEADER}| {long_row} | last |\n\nText after the table.");
        let config = ChunkingConfig {
            max_size: 20,
            overlap: 0,
            trim: true,
            chunker_type: ChunkerType::Markdown,
            table_chunking: TableChunkingMode::RepeatHeader,
            sizing: crate::core::config::ChunkSizing::Tokenizer {
                model: "chunking-core-header-drop-word-tokenizer".to_string(),
                cache_dir: None,
            },
            ..Default::default()
        };
        let result = chunk_text(&markdown, &config, None).unwrap();
        assert!(result.chunks.len() > 2);
        for chunk in &result.chunks {
            assert_eq!(
                chunk.metadata.token_count,
                Some(chunk.content.split_whitespace().count()),
                "{:?}",
                chunk.content
            );
        }
    }
}

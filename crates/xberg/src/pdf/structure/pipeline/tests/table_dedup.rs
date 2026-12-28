use super::*;

#[test]
fn dedup_drops_one_merged_cell_against_page_segments_that_split_its_words() {
    let merged = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["alpha 1 beta 2 gamma 3 delta 4"]]);
    let page = printed_cells(&[&four_row_grid()]);
    assert_eq!(
        kept_after_dedup(vec![four_row_grid(), merged], &page),
        1,
        "one merged cell against eight page segments adds no word"
    );
}

#[test]
fn dedup_keeps_a_table_that_repeats_rows_the_page_prints_twice() {
    let again = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    let page = printed_cells(&[&four_row_grid(), &again]);
    assert_eq!(
        kept_after_dedup(vec![four_row_grid(), again], &page),
        2,
        "every shared row appears twice on the page, so the second table adds words"
    );
}

#[test]
fn dedup_without_page_text_keeps_row_disjoint_native_tables() {
    let partner = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["gamma", "3"], &["delta", "4"]]);
    let grid = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    assert_eq!(kept_after_dedup(vec![grid.clone(), partner.clone()], &[]), 2);
    assert_eq!(
        kept_after_dedup(vec![grid, partner], &[Vec::new()]),
        2,
        "a page with no segments is no evidence either"
    );
}

#[test]
fn dedup_compares_rows_when_the_page_segments_hold_no_words() {
    let partner = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["gamma", "3"], &["delta", "4"]]);
    let grid = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    let page = vec![vec![printed_at("...", 5.0, 50.0), printed_at("---", 40.0, 60.0)]];
    assert_eq!(
        kept_after_dedup(vec![grid, partner], &page),
        2,
        "a page of rules and dots gives no words to count, so the rows of the two tables decide"
    );
    let repeat = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    assert_eq!(
        kept_after_dedup(vec![four_row_grid(), repeat], &page),
        1,
        "the rows of the smaller table repeat the larger one, and no page words call them new"
    );
}

#[test]
fn overlap_evidence_follows_the_live_tables_when_arbitration_removes_one() {
    let grid = four_row_grid();
    let partner = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    let tables = [grid, partner];
    let removed_grid: ahash::AHashSet<usize> = [0].into_iter().collect();
    let page = printed_cells(&[&tables[0]]);
    let mut evidence = OverlapEvidence::new(&page);
    let removed = ahash::AHashSet::new();
    assert_eq!(
        evidence.holds_unprinted_words(&tables, 1, &removed),
        Some(false),
        "the grid holds every word of the partner, and the page prints each of them once"
    );
    assert_eq!(
        evidence.holds_unprinted_words(&tables, 1, &removed_grid),
        Some(false),
        "with the grid removed, its text is left on the page and still prints the partner's words"
    );
    assert_eq!(
        evidence.holds_unprinted_words(&tables, 1, &removed),
        Some(false),
        "a repeated question with the first live set gives the first answer"
    );
    let partner_page = printed_cells(&[&tables[1]]);
    let mut evidence = OverlapEvidence::new(&partner_page);
    assert_eq!(evidence.holds_unprinted_words(&tables, 1, &removed), Some(false));
    assert_eq!(
        evidence.holds_unprinted_words(&tables, 1, &removed_grid),
        Some(true),
        "with the grid removed, the partner's text is the only copy of its words"
    );
}

#[test]
fn dedup_counts_two_detections_of_one_region_once_whatever_their_order() {
    let a = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["alpha beta"], &["gamma delta"]]);
    let b = cell_table(
        1,
        (0.0, 40.0, 100.0, 140.0),
        &[&["alpha gamma epsilon"], &["beta delta zeta"]],
    );
    let tables = [a.clone(), b.clone(), b];
    let page = vec![vec![
        printed_at("alpha beta", 5.0, 5.0),
        printed_at("gamma delta", 5.0, 15.0),
        printed_at("alpha gamma epsilon", 5.0, 105.0),
        printed_at("beta delta zeta", 5.0, 115.0),
    ]];
    for order in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
        let kept = kept_native_tables(order.iter().map(|&index| tables[index].clone()).collect(), &page);
        assert_eq!(kept.len(), 2, "order {order:?}: the table A and one copy of B stay");
        assert!(
            kept.iter().any(|table| table.cells == a.cells),
            "order {order:?}: A stays"
        );
    }
}

#[test]
fn dedup_counts_an_exact_word_and_a_split_copy_of_it_as_two_printed_copies() {
    let (small, large) = joined_pair();
    let page = vec![vec![
        printed_at("PICCOLO", 5.0, 80.0),
        printed_at("21", 33.0, 80.0),
        printed_at("ASUMayo", 49.0, 80.0),
        printed_at("17", 77.0, 80.0),
        printed_at("PICCOLO21", 5.0, 10.0),
        printed_at("reference", 49.0, 10.0),
        printed_at("ASUMayo17", 5.0, 25.0),
        printed_at("context", 49.0, 25.0),
    ]];
    let kept = kept_native_tables(vec![large, small.clone()], &page);
    assert_eq!(
        kept.len(),
        2,
        "the page prints each joined word twice, once whole and once split"
    );
    assert!(kept.iter().any(|table| table.cells == small.cells));
}

#[test]
fn dedup_counts_two_representations_of_one_region_once_whatever_their_order() {
    let a = cell_table(1, (0.0, 40.0, 100.0, 90.0), &[&["PICCOLO21", "ASUMayo17"]]);
    let whole = cell_table(
        1,
        (0.0, 40.0, 100.0, 140.0),
        &[&["PICCOLO21", "m1"], &["ASUMayo17", "m2"]],
    );
    let split = cell_table(
        1,
        (0.0, 40.0, 100.0, 140.0),
        &[&["PICCOLO 21", "m1"], &["ASUMayo 17", "m2"]],
    );
    let tables = [a.clone(), whole, split];
    let page = vec![vec![
        printed_at("PICCOLO21 ASUMayo17", 5.0, 45.0),
        printed_at("PICCOLO21 m1", 5.0, 60.0),
        printed_at("ASUMayo17 m2", 5.0, 75.0),
    ]];
    let wrong: Vec<[usize; 3]> = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]]
        .into_iter()
        .filter(|order| {
            let kept = kept_native_tables(order.iter().map(|&index| tables[index].clone()).collect(), &page);
            kept.len() != 2 || !kept.iter().any(|table| table.cells == a.cells)
        })
        .collect();
    assert!(
        wrong.is_empty(),
        "{} of 6 orders drop the table A or keep both readings of the region: {wrong:?}",
        wrong.len()
    );
}

#[test]
fn dedup_does_not_let_the_seam_between_two_cells_of_another_table_back_a_second_copy() {
    let printed = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["ABCD", "x1"], &["x2", "x3"]]);
    let again = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["ABCD"]]);
    let apart = cell_table(1, (200.0, 0.0, 300.0, 100.0), &[&["AB", "CD"]]);
    let page = printed_cells(&[&printed, &apart]);
    let kept = kept_native_tables(vec![printed.clone(), again, apart.clone()], &page);
    assert_eq!(
        kept.len(),
        2,
        "the page prints ABCD once whole and AB beside CD in another table, which is no second copy"
    );
    assert!(kept.iter().any(|table| table.cells == printed.cells));
    assert!(kept.iter().any(|table| table.cells == apart.cells));
}

#[test]
fn dedup_keeps_the_words_of_a_native_table_when_its_layout_copy_is_the_one_that_goes() {
    use crate::core::config::layout::TableOverlapPreference;
    let big = cell_table(
        1,
        (0.0, 0.0, 100.0, 100.0),
        &[&["alpha", "1"], &["beta", "2"], &["gamma", "3"], &["delta", "4"]],
    );
    let small = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["omega", "7"], &["sigma", "8"]]);
    let page = printed_cells(&[&big, &small]);
    let mut wrong = Vec::new();
    for preference in [TableOverlapPreference::Native, TableOverlapPreference::Content] {
        let mut tables = vec![big.clone(), small.clone(), small.clone()];
        deduplicate_overlapping_tables(&mut tables, 2, preference, &page);
        let survivors: Vec<&Vec<Vec<String>>> = tables.iter().map(|table| &table.cells).collect();
        if survivors != [&big.cells, &small.cells] {
            wrong.push(format!("{preference:?}: {survivors:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "the two native tables stay and the layout copy goes: {wrong:?}"
    );
}

#[test]
fn dedup_keeps_the_layout_copy_when_the_native_table_that_beat_it_is_removed_as_a_duplicate() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["alpha", "1"], &["omega", "7"]]);
    let rival = cell_table(
        1,
        (0.0, 0.0, 100.0, 85.0),
        &[&["red", "1"], &["green", "2"], &["blue", "3"], &["black", "4"]],
    );
    let copy = cell_table(1, (0.0, 87.0, 100.0, 100.0), &[&["omega", "7"]]);
    let mut wrong = Vec::new();
    for preference in [TableOverlapPreference::Native, TableOverlapPreference::Content] {
        let mut tables = vec![native.clone(), rival.clone(), copy.clone()];
        deduplicate_overlapping_tables(&mut tables, 2, preference, &[]);
        let survivors: Vec<&Vec<Vec<String>>> = tables.iter().map(|table| &table.cells).collect();
        if survivors != [&rival.cells, &copy.cells] {
            wrong.push(format!("{preference:?}: {survivors:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "the rival and the layout copy stay, since the native table that beat the copy is gone: {wrong:?}"
    );
}

#[test]
fn dedup_keeps_the_native_table_when_the_layout_table_that_beat_it_is_removed_as_a_duplicate() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["alpha", "1"], &["omega", "7"]]);
    let winner = cell_table(
        1,
        (0.0, 40.0, 100.0, 140.0),
        &[&["alpha", "1"], &["omega", "7"], &["sigma", "8"]],
    );
    let rival = cell_table(
        1,
        (0.0, 100.0, 100.0, 160.0),
        &[&["red", "1"], &["green", "2"], &["blue", "3"], &["black", "4"]],
    );
    let mut wrong = Vec::new();
    for preference in [TableOverlapPreference::Layout, TableOverlapPreference::Content] {
        let mut tables = vec![native.clone(), winner.clone(), rival.clone()];
        deduplicate_overlapping_tables(&mut tables, 1, preference, &[]);
        let survivors: Vec<&Vec<Vec<String>>> = tables.iter().map(|table| &table.cells).collect();
        if survivors != [&native.cells, &rival.cells] {
            wrong.push(format!("{preference:?}: {survivors:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "the native table and the rival stay, since the layout table that beat the native one is gone: {wrong:?}"
    );
}

#[test]
fn dedup_keeps_the_sole_copy_when_neighbouring_tables_print_digits_that_join_into_its_words() {
    let sole = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["12", "34"]]);
    let duplicate = cell_table(1, (0.0, 40.0, 100.0, 140.0), &[&["12", "34"]]);
    let single = |digit: &str, x: f64| cell_table(1, (x, 0.0, x + 100.0, 100.0), &[&[digit]]);
    let diagonal =
        |first: &str, second: &str, x: f64| cell_table(1, (x, 0.0, x + 100.0, 100.0), &[&[first, ""], &["", second]]);
    let scenarios = [
        (
            "single cells, joined in page order",
            vec![
                single("1", 300.0),
                single("2", 500.0),
                single("3", 700.0),
                single("4", 900.0),
            ],
            [("1", 305.0), ("2", 505.0), ("3", 705.0), ("4", 905.0)],
        ),
        (
            "single cells, page order reversed (negative control: 4 3 2 1 forms neither 12 nor 34)",
            vec![
                single("1", 300.0),
                single("2", 500.0),
                single("3", 700.0),
                single("4", 900.0),
            ],
            [("4", 905.0), ("3", 705.0), ("2", 505.0), ("1", 305.0)],
        ),
        (
            "diagonal cells, page order 1 2 3 4",
            vec![diagonal("1", "2", 300.0), diagonal("3", "4", 700.0)],
            [("1", 305.0), ("2", 305.0), ("3", 705.0), ("4", 705.0)],
        ),
        (
            "diagonal cells, page order 2 1 4 3",
            vec![diagonal("1", "2", 300.0), diagonal("3", "4", 700.0)],
            [("2", 305.0), ("1", 305.0), ("4", 705.0), ("3", 705.0)],
        ),
    ];
    let mut wrong = Vec::new();
    for (name, neighbours, digits) in scenarios {
        for duplicate_first in [false, true] {
            let mut tables = if duplicate_first {
                vec![duplicate.clone(), sole.clone()]
            } else {
                vec![sole.clone(), duplicate.clone()]
            };
            tables.extend(neighbours.clone());
            let mut segments = vec![printed_at("12", 5.0, 5.0), printed_at("34", 40.0, 5.0)];
            segments.extend(digits.iter().map(|&(digit, x)| printed_at(digit, x, 5.0)));
            let kept = kept_native_tables(tables, &[segments]);
            let copies = kept.iter().filter(|table| table.cells == sole.cells).count();
            if copies != 1 || kept.len() != 1 + neighbours.len() {
                wrong.push(format!(
                    "{name}, duplicate first {duplicate_first}: {copies} copies, {} tables",
                    kept.len()
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn dedup_ignores_a_table_of_another_page_that_holds_the_same_words() {
    let big = cell_table(
        1,
        (0.0, 0.0, 100.0, 100.0),
        &[&["alpha", "1"], &["beta", "2"], &["gamma", "3"], &["delta", "4"]],
    );
    let small = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["omega", "7"], &["sigma", "8"]]);
    let elsewhere = cell_table(2, (0.0, 0.0, 100.0, 100.0), &[&["omega", "7"], &["sigma", "8"]]);
    let mut page = printed_cells(&[&big, &small]);
    page.push(Vec::new());
    let kept = kept_native_tables(vec![big, small.clone(), elsewhere], &page);
    assert!(
        kept.iter()
            .any(|table| table.page_number == 1 && table.cells == small.cells),
        "the table that holds the words printed once on this page stays"
    );
}

#[test]
fn dedup_takes_the_first_covering_table_as_the_carrier_of_a_segment() {
    // Two tables cover and carry "alpha". The first one is the carrier, so "beta", which only the
    // second table carries, lies in another stream and the page prints no joined "alphabeta".
    // With the last table as the carrier, both segments fall into one stream and join, and the
    // second table already prints that word.
    let first = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["alpha"]]);
    let second = cell_table(1, (0.0, 50.0, 100.0, 150.0), &[&["alpha"], &["beta"]]);
    let joined = cell_table(1, (0.0, 110.0, 100.0, 150.0), &[&["alphabeta"]]);
    let page = vec![vec![printed_at("alpha", 5.0, 60.0), printed_at("beta", 5.0, 120.0)]];
    let kept = kept_native_tables(vec![first, second, joined], &page);
    assert_eq!(
        kept.len(),
        3,
        "no stream of the page joins alpha and beta, so the table with alphabeta adds a word"
    );
}

#[test]
fn dedup_counts_a_word_a_table_holds_once_as_one_new_word_however_often_the_page_prints_it() {
    let big = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["a", "b"], &["c", "e"], &["f", "g"]]);
    let small = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["x", "a"], &["b", "c"]]);
    let page = vec![vec![
        printed_at("a", 5.0, 5.0),
        printed_at("b", 20.0, 5.0),
        printed_at("c", 40.0, 5.0),
        printed_at("e", 60.0, 5.0),
        printed_at("f", 70.0, 5.0),
        printed_at("g", 85.0, 5.0),
        printed_at("x", 5.0, 50.0),
        printed_at("x", 5.0, 60.0),
        printed_at("x", 5.0, 70.0),
    ]];
    // The capped count is 1 new word of 4 and the uncapped count is 3 of 4. The test tells them
    // apart only while the fraction lies between the two.
    const { assert!(NEW_WORD_FRACTION * 4.0 > 1.0 && NEW_WORD_FRACTION * 4.0 <= 3.0) };
    for (name, tables) in [
        ("big first", vec![big.clone(), small.clone()]),
        ("small first", vec![small, big.clone()]),
    ] {
        let kept = kept_native_tables(tables, &page);
        assert_eq!(
            kept.len(),
            1,
            "{name}: one new word of four is under the fraction, whatever the page prints of it"
        );
        assert_eq!(kept[0].cells, big.cells, "{name}: the larger table stays");
    }
}

#[test]
fn dedup_counts_two_split_copies_and_drops_a_table_for_one_printed_copy() {
    let (small, large) = joined_pair();
    let split_twice = vec![vec![
        printed_at("PICCOLO", 5.0, 80.0),
        printed_at("21", 33.0, 80.0),
        printed_at("ASUMayo", 49.0, 80.0),
        printed_at("17", 77.0, 80.0),
        printed_at("PICCOLO", 5.0, 10.0),
        printed_at("21", 33.0, 10.0),
        printed_at("reference", 49.0, 10.0),
        printed_at("ASUMayo", 5.0, 25.0),
        printed_at("17", 33.0, 25.0),
        printed_at("context", 49.0, 25.0),
    ]];
    assert_eq!(
        kept_native_tables(vec![large.clone(), small.clone()], &split_twice).len(),
        2
    );
    let once = vec![vec![
        printed_at("PICCOLO21", 5.0, 10.0),
        printed_at("reference", 49.0, 10.0),
        printed_at("ASUMayo17", 5.0, 25.0),
        printed_at("context", 49.0, 25.0),
    ]];
    let kept = kept_native_tables(vec![large.clone(), small], &once);
    assert_eq!(kept.len(), 1, "one printed copy cannot back two detections");
    assert_eq!(kept[0].cells, large.cells);
}

#[test]
fn dedup_keeps_two_tables_when_a_split_copy_lies_where_they_overlap_in_either_order() {
    // The page prints PICCOLO21 whole inside table B only, and a second copy in two pieces that table
    // A covers and carries whole. B also covers the first piece, so a per-piece carrier splits the
    // copy over two streams in the order B, A, and no stream prints the second PICCOLO21.
    let a = cell_table(1, (40.0, 0.0, 140.0, 100.0), &[&["PICCOLO21"]]);
    let b = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["PICCOLO21"]]);
    let page = vec![vec![
        printed_at("PICCOLO21", 5.0, 10.0),
        printed_at("PICCOLO", 70.0, 10.0),
        printed_at("21", 102.0, 10.0),
    ]];
    let counts: Vec<usize> = [vec![b.clone(), a.clone()], vec![a, b]]
        .into_iter()
        .map(|tables| kept_native_tables(tables, &page).len())
        .collect();
    assert_eq!(counts, [2, 2], "kept tables in the order B, A and in the order A, B");
}

#[test]
fn split_carrier_joins_pieces_whose_seam_lies_inside_a_longer_word() {
    // PICCOLO21X in three pieces: the seams piccolo21 and 21x are parts of the word, not whole words.
    let b = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["PICCOLO21X"]]);
    let a = cell_table(1, (40.0, 0.0, 140.0, 100.0), &[&["PICCOLO21X"]]);
    let pieces = [
        printed_at("PICCOLO", 60.0, 10.0),
        printed_at("21", 80.0, 10.0),
        printed_at("X", 102.0, 10.0),
    ];
    assert_eq!(
        split_carriers(&[b, a], &pieces),
        [Some(1); 3],
        "A covers every piece and carries the copy"
    );
}

#[test]
fn split_carrier_drops_a_table_that_does_not_cover_the_next_piece() {
    // B holds the word and covers the first piece only, so the copy goes to A, which covers both.
    let b = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["PICCOLO21"]]);
    let a = cell_table(1, (40.0, 0.0, 140.0, 100.0), &[&["PICCOLO21"]]);
    let pieces = [printed_at("PICCOLO", 70.0, 10.0), printed_at("21", 102.0, 10.0)];
    assert_eq!(split_carriers(&[b, a], &pieces), [Some(1); 2]);
}

#[test]
fn split_carrier_goes_to_the_first_table_that_holds_the_seam_when_two_hold_it() {
    // All three tables cover and carry both pieces. X holds PICCOLO and 21 as two words, so only Y and
    // Z hold the seam piccolo21, and the first of them in table order carries the copy.
    let x = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["PICCOLO", "21"]]);
    let y = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["PICCOLO21"]]);
    let z = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["PICCOLO21", "Z"]]);
    let pieces = [printed_at("PICCOLO", 10.0, 10.0), printed_at("21", 30.0, 10.0)];
    assert_eq!(
        split_carriers(&[x.clone(), y.clone(), z.clone()], &pieces),
        [Some(1); 2],
        "order X, Y, Z"
    );
    assert_eq!(split_carriers(&[x, z, y], &pieces), [Some(1); 2], "order X, Z, Y");
}

#[test]
fn split_carrier_reads_one_table_per_segment_when_no_seam_joins_pieces() {
    // Eight tables with one box all cover and carry every word. A run that cannot join its next
    // segment goes to the first covering table, so the grids are read once per segment, not once per
    // table and segment.
    let words: Vec<String> = (0..400).map(|index| format!("word{index}")).collect();
    let cells: Vec<&str> = words.iter().map(String::as_str).collect();
    let tables: Vec<crate::types::Table> = (0..8)
        .map(|_| cell_table(1, (0.0, 0.0, 5000.0, 100.0), &[cells.as_slice()]))
        .collect();
    let segments: Vec<SegmentData> = words
        .iter()
        .enumerate()
        .map(|(index, word)| printed_at(word, 10.0 + 8.0 * index as f32, 10.0))
        .collect();
    CARRY_CHECKS.with(|checks| checks.set(0));
    let carriers = split_carriers(&tables, &segments);
    assert_eq!(
        carriers,
        vec![Some(0); segments.len()],
        "the first table carries every word"
    );
    assert_eq!(
        CARRY_CHECKS.with(std::cell::Cell::get),
        segments.len(),
        "one grid read for each segment"
    );
}

#[test]
fn split_carriers_match_the_full_table_read_on_varied_pages() {
    // Plain and punctuated words, short and long, so the run index, the word index and the row
    // search each decide some segments.
    let vocabulary = [
        "alpha",
        "b2",
        "piccolo21",
        "x",
        "12",
        "covid-19",
        "covid 19",
        "a-b",
        "x.5",
        "7",
        "northwind",
        "quarterly",
        "ab12cd",
        "no.",
        "3.14",
        "report",
    ];
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let (mut with_carrier, mut joined_choice, mut cases) = (0usize, 0usize, 0usize);
    for _ in 0..120 {
        let table_count = 1 + (next_random(&mut state) % 5) as usize;
        let tables: Vec<crate::types::Table> = (0..table_count)
            .map(|_| {
                let rows: Vec<Vec<String>> = (0..1 + next_random(&mut state) % 3)
                    .map(|_| {
                        (0..1 + next_random(&mut state) % 4)
                            .map(|_| {
                                let mut cell = vocabulary[(next_random(&mut state) % 16) as usize].to_string();
                                if next_random(&mut state).is_multiple_of(3) {
                                    cell.push(' ');
                                    cell.push_str(vocabulary[(next_random(&mut state) % 16) as usize]);
                                }
                                cell
                            })
                            .collect()
                    })
                    .collect();
                let refs: Vec<Vec<&str>> = rows
                    .iter()
                    .map(|row| row.iter().map(String::as_str).collect())
                    .collect();
                let slices: Vec<&[&str]> = refs.iter().map(Vec::as_slice).collect();
                let left = (next_random(&mut state) % 60) as f64;
                cell_table(
                    1,
                    (left, 0.0, left + 40.0 + (next_random(&mut state) % 120) as f64, 100.0),
                    &slices,
                )
            })
            .collect();
        let mut segments: Vec<SegmentData> = Vec::new();
        let mut x = 5.0_f32;
        for _ in 0..4 + next_random(&mut state) % 12 {
            let word = vocabulary[(next_random(&mut state) % 16) as usize];
            let mut texts: Vec<String> = vec![word.to_string()];
            match next_random(&mut state) % 4 {
                0 if word.is_ascii() && word.len() > 3 => {
                    let at = 1 + (next_random(&mut state) as usize % (word.len() - 1));
                    texts = vec![word[..at].to_string(), word[at..].to_string()];
                }
                1 => texts[0].push_str(&format!(" {}", vocabulary[(next_random(&mut state) % 16) as usize])),
                _ => {}
            }
            for text in texts {
                segments.push(printed_at(&text, x, 10.0));
                x += 7.0;
            }
        }
        let coverage: Vec<TableCoverage> = tables.iter().map(|table| table_coverage(table).expect("box")).collect();
        let counts: Vec<WordCounts> = tables.iter().map(table_word_counts).collect();
        let holders: Vec<(&TableCoverage, &WordCounts)> = coverage.iter().zip(&counts).collect();
        let expected = reference_carriers(&segments, &holders);
        let actual = occurrence_carriers(&segments, &holders);
        assert_eq!(
            actual,
            expected,
            "carriers of {:?}",
            segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>()
        );
        cases += 1;
        with_carrier += actual.iter().filter(|carrier| carrier.is_some()).count();
        let first_covering: Vec<Option<usize>> = segments
            .iter()
            .map(|segment| (0..holders.len()).find(|&holder| reference_covers_and_carries(segment, holders[holder].0)))
            .collect();
        joined_choice += usize::from(first_covering != actual);
    }
    assert_eq!(cases, 120);
    assert!(
        with_carrier > 300,
        "the pages must give tables segments to carry, got {with_carrier}"
    );
    assert!(
        joined_choice > 0,
        "some page must have a seam change a carrier, or no join was exercised"
    );
}

#[test]
fn split_carrier_reads_only_the_table_that_holds_the_seam() {
    // Seven tables hold PICCOLO and 21 as two words and one holds PICCOLO21, so only that last table
    // holds the seam. The first piece goes to the first table that carries it and is read in the
    // seam's holder; the second is read once, in that holder.
    let two: Vec<crate::types::Table> = (0..7)
        .map(|_| cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["PICCOLO", "21"]]))
        .collect();
    let one = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["PICCOLO21"]]);
    let tables: Vec<crate::types::Table> = two.into_iter().chain(std::iter::once(one)).collect();
    let pieces = [printed_at("PICCOLO", 10.0, 10.0), printed_at("21", 30.0, 10.0)];
    CARRY_CHECKS.with(|checks| checks.set(0));
    assert_eq!(split_carriers(&tables, &pieces), [Some(7); 2]);
    let reads = CARRY_CHECKS.with(std::cell::Cell::get);
    assert!(
        reads <= 4,
        "16 reads before, one table's worth each for the seam, got {reads}"
    );
}

#[test]
fn a_segment_that_only_a_later_table_carries_is_suppressed() {
    let elsewhere = table_coverage(&cell_table(1, (200.0, 0.0, 300.0, 100.0), &[&["other"]])).expect("box");
    let covering = table_coverage(&cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["alpha"]])).expect("box");
    let filtered = filter_segments_by_table_bboxes(vec![printed_at("alpha", 10.0, 10.0)], &[elsewhere, covering]);
    assert!(
        filtered.is_empty(),
        "the second table carries the segment, so it is not printed again as text"
    );
}

/// The heading `242 St` of a timetable, turned a quarter turn inside the table's box: the grid lost
/// its number, and the body's `2:42` with the `St` of the next heading must not stand in for it.
#[test]
fn should_keep_a_turned_heading_whose_number_the_table_holds_only_as_a_time() {
    let table = table_coverage(&cell_table(
        1,
        (0.0, 0.0, 200.0, 200.0),
        &[&["238 St", "Van St"], &["2:36", "2:42"], &["1,914", "19.14"]],
    ))
    .expect("box");
    let turned = |text: &str, x: f32| rotated_seg(text, x, 150.0, 30.0, 90.0);
    let filtered = filter_segments_by_table_bboxes(
        vec![turned("238 St", 50.0), turned("242 St", 100.0)],
        std::slice::from_ref(&table),
    );
    let kept: Vec<&str> = filtered.iter().map(|segment| segment.text.as_str()).collect();
    assert_eq!(kept, ["242 St"]);

    for (text, carried) in [
        ("2:42", true),
        ("(2:42)", true),
        ("1,914", true),
        ("242", false),
        ("2.42", false),
        ("1914", false),
    ] {
        assert_eq!(segment_is_carried(&turned(text, 100.0), [&table]), carried, "{text}");
    }
}

/// A line below a table whose words occur in a row cell but leave out a word of that cell is
/// not the table's copy: `TOTAL GooDS` is not `TOTAL NON GOODS`.
#[test]
fn a_line_that_takes_part_of_a_row_cell_is_not_carried() {
    let table = table_coverage(&cell_table(
        1,
        (0.0, 0.0, 400.0, 200.0),
        &[&["TOTAL NON GOODS", "(1,200)"], &["TOTAL PRODUCE", "88,885"]],
    ))
    .expect("box");
    let filtered = filter_segments_by_table_bboxes(
        vec![
            printed_at("TOTAL GooDS", 10.0, 10.0),
            printed_at("TOTAL NON GOODS", 10.0, 30.0),
        ],
        std::slice::from_ref(&table),
    );
    let kept: Vec<&str> = filtered.iter().map(|segment| segment.text.as_str()).collect();
    assert_eq!(kept, ["TOTAL GooDS"]);
}

/// A line the grid splits across cells that carry other words around their slices is still the
/// row's copy and prints once.
#[test]
fn a_line_split_across_two_cells_with_extra_words_is_carried() {
    let table = table_coverage(&cell_table(
        1,
        (0.0, 0.0, 400.0, 200.0),
        &[&["for the byte xy (in", "y", "hexadecimal format)"]],
    ))
    .expect("box");
    let filtered = filter_segments_by_table_bboxes(
        vec![printed_at("(in hexadecimal format)", 10.0, 10.0)],
        std::slice::from_ref(&table),
    );
    assert!(filtered.is_empty(), "the split line must be carried by the row");
}

/// A turned heading whose words are only the digits of a cell inside the table box is kept, while
/// a copy of the cell's printed time is still dropped.
#[test]
fn should_keep_a_turned_digit_only_heading_that_matches_a_cell_time_as_digits() {
    let table = table_coverage(&cell_table(
        1,
        (0.0, 0.0, 200.0, 200.0),
        &[&["2:42", "238 St"], &["1,914", "19.14"]],
    ))
    .expect("box");
    let turned = |text: &str| rotated_seg(text, 100.0, 150.0, 30.0, 90.0);
    let filtered = filter_segments_by_table_bboxes(
        vec![turned("242"), turned("2:42"), turned("1914"), turned("1,914")],
        std::slice::from_ref(&table),
    );
    let kept: Vec<&str> = filtered.iter().map(|segment| segment.text.as_str()).collect();
    assert_eq!(kept, ["242", "1914"]);
}

/// The TeX of `(−1+2αF)` spells a hyphen where the cell prints a minus sign: a formula's words are
/// compared by their glyphs, so the table still carries it.
#[test]
fn should_carry_a_formula_whose_tex_spells_the_sign_between_its_digits_otherwise() {
    use crate::pdf::native::math_latex::sentinels::{INLINE_CLOSE, INLINE_OPEN};
    let table = table_coverage(&cell_table(1, (0.0, 0.0, 200.0, 200.0), &[&["rate", "1\u{2212}2 F"]])).expect("box");
    let formula = printed_at(&format!("{INLINE_OPEN}(1-2\\alpha_{{F}}){INLINE_CLOSE}"), 10.0, 10.0);
    assert!(segment_is_carried(&formula, [&table]));
}

/// A formula the math pass rebuilt from glyphs inside a table spells its TeX, not the cell words, but
/// the table carries the same words: the formula is not printed again after the table.
#[test]
fn a_native_formula_segment_inside_a_table_is_suppressed() {
    use crate::pdf::native::math_latex::sentinels::{INLINE_CLOSE, INLINE_OPEN};
    let covering = table_coverage(&cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["Number", "log ϵ"]])).expect("box");
    let formula = printed_at(&format!("{INLINE_OPEN}\\log_{{\\epsilon}}{INLINE_CLOSE}"), 10.0, 10.0);
    let outside = printed_at(&format!("{INLINE_OPEN}x{INLINE_CLOSE}"), 500.0, 500.0);
    let filtered = filter_segments_by_table_bboxes(vec![formula, outside], &[covering]);
    assert_eq!(filtered.len(), 1, "only the formula under the table is carried");
    assert!(filtered[0].text.contains('x'));
}

/// gutenberg-36670 p184: a cell prints `x2 = 5 .` where the formula's TeX reads `x^{2}=5.`; the
/// table carries it, so the formula is not printed again. A cell with another operator does not.
#[test]
fn a_native_formula_whose_scripts_a_cell_prints_joined_is_carried_only_with_its_operators() {
    use crate::pdf::native::math_latex::sentinels::{DISPLAY_CLOSE, DISPLAY_OPEN};
    let holds = table_coverage(&cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["or", "x2 = 5 ."]])).expect("box");
    let formula = printed_at(&format!("{DISPLAY_OPEN}x^{{2}}=5.{DISPLAY_CLOSE}"), 10.0, 10.0);
    assert!(filter_segments_by_table_bboxes(vec![formula], std::slice::from_ref(&holds)).is_empty());
    let differs = table_coverage(&cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["x2-y3"]])).expect("box");
    let other = printed_at(&format!("{DISPLAY_OPEN}x^{{2}}+y^{{3}}{DISPLAY_CLOSE}"), 10.0, 10.0);
    assert_eq!(filter_segments_by_table_bboxes(vec![other], &[differs]).len(), 1);
    let plain = table_coverage(&cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["x2"]])).expect("box");
    for kept in ["\\sqrt{x^{2}}", "-x^{2}", "x^{2}!"] {
        let segment = printed_at(&format!("{DISPLAY_OPEN}{kept}{DISPLAY_CLOSE}"), 10.0, 10.0);
        let filtered = filter_segments_by_table_bboxes(vec![segment], std::slice::from_ref(&plain));
        assert_eq!(filtered.len(), 1, "{kept} is not what the cell prints");
    }
}

/// A formula over the table that no cell spells (a column the grid omitted) is kept.
#[test]
fn a_native_formula_segment_the_table_does_not_spell_is_kept() {
    use crate::pdf::native::math_latex::sentinels::{INLINE_CLOSE, INLINE_OPEN};
    let covering = table_coverage(&cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["Number", "log ϵ"]])).expect("box");
    let omitted = printed_at(&format!("{INLINE_OPEN}y^{{2}}+3z{INLINE_CLOSE}"), 10.0, 10.0);
    let filtered = filter_segments_by_table_bboxes(vec![omitted], &[covering]);
    assert_eq!(filtered.len(), 1);
}

/// Gutenberg 33283 p. 59 and 36670 p. 184 keep a label and equation grid whose equation cells the math
/// pass also rebuilt as display formulas: `=60x^{2}.` is the glyphs of the cell `5 × 4 × 3x2 = 60x2 .`
/// and `x^{2}=5.` those of `x2 = 5 .`, spaced and signed apart. The table owns them, and the formula is
/// not printed a second time after it.
#[test]
fn a_display_formula_whose_glyphs_one_cell_prints_is_suppressed() {
    use crate::pdf::native::math_latex::sentinels::{DISPLAY_CLOSE, DISPLAY_OPEN};
    let covering = table_coverage(&cell_table(
        1,
        (0.0, 0.0, 100.0, 100.0),
        &[&["Third differentiation,", "5 × 4 × 3x2 = 60x2 ."], &["or", "x2 = 5 ."]],
    ))
    .expect("box");
    let formulas = vec![
        printed_at(&format!("{DISPLAY_OPEN}=60x^{{2}}.{DISPLAY_CLOSE}"), 10.0, 10.0),
        printed_at(&format!("{DISPLAY_OPEN}x^{{2}}=5.{DISPLAY_CLOSE}"), 10.0, 30.0),
    ];
    let filtered = filter_segments_by_table_bboxes(formulas, &[covering]);
    assert!(
        filtered.is_empty(),
        "{:?}",
        filtered.iter().map(|segment| &segment.text).collect::<Vec<_>>()
    );
}

/// Gutenberg 38769 p. 458, Ex. 34: a grid holds the integral `∫₀^∞ x² dx / ((x² + a²)(x² + b²)) =
/// π / 2(a + b)` with its numerator, denominator and right side in rows of their own. The fraction
/// rebuilt without the integral sign (`Z`) the same cells print is a broken copy and not printed
/// again after the grid; a fraction with a glyph run the grid lacks is kept.
#[test]
fn an_incomplete_fraction_whose_parts_the_grid_holds_is_suppressed() {
    use crate::pdf::native::math_latex::sentinels::{DISPLAY_CLOSE, DISPLAY_OPEN};
    let covering = table_coverage(&cell_table(
        1,
        (0.0, 0.0, 100.0, 100.0),
        &[
            &["dx", "π =", ", x 2 dx", "π = ."],
            &["Z ∞", "", "Z ∞", ""],
            &[
                "0 (x2 + a2 )( x2 + b2 )",
                "2ab( a + b)",
                "0 (x2 + a 2 )( x2 + b 2 )",
                "2( a + b)",
            ],
        ],
    ))
    .expect("box");
    let held = printed_at(
        &format!(
            "{DISPLAY_OPEN}{{}}_{{0}}\\frac{{x^{{2}}dx}}{{(x^{{2}}+a^{{2}})(x^{{2}}+b^{{2}})}}=\\frac{{\\pi}}{{2(a+b)}}.{DISPLAY_CLOSE}"
        ),
        10.0,
        10.0,
    );
    let foreign = printed_at(
        &format!("{DISPLAY_OPEN}\\frac{{x^{{2}}dx}}{{(x^{{2}}+c^{{2}})}}{DISPLAY_CLOSE}"),
        10.0,
        30.0,
    );
    let filtered = filter_segments_by_table_bboxes(vec![held, foreign], &[covering]);
    assert_eq!(filtered.len(), 1);
    assert!(filtered[0].text.contains("c^{2}"));
}

/// A standalone fraction over a table box whose parts fall in opposite cells: the block holding it
/// also holds unrelated cell text, but that text is not the formula's copy. Only cells that print
/// a part of the formula (or are bracketed by cells that do) can make it incomplete.
#[test]
fn a_standalone_fraction_across_unrelated_cells_is_kept() {
    use crate::pdf::native::math_latex::sentinels::{DISPLAY_CLOSE, DISPLAY_OPEN};
    let covering = table_coverage(&cell_table(
        1,
        (0.0, 0.0, 100.0, 100.0),
        &[&["x + 2", "unrelated seven"], &["other nine", "y = 1"]],
    ))
    .expect("box");
    let fraction = printed_at(
        &format!("{DISPLAY_OPEN}\\frac{{x+2}}{{y}}=1{DISPLAY_CLOSE}"),
        10.0,
        10.0,
    );
    let filtered = filter_segments_by_table_bboxes(vec![fraction], &[covering]);
    assert_eq!(
        filtered.len(),
        1,
        "the formula's parts are not a copy of the unrelated cells"
    );
}

/// Gutenberg 36670 p. 177: a false grid holds `(x+2)/y = 1/2` and `x/(y+3) = 1/3` cell by cell. The
/// fractions rebuilt from those glyphs are whole, and the only reading of them as math: kept.
#[test]
fn a_whole_fraction_whose_parts_the_grid_holds_is_kept() {
    use crate::pdf::native::math_latex::sentinels::{DISPLAY_CLOSE, DISPLAY_OPEN};
    let covering = table_coverage(&cell_table(
        1,
        (0.0, 0.0, 100.0, 100.0),
        &[
            &["", "x"],
            &["Let", "= the required fraction."],
            &["", "y"],
            &["", "x + 2 1"],
            &["Then", "= ,"],
            &["", "y 2"],
            &["", "x 1"],
            &["and", "= ."],
            &["", "y + 3 3"],
        ],
    ))
    .expect("box");
    let formulas = vec![
        printed_at(
            &format!("{DISPLAY_OPEN}\\frac{{x+2}}{{y}}=\\frac{{1}}{{2}},{DISPLAY_CLOSE}"),
            10.0,
            10.0,
        ),
        printed_at(
            &format!("{DISPLAY_OPEN}\\frac{{x}}{{y+3}}=\\frac{{1}}{{3}}.{DISPLAY_CLOSE}"),
            10.0,
            30.0,
        ),
    ];
    let filtered = filter_segments_by_table_bboxes(formulas, &[covering]);
    assert_eq!(filtered.len(), 2);
}

/// A short formula whose one or two glyph runs happen to occur inside a cell is no copy of it.
#[test]
fn a_formula_of_few_glyph_runs_inside_a_longer_cell_is_kept() {
    use crate::pdf::native::math_latex::sentinels::{DISPLAY_CLOSE, DISPLAY_OPEN};
    let covering = table_coverage(&cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["Total", "3x2 = 60"]])).expect("box");
    let formula = printed_at(&format!("{DISPLAY_OPEN}x^{{2}}{DISPLAY_CLOSE}"), 10.0, 10.0);
    let filtered = filter_segments_by_table_bboxes(vec![formula], &[covering]);
    assert_eq!(filtered.len(), 1);
}

/// Prose beside inline math over the table is kept unless the table carries its words too.
#[test]
fn a_mixed_prose_and_formula_segment_the_table_does_not_spell_is_kept() {
    use crate::pdf::native::math_latex::sentinels::{INLINE_CLOSE, INLINE_OPEN};
    let covering = table_coverage(&cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["Number", "log ϵ"]])).expect("box");
    let mixed = printed_at(
        &format!("see the {INLINE_OPEN}\\log_{{\\epsilon}}{INLINE_CLOSE} rule"),
        10.0,
        10.0,
    );
    let filtered = filter_segments_by_table_bboxes(vec![mixed], &[covering]);
    assert_eq!(filtered.len(), 1);
}

#[test]
fn document_build_keeps_an_overlapping_native_table_that_repeats_rows_the_page_prints_twice() {
    let grid = four_row_grid();
    let again = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    let page = printed_cells(&[&grid, &again]);
    assert_eq!(
        built_table_count(&[grid, again], page),
        2,
        "every shared row is printed twice, which only the page text can show"
    );
}

#[test]
fn document_build_drops_an_overlapping_native_table_that_repeats_the_printed_words() {
    let grid = serff_assumptions_grid();
    let merged = cell_table(
        1,
        (73.0, 649.0, 538.0, 690.0),
        &[&[
            "Requested Rate Increase: 3.60% 4.00% 2.00% Aging Factor: 1.80% 1.80% 1.80% Lapse Rate: 7.50% 5.00% 5.00%",
            "Premium Trend Rate: 5.46% 5.87% 3.84%",
        ]],
    );
    let page = printed_cells(&[&grid]);
    assert_eq!(built_table_count(&[merged, grid], page), 1);
}

#[test]
fn dedup_without_cell_text_keeps_arbitrating_by_box_overlap() {
    use crate::core::config::layout::TableOverlapPreference;
    let cell_less = |x0: f64, y0: f64, x1: f64, y1: f64| crate::types::Table {
        page_number: 1,
        bounding_box: Some(crate::types::BoundingBox { x0, y0, x1, y1 }),
        ..Default::default()
    };
    let mut tables = vec![
        cell_less(73.0, 649.0, 538.0, 704.0),
        cell_less(73.0, 640.0, 296.0, 666.0),
    ];
    deduplicate_overlapping_tables(&mut tables, 2, TableOverlapPreference::Content, &[]);
    assert_eq!(tables.len(), 1);
}

#[test]
fn dedup_does_not_apply_the_distinct_rows_guard_to_a_layout_table() {
    use crate::core::config::layout::TableOverlapPreference;
    let claims = cell_table(
        1,
        (73.0, 640.0, 296.0, 666.0),
        &[
            &["Claims Trend Increase:", "3.60% 4.00% 2.00%"],
            &["Aging Factor:", "1.80% 1.80% 1.80%"],
            &["Claims Trend Factor:", "5.46% 5.87% 3.84%"],
        ],
    );
    let mut tables = vec![serff_assumptions_grid(), claims];
    deduplicate_overlapping_tables(&mut tables, 1, TableOverlapPreference::Content, &[]);
    assert_eq!(tables.len(), 1, "native/layout arbitration is unchanged");
}

#[test]
fn side_by_side_layout_children_replace_content_heavy_parent() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100))];
    let layout = vec![
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "right"),
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "left"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(emitted.iter().map(table_label).collect::<Vec<_>>(), ["left", "right"]);
}

#[test]
fn side_by_side_layout_cohort_replaces_two_content_heavy_native_parents() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), &"native left".repeat(100)),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), &"native right".repeat(100)),
    ];
    let layout = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "layout left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "layout right"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(
        emitted.iter().map(table_label).collect::<Vec<_>>(),
        ["layout left", "layout right"]
    );
}

#[test]
fn native_preference_keeps_two_parents_over_side_by_side_layout_cohort() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "native left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "native right"),
    ];
    let layout = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), &"layout left".repeat(100)),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), &"layout right".repeat(100)),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Native, &[]);

    assert_eq!(
        emitted.iter().map(table_label).collect::<Vec<_>>(),
        ["native left", "native right"]
    );
}

#[test]
fn one_layout_child_does_not_replace_two_native_parents() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), &"native left".repeat(100)),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), &"native right".repeat(100)),
    ];
    let layout = vec![ov_table(1, (0.0, 0.0, 95.0, 100.0), "layout left")];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(emitted.len(), 2);
    assert!(emitted.iter().all(|table| table_label(table).starts_with("native")));
}

#[test]
fn stacked_native_parents_do_not_form_side_by_side_replacement_cohort() {
    let mut tables = vec![
        ov_table(1, (0.0, 0.0, 200.0, 45.0), "native top"),
        ov_table(1, (0.0, 55.0, 200.0, 100.0), "native bottom"),
    ];
    tables.extend([
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "layout left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "layout right"),
    ]);

    assert!(side_by_side_layout_replacements(&tables, 2, &ahash::AHashSet::new()).is_empty());
}

#[test]
fn weakly_overlapping_layout_children_do_not_replace_two_native_parents() {
    let mut tables = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "native left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "native right"),
    ];
    tables.extend([
        ov_table(1, (-70.0, 0.0, 80.0, 100.0), "layout left"),
        ov_table(1, (120.0, 0.0, 270.0, 100.0), "layout right"),
    ]);

    assert!(side_by_side_layout_replacements(&tables, 2, &ahash::AHashSet::new()).is_empty());
}

#[test]
fn layout_cohort_rejects_child_that_does_not_cover_corresponding_parent() {
    let mut tables = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "native left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "native right"),
    ];
    tables.extend([
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "layout left"),
        ov_table(1, (105.0, 0.0, 175.0, 100.0), "layout right"),
    ]);

    assert!(side_by_side_layout_replacements(&tables, 2, &ahash::AHashSet::new()).is_empty());
}

#[test]
fn layout_cohort_accepts_reciprocal_crop_within_tolerance() {
    let mut tables = vec![
        ov_table(1, (0.0, 0.0, 100.0, 100.0), "native left"),
        ov_table(1, (110.0, 0.0, 210.0, 100.0), "native right"),
    ];
    tables.extend([
        ov_table(1, (0.0, 0.0, 79.6, 100.0), "layout left"),
        ov_table(1, (110.0, 0.0, 210.0, 100.0), "layout right"),
    ]);

    assert_eq!(
        side_by_side_layout_replacements(&tables, 2, &ahash::AHashSet::new()),
        [(vec![0, 1], vec![2, 3])]
    );
}

#[test]
fn layout_cohort_rejects_reciprocal_crop_below_tolerance() {
    let mut tables = vec![
        ov_table(1, (0.0, 0.0, 100.0, 100.0), "native left"),
        ov_table(1, (110.0, 0.0, 210.0, 100.0), "native right"),
    ];
    tables.extend([
        ov_table(1, (0.0, 0.0, 79.4, 100.0), "layout left"),
        ov_table(1, (110.0, 0.0, 210.0, 100.0), "layout right"),
    ]);

    assert!(side_by_side_layout_replacements(&tables, 2, &ahash::AHashSet::new()).is_empty());
}

#[test]
fn layout_cohort_rejects_child_owned_by_sibling_parent() {
    let tables = vec![
        ov_table(1, (0.0, 0.0, 100.0, 100.0), "native left"),
        ov_table(1, (110.0, 0.0, 210.0, 100.0), "native right"),
        ov_table(1, (90.0, 0.0, 210.0, 100.0), "layout crossing"),
        ov_table(1, (110.0, 0.0, 210.0, 100.0), "layout right"),
    ];

    assert!(!replacement_children_correspond(&tables, &[0, 1], &[2, 3]));
}

#[test]
fn three_native_candidates_select_one_disjoint_adjacent_cohort() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![
        ov_table(1, (105.0, 0.0, 200.0, 100.0), &"native middle".repeat(100)),
        ov_table(1, (210.0, 0.0, 305.0, 100.0), &"native right".repeat(100)),
        ov_table(1, (0.0, 0.0, 95.0, 100.0), &"native left".repeat(100)),
    ];
    let layout = vec![
        ov_table(1, (210.0, 0.0, 305.0, 100.0), "layout right"),
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "layout left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "layout middle"),
    ];
    let mut candidates = native.clone();
    candidates.extend(layout.clone());

    let replacements = side_by_side_layout_replacements(&candidates, native.len(), &ahash::AHashSet::new());
    assert_eq!(replacements, [(vec![2, 0], vec![4, 5])]);

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);
    assert_eq!(
        emitted.iter().map(table_label).collect::<Vec<_>>(),
        ["layout left", "layout middle", &"native right".repeat(100)]
    );
}

#[test]
fn side_by_side_replacement_is_atomic_against_native_duplicate() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![
        ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100)),
        ov_table(1, (0.0, 0.0, 95.0, 100.0), &"native duplicate".repeat(100)),
    ];
    let layout = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "right"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(emitted.iter().map(table_label).collect::<Vec<_>>(), ["left", "right"]);
}

#[test]
fn side_by_side_replacement_is_atomic_against_earlier_layout_duplicate() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100))];
    let better_left = "layout duplicate with more content";
    let layout = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), better_left),
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "right"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(
        emitted.iter().map(table_label).collect::<Vec<_>>(),
        [better_left, "right"]
    );
}

#[test]
fn side_by_side_replacement_is_atomic_against_later_layout_duplicate() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100))];
    let better_left = "layout duplicate with more content";
    let layout = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "right"),
        ov_table(1, (0.0, 0.0, 95.0, 100.0), better_left),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(
        emitted.iter().map(table_label).collect::<Vec<_>>(),
        [better_left, "right"]
    );
}

#[test]
fn overlapping_protected_replacement_groups_survive() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![
        ov_table(1, (0.0, 0.0, 200.0, 100.0), "upper parent"),
        ov_table(1, (0.0, 40.0, 200.0, 140.0), "lower parent"),
    ];
    let layout = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "upper left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "upper right"),
        ov_table(1, (0.0, 40.0, 95.0, 140.0), "lower left"),
        ov_table(1, (105.0, 40.0, 200.0, 140.0), "lower right"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(
        emitted.iter().map(table_label).collect::<Vec<_>>(),
        ["upper left", "upper right", "lower left", "lower right"]
    );
}

#[test]
fn weak_shared_overlap_keeps_both_protected_layout_cohorts_atomic() {
    use crate::core::config::layout::TableOverlapPreference;

    let native = [
        ov_table(1, (0.0, 0.0, 200.0, 100.0), "first parent"),
        ov_table(1, (0.0, 60.0, 200.0, 160.0), "second parent"),
    ];
    let cells: &[&[&str]] = &[&["alpha", "1"], &["beta", "2"]];
    let first_left = cell_table(1, (0.0, 0.0, 95.0, 100.0), cells);
    let second_left = cell_table(1, (0.0, 60.0, 95.0, 160.0), cells);
    let page = printed_cells(&[&second_left]);
    let layout = vec![
        first_left,
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "first right"),
        second_left,
        ov_table(1, (105.0, 60.0, 200.0, 160.0), "second right"),
    ];
    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &page);
    let footprints = emitted
        .iter()
        .map(|table| {
            let bounds = table.bounding_box.unwrap();
            (bounds.x0, bounds.y0)
        })
        .collect::<Vec<_>>();
    assert_eq!(footprints, [(0.0, 0.0), (105.0, 0.0), (0.0, 60.0), (105.0, 60.0)]);
}

#[test]
fn protected_layout_cohorts_keep_their_duplicate_threshold_through_final_dedup() {
    use crate::core::config::layout::TableOverlapPreference;

    for (offset, parent_height, expected) in [
        (15.0, 82.0, vec![(0.0, 0.0), (105.0, 0.0), (0.0, 15.0), (105.0, 15.0)]),
        (9.0, 80.0, vec![(0.0, 0.0), (105.0, 9.0)]),
    ] {
        let bottom = offset + 100.0;
        let native = [
            ov_table(1, (0.0, 0.0, 200.0, parent_height), "first parent"),
            ov_table(1, (0.0, bottom - parent_height, 200.0, bottom), "second parent"),
        ];
        let layout = vec![
            ov_table(1, (0.0, 0.0, 95.0, 100.0), "identical left"),
            ov_table(1, (105.0, 0.0, 200.0, 100.0), "first right"),
            ov_table(1, (0.0, offset, 95.0, bottom), "identical left"),
            ov_table(1, (105.0, offset, 200.0, bottom), "second right"),
        ];
        let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);
        let footprints = emitted
            .iter()
            .map(|table| {
                let bounds = table.bounding_box.unwrap();
                (bounds.x0, bounds.y0)
            })
            .collect::<Vec<_>>();
        assert_eq!(footprints, expected, "layout child offset {offset}");
    }
}

#[test]
fn partially_shared_replacement_groups_keep_canonical_table_order() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![
        ov_table(1, (0.0, 0.0, 200.0, 100.0), "parent a"),
        ov_table(1, (105.0, 0.0, 305.0, 100.0), "parent b"),
    ];
    let layout = vec![
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "shared"),
        ov_table(1, (210.0, 0.0, 305.0, 100.0), "right"),
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "left"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(
        emitted.iter().map(table_label).collect::<Vec<_>>(),
        ["left", "shared", "right"]
    );
}

#[test]
fn side_by_side_replacement_orders_complete_affected_row_cohort() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), "parent")];
    let layout = vec![
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "right"),
        ov_table(1, (300.0, 0.0, 350.0, 100.0), "unrelated"),
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "left"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(
        emitted.iter().map(table_label).collect::<Vec<_>>(),
        ["left", "right", "unrelated"]
    );
}

#[test]
fn side_by_side_replacement_preserves_interleaved_different_row_slot() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), "parent")];
    let layout = vec![
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "right"),
        ov_table(1, (300.0, -100.0, 350.0, -10.0), "different row"),
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "left"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(
        emitted.iter().map(table_label).collect::<Vec<_>>(),
        ["left", "different row", "right"]
    );
}

#[test]
fn one_layout_child_does_not_replace_parent() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100))];
    let layout = vec![ov_table(1, (0.0, 0.0, 95.0, 100.0), "left")];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(emitted.len(), 1);
    assert!(table_label(&emitted[0]).starts_with("parent"));
}

#[test]
fn overlapping_layout_children_do_not_replace_parent() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100))];
    let layout = vec![
        ov_table(1, (0.0, 0.0, 120.0, 100.0), "left"),
        ov_table(1, (80.0, 0.0, 200.0, 100.0), "right"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(emitted.len(), 1);
    assert!(table_label(&emitted[0]).starts_with("parent"));
}

#[test]
fn stacked_layout_children_do_not_replace_parent() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100))];
    let layout = vec![
        ov_table(1, (0.0, 0.0, 200.0, 45.0), "top"),
        ov_table(1, (0.0, 55.0, 200.0, 100.0), "bottom"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(emitted.len(), 1);
    assert!(table_label(&emitted[0]).starts_with("parent"));
}

#[test]
fn shallow_layout_children_do_not_replace_tall_parent() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100))];
    let layout = vec![
        ov_table(1, (0.0, 0.0, 95.0, 20.0), "left"),
        ov_table(1, (105.0, 0.0, 200.0, 20.0), "right"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(emitted.len(), 1);
    assert!(table_label(&emitted[0]).starts_with("parent"));
}

#[test]
fn weakly_overlapping_layout_children_do_not_replace_parent() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100))];
    let layout = vec![
        ov_table(1, (-70.0, 0.0, 80.0, 100.0), "left"),
        ov_table(1, (120.0, 0.0, 270.0, 100.0), "right"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(emitted.len(), 1);
    assert!(table_label(&emitted[0]).starts_with("parent"));
}

#[test]
fn side_by_side_replacement_preserves_unrelated_table() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![
        ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100)),
        ov_table(2, (10.0, 10.0, 80.0, 80.0), "unrelated"),
    ];
    let layout = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "right"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(
        emitted.iter().map(table_label).collect::<Vec<_>>(),
        ["unrelated", "left", "right"]
    );
}

#[test]
fn native_preference_keeps_parent_over_side_by_side_children() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), "parent")];
    let layout = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), &"left".repeat(100)),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), &"right".repeat(100)),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Native, &[]);

    assert_eq!(emitted.len(), 1);
    assert_eq!(table_label(&emitted[0]), "parent");
}

#[test]
fn dropped_duplicate_table_does_not_suppress_text() {
    use crate::core::config::layout::TableOverlapPreference;

    let native_tables = vec![ov_table(1, (0.0, 0.0, 100.0, 100.0), "native table content")];
    let layout_tables = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), "x")];
    let emitted_tables = prepare_emitted_tables(&native_tables, layout_tables, TableOverlapPreference::Content, &[]);
    let bboxes_by_page = table_bboxes_by_page(&emitted_tables);

    assert_eq!(emitted_tables.len(), 1);
    assert_eq!(emitted_tables[0].bounding_box.expect("kept table bbox").x1, 100.0);

    let segment = SegmentData {
        x: 150.0,
        y: 10.0,
        width: 20.0,
        height: 12.0,
        ..seg("text outside the emitted table", 150.0, 20.0)
    };
    let filtered = filter_segments_by_table_bboxes(
        vec![segment],
        bboxes_by_page.get(&0).map(Vec::as_slice).unwrap_or_default(),
    );
    assert_eq!(filtered.len(), 1, "a discarded duplicate bbox must not remove text");
}

#[test]
fn empty_table_does_not_suppress_text() {
    use crate::core::config::layout::TableOverlapPreference;

    let native_tables = vec![ov_table(1, (0.0, 0.0, 100.0, 100.0), "  \n")];
    let emitted_tables = prepare_emitted_tables(&native_tables, Vec::new(), TableOverlapPreference::Content, &[]);
    let bboxes_by_page = table_bboxes_by_page(&emitted_tables);

    assert!(
        emitted_tables.is_empty(),
        "assembly would not emit whitespace-only markdown"
    );
    assert!(
        bboxes_by_page.is_empty(),
        "non-emitted tables must not contribute suppression boxes"
    );

    let segment = SegmentData {
        x: 10.0,
        y: 10.0,
        width: 20.0,
        height: 12.0,
        ..seg("text under an empty table", 10.0, 20.0)
    };
    let filtered = filter_segments_by_table_bboxes(
        vec![segment],
        bboxes_by_page.get(&0).map(Vec::as_slice).unwrap_or_default(),
    );
    assert_eq!(filtered.len(), 1);
}

#[test]
fn empty_table_does_not_displace_valid_overlap() {
    use crate::core::config::layout::TableOverlapPreference;

    let native_tables = vec![ov_table(1, (0.0, 0.0, 100.0, 100.0), "  \n")];
    let layout_tables = vec![ov_table(1, (0.0, 0.0, 100.0, 100.0), "| valid |")];

    let emitted_tables = prepare_emitted_tables(&native_tables, layout_tables, TableOverlapPreference::Native, &[]);

    assert_eq!(emitted_tables.len(), 1);
    assert_eq!(table_label(&emitted_tables[0]), "| valid |");
}

#[cfg(feature = "layout-detection")]
#[test]
fn missing_wrapper_validation_is_treated_as_skipped() {
    use super::super::super::regions::layout_validation::RegionValidation;

    let hint = |class_name| LayoutHint {
        class_name,
        confidence: 0.9,
        left: 0.0,
        bottom: 0.0,
        right: 100.0,
        top: 100.0,
    };
    let hints = vec![
        hint(LayoutHintClass::Picture),
        hint(LayoutHintClass::Form),
        hint(LayoutHintClass::Text),
    ];
    let ownership = wrapper_ownership_by_hint(&hints, &[RegionValidation::Empty]);
    assert_eq!(ownership, [false, true, true]);
}

#[test]
fn emitted_table_still_suppresses_covered_text() {
    use crate::core::config::layout::TableOverlapPreference;

    let native_tables = vec![ov_table(1, (0.0, 0.0, 100.0, 100.0), "| duplicated table text |")];
    let emitted_tables = prepare_emitted_tables(&native_tables, Vec::new(), TableOverlapPreference::Content, &[]);
    let bboxes_by_page = table_bboxes_by_page(&emitted_tables);
    let segment = SegmentData {
        x: 10.0,
        y: 10.0,
        width: 20.0,
        height: 12.0,
        ..seg("duplicated table text", 10.0, 20.0)
    };

    let filtered = filter_segments_by_table_bboxes(
        vec![segment],
        bboxes_by_page.get(&0).map(Vec::as_slice).unwrap_or_default(),
    );
    assert!(
        filtered.is_empty(),
        "an emitted table must continue to suppress duplicate text"
    );
}

/// A bold, first-page, larger-than-any-tagged-heading tier must be promoted
/// to h1 with the tagged hierarchy shifted down one level.
#[test]
fn promote_title_shifts_tagged_heading_levels_down() {
    let pages = vec![vec![
        role_seg("Titre du document", 28.0, true, None),
        role_seg("Titre 1", 18.0, true, Some(1)),
        role_seg("Titre 2", 16.0, true, Some(2)),
        role_seg("body text", 12.0, false, None),
    ]];
    let mut map = build_heading_map_from_assigned_roles(&pages);
    assert!(promote_untagged_document_title(&mut map, &pages));

    let level_of = |font: f32| map.iter().find(|(f, _)| (*f - font).abs() < 0.05).and_then(|(_, l)| *l);
    assert_eq!(level_of(28.0), Some(1), "title tier must become h1");
    assert_eq!(level_of(18.0), Some(2), "tagged H1 must demote to h2");
    assert_eq!(level_of(16.0), Some(3), "tagged H2 must demote to h3");
    assert_eq!(level_of(12.0), None, "body must stay body");
}

/// Two charts over one grid of y-axis ticks: every cell copy of `2` is printed upright in its row,
/// so the turned x-axis tick `2` below is no cell's print and stays. The turned `9` still is one.
#[test]
fn should_keep_a_turned_tick_whose_cells_are_all_printed_upright() {
    let table = table_coverage(&cell_table(
        1,
        (0.0, 0.0, 100.0, 100.0),
        &[&["4", "30", "2", "30"], &["2", "", "1", ""], &["9", "", "", ""]],
    ))
    .expect("box");
    let upright = |text: &str, x: f32, y: f32| {
        let mut segment = printed_at(text, x, y);
        segment.baseline_y = y;
        segment
    };
    let segments = vec![
        upright("4", 10.0, 60.0),
        upright("30", 20.0, 60.0),
        upright("2", 30.0, 60.0),
        upright("30", 40.0, 60.0),
        upright("2", 10.0, 40.0),
        upright("1", 30.0, 40.0),
        rotated_seg("2", 60.0, 10.0, 5.0, 90.0),
        rotated_seg("9", 80.0, 10.0, 5.0, 90.0),
    ];
    let filtered = filter_segments_by_table_bboxes(segments, std::slice::from_ref(&table));
    let kept: Vec<(&str, f32)> = filtered
        .iter()
        .map(|segment| (segment.text.as_str(), segment.rotation_degrees))
        .collect();
    assert_eq!(kept, [("2", 90.0)]);
}

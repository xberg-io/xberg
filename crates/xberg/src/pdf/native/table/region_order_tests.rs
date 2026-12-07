use super::*;

use crate::pdf::table_reconstruct::HocrWord;

const WORD_HEIGHT: u32 = 10;

fn word(text: &str, left: u32, top: u32, width: u32) -> HocrWord {
    HocrWord {
        text: text.to_string(),
        left,
        top,
        width,
        height: WORD_HEIGHT,
        confidence: 95.0,
    }
}

/// Three rows of a label over a value whose x-tracks overlap, so the block is one horizontal
/// interval `[left, left + 25)` with two column tracks and no corridor of its own.
fn block(left: u32, top: u32) -> Vec<HocrWord> {
    let mut words = Vec::new();
    for row in 0..3 {
        let row_top = top + row * 20;
        words.push(word("label", left, row_top, 15));
        words.push(word(&format!("{row}.0"), left + 10, row_top, 15));
    }
    words
}

fn top(region: &[HocrWord]) -> u32 {
    region.iter().map(|word| word.top).min().unwrap_or(u32::MAX)
}

fn left(region: &[HocrWord]) -> u32 {
    region.iter().map(|word| word.left).min().unwrap_or(u32::MAX)
}

#[test]
fn a_split_right_half_follows_its_left_half() {
    let mut side_by_side = block(0, 0);
    side_by_side.extend(block(55, 0));
    let below = block(0, 200);
    let mut regions = vec![side_by_side, below];

    split_regions_at_column_corridors(&mut regions, WORD_HEIGHT);

    let order: Vec<(u32, u32)> = regions.iter().map(|region| (left(region), top(region))).collect();
    assert_eq!(
        order,
        vec![(0, 0), (55, 0), (0, 200)],
        "the right half of the top band must sit between its left half and the band below"
    );
}

fn side_by_side(top: u32) -> Vec<HocrWord> {
    let mut words = block(0, top);
    words.extend(block(55, top));
    words
}

#[test]
fn one_row_fragments_do_not_use_up_the_corridor_split_cap() {
    let mut regions: Vec<Vec<HocrWord>> = (0..MAX_REGIONS_PER_PAGE as u32)
        .map(|index| vec![word("Heading", 0, index * 30, 40)])
        .collect();
    regions.push(side_by_side(1000));

    split_regions_at_column_corridors(&mut regions, WORD_HEIGHT);

    assert_eq!(
        regions.len(),
        MAX_REGIONS_PER_PAGE + 2,
        "the side-by-side region must still split"
    );
    let halves: Vec<(u32, u32)> = regions[MAX_REGIONS_PER_PAGE..]
        .iter()
        .map(|region| (left(region), top(region)))
        .collect();
    assert_eq!(halves, vec![(0, 1000), (55, 1000)]);
}

#[test]
fn the_region_cap_keeps_both_halves_of_a_split_band() {
    let mut regions = vec![block(0, 0), block(55, 0)];
    regions.extend((0..MAX_REGIONS_PER_PAGE as u32).map(|index| block(0, 200 + index * 100)));

    assert!(truncate_regions_to_bands(&mut regions, MAX_REGIONS_PER_PAGE));

    assert_eq!(
        regions.len(),
        MAX_REGIONS_PER_PAGE + 1,
        "the split pair counts as one band, so one more region than the cap survives"
    );
    assert_eq!((left(&regions[1]), top(&regions[1])), (55, 0));
    assert_eq!(
        top(&regions[MAX_REGIONS_PER_PAGE]),
        200 + (MAX_REGIONS_PER_PAGE as u32 - 2) * 100
    );
}

/// The two halves of a corridor split can be vertically staggered: the left half's rows end
/// above the right half's rows begin. They still share one band and the cap must not drop one.
#[test]
fn the_region_cap_keeps_staggered_corridor_halves() {
    let mut regions = vec![block(0, 2000), block(55, 2036)];
    regions.extend((0..MAX_REGIONS_PER_PAGE as u32).map(|index| block(0, 4000 + index * 100)));

    assert!(truncate_regions_to_bands(&mut regions, MAX_REGIONS_PER_PAGE));

    assert!(
        regions.iter().any(|region| left(region) == 55),
        "the staggered right half must survive with its left half"
    );
    assert_eq!(left(&regions[0]), 0);
}

#[test]
fn the_region_cap_truncates_unsplit_regions_at_the_cap() {
    let mut regions: Vec<Vec<HocrWord>> = (0..MAX_REGIONS_PER_PAGE as u32 + 3)
        .map(|index| block(0, index * 100))
        .collect();

    assert!(truncate_regions_to_bands(&mut regions, MAX_REGIONS_PER_PAGE));
    assert_eq!(regions.len(), MAX_REGIONS_PER_PAGE);

    let mut under_cap: Vec<Vec<HocrWord>> = (0..MAX_REGIONS_PER_PAGE as u32)
        .map(|index| block(0, index * 100))
        .collect();
    assert!(!truncate_regions_to_bands(&mut under_cap, MAX_REGIONS_PER_PAGE));
    assert_eq!(under_cap.len(), MAX_REGIONS_PER_PAGE);
}

/// Seven numeric columns over six rows, the data of
/// `aligned_multiline_header_attaches_to_compact_numeric_table`.
fn numeric_data(top: u32) -> Vec<HocrWord> {
    let mut data = Vec::new();
    for row in 0..6 {
        for column in 0..7 {
            data.push(word("1.000", 20 + column * 120, top + row * 12, 30));
        }
    }
    data
}

#[test]
fn an_aligned_header_sharing_its_data_rows_is_not_attached() {
    let mut header = Vec::new();
    for column in 0..7 {
        header.push(word("Heading", 20 + column * 120, 106, 50));
        header.push(word("unit", 20 + column * 120, 118, 30));
    }
    let mut regions = vec![header, numeric_data(100)];

    attach_aligned_numeric_headers(&mut regions, WORD_HEIGHT, 5);

    assert_eq!(
        regions.len(),
        2,
        "a header must sit above its data rows, not beside them"
    );
}

#[test]
fn a_corridor_split_pair_is_not_rejoined_by_the_band_passes() {
    let (left_half, right_half) =
        split_region_at_column_corridor(&side_by_side(0), WORD_HEIGHT).expect("the pair splits at its corridor");
    assert!(!region_rows_below(&left_half, &right_half));

    let mut regions = vec![left_half.clone(), right_half.clone()];
    attach_aligned_numeric_headers(&mut regions, WORD_HEIGHT, 5);
    assert_eq!(regions.len(), 2);

    let rule = |y: f32| PathContent {
        bbox: xberg_native_pdf::geometry::Rect::new(0.0, y, 100.0, 0.5),
        ..Default::default()
    };
    let rules = [rule(990.0), rule(960.0), rule(930.0)];
    assert!(!ruled_bands_continue(&left_half, &right_half, &rules, 1000.0));
}

#[test]
fn stacked_regions_lie_below_each_other() {
    assert!(region_rows_below(&block(0, 0), &block(0, 200)));
    assert!(!region_rows_below(&block(0, 200), &block(0, 0)));
}

/// A region of `rows` rows whose cells sit on four numeric tracks.
fn numeric_rows(top: u32, rows: u32) -> Vec<HocrWord> {
    let mut words = Vec::new();
    for row in 0..rows {
        for track in 0..4u32 {
            words.push(word("12.5", 40 + track * 80, top + row * 12, 20));
        }
    }
    words
}

fn band_rule(y_image: f32) -> PathContent {
    PathContent {
        bbox: xberg_native_pdf::geometry::Rect::new(30.0, 1000.0 - y_image, 310.0, 0.5),
        ..Default::default()
    }
}

#[test]
fn ruled_bands_that_share_their_rows_are_not_rejoined() {
    // The lower band's rows interleave with the upper band's: a split pair, not consecutive bands.
    let upper = numeric_rows(100, 3);
    let interleaved = numeric_rows(106, 2);
    let rules = [band_rule(120.0)];

    assert!(!region_rows_below(&upper, &interleaved));
    assert!(!ruled_bands_continue(&upper, &interleaved, &rules, 1000.0));

    // The same bands one gap apart, with a rule through each, are one table.
    let below = numeric_rows(140, 2);
    let rules = [band_rule(120.0), band_rule(146.0)];
    assert!(region_rows_below(&upper, &below));
    assert!(ruled_bands_continue(&upper, &below, &rules, 1000.0));
}

#[test]
fn the_region_cap_keeps_overlapping_stacked_regions_in_one_band() {
    // Same columns, so the regions are not side by side; their rows overlap, which alone joins them.
    let mut regions = vec![block(0, 0), block(0, 20)];
    regions.extend((0..MAX_REGIONS_PER_PAGE as u32).map(|index| block(0, 200 + index * 100)));

    assert!(truncate_regions_to_bands(&mut regions, MAX_REGIONS_PER_PAGE));

    assert_eq!(regions.len(), MAX_REGIONS_PER_PAGE + 1);
}

#[test]
fn the_region_cap_keeps_halves_that_sit_side_by_side_without_sharing_rows() {
    // The right half starts below the left half's last row, so only the side-by-side clause joins them.
    let mut regions = vec![block(0, 2000), block(55, 2100)];
    regions.extend((0..MAX_REGIONS_PER_PAGE as u32).map(|index| block(0, 4000 + index * 100)));

    assert!(truncate_regions_to_bands(&mut regions, MAX_REGIONS_PER_PAGE));

    assert_eq!(regions.len(), MAX_REGIONS_PER_PAGE + 1);
    assert_eq!(left(&regions[1]), 55);
}

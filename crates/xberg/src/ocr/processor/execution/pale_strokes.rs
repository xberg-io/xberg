//! Whether a global threshold turns pale text of a flat digital picture into paper.
//!
//! The default read binarizes a page-like picture with one Otsu threshold. In a screenshot with
//! black and pale text that threshold falls between the two inks, so the pale strokes become
//! white before recognition. This measure finds such a picture, and the unbinarized second read
//! then adds the words that the first read cannot hold (#5203).

use super::preprocessing_decision::RGB_CHANNEL_COUNT;

/// Smallest share of the pixels that has exactly the paper level. A rendered page is flat; the
/// paper of a scan or a photo spreads over many levels, and its pale marks are mostly noise.
const MIN_FLAT_PAPER_SHARE: f64 = 0.5;
/// Grey levels between the paper and a pale stroke. A lighter mark is a tint or compression noise.
const MIN_STROKE_CONTRAST: u8 = 24;
/// Longest horizontal run of a stroke, in pixels. A longer run is a rule or a shaded area.
const MAX_STROKE_RUN: u32 = 12;
/// Fewest pale runs that count as text rather than a few stray marks.
const MIN_PALE_RUNS: u64 = 500;
/// Pale runs against dark runs, as one in this many. Over the 94 pictures of the public corpus,
/// the flat ones reach at most one in ten; the screenshots with pale text of #5203 hold one in four
/// and one in two and a half.
const DARK_RUNS_PER_PALE_RUN: u64 = 7;

const GRAY_LEVELS: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ink {
    /// At or below the threshold: ink that the binarized read keeps.
    Dark,
    /// Above the threshold and clearly darker than the paper: ink that it drops.
    Pale,
    Paper,
}

/// Integer luminance, with the weights of the film-grain check of the unbinarized read.
fn luminance([red, green, blue]: [u8; RGB_CHANNEL_COUNT]) -> u8 {
    ((u32::from(red) * 77 + u32::from(green) * 150 + u32::from(blue) * 29) >> 8) as u8
}

/// Whether binarization drops the strokes of pale text from this RGB8 raster. Needs no memory
/// beyond a histogram.
pub(super) fn lost_to_binarization(rgb_data: &[u8], width: u32) -> bool {
    let pixels = rgb_data.as_chunks::<RGB_CHANNEL_COUNT>().0;
    if width == 0 || pixels.is_empty() {
        return false;
    }
    let mut histogram = [0u64; GRAY_LEVELS];
    for &pixel in pixels {
        histogram[usize::from(luminance(pixel))] += 1;
    }
    let Some(threshold) = crate::image::text_height::otsu_level(&histogram) else {
        return false;
    };
    let Some((paper, paper_pixels)) = (threshold.saturating_add(1)..=u8::MAX)
        .map(|level| (level, histogram[usize::from(level)]))
        .max_by_key(|&(_, count)| count)
    else {
        return false;
    };
    if (paper_pixels as f64) < MIN_FLAT_PAPER_SHARE * pixels.len() as f64 {
        return false;
    }
    let stroke_ceiling = paper.saturating_sub(MIN_STROKE_CONTRAST);
    let ink = |pixel| match luminance(pixel) {
        level if level <= threshold => Ink::Dark,
        level if level < stroke_ceiling => Ink::Pale,
        _ => Ink::Paper,
    };
    let (mut pale_runs, mut dark_runs) = (0u64, 0u64);
    for row in pixels.chunks_exact(width as usize) {
        // The start of a row has no left neighbour, so a pale run there is not enclosed. ~keep
        let mut before = None;
        let mut runs = row.chunk_by(|&left, &right| ink(left) == ink(right)).peekable();
        while let Some(run) = runs.next() {
            let kind = ink(run[0]);
            let is_short = run.len() <= MAX_STROKE_RUN as usize;
            // A pale run beside dark ink is the soft edge of a dark glyph, which survives. ~keep
            let between_paper =
                before == Some(Ink::Paper) && runs.peek().is_some_and(|next| ink(next[0]) == Ink::Paper);
            pale_runs += u64::from(kind == Ink::Pale && is_short && between_paper);
            dark_runs += u64::from(kind == Ink::Dark && is_short);
            before = Some(kind);
        }
    }
    pale_runs >= MIN_PALE_RUNS && pale_runs.saturating_mul(DARK_RUNS_PER_PALE_RUN) >= dark_runs
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: u32 = 400;
    const HEIGHT: u32 = 200;
    const BLACK: u8 = 0;
    const PALE: u8 = 200;

    /// Two-pixel strokes of each level on `paper`, `(level, count of columns)`, over every second
    /// block of rows, as the stems of text lines are.
    fn page(paper: impl Fn(u32, u32) -> u8, strokes: &[(u8, u32)]) -> Vec<u8> {
        let mut rgb = Vec::with_capacity((WIDTH * HEIGHT) as usize * RGB_CHANNEL_COUNT);
        let columns: Vec<u8> = strokes
            .iter()
            .flat_map(|&(level, count)| std::iter::repeat_n(level, count as usize))
            .collect();
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let stroke = columns
                    .get((x / 10) as usize)
                    .filter(|_| (4..6).contains(&(x % 10)) && (y / 10).is_multiple_of(2));
                let level = stroke.copied().unwrap_or_else(|| paper(x, y));
                rgb.extend([level; RGB_CHANNEL_COUNT]);
            }
        }
        rgb
    }

    fn white(_: u32, _: u32) -> u8 {
        u8::MAX
    }

    #[test]
    fn should_find_pale_strokes_beside_black_text() {
        assert!(lost_to_binarization(&page(white, &[(BLACK, 20), (PALE, 15)]), WIDTH));
    }

    #[test]
    fn should_keep_one_read_when_all_the_ink_survives() {
        for strokes in [&[(BLACK, 30)][..], &[(PALE, 30)], &[(BLACK, 35), (PALE, 2)], &[]] {
            assert!(!lost_to_binarization(&page(white, strokes), WIDTH), "{strokes:?}");
        }
    }

    #[test]
    fn should_not_take_the_noise_of_a_scan_for_text() {
        let grain = |x: u32, y: u32| 225 + ((x * 7 + y * 13) % 30) as u8;
        assert!(!lost_to_binarization(&page(grain, &[(BLACK, 20), (PALE, 15)]), WIDTH));
    }

    #[test]
    fn should_not_take_shading_or_soft_edges_for_strokes() {
        let shaded = |x: u32, y: u32| {
            if x >= 300 && (y / 10).is_multiple_of(2) {
                PALE
            } else {
                u8::MAX
            }
        };
        assert!(!lost_to_binarization(&page(shaded, &[(BLACK, 20)]), WIDTH), "shading");
        // A pale pixel on each side of every black stroke. ~keep
        let soft = |x: u32, y: u32| {
            if x < 200 && (x % 10 == 3 || x % 10 == 6) && (y / 10).is_multiple_of(2) {
                PALE
            } else {
                u8::MAX
            }
        };
        assert!(!lost_to_binarization(&page(soft, &[(BLACK, 20)]), WIDTH), "soft edges");
    }

    #[test]
    fn should_refuse_an_empty_raster() {
        assert!(!lost_to_binarization(&[], WIDTH));
        assert!(!lost_to_binarization(&[0; 3], 0));
    }
}

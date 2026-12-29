//! Select coherent pale strokes beside dark text on a light scan.

use std::cell::Cell;
use std::collections::VecDeque;

use xberg_tesseract::Pix;

const MAX_PIXELS: usize = 12_000_000;
const MAX_DIMENSION: usize = 16_000;
const MAX_CANDIDATES: usize = 200_000;
const MAX_NEIGHBOR_CHECKS: usize = 1_000_000;

pub(crate) fn extra_bytes(width: u32, height: u32) -> Option<u64> {
    let count = u64::from(width).checked_mul(u64::from(height))?;
    if width < 2 || height < 2 || width.max(height) as usize > MAX_DIMENSION || count > MAX_PIXELS as u64 {
        return None;
    }

    // The extrema passes retain the copied gray raster and at most three extrema planes.
    // The larger radius is 20 at 600 DPI. Include the incoming sample before
    // expiring the prior window's leftmost entry.
    let queue = (42 * size_of::<(usize, u8)>()) as u64;
    let extrema_peak = count.checked_mul(4)?.checked_add(queue)?;
    let bits = count.div_ceil(8);
    let candidate_scan_peak = count.checked_mul(3)?.checked_add(bits)?;

    // Once extrema are released, component storage can coexist with the candidate pixels,
    // the eligible indices, their sort keys, the parent indices and the group counts.
    let component_bytes = (size_of::<Component>() + 4 * size_of::<usize>() + size_of::<(usize, usize, usize)>()) as u64;
    let component_peak = count
        .checked_add(bits)?
        .checked_add(component_bytes.checked_mul(MAX_CANDIDATES as u64)?)?;
    Some(extrema_peak.max(candidate_scan_peak).max(component_peak))
}

fn reserve<T>(values: &mut Vec<T>, len: usize, failed: &Cell<bool>) -> Option<()> {
    values.try_reserve_exact(len).map_err(|_| failed.set(true)).ok()
}

fn buffer<T: Clone>(len: usize, value: T, failed: &Cell<bool>) -> Option<Vec<T>> {
    let mut result = Vec::new();
    reserve(&mut result, len, failed)?;
    result.resize(len, value);
    Some(result)
}

fn bit(bits: &[u8], index: usize) -> bool {
    bits[index / 8] & (1 << (index % 8)) != 0
}

fn set(bits: &mut [u8], index: usize) {
    bits[index / 8] |= 1 << (index % 8);
}

fn clear(bits: &mut [u8], index: usize) {
    bits[index / 8] &= !(1 << (index % 8));
}

fn scaled(value: usize, dpi: u32) -> usize {
    (value as f64 * f64::from(dpi) / 150.0).round_ties_even() as usize
}

// A monotone queue gives the same edge-clamped square extrema as two separable passes.
fn extrema(
    input: &[u8],
    width: usize,
    height: usize,
    radius: usize,
    maximum: bool,
    stopped: &impl Fn() -> bool,
    failed: &Cell<bool>,
) -> Option<Vec<u8>> {
    let mut horizontal = buffer(input.len(), 0, failed)?;
    let mut output = buffer(input.len(), 0, failed)?;
    let mut queue: VecDeque<(usize, u8)> = VecDeque::new();
    queue
        .try_reserve_exact(2 * radius + 2)
        .map_err(|_| failed.set(true))
        .ok()?;
    let mut pass = |source: &[u8], destination: &mut [u8], vertical: bool| -> Option<()> {
        let (lines, length) = if vertical { (width, height) } else { (height, width) };
        for line in 0..lines {
            if stopped() {
                return None;
            }
            queue.clear();
            let index = |position| {
                if vertical {
                    position * width + line
                } else {
                    line * width + position
                }
            };
            let mut end = 0;
            for position in 0..length {
                let limit = position.saturating_add(radius).saturating_add(1).min(length);
                while end < limit {
                    let value = source[index(end)];
                    while queue
                        .back()
                        .is_some_and(|&(_, old)| if maximum { old <= value } else { old >= value })
                    {
                        queue.pop_back();
                    }
                    queue.push_back((end, value));
                    end += 1;
                }
                let start = position.saturating_sub(radius);
                while queue.front().is_some_and(|&(at, _)| at < start) {
                    queue.pop_front();
                }
                destination[index(position)] = queue.front()?.1;
            }
        }
        Some(())
    };
    pass(input, &mut horizontal, false)?;
    pass(&horizontal, &mut output, true)?;
    Some(output)
}

fn has_rules(gray: &[u8], width: usize, height: usize, length: usize, stopped: &impl Fn() -> bool) -> bool {
    fn has_two(
        lines: usize,
        line_length: usize,
        required: usize,
        pixel: impl Fn(usize, usize) -> u8,
        stopped: &impl Fn() -> bool,
    ) -> bool {
        let mut count = 0;
        let mut previous = false;
        for line in 0..lines {
            if stopped() {
                return true;
            }
            let mut run = 0;
            let mut present = false;
            for position in 0..line_length {
                run = if pixel(line, position) < 155 { run + 1 } else { 0 };
                if run >= required {
                    present = true;
                    break;
                }
            }
            if present && !previous {
                count += 1;
                if count == 2 {
                    return true;
                }
            }
            previous = present;
        }
        false
    }
    has_two(height, width, length, |y, x| gray[y * width + x], stopped)
        && has_two(width, height, length, |x, y| gray[y * width + x], stopped)
}

#[derive(Clone, Copy)]
struct Component {
    left: usize,
    right: usize,
    top: usize,
    bottom: usize,
    start: usize,
    end: usize,
}

fn root(parents: &mut [usize], mut index: usize) -> usize {
    while parents[index] != index {
        let next = parents[index];
        parents[index] = parents[next];
        index = parents[index];
    }
    index
}

fn coherent_mask(
    gray: &[u8],
    width: usize,
    height: usize,
    dpi: u32,
    stopped: &impl Fn() -> bool,
    failed: &Cell<bool>,
) -> Option<Vec<u8>> {
    let count = width.checked_mul(height)?;
    if width < 2
        || height < 2
        || width.max(height) > MAX_DIMENSION
        || count > MAX_PIXELS
        || gray.len() != count
        || !(75..=600).contains(&dpi)
        || stopped()
    {
        return None;
    }
    let mut bright = 0usize;
    let mut dark = 0usize;
    for row in gray.chunks_exact(width) {
        if stopped() {
            return None;
        }
        for &value in row {
            bright += usize::from(value >= 235);
            dark += usize::from(value < 155);
        }
    }
    // This pilot targets mixed ink on a light page. A modest amount of dark
    // anchor text separates it from blank, textured and wholly pale controls.
    let mixed_ink = bright as u64 * 100 >= 65 * count as u64
        && dark as u64 * 500 >= count as u64
        && dark as u64 * 25 <= count as u64;
    if !mixed_ink {
        return None;
    }
    let mut edges = 0usize;
    let mut differences = 0usize;
    for y in (0..height).step_by(4) {
        if stopped() {
            return None;
        }
        for x in (0..width).step_by(4) {
            let value = gray[y * width + x];
            for other in [
                (x + 4 < width).then(|| gray[y * width + x + 4]),
                (y + 4 < height).then(|| gray[(y + 4) * width + x]),
            ]
            .into_iter()
            .flatten()
            {
                differences += 1;
                edges += usize::from(value.abs_diff(other) >= 8);
            }
        }
    }
    if differences == 0 || edges as f64 / (differences as f64) > 0.04 {
        return None;
    }
    if has_rules(gray, width, height, scaled(80, dpi).max(1), stopped) {
        return None;
    }
    let background = extrema(gray, width, height, scaled(5, dpi).max(1), true, stopped, failed)?;
    let nearby = extrema(gray, width, height, scaled(3, dpi).max(1), false, stopped, failed)?;
    let mut bits = buffer(count.div_ceil(8), 0u8, failed)?;
    let mut candidates = 0;
    for y in 0..height {
        if stopped() {
            return None;
        }
        for x in 0..width {
            let i = y * width + x;
            let delta = background[i].saturating_sub(gray[i]);
            if background[i] >= 235 && (5..=82).contains(&delta) && nearby[i] >= 155 {
                candidates += 1;
                if candidates > MAX_CANDIDATES {
                    return None;
                }
                set(&mut bits, i);
            }
        }
    }
    drop(background);
    drop(nearby);
    if candidates == 0 {
        return None;
    }

    // Consume each candidate once into an 8-connected component.
    let mut pixels = Vec::new();
    reserve(&mut pixels, candidates, failed)?;
    let mut components = Vec::new();
    reserve(&mut components, candidates, failed)?;
    for i in 0..count {
        if i % width == 0 && stopped() {
            return None;
        }
        if !bit(&bits, i) {
            continue;
        }
        let start = pixels.len();
        clear(&mut bits, i);
        pixels.push(i);
        let mut component = Component {
            left: i % width,
            right: i % width + 1,
            top: i / width,
            bottom: i / width + 1,
            start,
            end: start,
        };
        let mut cursor = start;
        while cursor < pixels.len() {
            if cursor % 4096 == 0 && stopped() {
                return None;
            }
            let at = pixels[cursor];
            cursor += 1;
            let (x, y) = (at % width, at / width);
            component.left = component.left.min(x);
            component.right = component.right.max(x + 1);
            component.top = component.top.min(y);
            component.bottom = component.bottom.max(y + 1);
            for ny in y.saturating_sub(1)..=(y + 1).min(height - 1) {
                for nx in x.saturating_sub(1)..=(x + 1).min(width - 1) {
                    let neighbor = ny * width + nx;
                    if bit(&bits, neighbor) {
                        clear(&mut bits, neighbor);
                        pixels.push(neighbor);
                    }
                }
            }
        }
        component.end = pixels.len();
        components.push(component);
    }

    let max_height = scaled(64, dpi).max(1);
    let min_height = scaled(3, dpi).max(2);
    let mut eligible = Vec::new();
    reserve(&mut eligible, components.len(), failed)?;
    for (i, c) in components.iter().enumerate() {
        let (w, h) = (c.right - c.left, c.bottom - c.top);
        if (min_height..=max_height).contains(&h) && w <= 12 * h && h <= 12 * w {
            eligible.push(i);
        }
    }
    let mut sorted = Vec::new();
    reserve(&mut sorted, eligible.len(), failed)?;
    for &i in &eligible {
        let c = components[i];
        sorted.push(((c.top + c.bottom) / 2 / max_height, c.left, i));
    }
    sorted.sort_unstable();
    let mut parents = buffer(components.len(), 0usize, failed)?;
    for (index, parent) in parents.iter_mut().enumerate() {
        *parent = index;
    }
    let mut checks = 0usize;
    for &i in &eligible {
        if stopped() {
            return None;
        }
        let a = components[i];
        let ah = a.bottom - a.top;
        let ac = (a.top + a.bottom) as f64 / 2.0;
        let bucket = (a.top + a.bottom) / 2 / max_height;
        let low_x = a.left.saturating_sub(14 * max_height);
        let high_x = a.right.saturating_add(2 * max_height);
        for b in bucket.saturating_sub(1)..=bucket + 1 {
            let lo = sorted.partition_point(|&(row, x, _)| (row, x) < (b, low_x));
            let hi = sorted.partition_point(|&(row, x, _)| (row, x) <= (b, high_x));
            checks = checks.checked_add(hi - lo)?;
            if checks > MAX_NEIGHBOR_CHECKS {
                return None;
            }
            for &(_, _, j) in &sorted[lo..hi] {
                let c = components[j];
                let ch = c.bottom - c.top;
                let h = ah.max(ch);
                let gap = c.left.saturating_sub(a.right).max(a.left.saturating_sub(c.right));
                let cc = (c.top + c.bottom) as f64 / 2.0;
                if i != j && gap <= 2 * h && (ac - cc).abs() <= 0.55 * h as f64 && ah.min(ch) as f64 >= 0.35 * h as f64
                {
                    let ri = root(&mut parents, i);
                    let rj = root(&mut parents, j);
                    parents[ri] = rj;
                }
            }
        }
    }
    let mut sizes = buffer(components.len(), 0usize, failed)?;
    for &i in &eligible {
        let r = root(&mut parents, i);
        sizes[r] += 1;
    }
    let mut selected = 0usize;
    for &i in &eligible {
        let r = root(&mut parents, i);
        if sizes[r] < 3 {
            continue;
        }
        let c = components[i];
        selected = selected.checked_add(c.end - c.start)?;
        if selected as f64 > 0.004 * count as f64 {
            return None;
        }
        for &pixel in &pixels[c.start..c.end] {
            set(&mut bits, pixel);
        }
    }
    (selected > 0 && !stopped()).then_some(bits)
}

/// `Ok(None)` is a deterministic refusal. An error means the optional work
/// could not complete and the baseline result must not be cached.
pub(super) fn mask(gray: &Pix, dpi: u32) -> Result<Option<Vec<u8>>, ()> {
    let (Ok(width), Ok(height)) = (usize::try_from(gray.width()), usize::try_from(gray.height())) else {
        return Ok(None);
    };
    let Some(count) = width.checked_mul(height) else {
        return Ok(None);
    };
    let stopped = crate::core::extractor::cacheability::ocr_stop_requested;
    if width < 2
        || height < 2
        || width.max(height) > MAX_DIMENSION
        || count > MAX_PIXELS
        || !(75..=600).contains(&dpi)
        || stopped()
    {
        return Ok(None);
    }
    let Some(bytes) = gray.grayscale_bytes_cancellable(MAX_PIXELS, &stopped).map_err(|_| ())? else {
        return Ok(None);
    };
    let failed = Cell::new(false);
    let result = coherent_mask(&bytes, width, height, dpi, &stopped, &failed);
    if failed.get() { Err(()) } else { Ok(result) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strokes(width: usize, height: usize) -> Vec<u8> {
        let mut gray = vec![255; width * height];
        for left in [30, 36, 42] {
            for y in 30..38 {
                gray[y * width + left..y * width + left + 3].fill(210);
            }
        }
        gray[0..width / 2].fill(0);
        gray
    }

    #[test]
    fn coherent_strokes_are_selected_without_the_background() {
        let (width, height) = (200, 100);
        let gray = strokes(width, height);
        let mask = coherent_mask(&gray, width, height, 150, &|| false, &Cell::new(false)).expect("coherent strokes");
        assert_eq!(mask.iter().map(|byte| byte.count_ones()).sum::<u32>(), 72);
        for (index, &value) in gray.iter().enumerate() {
            assert_eq!(bit(&mask, index), value == 210);
        }
    }

    #[test]
    fn selection_abstains_when_the_page_cap_or_cancellation_is_reached() {
        let gray = strokes(100, 100);
        assert!(coherent_mask(&gray, 100, 100, 150, &|| false, &Cell::new(false)).is_none());
        let gray = strokes(200, 100);
        assert!(coherent_mask(&gray, 200, 100, 150, &|| true, &Cell::new(false)).is_none());
    }

    #[test]
    fn selection_abstains_without_dark_anchor_text() {
        let (width, height) = (200, 100);
        let mut gray = strokes(width, height);
        gray[..width].fill(255);
        assert!(coherent_mask(&gray, width, height, 150, &|| false, &Cell::new(false)).is_none());
    }

    #[test]
    fn binary_mask_only_adds_ink_to_the_existing_baseline() {
        let mut gray = vec![255; 64];
        gray[0] = 0;
        gray[1] = 0;
        let mut binary = Pix::from_grayscale_bytes(&gray, 8, 8)
            .expect("gray raster")
            .otsu_threshold()
            .expect("binary raster");
        let before = binary.binary_bytes().expect("baseline");
        let mut mask = vec![0; 8];
        set(&mut mask, 10);
        set(&mut mask, 63);
        binary.add_binary_ink_mask(&mask).expect("apply mask");
        let after = binary.binary_bytes().expect("masked raster");
        assert_eq!(before[0], 1);
        for (index, (&old, &new)) in before.iter().zip(&after).enumerate() {
            assert_eq!(new, old | u8::from(index == 10 || index == 63));
        }
    }
}

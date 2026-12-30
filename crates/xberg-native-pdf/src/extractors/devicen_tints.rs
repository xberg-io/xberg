//! What the samples of a `/DeviceN` image paint, and the palette of an `/Indexed` image over a
//! `/Separation` or `/DeviceN` base. (GH#3975)
//!
//! A DeviceN tint transform has one input per ink, so it cannot be tabulated like a Separation's
//! 256 tints. It is prepared once per image (its function streams resolved and decoded, a Type 4
//! program compiled) and evaluated at extraction, when the document is at hand; every conversion
//! to display pixels then only looks colours up.
//!
//! Bounds: an image holding at most [`MAX_EXACT_COLOURS`] distinct tuples maps each exactly. An
//! image holding more, whose tuples are not known at extraction, or that comes after the document
//! spent [`MAX_EXACT_EVALUATIONS`] on exact tuples, maps every pixel through a lattice of at most
//! [`MAX_LATTICE_POINTS`] points with simplex interpolation, so one image never mixes the two. An
//! image therefore costs at most `MAX_EXACT_COLOURS` evaluations and holds as many colours (under
//! 1 MiB). The document memo keeps at most [`MAX_MEMO_COLOURS`] exact colours for each of at most
//! [`MAX_CACHED_SPACES`] colour spaces, and keeps every lattice it evaluates: a colour space's
//! lattice is evaluated and charged once, and lattices cost at most [`MAX_LATTICE_EVALUATIONS`] in
//! all (under 1 MiB of colours). An image in a new space past that budget fails to decode and the
//! document records a warning.

use std::borrow::Cow;
use std::sync::{Arc, Mutex};

use ahash::{AHashMap, AHashSet};

use super::separation_tints::{alternate_is_modeled, with_colour_evaluator};
use crate::cache::MutexExt;
use crate::color::RenderingIntent;
use crate::document::PdfDocument;
use crate::error::{Error, Result};
use crate::object::Object;
use crate::rendering::resolution::color::PreparedTintFunction;

type TintEvaluator<'a> = dyn Fn(&Object, &[f32]) -> Option<[u8; 3]> + 'a;

/// The most inks a tuple key packs, one byte each into a `u64`.
const MAX_INKS: usize = 8;
/// Distinct tuples an image maps exactly; an image with more maps through the lattice.
const MAX_EXACT_COLOURS: usize = 32_768;
/// Points of the lattice an image maps through when it is not mapped exactly.
const MAX_LATTICE_POINTS: usize = 4_096;
/// Exact colours the document keeps for one colour space.
const MAX_MEMO_COLOURS: usize = MAX_EXACT_COLOURS;
/// Colour spaces the document keeps evaluated colours for before it starts over.
const MAX_CACHED_SPACES: usize = 8;
/// Evaluations one document may spend on exact tuples and palettes before images map through
/// their space's lattice.
const MAX_EXACT_EVALUATIONS: usize = 1 << 18;
/// Evaluations one document may spend on lattices, 64 full lattices, before images keep their
/// samples' reading.
const MAX_LATTICE_EVALUATIONS: usize = 1 << 18;
/// Entries an 8-bit index can select.
const MAX_PALETTE_ENTRIES: usize = 256;

type Colours = AHashMap<u64, [u8; 3]>;

/// The exact colours evaluated in one colour space and rendering intent.
#[derive(Debug, Default)]
struct SpaceMemo {
    exact: Colours,
}

/// A colour space's lattice colours, or `None` where the alternate space gives no colour for a
/// point.
type Lattice = Option<Arc<Vec<[u8; 3]>>>;

/// Evaluated colours keyed by the colour space and rendering intent they were evaluated in, and the
/// evaluations the document has spent.
#[derive(Debug, Default)]
pub(crate) struct DeviceNColourCache {
    spaces: AHashMap<String, Arc<Mutex<SpaceMemo>>>,
    /// Never cleared, so each colour space's lattice is charged once.
    lattices: AHashMap<String, Lattice>,
    exact_evaluations: usize,
    lattice_evaluations: usize,
}

/// Add `count` to `spent`, or refuse it past `cap`.
fn charge(spent: &mut usize, count: usize, cap: usize) -> bool {
    match spent.checked_add(count) {
        Some(total) if total <= cap => {
            *spent = total;
            true
        }
        _ => false,
    }
}

impl DeviceNColourCache {
    fn memo(&mut self, key: String) -> Arc<Mutex<SpaceMemo>> {
        if !self.spaces.contains_key(&key) && self.spaces.len() >= MAX_CACHED_SPACES {
            self.spaces.clear();
        }
        self.spaces.entry(key).or_default().clone()
    }

    /// Spend the document's exact evaluation budget down to `remaining`.
    #[cfg(test)]
    pub(crate) fn leave_evaluations(&mut self, remaining: usize) {
        self.exact_evaluations = MAX_EXACT_EVALUATIONS.saturating_sub(remaining);
    }

    /// Spend the document's lattice evaluation budget down to `remaining`.
    #[cfg(test)]
    pub(crate) fn leave_lattice_evaluations(&mut self, remaining: usize) {
        self.lattice_evaluations = MAX_LATTICE_EVALUATIONS.saturating_sub(remaining);
    }
}

/// Why an image's colours were not evaluated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The image's samples are not tints its tint transform paints: more inks than a key packs, a
    /// transform that does not prepare, or the process inks through an identity transform.
    NotTinted,
    /// The stored samples do not fill the image.
    ShortSamples,
    /// A DCT frame's size or component count disagrees with the image dictionary.
    FrameMismatch,
    /// The document's budget for these evaluations is spent.
    Budget,
    /// The alternate space gives no colour for a tuple.
    Undefined,
}

impl Refusal {
    fn cause(self) -> &'static str {
        match self {
            Self::NotTinted => "its samples are not tints",
            Self::ShortSamples => "its samples do not fill the image",
            Self::FrameMismatch => "its JPEG frame disagrees with the image dictionary",
            Self::Budget => "the document spent its tint-transform budget",
            Self::Undefined => "its alternate colour space gives no colour for a tuple",
        }
    }
}

/// Record that an image which paints through its tint transform was not mapped through it, naming
/// the page being extracted or rendered and the cause.
pub(crate) fn warn_unmapped(doc: &PdfDocument, refusal: Refusal) {
    use crate::extractors::warnings::{Warning, WarningCategory, current_page};
    let page = current_page();
    let message = format!(
        "Tinted image{} was not mapped through its tint transform: {}",
        page.map(|page| format!(" on page {}", page + 1)).unwrap_or_default(),
        refusal.cause()
    );
    tracing::debug!("{message}");
    doc.push_structured_warning(Warning {
        category: if refusal == Refusal::Budget {
            WarningCategory::TintTransformBudget
        } else {
            WarningCategory::TintTransformUnapplied
        },
        page,
        message,
        spec_section: Some("8.6.6.5"),
    });
}

/// A `/Separation` or `/DeviceN` tint transform prepared for repeated evaluation.
struct TintTransform {
    alternate: Object,
    function: PreparedTintFunction,
}

impl TintTransform {
    /// `None` for `/Separation /None`, which paints nothing, for an alternate the colour resolver
    /// does not model and for a function that does not prepare.
    fn prepare(doc: &PdfDocument, space: &Object) -> Option<Self> {
        let array = space.as_array()?;
        match array.first().and_then(Object::as_name)? {
            "Separation" if array.get(1).and_then(Object::as_name) == Some("None") => return None,
            "Separation" | "DeviceN" => {}
            _ => return None,
        }
        if !alternate_is_modeled(doc, space) {
            return None;
        }
        Some(Self {
            alternate: doc.resolve_object(array.get(2)?).ok()?,
            function: PreparedTintFunction::prepare(doc, array.get(3)?)?,
        })
    }

    fn alternate_values(&self, tints: &[u8]) -> Option<Vec<f32>> {
        let inputs: Vec<f32> = tints.iter().map(|&tint| f32::from(tint) / 255.0).collect();
        self.function.evaluate(&inputs)
    }

    /// The sRGB colour `tints` paints. Where the function gives no value, as for a sample table of
    /// a depth or `/Encode` it does not support, the colour resolver's `1 - tint` gray of the first
    /// ink, so an image and a fill of the same colour agree.
    fn colour(&self, evaluate: &TintEvaluator<'_>, tints: &[u8]) -> Option<[u8; 3]> {
        match self.alternate_values(tints) {
            Some(values) => evaluate(&self.alternate, &values),
            None => Some([u8::MAX - tints.first().copied().unwrap_or(0); 3]),
        }
    }

    /// Whether `space` names the four process inks in order over DeviceCMYK and the transform
    /// passes them through unchanged, judged on the corners and an interior point of the tint cube.
    fn is_process_identity(&self, doc: &PdfDocument, space: &Object, inks: usize) -> bool {
        let names = space
            .as_array()
            .and_then(|array| array.get(1))
            .and_then(|names| doc.resolve_object(names).ok());
        let names: Option<Vec<&str>> = names
            .as_ref()
            .and_then(Object::as_array)
            .map(|names| names.iter().filter_map(Object::as_name).collect());
        if inks != 4
            || names.as_deref() != Some(&["Cyan", "Magenta", "Yellow", "Black"][..])
            || !matches!(self.alternate.as_name(), Some("DeviceCMYK" | "CMYK"))
        {
            return false;
        }
        (0..16u8)
            .map(|corner| std::array::from_fn::<u8, 4, _>(|ink| if (corner >> ink) & 1 == 1 { 255 } else { 0 }))
            .chain([[64, 128, 192, 32]])
            .all(|tuple| {
                self.alternate_values(&tuple).is_some_and(|values| {
                    values.len() == 4
                        && values
                            .iter()
                            .zip(tuple)
                            .all(|(&value, tint)| (value - f32::from(tint) / 255.0).abs() < 1e-4)
                })
            })
    }
}

/// How an image's tuples of tints become colours.
#[derive(Debug, Clone, PartialEq)]
enum Mapping {
    /// Every tuple the image holds, keyed by [`pack`].
    Exact(Colours),
    /// `levels` evenly spaced tints per ink, the first ink varying fastest.
    Lattice { levels: usize, points: Arc<Vec<[u8; 3]>> },
}

/// The sRGB colour each tuple of tints in one `/DeviceN` image paints (ISO 32000-1 §8.6.6.5), and
/// how its stored samples become those tuples: their bit depth and the `/Decode` ranges still owed.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DeviceNTints {
    inks: usize,
    bits_per_component: u8,
    decode: Option<Vec<(f32, f32)>>,
    mapping: Mapping,
    neutral: bool,
}

/// The stored samples of a `/DeviceN` image, before the tint transform.
pub(crate) struct DeviceNSamples<'a> {
    pub width: u32,
    pub height: u32,
    pub inks: usize,
    pub bits_per_component: u8,
    pub decode: Option<Vec<(f32, f32)>>,
    /// `None` when the samples are not at hand, as for a DCT stream not yet decoded.
    pub data: Option<&'a [u8]>,
}

impl DeviceNSamples<'_> {
    /// One 8-bit tint per ink per pixel of `data` with `/Decode` applied, or `None` when the
    /// samples do not fill the image.
    fn tuples<'d>(&self, data: &'d [u8]) -> Option<Cow<'d, [u8]>> {
        let len = (self.width as usize)
            .checked_mul(self.height as usize)?
            .checked_mul(self.inks)?;
        if self.bits_per_component == 8 && self.decode.is_none() {
            return data.get(..len).map(Cow::Borrowed);
        }
        let mut tuples = super::images::samples_to_decoded_bytes(
            data,
            self.width,
            self.height,
            self.inks,
            self.bits_per_component,
            self.decode.as_deref(),
        )?;
        if tuples.len() < len {
            return None;
        }
        tuples.truncate(len);
        Some(Cow::Owned(tuples))
    }
}

/// The colours of the image `samples` in `space`, a `[/DeviceN names alternate tintTransform]`
/// array. `None` keeps the samples' existing reading: for more than [`MAX_INKS`] inks, a transform
/// [`TintTransform::prepare`] refuses or that paints nothing for a tuple, the process inks over
/// DeviceCMYK through an identity transform, which DeviceCMYK conversion already paints, and a
/// document past its evaluation budget.
pub(crate) fn devicen_tints(
    doc: &PdfDocument,
    space: &Object,
    samples: &DeviceNSamples<'_>,
    intent: RenderingIntent,
) -> std::result::Result<Arc<DeviceNTints>, Refusal> {
    let inks = samples.inks;
    if !(1..=MAX_INKS).contains(&inks) {
        return Err(Refusal::NotTinted);
    }
    let transform = TintTransform::prepare(doc, space).ok_or(Refusal::NotTinted)?;
    if transform.is_process_identity(doc, space, inks) {
        return Err(Refusal::NotTinted);
    }
    let exact = match samples.data {
        Some(data) => distinct_tuples(&samples.tuples(data).ok_or(Refusal::ShortSamples)?, inks),
        None => None,
    };
    let memo_key = format!("{space:?}|{intent:?}");
    let memo = doc.devicen_colour_cache.lock_or_recover().memo(memo_key.clone());
    let exact_colours = match exact {
        Some(keys) => match exact_colours(doc, &transform, &memo, (&keys, inks), intent) {
            Ok(colours) => Some(colours),
            Err(Refusal::Budget) => None,
            Err(refusal) => return Err(refusal),
        },
        None => None,
    };
    let (mapping, neutral) = match exact_colours {
        Some(colours) => {
            let neutral = colours.values().all(|&[r, g, b]| r == g && g == b);
            (Mapping::Exact(colours), neutral)
        }
        None => {
            let points = lattice_points(doc, &transform, memo_key, inks, intent)?;
            let neutral = points.iter().all(|&[r, g, b]| r == g && g == b);
            let levels = lattice_levels(inks);
            (Mapping::Lattice { levels, points }, neutral)
        }
    };
    Ok(Arc::new(DeviceNTints {
        inks,
        bits_per_component: samples.bits_per_component,
        decode: samples.decode.clone(),
        mapping,
        neutral,
    }))
}

/// The distinct tuples of `tuples`, or `None` past [`MAX_EXACT_COLOURS`].
fn distinct_tuples(tuples: &[u8], inks: usize) -> Option<Vec<u64>> {
    let mut distinct = AHashSet::new();
    let mut last = None;
    for tuple in tuples.chunks_exact(inks) {
        let key = pack(tuple);
        if last != Some(key) && distinct.insert(key) && distinct.len() > MAX_EXACT_COLOURS {
            return None;
        }
        last = Some(key);
    }
    Some(distinct.into_iter().collect())
}

/// The colours of the `inks`-tint tuples `keys` through `transform`, taken from `memo` where it
/// holds them and charged to the document's exact budget where it does not. The memo is locked
/// only to read and to insert.
fn exact_colours(
    doc: &PdfDocument,
    transform: &TintTransform,
    memo: &Mutex<SpaceMemo>,
    (keys, inks): (&[u64], usize),
    intent: RenderingIntent,
) -> std::result::Result<Colours, Refusal> {
    let mut colours = Colours::with_capacity(keys.len());
    let mut missing = Vec::new();
    {
        let memo = memo.lock_or_recover();
        for &key in keys {
            match memo.exact.get(&key) {
                Some(&colour) => {
                    colours.insert(key, colour);
                }
                None => missing.push(key),
            }
        }
    }
    let mut cache = doc.devicen_colour_cache.lock_or_recover();
    if !charge(&mut cache.exact_evaluations, missing.len(), MAX_EXACT_EVALUATIONS) {
        return Err(Refusal::Budget);
    }
    drop(cache);
    let evaluated = with_colour_evaluator(doc, intent, |evaluate| {
        missing
            .iter()
            .map(|&key| Some((key, transform.colour(evaluate, &unpack(key, inks))?)))
            .collect::<Option<Vec<_>>>()
    })
    .ok_or(Refusal::Undefined)?;
    let mut memo = memo.lock_or_recover();
    for (key, colour) in evaluated {
        if memo.exact.len() < MAX_MEMO_COLOURS {
            memo.exact.insert(key, colour);
        }
        colours.insert(key, colour);
    }
    Ok(colours)
}

/// The colours of the lattice points of `inks` inks through `transform` in the colour space and
/// intent `memo_key` names, evaluated and charged to the document's lattice budget once per key.
/// Refused past that budget and where the alternate space gives no colour for a point.
fn lattice_points(
    doc: &PdfDocument,
    transform: &TintTransform,
    memo_key: String,
    inks: usize,
    intent: RenderingIntent,
) -> std::result::Result<Arc<Vec<[u8; 3]>>, Refusal> {
    let keys = lattice_keys(inks);
    let mut cache = doc.devicen_colour_cache.lock_or_recover();
    if let Some(lattice) = cache.lattices.get(&memo_key) {
        return lattice.clone().ok_or(Refusal::Undefined);
    }
    if !charge(&mut cache.lattice_evaluations, keys.len(), MAX_LATTICE_EVALUATIONS) {
        return Err(Refusal::Budget);
    }
    drop(cache);
    let points = with_colour_evaluator(doc, intent, |evaluate| {
        keys.iter()
            .map(|&key| transform.colour(evaluate, &unpack(key, inks)))
            .collect::<Option<Vec<_>>>()
    })
    .map(Arc::new);
    doc.devicen_colour_cache
        .lock_or_recover()
        .lattices
        .insert(memo_key, points.clone());
    points.ok_or(Refusal::Undefined)
}

/// A tuple of at most [`MAX_INKS`] tints as one key.
fn pack(tuple: &[u8]) -> u64 {
    tuple.iter().fold(0, |key, &tint| (key << 8) | u64::from(tint))
}

/// The `inks` tints [`pack`] folded into `key`.
fn unpack(key: u64, inks: usize) -> Vec<u8> {
    (0..inks).rev().map(|ink| (key >> (8 * ink)) as u8).collect()
}

/// Tints per ink of the lattice: the most whose `inks`-th power fits [`MAX_LATTICE_POINTS`].
fn lattice_levels(inks: usize) -> usize {
    let inks = u32::try_from(inks).unwrap_or(u32::MAX);
    (2..=256usize)
        .rev()
        .find(|levels| {
            levels
                .checked_pow(inks)
                .is_some_and(|points| points <= MAX_LATTICE_POINTS)
        })
        .unwrap_or(2)
}

/// The tint of lattice level `level` of `levels`.
fn lattice_tint(level: usize, levels: usize) -> u8 {
    u8::try_from((level * 255 + (levels - 1) / 2) / (levels - 1)).unwrap_or(u8::MAX)
}

/// The packed tuples of the lattice points, in the order [`Mapping::Lattice`] stores them.
fn lattice_keys(inks: usize) -> Vec<u64> {
    let levels = lattice_levels(inks);
    let count = (0..inks).fold(1usize, |count, _| count * levels);
    (0..count)
        .map(|index| {
            let mut rest = index;
            let tuple: Vec<u8> = (0..inks)
                .map(|_| {
                    let level = rest % levels;
                    rest /= levels;
                    lattice_tint(level, levels)
                })
                .collect();
            pack(&tuple)
        })
        .collect()
}

impl Mapping {
    fn colour(&self, tuple: &[u8]) -> Option<[u8; 3]> {
        match self {
            Self::Exact(colours) => colours.get(&pack(tuple)).copied(),
            Self::Lattice { levels, points } => Some(interpolate(*levels, points, tuple)),
        }
    }
}

/// The colour at `tuple` blended from the `inks + 1` corners of the simplex of its lattice cell
/// that holds it: the cell's corners walked in the order of the tuple's fractions, largest first.
fn interpolate(levels: usize, points: &[[u8; 3]], tuple: &[u8]) -> [u8; 3] {
    let scale = levels - 1;
    let mut index = 0usize;
    let mut steps = [(0f32, 0usize); MAX_INKS];
    let mut stride = 1usize;
    for (step, &tint) in steps.iter_mut().zip(tuple) {
        let position = usize::from(tint) * scale;
        let (cell, rest) = match (position / 255, position % 255) {
            (cell, 0) if cell == scale => (cell - 1, 255),
            pair => pair,
        };
        index += cell * stride;
        *step = (rest as f32 / 255.0, stride);
        stride *= levels;
    }
    let steps = &mut steps[..tuple.len()];
    steps.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    let mut sum = [0f32; 3];
    let mut add = |weight: f32, index: usize| {
        for (total, &channel) in sum.iter_mut().zip(&points[index]) {
            *total += weight * f32::from(channel);
        }
    };
    let mut previous = 1.0;
    for &(fraction, stride) in steps.iter() {
        add(previous - fraction, index);
        index += stride;
        previous = fraction;
    }
    add(previous, index);
    sum.map(|total| total.round().clamp(0.0, 255.0) as u8)
}

impl DeviceNTints {
    /// The inks of each stored tuple.
    pub(crate) fn inks(&self) -> usize {
        self.inks
    }

    /// The colours this image keeps: its exact tuples or its lattice points.
    #[cfg(test)]
    pub(crate) fn colour_count(&self) -> usize {
        match &self.mapping {
            Mapping::Exact(colours) => colours.len(),
            Mapping::Lattice { points, .. } => points.len(),
        }
    }

    /// Whether the image maps through the lattice rather than tuple by tuple.
    #[cfg(test)]
    pub(crate) fn is_lattice(&self) -> bool {
        matches!(self.mapping, Mapping::Lattice { .. })
    }

    /// The most colours an image keeps.
    #[cfg(test)]
    pub(crate) const MAX_COLOURS: usize = MAX_EXACT_COLOURS;

    /// Map an image's stored samples to the colours they paint: gray when every colour is neutral.
    pub(crate) fn map_samples(&self, width: u32, height: u32, data: &[u8]) -> Result<image::DynamicImage> {
        let samples = DeviceNSamples {
            width,
            height,
            inks: self.inks,
            bits_per_component: self.bits_per_component,
            decode: self.decode.clone(),
            data: None,
        };
        let tuples = samples
            .tuples(data)
            .ok_or_else(|| Error::Decode("DeviceN image samples do not fill the image".to_string()))?;
        let mut out = Vec::with_capacity(tuples.len() / self.inks * if self.neutral { 1 } else { 3 });
        let mut last: Option<(&[u8], [u8; 3])> = None;
        for tuple in tuples.chunks_exact(self.inks) {
            let colour = match last {
                Some((previous, colour)) if previous == tuple => colour,
                _ => self.mapping.colour(tuple).ok_or_else(|| {
                    Error::Decode("DeviceN image holds a tint tuple it was not mapped for".to_string())
                })?,
            };
            last = Some((tuple, colour));
            if self.neutral {
                out.push(colour[0]);
            } else {
                out.extend_from_slice(&colour);
            }
        }
        let invalid = || Error::Decode("Invalid image dimensions".to_string());
        if self.neutral {
            image::GrayImage::from_raw(width, height, out)
                .ok_or_else(invalid)
                .map(image::DynamicImage::ImageLuma8)
        } else {
            image::RgbImage::from_raw(width, height, out)
                .ok_or_else(invalid)
                .map(image::DynamicImage::ImageRgb8)
        }
    }
}

/// Whether an image in `space` displays through a tint transform: a `/Separation` space the
/// colour resolver models, other than `/None`, and a `/DeviceN` space [`devicen_tints`] would map,
/// whatever its samples.
pub(crate) fn space_paints_through_tints(doc: &PdfDocument, space: &Object) -> bool {
    let array = space.as_array();
    match array.and_then(|array| array.first()).and_then(Object::as_name) {
        Some("Separation") => {
            array.and_then(|array| array.get(1)).and_then(Object::as_name) != Some("None")
                && alternate_is_modeled(doc, space)
        }
        Some("DeviceN") => super::images::devicen_ink_count(space).is_some_and(|inks| {
            (1..=MAX_INKS).contains(&inks)
                && TintTransform::prepare(doc, space)
                    .is_some_and(|transform| !transform.is_process_identity(doc, space, inks))
        }),
        _ => false,
    }
}

/// The sRGB palette an `/Indexed` image over `base`, a `/Separation` or `/DeviceN` space, paints:
/// each of the first 256 entries of `components` tints in `palette` mapped through the base's tint
/// transform. `None` for any other base, where [`TintTransform::prepare`] refuses the base, where
/// the alternate space gives no colour for an entry, and past both of the document's evaluation
/// budgets, which records a warning.
pub(crate) fn tinted_palette(
    doc: &PdfDocument,
    base: &Object,
    palette: &[u8],
    components: usize,
    intent: RenderingIntent,
) -> Option<Vec<u8>> {
    if components == 0 {
        return None;
    }
    let transform = TintTransform::prepare(doc, base)?;
    let entries: Vec<&[u8]> = palette.chunks_exact(components).take(MAX_PALETTE_ENTRIES).collect();
    let mut cache = doc.devicen_colour_cache.lock_or_recover();
    let charged = charge(&mut cache.exact_evaluations, entries.len(), MAX_EXACT_EVALUATIONS)
        || charge(&mut cache.lattice_evaluations, entries.len(), MAX_LATTICE_EVALUATIONS);
    drop(cache);
    if !charged {
        warn_unmapped(doc, Refusal::Budget);
        return None;
    }
    with_colour_evaluator(doc, intent, |evaluate| {
        let mut rgb = Vec::with_capacity(entries.len() * 3);
        for entry in entries {
            rgb.extend_from_slice(&transform.colour(evaluate, entry)?);
        }
        Some(rgb)
    })
}

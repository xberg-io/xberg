use std::borrow::Cow;

use imageproc::geometric_transformations::Projection;
use tracing;

use crate::{
    angle_net::AngleNet,
    base_net::BaseNet,
    crnn_net::{CrnnNet, MAX_RECOGNITION_WIDTH},
    db_net::DbNet,
    ocr_error::OcrError,
    ocr_result::{
        Angle, DetailedOcrResult, DetailedTextBlock, DetailedTextLine, Point, RecognizedWord, TextBlock, TextBox,
        WordBlock,
    },
    ocr_utils::OcrUtils,
    scale_param::ScaleParam,
};

#[cfg(not(target_arch = "wasm32"))]
fn proof6090_trace_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| matches!(std::env::var("XBERG_PROOF_6090_ATTEMPT_TRACE").as_deref(), Ok("1")))
}

#[cfg(target_arch = "wasm32")]
fn proof6090_trace_enabled() -> bool {
    false
}

#[cfg(not(target_arch = "wasm32"))]
fn proof6090_attempt_span_id() -> Option<u64> {
    let span = tracing::Span::current();
    span.metadata()
        .is_some_and(|metadata| metadata.name() == "proof6090_attempt")
        .then(|| span.id().map(|id| id.into_u64()))
        .flatten()
}

#[cfg(target_arch = "wasm32")]
fn proof6090_attempt_span_id() -> Option<u64> {
    None
}

const VISUAL_LINE_Y_TOLERANCE_PX: u32 = 10;

#[derive(Debug, Clone, Copy)]
struct CropProjectionMetadata {
    crop_to_source: Projection,
    crop_width: f32,
    crop_height: f32,
    vertical_rotation_applied: bool,
}

impl CropProjectionMetadata {
    fn new(box_points: &[Point], cropped_dimensions: (u32, u32)) -> Option<Self> {
        let points = box_points.get(..4)?;
        let edge_length = |first: Point, second: Point| {
            let dx = first.x as f32 - second.x as f32;
            let dy = first.y as f32 - second.y as f32;
            (dx * dx + dy * dy).sqrt()
        };
        let crop_width = edge_length(points[0], points[1]).max(edge_length(points[2], points[3])) as u32;
        let crop_height = edge_length(points[0], points[3]).max(edge_length(points[1], points[2])) as u32;
        if crop_width == 0 || crop_height == 0 {
            return None;
        }

        let vertical_rotation_applied = if cropped_dimensions == (crop_width, crop_height) {
            false
        } else if cropped_dimensions == (crop_height, crop_width) {
            true
        } else {
            return None;
        };
        let source_points = [
            (points[0].x as f32, points[0].y as f32),
            (points[1].x as f32, points[1].y as f32),
            (points[2].x as f32, points[2].y as f32),
            (points[3].x as f32, points[3].y as f32),
        ];
        let crop_points = [
            (0.0, 0.0),
            (crop_width as f32, 0.0),
            (crop_width as f32, crop_height as f32),
            (0.0, crop_height as f32),
        ];
        let crop_to_source = Projection::from_control_points(source_points, crop_points)?.invert();

        Some(Self {
            crop_to_source,
            crop_width: crop_width as f32,
            crop_height: crop_height as f32,
            vertical_rotation_applied,
        })
    }

    fn recognition_width(self) -> f32 {
        if self.vertical_rotation_applied {
            self.crop_height
        } else {
            self.crop_width
        }
    }
}

/// Page padding and pre-padding pixel dimensions, bundled so word-geometry projection
/// functions stay under the workspace parameter-count limit. ~keep
#[derive(Debug, Clone, Copy)]
struct PageGeometry {
    padding: u32,
    dimensions: (u32, u32),
}

/// Options for one [`PaddleOcrEngine::detect_detailed`] pass.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct DetectOptions {
    /// White border added on every side before detection.
    pub padding: u32,
    /// Longest side the page is scaled down to before padding; `0` keeps the source size.
    pub max_side_len: u32,
    /// Minimum mean score of a detected region.
    pub box_score_thresh: f32,
    /// Binarization threshold of the detection probability map.
    pub box_thresh: f32,
    /// How far a detected region is expanded.
    pub un_clip_ratio: f32,
    /// Whether to run the textline-orientation classifier.
    pub do_angle: bool,
    /// Whether to apply the most common orientation to every region.
    pub most_angle: bool,
    /// Crops per recognition batch.
    pub rec_batch_size: u32,
}

impl DetectOptions {
    /// Options with orientation classification off and a recognition batch size of 6.
    pub fn new(padding: u32, max_side_len: u32, box_score_thresh: f32, box_thresh: f32, un_clip_ratio: f32) -> Self {
        Self {
            padding,
            max_side_len,
            box_score_thresh,
            box_thresh,
            un_clip_ratio,
            do_angle: false,
            most_angle: false,
            rec_batch_size: 6,
        }
    }
}

#[derive(Debug)]
pub struct PaddleOcrEngine {
    db_net: DbNet,
    angle_net: AngleNet,
    crnn_net: CrnnNet,
}

impl Default for PaddleOcrEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl PaddleOcrEngine {
    pub fn new() -> Self {
        Self {
            db_net: DbNet::new(),
            angle_net: AngleNet::new(),
            crnn_net: CrnnNet::new(),
        }
    }

    /// Recognize a source crop with the loaded recognizer and no detector or angle classifier.
    #[doc(hidden)]
    pub fn recognize_source_crop(&self, image: &image::RgbImage) -> Result<String, OcrError> {
        const HEIGHT: u32 = 48;
        if image.width() == 0 || image.height() == 0 {
            return Ok(String::new());
        }
        let width = (image.width().saturating_mul(HEIGHT) / image.height()).clamp(1, MAX_RECOGNITION_WIDTH);
        let resized = image::imageops::resize(image, width, HEIGHT, image::imageops::FilterType::Triangle);
        self.crnn_net
            .get_text_lines(&[resized], 1)
            .map(|mut lines| lines.pop().map_or_else(String::new, |line| line.text))
    }

    /// Load all three models on the default backend, reading the CTC dictionary from the
    /// recognition model's metadata.
    ///
    /// The other loaders take a dictionary file, so a model that only embeds its dictionary
    /// needs this one.
    pub fn init_models(
        &mut self,
        det_path: &str,
        cls_path: &str,
        rec_path: &str,
        num_thread: usize,
    ) -> Result<(), OcrError> {
        self.db_net.init_model(det_path, num_thread)?;
        self.angle_net.init_model(cls_path, num_thread)?;
        self.crnn_net.init_model(rec_path, num_thread)?;
        Ok(())
    }

    /// Initialize all three models on an explicitly chosen inference backend.
    ///
    /// [`crate::inference::default_backend`] resolves at compile time and prefers `ort`
    /// whenever the `ort` feature is on. A build that compiles both engines — the native
    /// cross-engine parity configuration — therefore cannot reach `tract` through the default
    /// backend; it would silently construct an `ort` engine. Callers that mean a specific
    /// engine must say so here.
    ///
    /// Detection needs no shape configuration on either engine: `DbNet` builds whatever plan
    /// the chosen backend needs for the extent each page resizes to (see
    /// [`DbNet::get_text_boxes`]).
    pub fn init_models_with_dict_on(
        &mut self,
        backend: crate::inference::Backend,
        det_path: &str,
        cls_path: &str,
        rec_path: &str,
        dict_path: &str,
        num_thread: usize,
    ) -> Result<(), OcrError> {
        self.init_models_with_optional_classifier_on(backend, det_path, Some(cls_path), rec_path, dict_path, num_thread)
    }

    const DEFAULT_CLS_THRESH: f32 = 0.9;

    /// Detect and recognize the text on a page, retaining word-level recognition geometry.
    ///
    /// Convert the result into [`crate::ocr_result::OcrResult`] when word geometry is not needed.
    ///
    /// `should_stop` is asked before detection and before each classifier and recognition batch;
    /// once it returns `true` the read ends with [`OcrError::Cancelled`]. A page with more than
    /// 1000 regions keeps the highest-scoring ones and counts the rest in
    /// [`DetailedOcrResult::omitted_regions`].
    pub fn detect_detailed(
        &self,
        img_src: &image::RgbImage,
        options: &DetectOptions,
        should_stop: &dyn Fn() -> bool,
    ) -> Result<DetailedOcrResult, OcrError> {
        if should_stop() {
            return Err(OcrError::Cancelled);
        }
        let max_side_len = options.max_side_len;
        tracing::debug!(
            width = img_src.width(),
            height = img_src.height(),
            padding = options.padding,
            max_side_len = max_side_len,
            do_angle = options.do_angle,
            "PaddleOCR: starting detection"
        );

        let origin_max_side = img_src.width().max(img_src.height());
        let mut resize;
        if max_side_len == 0 || max_side_len > origin_max_side {
            resize = origin_max_side;
        } else {
            resize = max_side_len;
        }
        resize += 2 * options.padding;

        let padding_src = OcrUtils::make_padding(img_src, options.padding)?;

        let scale = ScaleParam::get_scale_param(&padding_src, resize);
        if proof6090_trace_enabled() {
            let attempt_span_id = proof6090_attempt_span_id();
            tracing::info!(
                target: "xberg::proof6090",
                event = "paddle_detector_geometry",
                attempt_span_id = ?attempt_span_id,
                route = if attempt_span_id.is_some() { "pipeline" } else { "direct_or_non_pipeline" },
                source_width = img_src.width(),
                source_height = img_src.height(),
                resize_width = scale.dst_width,
                resize_height = scale.dst_height,
                padding = options.padding,
                max_side_len,
                "Proof 6090 Paddle detector geometry"
            );
        } else {
            tracing::debug!(
                resize_width = scale.dst_width,
                resize_height = scale.dst_height,
                "PaddleOCR: image resized"
            );
        }

        self.detect_once_detailed(&padding_src, &scale, options, should_stop)
    }

    /// Sort text boxes in reading order: top-to-bottom, left-to-right.
    ///
    /// Matches PaddleOCR's stable primary ordering and visual-line correction. ~keep
    fn sort_text_boxes(text_boxes: &mut [TextBox]) {
        text_boxes.sort_by(|a, b| {
            let ay = a.points.first().map_or(0, |p| p.y);
            let ax = a.points.first().map_or(0, |p| p.x);
            let by = b.points.first().map_or(0, |p| p.y);
            let bx = b.points.first().map_or(0, |p| p.x);
            (ay, ax).cmp(&(by, bx))
        });

        for current in 1..text_boxes.len() {
            let mut index = current;
            while index > 0 {
                let previous_point = text_boxes[index - 1].points.first();
                let current_point = text_boxes[index].points.first();
                let should_swap = previous_point.zip(current_point).is_some_and(|(previous, current)| {
                    previous.y.abs_diff(current.y) < VISUAL_LINE_Y_TOLERANCE_PX && current.x < previous.x
                });
                if !should_swap {
                    break;
                }
                text_boxes.swap(index - 1, index);
                index -= 1;
            }
        }
    }

    /// Run DB-net detection and sort the boxes into reading order, also returning how many
    /// regions the per-page limit dropped. ~keep
    fn detect_regions(
        &self,
        img_src: &image::RgbImage,
        scale: &ScaleParam,
        box_score_thresh: f32,
        box_thresh: f32,
        un_clip_ratio: f32,
    ) -> Result<(Vec<TextBox>, usize), OcrError> {
        tracing::debug!("PaddleOCR: running DB-net text detection");
        let (mut text_boxes, omitted) =
            self.db_net
                .get_limited_text_boxes(img_src, scale, box_score_thresh, box_thresh, un_clip_ratio)?;

        tracing::debug!(
            num_boxes = text_boxes.len(),
            omitted_boxes = omitted,
            min_score = text_boxes.iter().map(|b| b.score).fold(f32::INFINITY, f32::min),
            max_score = text_boxes.iter().map(|b| b.score).fold(f32::NEG_INFINITY, f32::max),
            "PaddleOCR: detection complete"
        );

        Self::sort_text_boxes(&mut text_boxes);

        Ok((text_boxes, omitted))
    }

    fn classify_regions(
        &self,
        count: usize,
        crop: &dyn Fn(usize) -> image::RgbImage,
        do_angle: bool,
        most_angle: bool,
        should_stop: &dyn Fn() -> bool,
    ) -> Result<Vec<Angle>, OcrError> {
        if do_angle {
            tracing::debug!(num_regions = count, "PaddleOCR: running angle classifier");
        }

        let angles = self.angle_net.get_angles_with(
            count,
            &|index| Cow::Owned(crop(index)),
            do_angle,
            most_angle,
            Self::DEFAULT_CLS_THRESH,
            should_stop,
        )?;

        if do_angle {
            let rotated_count = angles.iter().filter(|a| a.index != 0).count();
            tracing::debug!(
                rotated_regions = rotated_count,
                "PaddleOCR: angle classification complete"
            );
        }

        Ok(angles)
    }

    fn log_recognition(text_lines: &[DetailedTextLine]) {
        if text_lines.is_empty() {
            tracing::warn!("PaddleOCR: no text recognized");
        } else {
            let avg_score = text_lines.iter().map(|l| l.line.text_score).sum::<f32>() / text_lines.len() as f32;
            let empty_count = text_lines.iter().filter(|l| l.line.text.trim().is_empty()).count();
            tracing::debug!(
                num_lines = text_lines.len(),
                avg_score = avg_score,
                empty_lines = empty_count,
                "PaddleOCR: recognition complete"
            );
        }
    }

    fn detect_once_detailed(
        &self,
        img_src: &image::RgbImage,
        scale: &ScaleParam,
        options: &DetectOptions,
        should_stop: &dyn Fn() -> bool,
    ) -> Result<DetailedOcrResult, OcrError> {
        let DetectOptions {
            padding,
            box_score_thresh,
            box_thresh,
            un_clip_ratio,
            do_angle,
            most_angle,
            rec_batch_size,
            ..
        } = *options;

        let (text_boxes, omitted_regions) =
            self.detect_regions(img_src, scale, box_score_thresh, box_thresh, un_clip_ratio)?;

        // Crops are cut per batch and dropped with it, so a page never holds all of them at once.
        let crop = |index: usize| OcrUtils::get_rotate_crop_image(img_src, &text_boxes[index].points);
        let angles = self.classify_regions(text_boxes.len(), &crop, do_angle, most_angle, should_stop)?;

        let crop_sizes = text_boxes
            .iter()
            .map(|text_box| OcrUtils::crop_dimensions(img_src, &text_box.points))
            .collect::<Vec<_>>();

        tracing::debug!(
            num_regions = text_boxes.len(),
            "PaddleOCR: running CRNN text recognition"
        );
        let text_lines = self.crnn_net.get_detailed_text_lines_batched(
            &crop_sizes,
            &|index| {
                let mut part_image = crop(index);
                if angles[index].index == 1 {
                    OcrUtils::mat_rotate_clock_wise_180(&mut part_image);
                }
                Cow::Owned(part_image)
            },
            rec_batch_size,
            should_stop,
        )?;

        let crop_projections = text_boxes
            .iter()
            .zip(&crop_sizes)
            .map(|(text_box, &size)| CropProjectionMetadata::new(&text_box.points, size))
            .collect::<Vec<_>>();

        Self::log_recognition(&text_lines);

        let text_blocks = Self::build_text_blocks(
            &text_boxes,
            &angles,
            text_lines,
            &crop_projections,
            PageGeometry {
                padding,
                dimensions: img_src.dimensions(),
            },
        );

        Ok(DetailedOcrResult {
            text_blocks,
            omitted_regions,
        })
    }

    /// Assemble the final [`DetailedTextBlock`]s from one detection pass's per-region outputs;
    /// `text_boxes`, `angles`, `text_lines` and `crop_projections` are all aligned to the same
    /// box/line index. ~keep
    fn build_text_blocks(
        text_boxes: &[TextBox],
        angles: &[Angle],
        text_lines: Vec<DetailedTextLine>,
        crop_projections: &[Option<CropProjectionMetadata>],
        page: PageGeometry,
    ) -> Vec<DetailedTextBlock> {
        let mut text_blocks = Vec::with_capacity(text_lines.len());
        for (i, text_line) in text_lines.into_iter().enumerate() {
            let rotation_retained = angles[i].index == 1;
            let DetailedTextLine {
                line,
                words: recognized_words,
                line_column_count,
            } = text_line;
            let words = Self::build_word_blocks(
                &line,
                recognized_words,
                line_column_count,
                crop_projections[i],
                rotation_retained,
                page,
            );
            let block = TextBlock {
                box_points: text_boxes[i]
                    .points
                    .iter()
                    .map(|p| Point {
                        x: ((p.x as f32) - page.padding as f32) as u32,
                        y: ((p.y as f32) - page.padding as f32) as u32,
                    })
                    .collect(),
                box_score: text_boxes[i].score,
                angle_index: angles[i].index,
                angle_score: angles[i].score,
                text: line.text,
                text_score: line.text_score,
            };
            text_blocks.push(DetailedTextBlock {
                block,
                words,
                line_column_count,
                rotation_retained,
            });
        }
        text_blocks
    }

    fn build_word_blocks(
        line: &crate::ocr_result::TextLine,
        words: Vec<RecognizedWord>,
        line_column_count: f32,
        projection: Option<CropProjectionMetadata>,
        rotation_retained: bool,
        page: PageGeometry,
    ) -> Vec<WordBlock> {
        let Some(projection) = projection else {
            return words.into_iter().map(Into::into).collect();
        };
        let recognition_width = projection.recognition_width();
        let Some(average_character_width) =
            Self::average_character_width(line, &words, line_column_count, recognition_width)
        else {
            return words.into_iter().map(Into::into).collect();
        };
        let column_width = recognition_width / line_column_count;
        let mut bounds = words
            .iter()
            .map(|word| Self::word_horizontal_bounds(word, line_column_count, column_width, average_character_width))
            .collect::<Vec<_>>();
        Self::adjust_word_bound_overlaps(&mut bounds);

        words
            .into_iter()
            .zip(bounds)
            .map(|(word, bounds)| {
                let box_points = bounds
                    .and_then(|bounds| {
                        Self::project_word_bounds(projection, bounds, rotation_retained, page.padding, page.dimensions)
                    })
                    .unwrap_or_default();
                WordBlock { word, box_points }
            })
            .collect()
    }

    fn adjust_word_bound_overlaps(bounds: &mut [Option<(f32, f32)>]) {
        for index in 0..bounds.len().saturating_sub(1) {
            let (previous, next) = bounds.split_at_mut(index + 1);
            let (Some((_, previous_right)), Some((next_left, _))) = (&mut previous[index], &mut next[0]) else {
                continue;
            };
            if *previous_right > *next_left {
                let midpoint = (*previous_right + *next_left) / 2.0;
                *previous_right = midpoint;
                *next_left = midpoint;
            }
        }
    }

    fn average_character_width(
        line: &crate::ocr_result::TextLine,
        words: &[RecognizedWord],
        line_column_count: f32,
        recognition_width: f32,
    ) -> Option<f32> {
        if !line_column_count.is_finite()
            || line_column_count <= 0.0
            || !recognition_width.is_finite()
            || recognition_width <= 0.0
        {
            return None;
        }
        let column_width = recognition_width / line_column_count;
        let widths = words.iter().filter_map(|word| {
            let (first, last) = Self::effective_word_column_span(word, line_column_count)?;
            (word.columns.len() > 1 && last > first)
                .then_some((last - first) * column_width / (word.columns.len() - 1) as f32)
        });
        let (width_sum, width_count) = widths.fold((0.0, 0usize), |(sum, count), width| (sum + width, count + 1));
        let average_width = if width_count > 0 {
            width_sum / width_count as f32
        } else {
            recognition_width / line.text.chars().count() as f32
        };
        (average_width.is_finite() && average_width > 0.0).then_some(average_width)
    }

    fn word_horizontal_bounds(
        word: &RecognizedWord,
        line_column_count: f32,
        column_width: f32,
        average_character_width: f32,
    ) -> Option<(f32, f32)> {
        let (first, last) = Self::effective_word_column_span(word, line_column_count)?;
        if last < first || !column_width.is_finite() || !average_character_width.is_finite() {
            return None;
        }
        let half_width = average_character_width / 2.0;
        let left = (((first + 0.5) * column_width - half_width).trunc()).max(0.0);
        let right = ((last + 0.5) * column_width + half_width).trunc();
        (right > left).then_some((left, right))
    }

    fn effective_word_column_span(word: &RecognizedWord, line_column_count: f32) -> Option<(f32, f32)> {
        let (&first, &last) = word.columns.first().zip(word.columns.last())?;
        if !line_column_count.is_finite() || line_column_count <= 0.0 {
            return None;
        }
        let max_column = (line_column_count.ceil() - 1.0).max(0.0);
        Some(((first as f32).min(max_column), (last as f32).min(max_column)))
    }

    fn project_word_bounds(
        projection: CropProjectionMetadata,
        bounds: (f32, f32),
        rotation_retained: bool,
        padding: u32,
        padded_dimensions: (u32, u32),
    ) -> Option<Vec<Point>> {
        let recognition_width = projection.recognition_width();
        let (mut left, mut right) = bounds;
        right = right.min(recognition_width);
        if rotation_retained {
            (left, right) = (recognition_width - right, recognition_width - left);
        }
        if !left.is_finite() || !right.is_finite() || left < 0.0 || right <= left {
            return None;
        }

        let crop_points = if projection.vertical_rotation_applied {
            [
                (0.0, left),
                (projection.crop_width, left),
                (projection.crop_width, right),
                (0.0, right),
            ]
        } else {
            [
                (left, 0.0),
                (right, 0.0),
                (right, projection.crop_height),
                (left, projection.crop_height),
            ]
        };
        let original_width = padded_dimensions.0.saturating_sub(padding.saturating_mul(2));
        let original_height = padded_dimensions.1.saturating_sub(padding.saturating_mul(2));
        let points = crop_points
            .into_iter()
            .map(|point| projection.crop_to_source * point)
            .map(|(x, y)| Self::unpad_projected_point(x, y, padding, original_width, original_height))
            .collect::<Option<Vec<_>>>()?;

        (Self::quadrilateral_area(&points) > 0.0).then_some(points)
    }

    fn unpad_projected_point(x: f32, y: f32, padding: u32, original_width: u32, original_height: u32) -> Option<Point> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let x = (x - padding as f32).clamp(0.0, original_width as f32).trunc() as u32;
        let y = (y - padding as f32).clamp(0.0, original_height as f32).trunc() as u32;
        Some(Point { x, y })
    }

    fn quadrilateral_area(points: &[Point]) -> f32 {
        if points.len() != 4 {
            return 0.0;
        }
        let mut twice_area = 0.0;
        for index in 0..points.len() {
            let current = points[index];
            let next = points[(index + 1) % points.len()];
            twice_area += current.x as f32 * next.y as f32 - next.x as f32 * current.y as f32;
        }
        twice_area.abs() / 2.0
    }
}

#[path = "ocr_lite/classifier.rs"]
mod classifier;

#[cfg(test)]
#[path = "ocr_lite/tests.rs"]
mod tests;

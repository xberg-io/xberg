//! PP-DocLayout-V4 layout detection model.
//!
//! PP-DocLayout-V4 is PaddleOCR's DETR-based layout model. It predicts 25
//! document region classes, a four-point quadrilateral per region, D²RO
//! reading order from pairwise relation logits, and a page-level geometric
//! deformation (roll, shear and keystone).
//!
//! Model: PaddlePaddle/PP-DocLayoutV4_onnx
//! Inference resolution: 800 × 800
//!
//! ## Inputs (3, all f32, named; pass by name — do not assume order)
//! - `image`        — `[1, 3, 800, 800]` RGB in `[0, 1]`, squash-resized without
//!                    preserving aspect ratio and without mean/std normalisation.
//! - `im_shape`     — `[1, 2]`: `[800.0, 800.0]`.
//! - `scale_factor` — `[1, 2]`: `[800 / orig_h, 800 / orig_w]`.
//!
//! ## Outputs (6, f32 unless noted)
//! - `fetch_name_0` — `[300, 10]`: rows `[class_id, score, x1, y1, ..., x4, y4]`
//!                    in original-image pixels, corners ordered TL, TR, BR, BL.
//! - `fetch_name_1` — i32 `[1]`: number of rows emitted for the batch.
//! - `fetch_name_2` — i64 `[1, 300]`: query index of each emitted row.
//! - `fetch_name_3` — `[1, 300, 300]`: relative reading-order logits.
//! - `fetch_name_4` — `[1, 300, 300]`: successor-order logits.
//! - `fetch_name_5` — `[1, 5]`: `[roll_deg, quadrant_conf, shear_deg, kx, ky]`.

use image::RgbImage;
use ndarray::{Array2, Array4, ArrayView1, ArrayView2, ArrayView3};

use crate::inference::{InferenceSession, InferenceTensor, default_backend};
use crate::layout::error::LayoutError;
use crate::layout::models::pp_doclayout_v3::PpDocLayoutV3Model;
use crate::layout::models::pp_doclayout_v3::preprocessing::preprocess_cubic;
use crate::layout::models::{LayoutModel, LayoutModelOutput};
use crate::layout::types::{BBox, LayoutClass, LayoutDetection, PageDeformation, Point2D};

type InputTensors = (Array4<f32>, Array2<f32>, Array2<f32>);

const DEFAULT_THRESHOLD: f32 = 0.5;

/// PP-DocLayout-V4 input resolution (800 × 800).
pub(crate) const INPUT_SIZE: u32 = 800;

const QUERY_COUNT: usize = 300;
const DET_ROW_COLS: usize = 10;
const QUAD_CORNERS: usize = 4;
const WARP_PARAM_COUNT: usize = 5;
const OUTPUT_COUNT: usize = 6;

const OUTPUT_BOXES: &str = "fetch_name_0";
const OUTPUT_COUNT_NAME: &str = "fetch_name_1";
const OUTPUT_QUERIES: &str = "fetch_name_2";
const OUTPUT_RELATIVE: &str = "fetch_name_3";
const OUTPUT_SUCCESSOR: &str = "fetch_name_4";
const OUTPUT_WARP: &str = "fetch_name_5";

const COL_CLASS: usize = 0;
const COL_SCORE: usize = 1;
const COL_QUAD: usize = 2;

/// PP-DocLayout-V4 layout detection model.
#[cfg_attr(alef, alef(skip))]
pub struct PpDocLayoutV4Model {
    session: Box<dyn InferenceSession>,
    input_names: Vec<String>,
}

impl PpDocLayoutV4Model {
    /// Load a PP-DocLayout-V4 ONNX model from a file.
    #[allow(dead_code)]
    pub(crate) fn from_file(
        path: &str,
        accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
    ) -> Result<Self, LayoutError> {
        Self::from_file_with_thread_budget(
            path,
            accel,
            crate::core::config::concurrency::resolve_thread_budget(None),
        )
    }

    /// Load a PP-DocLayout-V4 ONNX model with an explicit intra-op thread budget.
    pub(crate) fn from_file_with_thread_budget(
        path: &str,
        accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
        thread_budget: usize,
    ) -> Result<Self, LayoutError> {
        let session = default_backend()
            .load_with_thread_budget(std::path::Path::new(path), accel, thread_budget)
            .map_err(|e| LayoutError::Inference(e.to_string()))?;
        let input_names = session.input_names().to_vec();
        Ok(Self { session, input_names })
    }

    fn resolve_input_name(&self, canonical: &str, fallback_pos: usize) -> String {
        self.input_names
            .iter()
            .find(|name| name.as_str() == canonical)
            .cloned()
            .unwrap_or_else(|| {
                self.input_names
                    .get(fallback_pos)
                    .cloned()
                    .unwrap_or_else(|| canonical.to_owned())
            })
    }

    /// Preprocess a single image into `(pixel_tensor, im_shape, scale_factor)`.
    fn preprocess_single(img: &RgbImage) -> Result<InputTensors, LayoutError> {
        let orig_w = img.width() as f32;
        let orig_h = img.height() as f32;
        let target = INPUT_SIZE as f32;

        let pixel_tensor = preprocess_cubic(img, INPUT_SIZE)?;
        let im_shape = Array2::from_shape_vec((1, 2), vec![target, target])
            .map_err(|error| LayoutError::InvalidOutput(format!("im_shape shape mismatch: {error}")))?;
        let scale_factor = Array2::from_shape_vec((1, 2), vec![target / orig_h, target / orig_w])
            .map_err(|error| LayoutError::InvalidOutput(format!("scale_factor shape mismatch: {error}")))?;
        Ok((pixel_tensor, im_shape, scale_factor))
    }

    fn run_inference(&mut self, img: &RgbImage, threshold: f32) -> Result<LayoutModelOutput, LayoutError> {
        #[cfg(feature = "otel")]
        let inference_span = crate::telemetry::spans::model_inference_span("pp-doclayout-v4");
        #[cfg(feature = "otel")]
        let _inference_guard = inference_span.enter();
        #[cfg(feature = "otel")]
        let inference_start = web_time::Instant::now();

        let orig_w = img.width();
        let orig_h = img.height();

        let preprocess_start = web_time::Instant::now();
        let (pixel_array, im_shape_array, scale_factor_array) = Self::preprocess_single(img)?;
        let preprocess_ms = preprocess_start.elapsed().as_secs_f64() * 1000.0;
        tracing::debug!(preprocess_ms, "PP-DocLayout-V4 preprocessing complete");

        let (outputs, onnx_ms) = self.run_session(pixel_array, im_shape_array, scale_factor_array)?;
        let validated = ValidatedOutput::from_outputs(&outputs)?;
        let output = validated.project(threshold, orig_w, orig_h)?;
        crate::layout::inference_timings::set(preprocess_ms, onnx_ms);

        tracing::debug!(
            preprocess_ms,
            onnx_ms,
            detections = output.detections.len(),
            deformation = output.deformation.is_some(),
            "PP-DocLayout-V4 inference breakdown"
        );

        #[cfg(feature = "otel")]
        {
            let total_inference_ms = inference_start.elapsed().as_secs_f64() * 1000.0;
            tracing::Span::current().record(crate::telemetry::conventions::MODEL_INFERENCE_MS, total_inference_ms);
        }

        Ok(output)
    }

    fn run_session(
        &mut self,
        pixel_array: Array4<f32>,
        im_shape_array: Array2<f32>,
        scale_factor_array: Array2<f32>,
    ) -> Result<(Vec<(String, InferenceTensor)>, f64), LayoutError> {
        let onnx_start = web_time::Instant::now();
        let im_shape_name = self.resolve_input_name("im_shape", 0);
        let image_name = self.resolve_input_name("image", 1);
        let scale_factor_name = self.resolve_input_name("scale_factor", 2);
        let outputs = self
            .session
            .run(vec![
                (im_shape_name, InferenceTensor::F32(im_shape_array.into_dyn())),
                (image_name, InferenceTensor::F32(pixel_array.into_dyn())),
                (scale_factor_name, InferenceTensor::F32(scale_factor_array.into_dyn())),
            ])
            .map_err(|e| LayoutError::Inference(e.to_string()))?;
        let onnx_ms = onnx_start.elapsed().as_secs_f64() * 1000.0;
        tracing::debug!(onnx_ms, "PP-DocLayout-V4 ONNX session.run() complete");
        Ok((outputs, onnx_ms))
    }

    /// Run requests as ordered single-image forwards; the exported graph is B1.
    fn run_batch_inference(
        &mut self,
        images: &[&RgbImage],
        threshold: f32,
    ) -> Result<Vec<LayoutModelOutput>, LayoutError> {
        crate::layout::inference_timings::take();
        if let Some(empty) = empty_batch_short_circuit(images) {
            return Ok(empty);
        }
        let mut results = Vec::with_capacity(images.len());
        let mut preprocess_ms = 0.0;
        let mut onnx_ms = 0.0;
        for image in images {
            let output = self.run_inference(image, threshold);
            let (preprocess, onnx) = crate::layout::inference_timings::take();
            results.push(output?);
            preprocess_ms += preprocess;
            onnx_ms += onnx;
        }
        let batch = images.len() as f64;
        crate::layout::inference_timings::set(preprocess_ms / batch, onnx_ms / batch);
        Ok(results)
    }
}

/// Empty-batch short-circuit for [`LayoutModel::detect_batch`].
fn empty_batch_short_circuit(images: &[&RgbImage]) -> Option<Vec<LayoutModelOutput>> {
    if images.is_empty() { Some(Vec::new()) } else { None }
}

impl LayoutModel for PpDocLayoutV4Model {
    fn detect(&mut self, img: &RgbImage) -> Result<Vec<LayoutDetection>, LayoutError> {
        Ok(self.run_inference(img, DEFAULT_THRESHOLD)?.detections)
    }

    fn detect_with_threshold(&mut self, img: &RgbImage, threshold: f32) -> Result<Vec<LayoutDetection>, LayoutError> {
        Ok(self.run_inference(img, threshold)?.detections)
    }

    fn detect_batch(
        &mut self,
        images: &[&RgbImage],
        threshold: Option<f32>,
    ) -> Result<Vec<Vec<LayoutDetection>>, LayoutError> {
        let pages = self.run_batch_inference(images, threshold.unwrap_or(DEFAULT_THRESHOLD))?;
        Ok(pages.into_iter().map(|page| page.detections).collect())
    }

    fn detect_page(&mut self, img: &RgbImage) -> Result<LayoutModelOutput, LayoutError> {
        self.run_inference(img, DEFAULT_THRESHOLD)
    }

    fn detect_page_with_threshold(&mut self, img: &RgbImage, threshold: f32) -> Result<LayoutModelOutput, LayoutError> {
        self.run_inference(img, threshold)
    }

    fn detect_pages_batch(
        &mut self,
        images: &[&RgbImage],
        threshold: Option<f32>,
    ) -> Result<Vec<LayoutModelOutput>, LayoutError> {
        self.run_batch_inference(images, threshold.unwrap_or(DEFAULT_THRESHOLD))
    }

    fn name(&self) -> &str {
        "PP-DocLayout-V4"
    }
}

/// Borrowed, schema-validated outputs of one PP-DocLayout-V4 forward.
struct ValidatedOutput<'a> {
    boxes: ArrayView2<'a, f32>,
    count: usize,
    queries: ArrayView2<'a, i64>,
    relative: ArrayView3<'a, f32>,
    successor: ArrayView3<'a, f32>,
    warp: ArrayView2<'a, f32>,
}

struct Candidate {
    query: usize,
    class: LayoutClass,
    score: f32,
    bbox: BBox,
    quad: Vec<Point2D>,
    order: usize,
}

fn invalid(message: impl Into<String>) -> LayoutError {
    LayoutError::InvalidOutput(message.into())
}

fn named<'a>(outputs: &'a [(String, InferenceTensor)], name: &str) -> Result<&'a InferenceTensor, LayoutError> {
    let mut matching = outputs.iter().filter(|(key, _)| key == name);
    let value = matching
        .next()
        .ok_or_else(|| invalid(format!("PP-DocLayout-V4 is missing {name}")))?;
    if matching.next().is_some() {
        return Err(invalid(format!("PP-DocLayout-V4 has duplicate {name}")));
    }
    Ok(&value.1)
}

fn f32_view<'a>(outputs: &'a [(String, InferenceTensor)], name: &str) -> Result<&'a ndarray::ArrayD<f32>, LayoutError> {
    match named(outputs, name)? {
        InferenceTensor::F32(array) => Ok(array),
        _ => Err(invalid(format!("{name} must be F32"))),
    }
}

fn i64_view<'a>(outputs: &'a [(String, InferenceTensor)], name: &str) -> Result<&'a ndarray::ArrayD<i64>, LayoutError> {
    match named(outputs, name)? {
        InferenceTensor::I64(array) => Ok(array),
        _ => Err(invalid(format!("{name} must be I64"))),
    }
}

fn count_from(outputs: &[(String, InferenceTensor)], rows: usize) -> Result<usize, LayoutError> {
    let InferenceTensor::I32(count) = named(outputs, OUTPUT_COUNT_NAME)? else {
        return Err(invalid(format!("{OUTPUT_COUNT_NAME} must be I32")));
    };
    let count = count
        .view()
        .into_dimensionality::<ndarray::Ix1>()
        .map_err(|_| invalid(format!("{OUTPUT_COUNT_NAME} must be rank one")))?;
    if count.len() != 1 {
        return Err(invalid(format!("{OUTPUT_COUNT_NAME} must contain one B1 count")));
    }
    let count =
        usize::try_from(count[0]).map_err(|_| invalid(format!("{OUTPUT_COUNT_NAME} contains a negative count")))?;
    if count != rows {
        return Err(invalid("PP-DocLayout-V4 row/count dimensions disagree"));
    }
    Ok(count)
}

fn all_finite(values: impl Iterator<Item = f32>) -> bool {
    values.into_iter().all(f32::is_finite)
}

fn validate_order_matrix(matrix: ArrayView3<'_, f32>, name: &str) -> Result<(), LayoutError> {
    if matrix.shape() != [1, QUERY_COUNT, QUERY_COUNT] {
        return Err(invalid(format!(
            "{name} must have shape [1, {QUERY_COUNT}, {QUERY_COUNT}]"
        )));
    }
    if !all_finite(matrix.iter().copied()) {
        return Err(invalid(format!("{name} values must be finite")));
    }
    Ok(())
}

impl<'a> ValidatedOutput<'a> {
    fn from_outputs(outputs: &'a [(String, InferenceTensor)]) -> Result<Self, LayoutError> {
        if outputs.len() != OUTPUT_COUNT {
            return Err(invalid("PP-DocLayout-V4 requires exactly six named outputs"));
        }

        let boxes = f32_view(outputs, OUTPUT_BOXES)?
            .view()
            .into_dimensionality::<ndarray::Ix2>()
            .map_err(|_| invalid(format!("{OUTPUT_BOXES} must be rank two")))?;
        if boxes.ncols() != DET_ROW_COLS || boxes.nrows() == 0 {
            return Err(invalid(format!("{OUTPUT_BOXES} must contain nonempty ten-column rows")));
        }
        if !all_finite(boxes.iter().copied()) {
            return Err(invalid(format!("{OUTPUT_BOXES} values must be finite")));
        }
        let count = count_from(outputs, boxes.nrows())?;

        let queries = i64_view(outputs, OUTPUT_QUERIES)?
            .view()
            .into_dimensionality::<ndarray::Ix2>()
            .map_err(|_| invalid(format!("{OUTPUT_QUERIES} must be rank two")))?;
        if queries.nrows() != 1 || queries.ncols() != QUERY_COUNT {
            return Err(invalid(format!("{OUTPUT_QUERIES} must have shape [1, {QUERY_COUNT}]")));
        }
        for &query in queries.row(0).iter().take(count) {
            if !(0..QUERY_COUNT as i64).contains(&query) {
                return Err(invalid(format!(
                    "{OUTPUT_QUERIES} contains an out-of-range query index"
                )));
            }
        }

        let relative = f32_view(outputs, OUTPUT_RELATIVE)?
            .view()
            .into_dimensionality::<ndarray::Ix3>()
            .map_err(|_| invalid(format!("{OUTPUT_RELATIVE} must be rank three")))?;
        validate_order_matrix(relative, OUTPUT_RELATIVE)?;
        let successor = f32_view(outputs, OUTPUT_SUCCESSOR)?
            .view()
            .into_dimensionality::<ndarray::Ix3>()
            .map_err(|_| invalid(format!("{OUTPUT_SUCCESSOR} must be rank three")))?;
        validate_order_matrix(successor, OUTPUT_SUCCESSOR)?;

        let warp = f32_view(outputs, OUTPUT_WARP)?
            .view()
            .into_dimensionality::<ndarray::Ix2>()
            .map_err(|_| invalid(format!("{OUTPUT_WARP} must be rank two")))?;
        if warp.shape() != [1, WARP_PARAM_COUNT] {
            return Err(invalid(format!(
                "{OUTPUT_WARP} must have shape [1, {WARP_PARAM_COUNT}]"
            )));
        }
        if !all_finite(warp.iter().copied()) {
            return Err(invalid(format!("{OUTPUT_WARP} values must be finite")));
        }

        Ok(Self {
            boxes,
            count,
            queries,
            relative,
            successor,
            warp,
        })
    }

    fn project(&self, threshold: f32, orig_w: u32, orig_h: u32) -> Result<LayoutModelOutput, LayoutError> {
        let mut candidates = self.collect_candidates(threshold, orig_w, orig_h);
        let unique = unique_queries(&candidates);
        if unique.len() > 1 {
            let ranks = self.decode_ranks(&unique);
            for candidate in &mut candidates {
                let index = unique
                    .binary_search(&candidate.query)
                    .map_err(|_| invalid("query left the unique query set"))?;
                candidate.order = ranks[index];
            }
        }
        candidates.sort_by_key(|candidate| candidate.order);

        let detections = candidates
            .into_iter()
            .map(|candidate| {
                LayoutDetection::new(candidate.class, candidate.score, candidate.bbox).with_quad(candidate.quad)
            })
            .collect();
        Ok(LayoutModelOutput {
            detections,
            deformation: Some(self.deformation()),
        })
    }

    fn collect_candidates(&self, threshold: f32, orig_w: u32, orig_h: u32) -> Vec<Candidate> {
        let mut candidates = Vec::new();
        for index in 0..self.count {
            let row = self.boxes.row(index);
            let score = row[COL_SCORE];
            if score < threshold {
                continue;
            }
            let Some(class) = PpDocLayoutV3Model::class_from_id(row[COL_CLASS] as i64) else {
                continue;
            };
            let quad = quad_from_row(row, orig_w, orig_h);
            let bbox = bbox_from_quad(&quad);
            candidates.push(Candidate {
                query: self.queries[[0, index]] as usize,
                class,
                score,
                bbox,
                quad,
                order: 0,
            });
        }
        candidates
    }

    fn decode_ranks(&self, unique_queries: &[usize]) -> Vec<usize> {
        let size = unique_queries.len();
        let mut relative = Vec::with_capacity(size * size);
        let mut successor = Vec::with_capacity(size * size);
        for &source in unique_queries {
            for &target in unique_queries {
                relative.push(self.relative[[0, source, target]]);
                successor.push(self.successor[[0, source, target]]);
            }
        }
        decode_reading_order(&relative, &successor, size)
    }

    fn deformation(&self) -> PageDeformation {
        let row = self.warp.row(0);
        PageDeformation {
            roll_degrees: row[0],
            quadrant_confidence: row[1],
            shear_degrees: row[2],
            keystone_x: row[3],
            keystone_y: row[4],
        }
    }
}

fn unique_queries(candidates: &[Candidate]) -> Vec<usize> {
    let mut queries: Vec<usize> = candidates.iter().map(|candidate| candidate.query).collect();
    queries.sort_unstable();
    queries.dedup();
    queries
}

fn quad_from_row(row: ArrayView1<'_, f32>, orig_w: u32, orig_h: u32) -> Vec<Point2D> {
    let max_x = orig_w as f32;
    let max_y = orig_h as f32;
    (0..QUAD_CORNERS)
        .map(|corner| {
            let x = row[COL_QUAD + corner * 2].clamp(0.0, max_x);
            let y = row[COL_QUAD + corner * 2 + 1].clamp(0.0, max_y);
            Point2D { x, y }
        })
        .collect()
}

fn bbox_from_quad(quad: &[Point2D]) -> BBox {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for point in quad {
        min_x = min_x.min(point.x);
        min_y = min_y.min(point.y);
        max_x = max_x.max(point.x);
        max_y = max_y.max(point.y);
    }
    BBox::new(min_x, min_y, max_x, max_y)
}

/// D²RO reading-order decode, matching PaddleX's local-global decoder.
fn decode_reading_order(relative: &[f32], successor: &[f32], size: usize) -> Vec<usize> {
    if size <= 1 {
        return vec![0; size];
    }
    let edges = successor_edges(successor, size);
    let dag = remove_cycles(size, edges);
    let components = connected_components(size, &dag);
    let scores = relative_scores(relative, size);
    let votes = column_votes(&scores, size);

    let mut sequences = component_sequences(&components, &dag, &scores, &votes, size);
    sequences.sort_by(|left, right| left.0.total_cmp(&right.0));

    let mut ranks = vec![0; size];
    let mut rank = 0;
    for (_, sequence) in sequences {
        for node in sequence {
            ranks[node] = rank;
            rank += 1;
        }
    }
    ranks
}

fn successor_edges(successor: &[f32], size: usize) -> Vec<(usize, usize, f64)> {
    let mut edges = Vec::new();
    for source in 0..size {
        for target in 0..size {
            let weight = successor[source * size + target];
            if source != target && weight > 0.0 {
                edges.push((source, target, f64::from(weight)));
            }
        }
    }
    edges
}

fn component_sequences(
    components: &[Vec<usize>],
    dag: &[(usize, usize)],
    scores: &[f64],
    votes: &[f64],
    size: usize,
) -> Vec<(f64, Vec<usize>)> {
    let mut sequences = Vec::with_capacity(components.len());
    for component in components {
        let sequence = sequence_for_component(component, dag, scores, size);
        let mean = component.iter().map(|&node| votes[node]).sum::<f64>() / component.len() as f64;
        sequences.push((mean, sequence));
    }
    sequences
}

fn sequence_for_component(component: &[usize], dag: &[(usize, usize)], scores: &[f64], size: usize) -> Vec<usize> {
    if component.len() == 1 {
        return component.to_vec();
    }
    let mut nodes = component.to_vec();
    nodes.sort_unstable();
    let mapped_edges: Vec<(usize, usize)> = dag
        .iter()
        .filter_map(|&(source, target)| {
            let local_source = nodes.binary_search(&source).ok()?;
            let local_target = nodes.binary_search(&target).ok()?;
            Some((local_source, local_target))
        })
        .collect();
    let mut local_scores = Vec::with_capacity(nodes.len() * nodes.len());
    for &source in &nodes {
        for &target in &nodes {
            local_scores.push(scores[source * size + target]);
        }
    }
    let order = topological_sort(nodes.len(), &mapped_edges, &local_scores);
    order.into_iter().map(|index| nodes[index]).collect()
}

fn topological_sort(node_count: usize, edges: &[(usize, usize)], scores: &[f64]) -> Vec<usize> {
    let mut in_degree = vec![0usize; node_count];
    let mut graph = vec![Vec::new(); node_count];
    for &(source, target) in edges {
        graph[source].push(target);
        in_degree[target] += 1;
    }
    let mut candidates: Vec<usize> = (0..node_count).filter(|&node| in_degree[node] == 0).collect();
    let mut result = Vec::with_capacity(node_count);
    while !candidates.is_empty() {
        let best = select_candidate(&candidates, scores, node_count);
        candidates.retain(|&candidate| candidate != best);
        result.push(best);
        for &neighbor in &graph[best] {
            in_degree[neighbor] -= 1;
            if in_degree[neighbor] == 0 {
                candidates.push(neighbor);
            }
        }
    }
    if result.len() < node_count {
        for node in 0..node_count {
            if !result.contains(&node) {
                result.push(node);
            }
        }
    }
    result
}

fn select_candidate(candidates: &[usize], scores: &[f64], size: usize) -> usize {
    let mut best: Option<usize> = None;
    let mut best_score = -1.0;
    for &candidate in candidates {
        let score: f64 = candidates
            .iter()
            .filter(|&&other| other != candidate)
            .map(|&other| scores[candidate * size + other])
            .sum();
        if score > best_score || (score == best_score && best.is_none_or(|current| candidate < current)) {
            best_score = score;
            best = Some(candidate);
        }
    }
    best.unwrap_or(candidates[0])
}

fn relative_scores(relative: &[f32], size: usize) -> Vec<f64> {
    let mut scores = vec![0.0; size * size];
    for source in 0..size {
        for target in 0..size {
            if source == target {
                continue;
            }
            let value = f64::from(relative[source * size + target]);
            let factor = (-value.abs()).exp();
            scores[source * size + target] = if value >= 0.0 {
                1.0 / (1.0 + factor)
            } else {
                factor / (1.0 + factor)
            };
        }
    }
    scores
}

fn column_votes(scores: &[f64], size: usize) -> Vec<f64> {
    let mut votes = vec![0.0; size];
    for source in 0..size {
        for target in 0..size {
            votes[target] += scores[source * size + target];
        }
    }
    votes
}

fn remove_cycles(node_count: usize, mut edges: Vec<(usize, usize, f64)>) -> Vec<(usize, usize)> {
    while let Some(cycle) = find_cycle(node_count, &edges) {
        let weakest = weakest_cycle_edge(&cycle, &edges);
        match weakest {
            Some(index) => {
                edges.remove(index);
            }
            None => break,
        }
    }
    edges.into_iter().map(|(source, target, _)| (source, target)).collect()
}

fn find_cycle(node_count: usize, edges: &[(usize, usize, f64)]) -> Option<Vec<usize>> {
    let mut graph = vec![Vec::new(); node_count];
    for &(source, target, _) in edges {
        graph[source].push(target);
    }
    let mut visited = vec![false; node_count];
    let mut on_path = vec![false; node_count];
    for node in 0..node_count {
        if visited[node] {
            continue;
        }
        let mut path = Vec::new();
        if let Some(cycle) = dfs_cycle(node, &graph, &mut visited, &mut on_path, &mut path) {
            return Some(cycle);
        }
    }
    None
}

fn dfs_cycle(
    node: usize,
    graph: &[Vec<usize>],
    visited: &mut [bool],
    on_path: &mut [bool],
    path: &mut Vec<usize>,
) -> Option<Vec<usize>> {
    visited[node] = true;
    on_path[node] = true;
    path.push(node);
    for &neighbor in &graph[node] {
        if !visited[neighbor] {
            if let Some(cycle) = dfs_cycle(neighbor, graph, visited, on_path, path) {
                return Some(cycle);
            }
        } else if on_path[neighbor] {
            let start = path.iter().position(|&entry| entry == neighbor)?;
            return Some(path[start..].to_vec());
        }
    }
    path.pop();
    on_path[node] = false;
    None
}

fn weakest_cycle_edge(cycle: &[usize], edges: &[(usize, usize, f64)]) -> Option<usize> {
    let mut weakest: Option<(usize, f64)> = None;
    for index in 0..cycle.len() {
        let source = cycle[index];
        let target = cycle[(index + 1) % cycle.len()];
        let Some(position) = edges.iter().position(|&(from, to, _)| from == source && to == target) else {
            continue;
        };
        let weight = edges[position].2;
        if weakest.is_none_or(|(_, current)| weight < current) {
            weakest = Some((position, weight));
        }
    }
    weakest.map(|(position, _)| position)
}

fn connected_components(node_count: usize, edges: &[(usize, usize)]) -> Vec<Vec<usize>> {
    let mut parent: Vec<usize> = (0..node_count).collect();
    for &(source, target) in edges {
        let source_root = union_find(&mut parent, source);
        let target_root = union_find(&mut parent, target);
        if source_root != target_root {
            parent[source_root] = target_root;
        }
    }
    let mut components: Vec<(usize, Vec<usize>)> = Vec::new();
    for node in 0..node_count {
        let root = union_find(&mut parent, node);
        if let Some((_, members)) = components.iter_mut().find(|(candidate, _)| *candidate == root) {
            members.push(node);
        } else {
            components.push((root, vec![node]));
        }
    }
    components.into_iter().map(|(_, members)| members).collect()
}

fn union_find(parent: &mut [usize], mut node: usize) -> usize {
    while parent[node] != node {
        parent[node] = parent[parent[node]];
        node = parent[node];
    }
    node
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndarray::Array3;

    fn quad_row(class: f32, score: f32, corners: [[f32; 2]; 4]) -> Vec<f32> {
        let mut row = vec![class, score];
        for [x, y] in corners {
            row.extend([x, y]);
        }
        row
    }

    fn synthetic_outputs(
        rows: &[Vec<f32>],
        queries: &[i64],
        successor_edges: &[(usize, usize, f32)],
        warp: [f32; 5],
    ) -> Vec<(String, InferenceTensor)> {
        let flat: Vec<f32> = rows.iter().flatten().copied().collect();
        let boxes = ndarray::Array2::from_shape_vec((rows.len(), DET_ROW_COLS), flat).unwrap();
        let mut query_array = ndarray::Array2::<i64>::zeros((1, QUERY_COUNT));
        for (index, &query) in queries.iter().enumerate() {
            query_array[[0, index]] = query;
        }
        let relative = Array3::<f32>::zeros((1, QUERY_COUNT, QUERY_COUNT));
        let mut successor = Array3::<f32>::zeros((1, QUERY_COUNT, QUERY_COUNT));
        for &(source, target, weight) in successor_edges {
            successor[[0, source, target]] = weight;
        }
        let warp = ndarray::Array2::from_shape_vec((1, WARP_PARAM_COUNT), warp.to_vec()).unwrap();
        vec![
            (OUTPUT_BOXES.to_string(), InferenceTensor::F32(boxes.into_dyn())),
            (
                OUTPUT_COUNT_NAME.to_string(),
                InferenceTensor::I32(ndarray::arr1(&[rows.len() as i32]).into_dyn()),
            ),
            (OUTPUT_QUERIES.to_string(), InferenceTensor::I64(query_array.into_dyn())),
            (OUTPUT_RELATIVE.to_string(), InferenceTensor::F32(relative.into_dyn())),
            (OUTPUT_SUCCESSOR.to_string(), InferenceTensor::F32(successor.into_dyn())),
            (OUTPUT_WARP.to_string(), InferenceTensor::F32(warp.into_dyn())),
        ]
    }

    fn project(rows: &[Vec<f32>], queries: &[i64], edges: &[(usize, usize, f32)]) -> LayoutModelOutput {
        let outputs = synthetic_outputs(rows, queries, edges, [1.5, 0.95, 0.25, 0.01, -0.02]);
        let validated = ValidatedOutput::from_outputs(&outputs).expect("valid synthetic output");
        validated.project(0.5, 800, 800).expect("projected output")
    }

    const SQUARE_A: [[f32; 2]; 4] = [[10.0, 20.0], [50.0, 20.0], [50.0, 60.0], [10.0, 60.0]];
    const SQUARE_B: [[f32; 2]; 4] = [[100.0, 20.0], [140.0, 20.0], [140.0, 60.0], [100.0, 60.0]];
    const SQUARE_C: [[f32; 2]; 4] = [[200.0, 20.0], [240.0, 20.0], [240.0, 60.0], [200.0, 60.0]];

    #[test]
    fn reading_order_follows_d2ro_edges_and_skips_low_scores() {
        let rows = vec![
            quad_row(22.0, 0.9, SQUARE_A),
            quad_row(5.0, 0.8, SQUARE_C),
            quad_row(0.0, 0.7, SQUARE_B),
        ];
        let output = project(&rows, &[2, 0, 1], &[(2, 0, 10.0), (0, 1, 10.0)]);
        assert_eq!(
            output
                .detections
                .iter()
                .map(|detection| detection.class_name)
                .collect::<Vec<_>>(),
            [LayoutClass::Text, LayoutClass::Formula, LayoutClass::Text]
        );
        assert_eq!(output.detections[0].bbox.x1, 10.0);
        assert_eq!(output.detections[1].bbox.x1, 200.0);
    }

    #[test]
    fn duplicate_queries_share_rank_and_keep_source_order() {
        let rows = vec![
            quad_row(21.0, 0.9, SQUARE_A),
            quad_row(0.0, 0.8, SQUARE_B),
            quad_row(5.0, 0.7, SQUARE_C),
        ];
        let output = project(&rows, &[0, 0, 1], &[(0, 1, 10.0)]);
        let classes: Vec<_> = output.detections.iter().map(|detection| detection.class_name).collect();
        assert_eq!(classes, [LayoutClass::Table, LayoutClass::Text, LayoutClass::Formula]);
        assert_eq!(output.detections[0].confidence, 0.9);
    }

    #[test]
    fn quad_is_clamped_and_carries_all_geometry() {
        let filtered_row = quad_row(14.0, 0.4, SQUARE_A);
        let output = project(&[filtered_row], &[7], &[]);
        assert!(output.detections.is_empty(), "below threshold rows are dropped");

        let row = quad_row(14.0, 0.9, [[-10.0, 20.0], [110.0, 20.0], [110.0, 60.0], [-10.0, 60.0]]);
        let outputs = synthetic_outputs(&[row], &[7], &[], [1.5, 0.95, 0.25, 0.01, -0.02]);
        let validated = ValidatedOutput::from_outputs(&outputs).unwrap();
        let output = validated.project(0.5, 100, 50).unwrap();
        let detection = &output.detections[0];
        let quad = detection.quad.as_ref().expect("v4 always emits quads");
        assert_eq!(quad.len(), 4);
        assert_eq!(quad[0].x, 0.0);
        assert_eq!(quad[0].y, 20.0);
        assert_eq!(quad[2].x, 100.0);
        assert_eq!(quad[2].y, 50.0);
        assert_eq!(detection.bbox.x1, 0.0);
        assert_eq!(detection.bbox.y1, 20.0);
        assert_eq!(detection.bbox.x2, 100.0);
        assert_eq!(detection.bbox.y2, 50.0);
        let deformation = output.deformation.expect("warp params become page deformation");
        assert_eq!(deformation.roll_degrees, 1.5);
        assert_eq!(deformation.quadrant_confidence, 0.95);
        assert_eq!(deformation.shear_degrees, 0.25);
        assert_eq!(deformation.keystone_x, 0.01);
        assert_eq!(deformation.keystone_y, -0.02);
    }

    #[test]
    fn unknown_class_rows_are_skipped() {
        let rows = vec![
            quad_row(25.0, 0.9, SQUARE_A),
            quad_row(-1.0, 0.9, SQUARE_B),
            quad_row(21.0, 0.8, SQUARE_C),
        ];
        let output = project(&rows, &[0, 1, 2], &[]);
        assert_eq!(output.detections.len(), 1);
        assert_eq!(output.detections[0].class_name, LayoutClass::Table);
    }

    #[test]
    fn output_order_is_name_based_and_missing_or_duplicate_names_are_rejected() {
        let rows = vec![quad_row(21.0, 0.9, SQUARE_A)];
        let mut outputs = synthetic_outputs(&rows, &[0], &[], [0.0; 5]);
        outputs.reverse();
        let validated = ValidatedOutput::from_outputs(&outputs).expect("shuffled outputs are accepted");
        assert_eq!(validated.count, 1);

        let mut missing = outputs.clone();
        missing.retain(|(name, _)| name != OUTPUT_WARP);
        assert!(matches!(
            ValidatedOutput::from_outputs(&missing),
            Err(LayoutError::InvalidOutput(_))
        ));
        let mut duplicate = outputs.clone();
        let copied = outputs[0].clone();
        duplicate.push(copied);
        assert!(matches!(
            ValidatedOutput::from_outputs(&duplicate),
            Err(LayoutError::InvalidOutput(_))
        ));
    }

    #[test]
    fn malformed_output_shapes_are_rejected() {
        let rows = vec![quad_row(21.0, 0.9, SQUARE_A)];
        let mut wrong_count = synthetic_outputs(&rows, &[0], &[], [0.0; 5]);
        wrong_count[1].1 = InferenceTensor::I32(ndarray::arr1(&[2]).into_dyn());
        assert!(matches!(
            ValidatedOutput::from_outputs(&wrong_count),
            Err(LayoutError::InvalidOutput(_))
        ));

        let mut wrong_warp = synthetic_outputs(&rows, &[0], &[], [0.0; 5]);
        wrong_warp[5].1 = InferenceTensor::F32(ndarray::Array2::zeros((1, 4)).into_dyn());
        assert!(matches!(
            ValidatedOutput::from_outputs(&wrong_warp),
            Err(LayoutError::InvalidOutput(_))
        ));

        let mut wrong_query = synthetic_outputs(&rows, &[0], &[], [0.0; 5]);
        wrong_query[2].1 = InferenceTensor::I64(ndarray::Array2::zeros((1, 299)).into_dyn());
        assert!(matches!(
            ValidatedOutput::from_outputs(&wrong_query),
            Err(LayoutError::InvalidOutput(_))
        ));
    }

    #[test]
    fn preprocessing_uses_resized_shape_and_original_scale_factors() {
        let image = RgbImage::new(160, 80);
        let (pixels, im_shape, scale_factor) =
            PpDocLayoutV4Model::preprocess_single(&image).expect("synthetic image preprocesses");
        assert_eq!(pixels.shape(), &[1, 3, 800, 800]);
        assert_eq!(im_shape.as_slice().unwrap(), &[800.0, 800.0]);
        assert_eq!(scale_factor.as_slice().unwrap(), &[10.0, 5.0]);
    }

    #[test]
    fn d2ro_removes_weakest_cycle_edge() {
        let relative = vec![0.0f32; 9];
        let successor = vec![
            0.0, 5.0, 0.0, //
            0.0, 0.0, 5.0, //
            1.0, 0.0, 0.0,
        ];
        assert_eq!(decode_reading_order(&relative, &successor, 3), [0, 1, 2]);
    }

    #[test]
    fn d2ro_orders_components_by_relative_votes() {
        let size = 4;
        let mut relative = vec![0.0f32; size * size];
        for source in 0..size {
            for target in 0..size {
                if source == target {
                    continue;
                }
                relative[source * size + target] = if source == 2 || source == 3 { 10.0 } else { -10.0 };
            }
        }
        let mut successor = vec![0.0f32; size * size];
        successor[0 * size + 1] = 10.0;
        successor[2 * size + 3] = 10.0;
        assert_eq!(decode_reading_order(&relative, &successor, size), [2, 3, 0, 1]);
    }

    #[test]
    fn d2ro_breaks_component_ties_with_relative_logits() {
        let size = 3;
        let mut relative = vec![0.0f32; size * size];
        relative[0 * size + 1] = -10.0;
        relative[1 * size + 0] = 10.0;
        let mut successor = vec![0.0f32; size * size];
        successor[0 * size + 2] = 10.0;
        successor[1 * size + 2] = 10.0;
        assert_eq!(decode_reading_order(&relative, &successor, size), [1, 0, 2]);
    }

    #[test]
    fn empty_batch_short_circuits() {
        assert!(empty_batch_short_circuit(&[]).is_some());
        let image = RgbImage::new(1, 1);
        assert!(empty_batch_short_circuit(&[&image]).is_none());
    }
}

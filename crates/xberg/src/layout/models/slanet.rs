//! SLANeXT table structure recognition model.
//!
//! Takes a cropped table image and outputs HTML structure tokens with cell
//! bounding box polygons for table reconstruction.
//!
//! SLANeXT is PaddlePaddle's sequence-to-sequence table structure recognition
//! model. Two variants exist: wired (bordered tables) and wireless (borderless).
//!
//! Model: SLANeXT (PaddleOCR table structure recognition)
//! Input:  `x` shape `[batch, 3, 512, 512]` f32 (fixed size, ImageNet normalization)
//! Output 0: `fetch_name_0` shape `[batch, seq_len, 8]` f32 — cell polygon bboxes (4 corners × 2 coords)
//! Output 1: `fetch_name_1` shape `[batch, seq_len, 50]` f32 — structure token logits (50-token vocab)
//!
//! Token vocabulary (50 tokens):
//! Index 0: "sos" (start of sequence)
//! Index 1-48: HTML structure tokens from table_structure_dict_ch.txt
//! Index 49: "eos" (end of sequence)

use crate::fork_safety::PidSession;
use image::RgbImage;
use ndarray::Array4;
use ort::{inputs, value::Tensor};

use crate::layout::error::LayoutError;
use crate::layout::models::normalize::{ChannelOrder, ImageNetNormalizer, softmax_argmax};
use crate::layout::session::build_session_with_cpu_retry;

/// SLANeXT fixed input dimensions.
const INPUT_SIZE: u32 = 512;

/// Vocabulary size for structure token logits.
const VOCAB_SIZE: usize = 50;

/// Index of the "eos" token in the vocabulary.
const EOS_TOKEN_IDX: usize = 49;

/// Index of the "sos" token in the vocabulary.
const SOS_TOKEN_IDX: usize = 0;

/// HTML structure token dictionary (indices 1..=48).
/// Maps vocabulary index to HTML structure token string.
///
/// Source: PaddleOCR table_structure_dict_ch.txt with "sos" prepended and "eos" appended.
const TOKEN_DICT: [&str; VOCAB_SIZE] = [
    "sos",
    "<thead>",
    "</thead>",
    "<tbody>",
    "</tbody>",
    "<tr>",
    "</tr>",
    "<td>",
    "<td",
    ">",
    "</td>",
    " colspan=\"2\"",
    " colspan=\"3\"",
    " colspan=\"4\"",
    " colspan=\"5\"",
    " colspan=\"6\"",
    " colspan=\"7\"",
    " colspan=\"8\"",
    " colspan=\"9\"",
    " colspan=\"10\"",
    " colspan=\"11\"",
    " colspan=\"12\"",
    " colspan=\"13\"",
    " colspan=\"14\"",
    " colspan=\"15\"",
    " colspan=\"16\"",
    " colspan=\"17\"",
    " colspan=\"18\"",
    " colspan=\"19\"",
    " colspan=\"20\"",
    " rowspan=\"2\"",
    " rowspan=\"3\"",
    " rowspan=\"4\"",
    " rowspan=\"5\"",
    " rowspan=\"6\"",
    " rowspan=\"7\"",
    " rowspan=\"8\"",
    " rowspan=\"9\"",
    " rowspan=\"10\"",
    " rowspan=\"11\"",
    " rowspan=\"12\"",
    " rowspan=\"13\"",
    " rowspan=\"14\"",
    " rowspan=\"15\"",
    " rowspan=\"16\"",
    " rowspan=\"17\"",
    " rowspan=\"18\"",
    " rowspan=\"19\"",
    " rowspan=\"20\"",
    "eos",
];

#[cfg_attr(alef, alef(skip))]
/// A single cell detected by SLANeXT.
#[derive(Debug, Clone)]
pub struct SlanetCell {
    /// Axis-aligned bounding box of the predicted cell polygon, in image pixels: [left, top, right, bottom].
    pub bbox: [f32; 4],
    /// Row index in the table (0-based).
    pub row: usize,
    /// Column index within the row (0-based).
    pub col: usize,
}
#[cfg_attr(alef, alef(skip))]
/// SLANeXT recognition result for a single table image.
#[derive(Debug, Clone)]
pub struct SlanetResult {
    /// Detected cells with bounding boxes and grid positions.
    pub cells: Vec<SlanetCell>,
    /// Number of rows in the table.
    pub num_rows: usize,
    /// Maximum number of columns across all rows.
    pub num_cols: usize,
    /// Average structure prediction confidence.
    pub confidence: f32,
    /// Raw HTML structure tokens (for debugging).
    pub structure_tokens: Vec<&'static str>,
}

#[cfg_attr(alef, alef(skip))]
/// SLANeXT table structure recognition model.
///
/// Wraps an ORT session for SLANeXT ONNX model and provides preprocessing,
/// inference, and post-processing in a single `recognize` call.
pub struct SlanetModel {
    session: SlanetSession,
    input_name: String,
}

enum SlanetSession {
    Ort(PidSession),
    #[cfg(test)]
    Stub,
}

impl SlanetModel {
    /// A model that loads but recognizes no cells, so pipeline tests can exercise a loaded
    /// SLANeXT model without a model file.
    #[cfg(test)]
    pub(crate) fn stub() -> Self {
        Self {
            session: SlanetSession::Stub,
            input_name: "x".to_string(),
        }
    }

    /// Load a SLANeXT ONNX model from a file path.
    pub(crate) fn from_file(
        path: &str,
        accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
        thread_budget: usize,
    ) -> Result<Self, LayoutError> {
        let thread_budget = thread_budget.max(1);
        let session = build_session_with_cpu_retry(path, accel, thread_budget, "SLANeXT")?;
        let input_name = session.inputs()[0].name().to_string();
        Ok(Self {
            session: SlanetSession::Ort(session),
            input_name,
        })
    }

    /// Recognize table structure from a cropped table image.
    ///
    /// Returns a [`SlanetResult`] with detected cells, grid dimensions,
    /// and structure tokens.
    pub(crate) fn recognize(&mut self, table_img: &RgbImage) -> Result<SlanetResult, LayoutError> {
        let orig_w = table_img.width() as f32;
        let orig_h = table_img.height() as f32;

        tracing::trace!(
            input_width = table_img.width(),
            input_height = table_img.height(),
            "SLANeXT: starting recognition"
        );

        let preprocess_start = web_time::Instant::now();
        let input_tensor = preprocess_slanet(table_img);
        let preprocess_ms = preprocess_start.elapsed().as_secs_f64() * 1000.0;
        let tensor = Tensor::from_array(input_tensor)?;

        tracing::trace!(
            preprocess_ms = format!("{:.1}", preprocess_ms),
            "SLANeXT: preprocessing complete"
        );

        let inference_start = web_time::Instant::now();
        let outputs = match &mut self.session {
            SlanetSession::Ort(session) => session.run(inputs![
                self.input_name.as_str() => tensor
            ])?,
            #[cfg(test)]
            SlanetSession::Stub => {
                return Ok(SlanetResult {
                    cells: Vec::new(),
                    num_rows: 0,
                    num_cols: 0,
                    confidence: 0.0,
                    structure_tokens: Vec::new(),
                });
            }
        };
        let inference_ms = inference_start.elapsed().as_secs_f64() * 1000.0;

        tracing::trace!(
            inference_ms = format!("{:.1}", inference_ms),
            "SLANeXT: ONNX inference complete"
        );

        let mut float_outputs: Vec<(Vec<usize>, Vec<f32>)> = Vec::new();
        for (_name, value) in outputs.iter() {
            if let Ok(view) = value.try_extract_tensor::<f32>() {
                let shape: Vec<usize> = view.0.iter().map(|&d| d as usize).collect();
                let data: Vec<f32> = view.1.to_vec();
                float_outputs.push((shape, data));
            }
        }

        if float_outputs.len() < 2 {
            return Err(LayoutError::InvalidOutput(format!(
                "SLANeXT expected 2 float outputs, got {}",
                float_outputs.len()
            )));
        }

        let (bbox_shape, bbox_data, logits_shape, logits_data) = if float_outputs[0].0.last() == Some(&8) {
            let (bs, bd) = float_outputs.remove(0);
            let (ls, ld) = float_outputs.remove(0);
            (bs, bd, ls, ld)
        } else {
            let (ls, ld) = float_outputs.remove(0);
            let (bs, bd) = float_outputs.remove(0);
            (bs, bd, ls, ld)
        };

        let seq_len = logits_shape.get(1).copied().unwrap_or(0);
        let vocab = logits_shape.last().copied().unwrap_or(0);

        tracing::trace!(
            bbox_shape = ?bbox_shape,
            logits_shape = ?logits_shape,
            seq_len,
            vocab,
            "SLANeXT: output tensor shapes"
        );

        if seq_len == 0 || vocab < VOCAB_SIZE {
            return Ok(SlanetResult {
                cells: Vec::new(),
                num_rows: 0,
                num_cols: 0,
                confidence: 0.0,
                structure_tokens: Vec::new(),
            });
        }

        let mut tokens: Vec<&'static str> = Vec::new();
        let mut token_entries: Vec<(usize, usize)> = Vec::new();
        let mut scores: Vec<f32> = Vec::new();

        for t in 0..seq_len {
            let offset = t * vocab;
            let logits_slice = &logits_data[offset..offset + vocab];

            let (idx, score) = softmax_argmax(logits_slice);

            if t > 0 && idx == EOS_TOKEN_IDX {
                break;
            }
            if idx == SOS_TOKEN_IDX {
                continue;
            }

            if idx < VOCAB_SIZE {
                tokens.push(TOKEN_DICT[idx]);
                token_entries.push((idx, t));
                scores.push(score);
            }
        }

        let confidence = if scores.is_empty() {
            0.0
        } else {
            scores.iter().sum::<f32>() / scores.len() as f32
        };

        tracing::trace!(
            token_count = tokens.len(),
            tokens_preview = ?tokens.iter().take(40).collect::<Vec<_>>(),
            "SLANeXT: decoded structure tokens"
        );

        let (positions, num_rows, num_cols) = place_cells(&tokens);
        let mut cells = Vec::new();

        for position in positions {
            let seq_pos = token_entries[position.token].1;
            let bbox_offset = seq_pos * 8;
            if bbox_offset + 8 <= bbox_data.len() {
                let polygon = [
                    bbox_data[bbox_offset],
                    bbox_data[bbox_offset + 1],
                    bbox_data[bbox_offset + 2],
                    bbox_data[bbox_offset + 3],
                    bbox_data[bbox_offset + 4],
                    bbox_data[bbox_offset + 5],
                    bbox_data[bbox_offset + 6],
                    bbox_data[bbox_offset + 7],
                ];

                let mut pixel_polygon = polygon;
                pixel_polygon[0] = polygon[0] * orig_w;
                pixel_polygon[2] = polygon[2] * orig_w;
                pixel_polygon[4] = polygon[4] * orig_w;
                pixel_polygon[6] = polygon[6] * orig_w;
                pixel_polygon[1] = polygon[1] * orig_h;
                pixel_polygon[3] = polygon[3] * orig_h;
                pixel_polygon[5] = polygon[5] * orig_h;
                pixel_polygon[7] = polygon[7] * orig_h;

                for i in (0..8).step_by(2) {
                    pixel_polygon[i] = pixel_polygon[i].clamp(0.0, orig_w);
                }
                for i in (1..8).step_by(2) {
                    pixel_polygon[i] = pixel_polygon[i].clamp(0.0, orig_h);
                }

                let left = pixel_polygon[0]
                    .min(pixel_polygon[2])
                    .min(pixel_polygon[4])
                    .min(pixel_polygon[6]);
                let top = pixel_polygon[1]
                    .min(pixel_polygon[3])
                    .min(pixel_polygon[5])
                    .min(pixel_polygon[7]);
                let right = pixel_polygon[0]
                    .max(pixel_polygon[2])
                    .max(pixel_polygon[4])
                    .max(pixel_polygon[6]);
                let bottom = pixel_polygon[1]
                    .max(pixel_polygon[3])
                    .max(pixel_polygon[5])
                    .max(pixel_polygon[7]);

                tracing::trace!(
                    seq_pos,
                    row = position.row,
                    col = position.col,
                    raw_bbox = ?(polygon[0], polygon[1], polygon[2], polygon[3]),
                    pixel_bbox = ?(left, top, right, bottom),
                    "SLANeXT: cell bbox extracted"
                );

                cells.push(SlanetCell {
                    bbox: [left, top, right, bottom],
                    row: position.row,
                    col: position.col,
                });
            }
        }

        tracing::debug!(
            num_cells = cells.len(),
            num_rows,
            num_cols,
            confidence = format!("{:.3}", confidence),
            tokens = tokens.len(),
            "SLANeXT inference result"
        );

        Ok(SlanetResult {
            cells,
            num_rows,
            num_cols,
            confidence,
            structure_tokens: tokens,
        })
    }
}

/// The grid position of the cell that one structure token opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CellPosition {
    /// Index of the opening `<td>` or `<td` token.
    token: usize,
    row: usize,
    col: usize,
}

/// The value of a ` colspan="N"` or ` rowspan="N"` token.
fn span_value(token: &str, name: &str) -> Option<usize> {
    token
        .trim_start()
        .strip_prefix(name)?
        .strip_prefix("=\"")?
        .strip_suffix('"')?
        .parse()
        .ok()
}

/// Lay the cells of a structure token sequence out on a grid, as an HTML table does: a cell takes
/// the next column of its row that no `rowspan` above covers, and holds `colspan` columns.
///
/// Returns the cell positions, the row count and the column count.
fn place_cells(tokens: &[&str]) -> (Vec<CellPosition>, usize, usize) {
    let mut cells = Vec::new();
    let mut covered = std::collections::HashSet::<(usize, usize)>::new();
    let (mut row, mut col, mut columns) = (0_usize, 0_usize, 0_usize);
    let (mut colspan, mut rowspan) = (1_usize, 1_usize);
    let mut in_td = false;

    for (index, &token) in tokens.iter().enumerate() {
        match token {
            "<tr>" => {
                if row > 0 || col > 0 {
                    row += 1;
                }
                col = 0;
                continue;
            }
            "<td>" | "<td" => {
                while covered.contains(&(row, col)) {
                    col += 1;
                }
                cells.push(CellPosition { token: index, row, col });
                (colspan, rowspan) = (1, 1);
                in_td = token == "<td";
                if in_td {
                    continue;
                }
            }
            ">" if in_td => in_td = false,
            _ => {
                if in_td {
                    colspan = span_value(token, "colspan").unwrap_or(colspan);
                    rowspan = span_value(token, "rowspan").unwrap_or(rowspan);
                }
                continue;
            }
        }
        // The opening tag is complete.
        for below in 1..rowspan {
            covered.extend((col..col + colspan).map(|covered_col| (row + below, covered_col)));
        }
        col += colspan;
        columns = columns.max(col);
    }

    let rows = if columns > 0 { row + 1 } else { 0 };
    (cells, rows, columns)
}

/// Preprocess an image for SLANeXT inference.
///
/// Pipeline:
/// 1. Aspect-preserving resize to fit within 512×512
/// 2. Pad to exactly 512×512 with zeros (letterbox)
/// 3. Normalize: ImageNet mean/std in RGB channel order
/// 4. Layout: NCHW `[1, 3, 512, 512]` f32
///
/// Returns `tensor` — the preprocessed NCHW input for ONNX inference.
/// Bbox decode uses original image dimensions directly (not ratios).
fn preprocess_slanet(img: &RgbImage) -> Array4<f32> {
    let orig_w = img.width();
    let orig_h = img.height();

    let scale = (INPUT_SIZE as f32 / orig_w as f32).min(INPUT_SIZE as f32 / orig_h as f32);
    let new_w = (orig_w as f32 * scale).round().max(1.0) as u32;
    let new_h = (orig_h as f32 * scale).round().max(1.0) as u32;

    let resized = crate::image::resize::resize_rgb_triangle(img, new_w, new_h);

    let w = INPUT_SIZE as usize;
    let h = INPUT_SIZE as usize;
    let hw = h * w;

    // The ImageNet values apply by position to B, G, R: PaddleOCR reads images with OpenCV. ~keep
    let normalizer = ImageNetNormalizer::new(ChannelOrder::Bgr);
    let [pad_b, pad_g, pad_r] = normalizer.normalize([0; 3]);

    let mut data = vec![0.0f32; 3 * hw];
    for i in 0..hw {
        data[i] = pad_b;
        data[hw + i] = pad_g;
        data[2 * hw + i] = pad_r;
    }

    let resized_pixels = resized.as_raw();
    let rw = new_w as usize;
    let rh = new_h as usize;

    for y in 0..rh {
        let row_start = y * rw * 3;
        let dst_row_start = y * w;
        for x in 0..rw {
            let src_idx = row_start + x * 3;
            let dst_idx = dst_row_start + x;
            let [b, g, r] = normalizer.normalize([
                resized_pixels[src_idx],
                resized_pixels[src_idx + 1],
                resized_pixels[src_idx + 2],
            ]);
            data[dst_idx] = b;
            data[hw + dst_idx] = g;
            data[2 * hw + dst_idx] = r;
        }
    }

    Array4::from_shape_vec((1, 3, h, w), data).expect("shape mismatch in preprocess_slanet")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(width: u32, height: u32) -> RgbImage {
        RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
        })
    }

    #[cfg(all(unix, not(feature = "ort-cuda")))]
    #[test]
    fn an_explicit_provider_that_cannot_build_is_not_retried_on_cpu() {
        use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};

        let test = "an_explicit_provider_that_cannot_build_is_not_retried_on_cpu";
        if crate::inference::discovery::test_ort_environment(test).is_none() {
            return;
        }
        let cuda = AccelerationConfig {
            provider: ExecutionProviderType::Cuda,
            device_id: 0,
        };
        let Err(error) = SlanetModel::from_file("missing.onnx", Some(&cuda), 1) else {
            panic!("a CUDA request built a SLANeXT session without CUDA");
        };
        assert!(error.to_string().contains("compiled without CUDA"), "{error}");
    }

    /// The `(row, col)` of each cell, then the row and column counts.
    fn laid_out(tokens: &[&str]) -> (Vec<(usize, usize)>, usize, usize) {
        let (cells, rows, columns) = place_cells(tokens);
        (cells.iter().map(|cell| (cell.row, cell.col)).collect(), rows, columns)
    }

    #[test]
    fn a_cell_after_a_column_span_starts_past_it() {
        let tokens = [
            "<tr>",
            "<td",
            " colspan=\"2\"",
            ">",
            "</td>",
            "<td>",
            "</td>",
            "</tr>",
            "<tr>",
            "<td>",
            "</td>",
            "<td>",
            "</td>",
            "<td>",
            "</td>",
            "</tr>",
        ];
        assert_eq!(laid_out(&tokens), (vec![(0, 0), (0, 2), (1, 0), (1, 1), (1, 2)], 2, 3));
    }

    #[test]
    fn a_row_below_a_row_span_skips_the_covered_column() {
        let tokens = [
            "<tr>",
            "<td",
            " rowspan=\"3\"",
            ">",
            "</td>",
            "<td>",
            "</td>",
            "<td",
            " rowspan=\"2\"",
            " colspan=\"2\"",
            ">",
            "</td>",
            "</tr>",
            "<tr>",
            "<td>",
            "</td>",
            "<td>",
            "</td>",
            "</tr>",
            "<tr>",
            "<td>",
            "</td>",
            "<td>",
            "</td>",
            "</tr>",
        ];
        assert_eq!(
            laid_out(&tokens),
            (vec![(0, 0), (0, 1), (0, 2), (1, 1), (1, 4), (2, 1), (2, 2)], 3, 5)
        );
    }

    #[test]
    fn preprocess_slanet_keeps_its_exact_tensor_values() {
        // 512x384 needs no resize, so every value is the normalised source pixel or the padding.
        let tensor = preprocess_slanet(&gradient(512, 384));
        for ((x, y), expected) in [
            ((0, 0), [0xc007_8bbd_u32, 0xc002_4924, 0xbfe6_f809]),
            ((3, 2), [0xc002_10e1, 0xc000_0b79, 0xbfe0_46ad]),
            ((511, 383), [0x3d23_1540, 0x3e40_2df0, 0x4028_f5c4]),
            ((0, 511), [0xc007_8bbd, 0xc002_4924, 0xbfe6_f809]),
        ] {
            let actual = [0, 1, 2].map(|c| tensor[[0, c, y, x]].to_bits());
            assert_eq!(actual, expected, "pixel ({x}, {y})");
        }
    }
}

//! Axial and radial shading rasterization and clipping.

use super::function_eval::{ResolvedGradientStop, evaluate_pdf_function_at, shading_gradient_stops};
use super::smask_transfer::obj_to_f32;
use super::{PageRenderer, SHADING_TRACE_TARGET, intersect_with_inherited};
use crate::content::graphics_state::GraphicsState;
use crate::document::PdfDocument;
use crate::error::Result;
use crate::object::Object;
use crate::rendering::mesh_shading::{MeshShadingSource, render_mesh_shading};
use crate::rendering::{device_bounds_miss_pixmap, device_bounds_rasterizable, guarded_mask_fill_path};
use std::collections::HashMap;
use tiny_skia::{PathBuilder, Pixmap, Transform};

impl PageRenderer {
    /// Render a shading pattern (gradient).
    pub(super) fn render_shading(
        &self,
        pixmap: &mut Pixmap,
        name: &str,
        transform: Transform,
        gs: &GraphicsState,
        resources: &Object,
        doc: &PdfDocument,
        clip_mask: Option<&tiny_skia::Mask>,
    ) -> Result<()> {
        // Look up shading resource. Retain the full resolved object — for
        // mesh shadings (Types 4-7) the geometry lives in the object's
        // stream body, which `as_dict()` alone would drop. ~keep
        let shading_obj = if let Object::Dictionary(res_dict) = resources {
            if let Some(shading_res) = res_dict.get("Shading") {
                let resolved = doc.resolve_borrowed(shading_res)?;
                if let Some(shadings) = resolved.as_dict() {
                    if let Some(sh_obj) = shadings.get(name) {
                        Some(doc.resolve_object(sh_obj)?)
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        let Some(shading_obj) = shading_obj.filter(|o| o.as_dict().is_some()) else {
            crate::diagnostics::diag_warn!(
                target: crate::LOG_TARGET_ROOT,
                operation = "render_shading",
                error_code = "missing_resource",
                "skipping missing shading resource"
            );
            return Ok(());
        };

        self.render_shading_object(pixmap, &shading_obj, transform, gs, doc, clip_mask)
    }

    /// Intersects the clip with a shading's own `/BBox` (Table 78), a temporary clip applied in
    /// addition to the current one. `None` keeps the caller's clip: no usable box, or a mask that
    /// cannot be allocated, must never paint less than the file asked for. The exception is a box
    /// that cannot be rasterised and lies wholly off the page, which excludes everything (§8.5.4)
    /// and yields an empty mask; a merely enormous box that still reaches the page restricts nothing.
    fn shading_bbox_mask(
        shading: &HashMap<String, Object>,
        pixmap: &Pixmap,
        transform: Transform,
        clip_mask: Option<&tiny_skia::Mask>,
    ) -> Option<tiny_skia::Mask> {
        let array = shading.get("BBox")?.as_array()?;
        if array.len() < 4 {
            return None;
        }
        let number = |i: usize| array.get(i).and_then(obj_to_f32);
        let (x0, y0, x1, y1) = (number(0)?, number(1)?, number(2)?, number(3)?);
        let rect = tiny_skia::Rect::from_ltrb(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1))?;

        let mut builder = PathBuilder::new();
        builder.push_rect(rect);
        let path = builder.finish()?;
        if !device_bounds_rasterizable(&path, transform) {
            if device_bounds_miss_pixmap(&path, transform, pixmap.width(), pixmap.height()) {
                return tiny_skia::Mask::new(pixmap.width(), pixmap.height());
            }
            return None;
        }

        let mut mask = tiny_skia::Mask::new(pixmap.width(), pixmap.height())?;
        guarded_mask_fill_path(&mut mask, &path, tiny_skia::FillRule::Winding, true, transform);
        if let Some(clip) = clip_mask {
            for (value, bound) in mask.data_mut().iter_mut().zip(clip.data().iter()) {
                *value = (*value).min(*bound);
            }
        }
        Some(mask)
    }

    /// Paints an already-resolved shading object. A shading pattern's shading is inline in the
    /// pattern dictionary rather than named in the `Shading` resource, so it enters here directly.
    pub(super) fn render_shading_object(
        &self,
        pixmap: &mut Pixmap,
        shading_obj: &Object,
        transform: Transform,
        gs: &GraphicsState,
        doc: &PdfDocument,
        clip_mask: Option<&tiny_skia::Mask>,
    ) -> Result<()> {
        let Some(shading) = shading_obj.as_dict().cloned() else {
            return Ok(());
        };
        let shading_obj = Some(shading_obj);

        let bbox_clip = Self::shading_bbox_mask(&shading, pixmap, transform, clip_mask);
        let clip_mask = bbox_clip.as_ref().or(clip_mask);

        let shading_type = shading.get("ShadingType").and_then(|o| o.as_integer()).unwrap_or(0);

        // Pre-resolve gradient endpoint colours through the resolution
        // pipeline for the shading types we migrate (axial=2, radial=3).
        // For both types the endpoint
        // colours live in the shading's `/Function` (Type 2 exponential
        // interpolation puts the endpoints directly in `/C0` and
        // `/C1`; Type 3 stitching wraps a sub-function whose first /
        // last sub-functions carry them). The current inline path reads
        // `/C0` and `/C1` raw and treats them as already-RGB, which
        // silently truncates DeviceCMYK to its first three components
        // and drops Separation tint-transform evaluation entirely. The
        // pipeline-resolved endpoints respect the shading dict's
        // `/ColorSpace`, so a Type 4 Separation `/C0` becomes the
        // function's actual output rather than a `1 - tint` fall-back.
        //
        // Types 1 (function-based) and 4-7 (mesh) carry per-point /
        // per-vertex colours, not endpoints; this wave does NOT migrate
        // them. They fall straight through to the existing inline path,
        // unmodified. ~keep
        let resolved_endpoints = if shading_type == 2 || shading_type == 3 {
            self.pipeline_resolve_shading_endpoints(&shading, gs, doc)
        } else {
            None
        };

        match shading_type {
            2 => self.render_axial_shading(pixmap, &shading, transform, gs, clip_mask, resolved_endpoints),
            3 => self.render_radial_shading(pixmap, &shading, transform, gs, clip_mask, resolved_endpoints),
            1 | 4 | 5 | 6 | 7 => {
                // Mesh (Types 4-7) and function-based (Type 1) shadings are
                // rasterised by the dedicated hand-written backend — they do
                // not map onto a tiny-skia gradient shader. Colours read from
                // the geometry stream (or produced by the shading's optional
                // `/Function`) are routed back through the standard §8.6
                // colour-space resolution path via this closure so DeviceN /
                // Separation / ICCBased colour spaces resolve identically to
                // the axial/radial endpoints. ~keep
                let Some(shading_obj) = shading_obj else {
                    return Ok(());
                };
                let resolved_cs = shading.get("ColorSpace").and_then(|o| doc.resolve_object(o).ok());
                let resolve_color = |comps: &[f32]| -> Option<(f32, f32, f32, f32)> {
                    let cs = resolved_cs.as_ref()?;
                    self.pipeline_resolve_components(doc, &self.color_spaces, cs, comps, gs.fill_alpha)
                };
                render_mesh_shading(
                    pixmap,
                    MeshShadingSource {
                        dictionary: &shading,
                        object: shading_obj,
                        shading_type,
                        document: doc,
                    },
                    transform,
                    clip_mask,
                    &resolve_color,
                )
            }
            _ => {
                crate::diagnostics::diag_warn!(
                    target: crate::LOG_TARGET_ROOT,
                    operation = "render_shading",
                    error_code = "unsupported_shading_type",
                    shading_type,
                    "skipping unsupported shading"
                );
                Ok(())
            }
        }
    }

    /// Resolve a Type 2 / Type 3 shading dictionary's colour ramp through
    /// the resolution pipeline, sampled across `/Domain`. The shading
    /// dict's `/ColorSpace` selects the colour space and `/Function`
    /// (type 0, 2 or 3) supplies the components. Returns `None` when a
    /// sample can't be resolved (missing `/Function`, unsupported function
    /// type, non-RGBA resolver output, etc.) — the caller falls back to
    /// a black-to-white ramp in that case.
    fn pipeline_resolve_shading_endpoints(
        &self,
        shading: &std::collections::HashMap<String, Object>,
        gs: &GraphicsState,
        doc: &PdfDocument,
    ) -> Option<Vec<ResolvedGradientStop>> {
        // The shading dict's `/ColorSpace` can be a Name (DeviceRGB,
        // CS1, ...) or an inline Array ([/Separation ... funcRef]).
        // Resolve indirect references so the helper sees the final
        // shape. ~keep
        let cs_obj = shading.get("ColorSpace")?;
        let resolved_cs = doc.resolve_object(cs_obj).ok()?;

        // Per ISO 32000-1 §8.7.4.5.3, axial/radial shadings carry a
        // `/Domain` array on the shading dict (default `[0 1]`) that
        // names the parameter range mapped to the gradient axis.
        // Geometric `t=0` evaluates the function at `Domain[0]` and
        // `t=1` evaluates it at `Domain[1]` — the endpoints aren't
        // necessarily `f(0)` and `f(1)`. ~keep
        let (domain0, domain1) = shading
            .get("Domain")
            .and_then(|o| o.as_array())
            .and_then(|arr| {
                let d0 = arr.first()?;
                let d1 = arr.get(1)?;
                let parse = |o: &Object| -> Option<f32> {
                    match o {
                        Object::Real(v) => Some(*v as f32),
                        Object::Integer(v) => Some(*v as f32),
                        _ => None,
                    }
                };
                Some((parse(d0)?, parse(d1)?))
            })
            .unwrap_or((0.0, 1.0));

        // §8.7.4.5.3 defines the colour at parametric distance t by the shading's function, not by
        // two endpoint colours: /C0 and /C1 are absent from a stitching function over sampled
        // sub-functions, and a sampled ramp need not be monotonic (white to near-black and back to
        // white has white at both ends). Sampling at 1/32 steps keeps the ramp's shape at far less
        // cost than per-pixel evaluation, and evaluating honours the stitching /Encode.
        let func_obj = shading.get("Function")?;
        let resolved_func = doc.resolve_object(func_obj).ok()?;
        const STOPS: usize = 33;
        let mut stops = Vec::with_capacity(STOPS);
        for i in 0..STOPS {
            let t = i as f32 / (STOPS - 1) as f32;
            let x = domain0 + (domain1 - domain0) * t;
            let comps = evaluate_pdf_function_at(doc, &resolved_func, x, 0)?;
            let rgba =
                self.pipeline_resolve_components(doc, &self.color_spaces, &resolved_cs, &comps, gs.fill_alpha)?;
            stops.push(ResolvedGradientStop { position: t, rgba });
        }
        Some(stops)
    }

    /// Render axial (linear) gradient shading (Type 2).
    ///
    /// `resolved_endpoints`, when `Some`, supplies the pre-resolved RGBA
    /// ramp (parametric position, colour) with `gs.fill_alpha` already
    /// folded in — the resolution-pipeline route produced by
    /// [`Self::pipeline_resolve_shading_endpoints`]. When `None`, the
    /// function falls back to a black-to-white default
    /// (the safety net the legacy inline path used as its outermost
    /// fallback before wave 5).
    fn render_axial_shading(
        &self,
        pixmap: &mut Pixmap,
        shading: &std::collections::HashMap<String, Object>,
        transform: Transform,
        gs: &GraphicsState,
        clip_mask: Option<&tiny_skia::Mask>,
        resolved_endpoints: Option<Vec<ResolvedGradientStop>>,
    ) -> Result<()> {
        let coords = shading.get("Coords").and_then(|o| o.as_array());
        let coords = match coords {
            Some(c) if c.len() >= 4 => c,
            _ => return Ok(()),
        };
        let get_f = |i: usize| -> f32 {
            match &coords[i] {
                Object::Real(v) => *v as f32,
                Object::Integer(v) => *v as f32,
                _ => 0.0,
            }
        };
        let (x0, y0, x1, y1) = (get_f(0), get_f(1), get_f(2), get_f(3));

        let extend = shading.get("Extend").and_then(|o| o.as_array());
        let (extend_start, extend_end) = if let Some(ext) = extend {
            let e0 = ext.get(0).map(|o| matches!(o, Object::Boolean(true))).unwrap_or(false);
            let e1 = ext.get(1).map(|o| matches!(o, Object::Boolean(true))).unwrap_or(false);
            (e0, e1)
        } else {
            (false, false)
        };

        // Build the two gradient-stop RGBAs from the pipeline's
        // pre-resolved endpoint pair. When the resolver cannot produce
        // an answer (missing /Function, unsupported sub-function type,
        // non-RGBA resolver output) fall back to the
        // black-to-white default that matches the legacy renderer's
        // safety net — render with sensible defaults rather than
        // panicking or rendering nothing. ~keep
        let ramp = shading_gradient_stops(resolved_endpoints, gs.fill_alpha);

        // The axis stays in shading space and the transform rides on the shader: mapping only the
        // endpoints would make the colour bands perpendicular to the axis on the page, which a
        // non-uniform scale or a skew in the CTM or pattern matrix does not preserve. ~keep
        let p0 = tiny_skia::Point { x: x0, y: y0 };
        let p1 = tiny_skia::Point { x: x1, y: y1 };

        // Per ISO 32000-1 §8.7.4.5.3 the `/Extend` array names whether
        // the gradient paints past its geometric endpoints with the
        // adjacent stop colour. tiny-skia's `SpreadMode::Pad` is the
        // `[true true]` behaviour. For the other three combinations
        // the area past the unwanted side must not be painted at all,
        // so we build an extra clip path from the gradient slab and
        // intersect it with the inherited `clip_mask`. ~keep
        let spread = tiny_skia::SpreadMode::Pad;

        // Build an axis-perpendicular slab clip when at least one side
        // is `false`. The slab is the strip between the two
        // perpendicular lines through `p0` and `p1`; for asymmetric
        // `/Extend`, one side of the strip is the page boundary, the
        // other is the perpendicular. ~keep
        let slab_clip_mask =
            build_axial_extend_clip(pixmap, transform, [p0, p1], [extend_start, extend_end], clip_mask);
        let effective_clip = slab_clip_mask.as_ref().or(clip_mask);

        let gradient = tiny_skia::LinearGradient::new(
            tiny_skia::Point { x: p0.x, y: p0.y },
            tiny_skia::Point { x: p1.x, y: p1.y },
            ramp,
            spread,
            transform,
        );

        if let Some(shader) = gradient {
            let mut paint = tiny_skia::Paint::default();
            paint.shader = shader;
            paint.anti_alias = true;
            paint.blend_mode = crate::rendering::pdf_blend_mode_to_skia(&gs.blend_mode);

            let rect = tiny_skia::Rect::from_xywh(0.0, 0.0, pixmap.width() as f32, pixmap.height() as f32).unwrap();
            let path = PathBuilder::from_rect(rect);
            pixmap.fill_path(
                &path,
                &paint,
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                effective_clip,
            );
            tracing::trace!(
                target: SHADING_TRACE_TARGET,
                "Rendered axial gradient from ({:.1},{:.1}) to ({:.1},{:.1})",
                p0.x,
                p0.y,
                p1.x,
                p1.y
            );
        }

        Ok(())
    }

    /// Render radial gradient shading (Type 3).
    ///
    /// `resolved_endpoints`, when `Some`, supplies the pre-resolved RGBA
    /// ramp (parametric position, colour) with `gs.fill_alpha` already
    /// folded in — the resolution-pipeline route produced by
    /// [`Self::pipeline_resolve_shading_endpoints`]. When `None`, the
    /// function falls back to a black-to-white default (the safety net
    /// the legacy inline path used as its outermost fallback before
    /// wave 5).
    fn render_radial_shading(
        &self,
        pixmap: &mut Pixmap,
        shading: &std::collections::HashMap<String, Object>,
        transform: Transform,
        gs: &GraphicsState,
        clip_mask: Option<&tiny_skia::Mask>,
        resolved_endpoints: Option<Vec<ResolvedGradientStop>>,
    ) -> Result<()> {
        let coords = shading.get("Coords").and_then(|o| o.as_array());
        let coords = match coords {
            Some(c) if c.len() >= 6 => c,
            _ => return Ok(()),
        };
        let get_f = |i: usize| -> f32 {
            match &coords[i] {
                Object::Real(v) => *v as f32,
                Object::Integer(v) => *v as f32,
                _ => 0.0,
            }
        };
        let (x0, y0, r0, x1, y1, r1) = (get_f(0), get_f(1), get_f(2), get_f(3), get_f(4), get_f(5));

        let extend = shading.get("Extend").and_then(|o| o.as_array());
        let (extend_start, extend_end) = if let Some(ext) = extend {
            let e0 = ext.first().map(|o| matches!(o, Object::Boolean(true))).unwrap_or(false);
            let e1 = ext.get(1).map(|o| matches!(o, Object::Boolean(true))).unwrap_or(false);
            (e0, e1)
        } else {
            (false, false)
        };

        let ramp = shading_gradient_stops(resolved_endpoints, gs.fill_alpha);

        // Per ISO 32000-1 §8.7.4.5.4, the radial gradient interpolates
        // between two circles `(x0, y0, r0)` (the inner / start circle,
        // mapped to the function value at the gradient's `Domain[0]`)
        // and `(x1, y1, r1)` (the outer / end circle, mapped to
        // `Domain[1]`). When `(x0, y0) == (x1, y1)` and `r0 == 0` the
        // result is a familiar centred radial; non-concentric inputs
        // produce off-centre / cone gradients that real PDFs use for
        // highlight, spotlight, and lens effects. ~keep
        let center0 = tiny_skia::Point { x: x0, y: y0 };
        let center1 = tiny_skia::Point { x: x1, y: y1 };
        let (radius0, radius1) = (r0, r1);

        // Per ISO 32000-1 §8.7.4.5.4 the `/Extend` array names whether
        // the gradient paints past the start (inner) and end (outer)
        // circles with the adjacent stop colour. tiny-skia's
        // `SpreadMode::Pad` is the `[true true]` behaviour; for any
        // `false` side we need an explicit clip. For the common
        // `r0 < r1` case `Extend[1]=false` clips outside the outer
        // circle and `Extend[0]=false` clips inside the inner circle. ~keep
        let radial_clip_mask = build_radial_extend_clip(
            pixmap,
            transform,
            (center0, radius0),
            (center1, radius1),
            extend_start,
            extend_end,
            clip_mask,
        );
        let effective_clip = radial_clip_mask.as_ref().or(clip_mask);

        let gradient = tiny_skia::RadialGradient::new(
            tiny_skia::Point {
                x: center0.x,
                y: center0.y,
            },
            radius0, // start_radius (inner circle, in shading space) ~keep
            tiny_skia::Point {
                x: center1.x,
                y: center1.y,
            },
            radius1, // end_radius (outer circle, in shading space) ~keep
            ramp,
            tiny_skia::SpreadMode::Pad,
            transform,
        );

        if let Some(shader) = gradient {
            let mut paint = tiny_skia::Paint::default();
            paint.shader = shader;
            paint.anti_alias = true;
            paint.blend_mode = crate::rendering::pdf_blend_mode_to_skia(&gs.blend_mode);
            let rect = tiny_skia::Rect::from_xywh(0.0, 0.0, pixmap.width() as f32, pixmap.height() as f32).unwrap();
            let path = PathBuilder::from_rect(rect);
            pixmap.fill_path(
                &path,
                &paint,
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                effective_clip,
            );
            tracing::trace!(
                target: SHADING_TRACE_TARGET,
                "Rendered radial gradient from ({:.1},{:.1}) r={:.1} to ({:.1},{:.1}) r={:.1}",
                center0.x,
                center0.y,
                radius0,
                center1.x,
                center1.y,
                radius1,
            );
        }

        Ok(())
    }
}

/// Build a `tiny_skia::Mask` that clips an axial shading to the
/// gradient slab defined by `/Extend`. Returns `None` for the
/// `[true true]` case (no clipping needed beyond the inherited
/// `clip_mask`, which the caller handles directly).
///
/// The slab is the strip between the two lines perpendicular to the
/// axis through `p0` and `p1`. Asymmetric extends paint the strip
/// plus one half-plane past the extended end. The returned mask is
/// the intersection of the slab with the inherited `clip_mask`.
fn build_axial_extend_clip(
    pixmap: &Pixmap,
    transform: Transform,
    [p0, p1]: [tiny_skia::Point; 2],
    [extend_start, extend_end]: [bool; 2],
    inherited: Option<&tiny_skia::Mask>,
) -> Option<tiny_skia::Mask> {
    if extend_start && extend_end {
        return None;
    }

    let w = pixmap.width() as f32;
    let h = pixmap.height() as f32;

    // Axis vector (device-space) and unit-normal perpendicular. A
    // degenerate axis (p0 ≈ p1) collapses to a zero-area gradient; no
    // valid slab can be constructed, so skip the extra clip and let
    // the inherited mask carry through. ~keep
    let dx = p1.x - p0.x;
    let dy = p1.y - p0.y;
    let len = (dx * dx + dy * dy).sqrt();
    if !len.is_finite() || len < 1.0e-6 {
        return None;
    }
    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;

    // Far perpendicular extent — large enough to cover the pixmap
    // diagonal from any axis position. Using 4× the diagonal stays
    // robust against off-page axis endpoints. The slab is built in shading
    // space, so the diagonal is carried back through the inverse transform. ~keep
    let inverse = transform.invert()?;
    let to_shading = inverse.sx.abs() + inverse.kx.abs() + inverse.ky.abs() + inverse.sy.abs();
    let diag = (w * w + h * h).sqrt() * to_shading;
    let far_perp = 4.0 * diag;

    // The "axis-direction" extent must reach past the pixmap from
    // either endpoint when /Extend on that side is true. Same 4×
    // diagonal margin keeps the test robust. ~keep
    let far_axis_start = if extend_start { 4.0 * diag } else { 0.0 };
    let far_axis_end = if extend_end { 4.0 * diag } else { 0.0 };

    // Four corners of the slab polygon, walking
    // (start_minus_perp, start_plus_perp, end_plus_perp, end_minus_perp)
    // so the polygon is convex / non-self-intersecting. ~keep
    let start_x = p0.x - far_axis_start * ux;
    let start_y = p0.y - far_axis_start * uy;
    let end_x = p1.x + far_axis_end * ux;
    let end_y = p1.y + far_axis_end * uy;
    let mut pb = PathBuilder::new();
    pb.move_to(start_x - far_perp * px, start_y - far_perp * py);
    pb.line_to(start_x + far_perp * px, start_y + far_perp * py);
    pb.line_to(end_x + far_perp * px, end_y + far_perp * py);
    pb.line_to(end_x - far_perp * px, end_y - far_perp * py);
    pb.close();
    let path = pb.finish()?;

    let mut mask = tiny_skia::Mask::new(pixmap.width(), pixmap.height())?;
    guarded_mask_fill_path(&mut mask, &path, tiny_skia::FillRule::Winding, true, transform);
    Some(intersect_with_inherited(mask, inherited))
}

/// Build a `tiny_skia::Mask` that clips a radial shading to the
/// gradient region defined by `/Extend`. Returns `None` for the
/// `[true true]` case.
///
/// Strategy for the common `r0 < r1` case:
/// * `Extend[1] = false` → exclude pixels outside the outer circle.
/// * `Extend[0] = false` → exclude pixels inside the inner circle
///   (forms an annulus when combined with the outer exclusion).
fn build_radial_extend_clip(
    pixmap: &Pixmap,
    transform: Transform,
    start: (tiny_skia::Point, f32),
    end: (tiny_skia::Point, f32),
    extend_start: bool,
    extend_end: bool,
    inherited: Option<&tiny_skia::Mask>,
) -> Option<tiny_skia::Mask> {
    if extend_start && extend_end {
        return None;
    }

    let (c0, r0) = start;
    let (c1, r1) = end;

    // For non-concentric circles the spec's family-of-circles cone
    // shape is more complex than a simple annulus; the best-effort
    // approximation here is the union of the disks at each end. This
    // captures the common "spotlight" pattern (small inner point,
    // large outer circle) without painting outside the outer circle.
    //
    // When `Extend[0] = false` we also exclude the inner disk
    // (subtract it via an even-odd fill rule). ~keep
    let mut mask = tiny_skia::Mask::new(pixmap.width(), pixmap.height())?;

    let outer_in_device_space = extend_end;
    let outer_path = {
        let mut pb = PathBuilder::new();
        if !extend_end {
            // Outer boundary is the outer circle plus the inner
            // circle padded outward (for the inner-padded extend-true
            // case we just use the outer circle). ~keep
            pb.push_circle(c1.x, c1.y, r1.max(1.0e-3));
        } else {
            // No outer-side clip: the outer boundary is the full
            // pixmap rectangle. ~keep
            let rect = tiny_skia::Rect::from_xywh(0.0, 0.0, pixmap.width() as f32, pixmap.height() as f32)?;
            pb.push_rect(rect);
        }
        pb.finish()?
    };
    guarded_mask_fill_path(
        &mut mask,
        &outer_path,
        tiny_skia::FillRule::Winding,
        true,
        if outer_in_device_space {
            Transform::identity()
        } else {
            transform
        },
    );

    if !extend_start && r0 > 1.0e-3 {
        // Subtract the inner disk by painting black into the mask.
        // tiny-skia's `Mask` is a single-channel u8 buffer; "subtract"
        // by filling the inner path into a fresh inner-mask and then
        // multiplying mask by (1 - inner_mask). ~keep
        let mut inner_mask = tiny_skia::Mask::new(pixmap.width(), pixmap.height())?;
        let mut pb = PathBuilder::new();
        pb.push_circle(c0.x, c0.y, r0);
        if let Some(inner_path) = pb.finish() {
            guarded_mask_fill_path(
                &mut inner_mask,
                &inner_path,
                tiny_skia::FillRule::Winding,
                true,
                transform,
            );
            let outer_data = mask.data_mut();
            let inner_data = inner_mask.data();
            for i in 0..outer_data.len() {
                let outside_inner = 255u32 - inner_data[i] as u32;
                outer_data[i] = ((outer_data[i] as u32 * outside_inner) / 255) as u8;
            }
        }
    }

    Some(intersect_with_inherited(mask, inherited))
}

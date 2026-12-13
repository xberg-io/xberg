//! Overprint, CMYK composition and spot-colour sidecar mirroring around each paint operation.

use super::*;

impl PageRenderer {
    /// Take a snapshot of `pixmap` if the graphics state has an active
    /// `/SMask`. The caller paints normally, then calls
    /// [`Self::apply_smask_after_paint`] with the snapshot to modulate
    /// the painted contribution by the soft mask. Returns `None` when
    /// the gs has no soft mask, so the caller takes the no-op branch.
    pub(super) fn smask_snapshot(&self, pixmap: &Pixmap, gs: &GraphicsState) -> Option<RgbaSnapshot> {
        if gs.smask.is_some() {
            Some(RgbaSnapshot::full(pixmap))
        } else {
            None
        }
    }

    /// Companion to [`Self::smask_snapshot`] for the spot-lane sidecar.
    /// When the graphics state has an active `/SMask` AND the sidecar
    /// is allocated, return a flat snapshot of every spot plane so the
    /// SMask attenuation path can blend `m·post_mirror + (1-m)·pre`
    /// per pixel per lane.
    ///
    /// ISO 32000-1 §11.3.3 + §11.7.3: "Only a single shape value and
    /// opacity value shall be maintained at each point in the computed
    /// group results; they shall apply to both process and spot colour
    /// components." The pixmap's RGB lanes receive the SMask alpha
    /// attenuation via [`Self::apply_smask_after_paint`]; the spot
    /// lanes need the same attenuation against their pre-paint state so
    /// the lane composes at the spec-correct effective alpha.
    pub(super) fn smask_spot_snapshot(&self, gs: &GraphicsState) -> Option<Vec<u8>> {
        gs.smask.as_ref()?;
        let sidecar = self.cmyk_sidecar.as_ref()?;
        Some(sidecar.spot_state().to_vec())
    }

    pub(super) fn paint_mask_snapshots(
        &mut self,
        pixmap: &Pixmap,
        gs: &GraphicsState,
    ) -> Result<Option<PaintMaskSnapshots>> {
        if gs.smask.is_none() {
            return Ok(None);
        }
        let group = self.knockout_resources.active();
        let bytes = (|| {
            let mut bytes = pixmap.data().len();
            if let Some(sidecar) = self.cmyk_sidecar.as_ref() {
                bytes = bytes.checked_add(sidecar.spot_state().len())?;
                if group {
                    bytes = bytes.checked_add(sidecar.cmyk().len())?;
                }
            }
            if let Some(shape) = self.knockout_shape.as_ref() {
                bytes = bytes.checked_add(shape.allocation_bytes()?)?;
            }
            Some(bytes)
        })();
        let track_mask = group
            || (self.source_image_budget.is_some()
                && self
                    .cmyk_sidecar
                    .as_ref()
                    .is_some_and(|sidecar| !sidecar.spot_names().is_empty()));
        let workspace = if track_mask {
            Some(self.knockout_resources.reserve(bytes)?)
        } else {
            None
        };
        Ok(Some(PaintMaskSnapshots {
            rgba: self.smask_snapshot(pixmap, gs).expect("checked mask state"),
            spots: self.smask_spot_snapshot(gs),
            process: if group {
                self.cmyk_sidecar.as_ref().map(|sidecar| sidecar.cmyk().to_vec())
            } else {
                None
            },
            shape: self.knockout_shape.clone(),
            _workspace: workspace,
        }))
    }

    /// Predicate: should the CMYK compose-before-convert path fire for
    /// the current paint operator? Per ISO 32000-1:2008 §11.4 + Annex G,
    /// transparency compositing happens in the source colour space and
    /// the OutputIntent ICC conversion happens at display. When all of
    /// the following hold, the spec-correct rendering requires composing
    /// in CMYK before converting through the ICC profile:
    ///
    /// * The active colour on the relevant side is genuine CMYK
    ///   (`gs.fill_color_cmyk` / `gs.stroke_color_cmyk` populated).
    /// * The graphics state declares non-trivial transparency: alpha
    ///   below 1.0, a non-Normal blend mode, or an active soft mask.
    /// * A CMYK OutputIntent ICC profile is available (otherwise the
    ///   additive-clamp fallback is linear, so convert-first and
    ///   compose-first are byte-identical and we save the work).
    ///
    /// Returns `true` only when every condition is met so the no-op
    /// branch is the cheapest possible test: a single ICC-profile
    /// lookup + a few `gs` field reads.
    pub(super) fn cmyk_compose_active(&self, gs: &GraphicsState, doc: &PdfDocument, fill_side: bool) -> bool {
        let has_cmyk = if fill_side {
            gs.fill_color_cmyk.is_some()
        } else {
            gs.stroke_color_cmyk.is_some()
        };
        if !has_cmyk {
            return false;
        }
        // ISO 32000-1 §11.7.4.3: when overprint is active the
        // CompatibleOverprint blend function takes over the per-channel
        // composition (`α · B(c_b, c_s) + (1 - α) · c_b`). Running the
        // compose-first helper additionally would double-touch the
        // sidecar and corrupt the OPM=1 preserve-on-zero rule (compose
        // would write `(1-α)·c_b`, then overprint would read that as
        // the new backdrop). The overprint helper handles compose
        // itself for overprint paints. ~keep
        let overprint = if fill_side {
            gs.fill_overprint
        } else {
            gs.stroke_overprint
        };
        if overprint {
            return false;
        }
        let alpha = if fill_side { gs.fill_alpha } else { gs.stroke_alpha };
        let non_trivial = alpha < 1.0 || gs.blend_mode != "Normal" || gs.smask.is_some();
        if !non_trivial {
            return false;
        }
        doc.output_intent_cmyk_profile().is_some()
    }

    /// Snapshot the pixmap when [`Self::cmyk_compose_active`] returns
    /// true. The caller paints normally with the tiny_skia rasteriser
    /// (which renders CMYK→RGB-via-ICC then alpha-blends in RGB — the
    /// convert-first path), then hands the snapshot to
    /// [`Self::apply_cmyk_compose_after_paint`] to overwrite the
    /// painted region with the compose-first result.
    pub(super) fn cmyk_compose_snapshot(
        &self,
        pixmap: &Pixmap,
        gs: &GraphicsState,
        doc: &PdfDocument,
        fill_side: bool,
    ) -> Option<Vec<u8>> {
        if self.cmyk_compose_active(gs, doc, fill_side) {
            Some(pixmap.data().to_vec())
        } else {
            None
        }
    }

    /// Snapshot the pixmap when the spot-lane mirror is about to fire.
    /// Returns `Some(pixmap_bytes)` when the sidecar is allocated AND
    /// the active side has at least one spot ink in the sidecar's
    /// discovered spot set; `None` otherwise. The mirror helper
    /// (`mirror_spot_paint_into_sidecar_with_coverage`) uses the
    /// snapshot to recover painted-pixel positions via a snapshot-vs-
    /// post-paint diff when the caller has no pre-rasterised coverage
    /// mask. Path-paint callers pass the pre-rasterised coverage
    /// directly and ignore the snapshot's diff role.
    pub(super) fn spot_paint_snapshot(&self, pixmap: &Pixmap, gs: &GraphicsState, fill_side: bool) -> Option<Vec<u8>> {
        if !self.spot_paint_active(gs, fill_side) {
            return None;
        }
        Some(pixmap.data().to_vec())
    }

    /// Snapshot the pixmap when the CMYK sidecar plane is present and
    /// the paint side carries a CMYK colour. The plane mirror runs at
    /// every CMYK paint (opaque or transparent) so the sidecar stays
    /// in sync with the page's plate state. The mirror helper
    /// `mirror_cmyk_paint_into_sidecar` consumes the snapshot + post-
    /// paint pixmap to identify the painted region and writes updated
    /// CMYK quadruples at those pixels.
    pub(super) fn cmyk_sidecar_snapshot(
        &self,
        pixmap: &Pixmap,
        gs: &GraphicsState,
        fill_side: bool,
    ) -> Option<Vec<u8>> {
        self.cmyk_sidecar.as_ref()?;
        let has_cmyk = if fill_side {
            gs.fill_color_cmyk.is_some()
        } else {
            gs.stroke_color_cmyk.is_some()
        };
        if !has_cmyk {
            return None;
        }
        Some(pixmap.data().to_vec())
    }

    /// After a CMYK paint (opaque or transparent), write updated CMYK
    /// quadruples to the sidecar plane at painted pixels. The
    /// effective coverage is recovered from the snapshot vs post-paint
    /// pixmap diff so AA-edge pixels carry the correct partial CMYK.
    /// Skipped silently when the sidecar is None (detection-OFF) or
    /// when the painted-pixel-recovery cannot proceed (e.g. the
    /// rasteriser produced no observable diff).
    ///
    /// Called only when the paint is OPAQUE (no transparency
    /// composition needed). For transparent paints, the compose-first
    /// path is the source of truth for sidecar updates — it already
    /// mirrors the composed quadruple after compositing.
    ///
    /// For overprint paints, sidecar update happens inside
    /// [`Self::apply_overprint_after_paint`] which handles plate
    /// merging.
    pub(super) fn mirror_cmyk_paint_into_sidecar(
        &mut self,
        pixmap: &Pixmap,
        snapshot: &[u8],
        gs: &GraphicsState,
        doc: &PdfDocument,
        fill_side: bool,
    ) {
        let (sc, sm, sy, sk) = if fill_side {
            match gs.fill_color_cmyk {
                Some(v) => v,
                None => return,
            }
        } else {
            match gs.stroke_color_cmyk {
                Some(v) => v,
                None => return,
            }
        };

        // Skip when compose-first or overprint paths handle the
        // sidecar update themselves. Those paths run within their
        // own `apply_*_after_paint` helpers and write composed /
        // merged CMYK directly. ~keep
        let alpha = if fill_side { gs.fill_alpha } else { gs.stroke_alpha };
        let overprint = if fill_side {
            gs.fill_overprint
        } else {
            gs.stroke_overprint
        };
        let transparent = alpha < 1.0 || gs.blend_mode != "Normal" || gs.smask.is_some();
        if transparent || overprint {
            return;
        }

        // For opaque CMYK paints the post-paint RGB came through the
        // ICC convert-first (or additive-clamp fallback) path. To
        // detect painted pixels we look at the snapshot vs post-paint
        // diff; for AA-edge pixels we need to recover the effective
        // coverage so the sidecar carries the right partial-coverage
        // CMYK. ~keep
        let src_rgb_ic = {
            let c_u8 = (sc.clamp(0.0, 1.0) * 255.0).round() as u8;
            let m_u8 = (sm.clamp(0.0, 1.0) * 255.0).round() as u8;
            let y_u8 = (sy.clamp(0.0, 1.0) * 255.0).round() as u8;
            let k_u8 = (sk.clamp(0.0, 1.0) * 255.0).round() as u8;
            if let Some(profile) = doc.output_intent_cmyk_profile() {
                let intent = crate::color::RenderingIntent::from_pdf_name(&gs.rendering_intent);
                let transform = self.icc_transform_cache.get_or_build(&profile, intent);
                let rgb = transform.convert_cmyk_pixel(c_u8, m_u8, y_u8, k_u8);
                [rgb[0] as f32 / 255.0, rgb[1] as f32 / 255.0, rgb[2] as f32 / 255.0]
            } else {
                let (r, g, b) = cmyk_to_rgb(sc, sm, sy, sk);
                [r, g, b]
            }
        };

        let post = pixmap.data();
        let plane = match self.cmyk_sidecar.as_mut() {
            Some(s) => s.cmyk_mut(),
            None => return,
        };
        debug_assert_eq!(post.len(), snapshot.len());
        debug_assert_eq!(post.len(), plane.len());

        for px in 0..(post.len() / 4) {
            let off = px * 4;
            let painted = post[off] != snapshot[off]
                || post[off + 1] != snapshot[off + 1]
                || post[off + 2] != snapshot[off + 2]
                || post[off + 3] != snapshot[off + 3];
            if !painted {
                continue;
            }

            // Recover effective coverage c from the source-over blend
            // on the channel with maximum |snap - src|. ~keep
            let snap_r = snapshot[off] as f32 / 255.0;
            let snap_g = snapshot[off + 1] as f32 / 255.0;
            let snap_b = snapshot[off + 2] as f32 / 255.0;
            let post_r = post[off] as f32 / 255.0;
            let post_g = post[off + 1] as f32 / 255.0;
            let post_b = post[off + 2] as f32 / 255.0;

            let diffs = [
                (snap_r - src_rgb_ic[0]).abs(),
                (snap_g - src_rgb_ic[1]).abs(),
                (snap_b - src_rgb_ic[2]).abs(),
            ];
            let (max_idx, max_diff) = diffs
                .iter()
                .enumerate()
                .fold((0usize, 0.0_f32), |acc, (i, &v)| if v > acc.1 { (i, v) } else { acc });
            let coverage = if max_diff > 1.0 / 255.0 {
                let (snap_ch, post_ch, src_ch) = match max_idx {
                    0 => (snap_r, post_r, src_rgb_ic[0]),
                    1 => (snap_g, post_g, src_rgb_ic[1]),
                    _ => (snap_b, post_b, src_rgb_ic[2]),
                };
                ((snap_ch - post_ch) / (snap_ch - src_ch)).clamp(0.0, 1.0)
            } else {
                1.0
            };

            let dc = plane[off] as f32 / 255.0;
            let dm = plane[off + 1] as f32 / 255.0;
            let dy = plane[off + 2] as f32 / 255.0;
            let dk = plane[off + 3] as f32 / 255.0;

            let mc = coverage * sc + (1.0 - coverage) * dc;
            let mm = coverage * sm + (1.0 - coverage) * dm;
            let my = coverage * sy + (1.0 - coverage) * dy;
            let mk = coverage * sk + (1.0 - coverage) * dk;

            plane[off] = (mc.clamp(0.0, 1.0) * 255.0).round() as u8;
            plane[off + 1] = (mm.clamp(0.0, 1.0) * 255.0).round() as u8;
            plane[off + 2] = (my.clamp(0.0, 1.0) * 255.0).round() as u8;
            plane[off + 3] = (mk.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }

    /// Recompute every painted pixel through the §11.4 compose-first
    /// rule. The naive paint path converted CMYK→RGB through the
    /// OutputIntent ICC before alpha-blending; under a non-linear ICC
    /// (input curves != identity), `ICC(α·A + (1-α)·B) ≠ α·ICC(A) +
    /// (1-α)·ICC(B)`, so the convert-first result diverges from the
    /// spec-correct compose-first value. This helper recovers the
    /// effective coverage from the post-paint RGB (using the convert-
    /// first source RGB the rasteriser actually wrote) and replaces the
    /// pixel with `ICC(α·source_cmyk + (1-α)·snapshot_cmyk)`, where
    /// `snapshot_cmyk` comes from inverting the snapshot RGB through
    /// the additive-clamp formula. The inversion is exact when the
    /// snapshot was produced by an additive-clamp paint (the
    /// no-transparency baseline) and is the same lossy approximation
    /// the composite overprint path admits when the backdrop went
    /// through a non-trivial ICC.
    ///
    /// Alpha channel is preserved from the post-paint pixmap because
    /// the alpha composition rule is the same in either ordering
    /// (`α_out = c·α_src + (1-c·α_src)·α_dst`).
    /// Rasterise a fill path to a coverage byte buffer when the CMYK
    /// sidecar is active. Returns `None` when the sidecar is
    /// detection-OFF — the diff-driven compose-first path is the
    /// only one used in that case and a coverage mask would be
    /// unused work.
    pub(super) fn rasterise_fill_coverage(
        &self,
        path: &tiny_skia::Path,
        transform: Transform,
        fill_rule: tiny_skia::FillRule,
        clip: Option<&tiny_skia::Mask>,
    ) -> Option<Vec<u8>> {
        let (w, h) = self.coverage_dimensions()?;
        let mut mask = tiny_skia::Mask::new(w, h)?;
        guarded_mask_fill_path(&mut mask, path, fill_rule, true, transform);
        let mut buf = mask.take();
        // Knockout shape must use the same multiplicative clip as the raster paint. ~keep
        if let Some(c) = clip {
            for (b, cv) in buf.iter_mut().zip(c.data().iter()) {
                *b = if self.knockout_shape.is_some() {
                    ((u32::from(*b) * u32::from(*cv) + 127) / 255) as u8
                } else {
                    (*b).min(*cv)
                };
            }
        }
        Some(buf)
    }

    /// Rasterise a stroke path to a coverage byte buffer. Mirror of
    /// [`Self::rasterise_fill_coverage`] for the stroke-side compose-
    /// first / overprint paths. tiny_skia's `Mask` does not expose
    /// `stroke_path` directly, so this routes through a scratch
    /// alpha-only `Pixmap`: paint the stroke with full-alpha black,
    /// then extract the alpha channel as the coverage buffer.
    pub(super) fn rasterise_stroke_coverage(
        &self,
        path: &tiny_skia::Path,
        transform: Transform,
        gs: &GraphicsState,
        clip: Option<&tiny_skia::Mask>,
    ) -> Option<Vec<u8>> {
        let (w, h) = self.coverage_dimensions()?;
        let mut scratch = Pixmap::new(w, h)?;
        let dash = if !gs.dash_pattern.0.is_empty() {
            tiny_skia::StrokeDash::new(gs.dash_pattern.0.clone(), gs.dash_pattern.1)
        } else {
            None
        };
        let stroke = tiny_skia::Stroke {
            width: gs.line_width,
            line_cap: match gs.line_cap {
                1 => tiny_skia::LineCap::Round,
                2 => tiny_skia::LineCap::Square,
                _ => tiny_skia::LineCap::Butt,
            },
            line_join: match gs.line_join {
                1 => tiny_skia::LineJoin::Round,
                2 => tiny_skia::LineJoin::Bevel,
                _ => tiny_skia::LineJoin::Miter,
            },
            miter_limit: gs.miter_limit,
            dash,
        };
        let mut paint = tiny_skia::Paint::default();
        paint.set_color(tiny_skia::Color::from_rgba8(0, 0, 0, 255));
        paint.anti_alias = true;
        guarded_stroke_path(&mut scratch, path, &paint, &stroke, transform, clip);
        let buf: Vec<u8> = scratch.data().as_chunks::<4>().0.iter().map(|px| px[3]).collect();
        Some(buf)
    }

    /// Build a coverage-only `GraphicsState` clone from `gs`. The clone
    /// forces full opacity (`fill_alpha` / `stroke_alpha` = 1.0),
    /// `/Normal` blend, and opaque-black fill colour. Re-running a paint
    /// with this gs into a fresh transparent scratch pixmap produces an
    /// alpha channel that equals geometry coverage at every pixel — the
    /// same per-pixel coverage `tiny_skia::Mask::fill_path` and the
    /// stroke-side scratch-Pixmap helper produce for path-side coverage.
    /// The caller extracts the alpha channel via
    /// [`Self::extract_alpha_as_coverage`].
    ///
    /// `gs.render_mode` is preserved verbatim. ISO 32000-1 §9.3.6 text
    /// rendering mode 3 ("neither fill nor stroke; add to path for
    /// clipping") produces no visible mark, and under the §11.3.3
    /// single shape/opacity per pixel rule the spot lane must see no
    /// mark either (§11.7.3 composes the spot lane with the same shape
    /// / opacity as the page). The text rasteriser already collapses
    /// the paint to fully transparent for `render_mode == 3` (see
    /// `text_rasterizer.rs` — `paint.set_color(rgba 0,0,0,0)`), so the
    /// scratch alpha channel correctly resolves to zero coverage and no
    /// spot lane write fires. Overriding `render_mode` to 0 here would
    /// paint visible glyphs into the coverage scratch while the visible
    /// pixmap shows nothing, leaking a spurious spot-lane write.
    pub(super) fn coverage_only_gs(gs: &GraphicsState) -> GraphicsState {
        let mut cov = gs.clone();
        cov.fill_alpha = 1.0;
        cov.stroke_alpha = 1.0;
        cov.blend_mode = "Normal".to_string();
        cov.fill_color_rgb = (0.0, 0.0, 0.0);
        cov.stroke_color_rgb = (0.0, 0.0, 0.0);
        // Strip SMask so the scratch render doesn't kick off a
        // recursive SMask compose with a different geometry. ~keep
        cov.smask = None;
        // Force a fill-producing render mode. The visible mode may be 7
        // (clip-only) or 3 (invisible), both of which the text rasteriser
        // deliberately paints with transparent paint (WS1.5) — routing the
        // coverage render through those modes would yield an empty silhouette
        // and silently drop the clip. Mode 0 fills the glyph body opaquely,
        // which is exactly the coverage the clip accumulation needs. ~keep
        cov.render_mode = 0;
        cov
    }

    /// Extract the alpha channel from a pixmap as a byte buffer. The
    /// alpha encodes per-pixel coverage when the pixmap was painted
    /// with opaque-black paint and `BlendMode::SourceOver` on a fresh
    /// transparent backdrop — both glyph fills, image blits, and
    /// shading paints obey that contract through the existing
    /// rasterisers when the gs has `fill_alpha = 1.0` and
    /// `blend_mode = "Normal"`. Per pixel: `alpha == 255` is fully
    /// covered, `alpha == 0` is uncovered, intermediate values carry
    /// AA-edge partial coverage. The buffer is then handed to the
    /// spot-mirror's coverage-aware path verbatim.
    pub(super) fn extract_alpha_as_coverage(pixmap: &Pixmap) -> Vec<u8> {
        pixmap.data().as_chunks::<4>().0.iter().map(|px| px[3]).collect()
    }

    /// WS1.5b — union a clip-mode (`Tr` 4–7) `Tj` / `'` / `"` show's glyph
    /// outlines into the text-clip accumulator.
    ///
    /// `accum` is a page-sized scratch pixmap whose alpha channel holds the
    /// accumulated glyph silhouette for the enclosing `BT`…`ET` block; it is
    /// created lazily on the first clip-mode show so modes 0–3 never allocate
    /// it. Glyphs are laid down with [`Self::coverage_only_gs`] (opaque black,
    /// `SourceOver`), so each show's outlines union with the previous ones in
    /// place — exactly the "add to the current clip path" semantics of ISO
    /// 32000-1 §9.4.1. [`Self::coverage_only_gs`] forces fill mode 0 so the
    /// glyph bodies rasterise opaquely even when the visible mode is 7
    /// (clip-only) or 3 (invisible), which the rasteriser paints transparent.
    /// The inherited clip is intentionally *not* applied here; the final `ET`
    /// intersection folds the silhouette into the live clip.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn accumulate_text_clip_tj(
        &self,
        accum: &mut Option<Pixmap>,
        width: u32,
        height: u32,
        text: &[u8],
        transform: Transform,
        gs: &GraphicsState,
        resources: &Object,
        doc: &PdfDocument,
    ) {
        if accum.is_none() {
            *accum = Pixmap::new(width, height);
        }
        let Some(scratch) = accum.as_mut() else {
            return;
        };
        let cov_gs = Self::coverage_only_gs(gs);
        // Coverage raster is permitted to fail silently — the visible-paint
        // call for the same show already surfaces any real error, and a
        // missing silhouette simply means no clip contribution. ~keep
        let _ = self.text_rasterizer.render_text(
            scratch,
            text,
            transform,
            &cov_gs,
            None,
            resources,
            doc,
            None,
            &self.fonts,
        );
    }

    /// WS1.5b — `TJ` positioning-array counterpart of
    /// [`Self::accumulate_text_clip_tj`]. Same contract.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn accumulate_text_clip_tj_array(
        &self,
        accum: &mut Option<Pixmap>,
        width: u32,
        height: u32,
        array: &[crate::content::operators::TextElement],
        transform: Transform,
        gs: &GraphicsState,
        resources: &Object,
        doc: &PdfDocument,
    ) {
        if accum.is_none() {
            *accum = Pixmap::new(width, height);
        }
        let Some(scratch) = accum.as_mut() else {
            return;
        };
        let cov_gs = Self::coverage_only_gs(gs);
        let _ = self.text_rasterizer.render_tj_array(
            scratch,
            array,
            transform,
            &cov_gs,
            None,
            resources,
            doc,
            None,
            &self.fonts,
        );
    }

    /// Rasterise the coverage for an Image / ImageMask Do by re-running
    /// the same image / stencil paint path into a fresh transparent
    /// scratch pixmap with [`Self::coverage_only_gs`] (fill_alpha = 1,
    /// /Normal BM). The resulting alpha channel folds the unit-square
    /// device-space footprint (§8.9.5) with the per-pixel stencil bit
    /// (§8.9.6.2 /Decode default) for ImageMasks AND with the per-
    /// pixel alpha of the source image for sampled images.
    ///
    /// Returns `None` when the sidecar is detection-OFF or when the
    /// XObject is a Form (Form Do is handled by the per-paint mirror
    /// inside the form's recursive content stream — the post-Do mirror
    /// for Form XObjects is suppressed by round 3's P0 fix).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn rasterise_image_xobject_coverage(
        &mut self,
        name: &str,
        transform: Transform,
        gs: &GraphicsState,
        resources: &Object,
        doc: &PdfDocument,
        clip_mask: Option<&tiny_skia::Mask>,
        shape_only: bool,
    ) -> Option<Vec<u8>> {
        self.rasterise_image_xobject_paint(name, transform, gs, resources, doc, clip_mask, shape_only)
            .map(|scratch| Self::extract_alpha_as_coverage(&scratch))
    }

    /// The paint behind [`Self::rasterise_image_xobject_coverage`]: the image alone on a transparent
    /// scratch pixmap, its premultiplied colour and its coverage. ~keep
    #[allow(clippy::too_many_arguments)]
    pub(super) fn rasterise_image_xobject_paint(
        &mut self,
        name: &str,
        transform: Transform,
        gs: &GraphicsState,
        resources: &Object,
        doc: &PdfDocument,
        clip_mask: Option<&tiny_skia::Mask>,
        shape_only: bool,
    ) -> Option<Pixmap> {
        // Resolve the XObject reference + subtype dispatch the same
        // way the visible-paint Do arm does, but only for Image and
        // ImageMask subtypes. Form XObjects are excluded because
        // their post-Do mirror is suppressed (round 3 P0 fix), and
        // because re-running a Form Do here would invoke its own
        // nested content stream recursively — work that has nothing
        // to do with coverage extraction on the OUTER Do site. ~keep
        if let Object::Dictionary(_) = resources
            && let Some((xobj, xobj_ref)) = Self::named_xobject(name, resources, doc).ok()?
            && let Object::Stream { ref dict, .. } = *xobj
            && let Some(subtype) = dict.get("Subtype").and_then(|o| o.as_name())
        {
            if subtype == "Image" {
                return self.rasterise_image_object_paint(
                    &xobj,
                    (xobj_ref, xobj_ref),
                    transform,
                    gs,
                    doc,
                    clip_mask,
                    shape_only,
                );
            }
            // Form XObject (or other): no coverage from this site — returning all-zero coverage
            // would over-suppress the spot mirror's diff fallback. Instead signal "no coverage
            // produced" by returning None; the spot mirror falls back to the diff branch. ~keep
            return None;
        }
        // An XObject that is neither found nor typed paints nothing here. ~keep
        let (w, h) = self.coverage_dimensions()?;
        Pixmap::new(w, h)
    }

    /// Paints `image`, an image or image-mask stream, alone on a transparent scratch pixmap with
    /// [`Self::coverage_only_gs`]: its premultiplied colour and coverage, the stencil bits of a mask
    /// and, unless `shape_only`, the opacity of its own soft mask. `image_ref` decodes the stream;
    /// `placement` is the image the page places, which an image selection keeps or drops, and a
    /// replay of a projected stream decodes without a reference but keeps its placement. A replay
    /// never counts as a placement. `None` without a sidecar or knockout group. ~keep
    #[allow(clippy::too_many_arguments)]
    pub(super) fn rasterise_image_object_paint(
        &mut self,
        image: &Object,
        (image_ref, placement): (Option<ObjectRef>, Option<ObjectRef>),
        transform: Transform,
        gs: &GraphicsState,
        doc: &PdfDocument,
        clip_mask: Option<&tiny_skia::Mask>,
        shape_only: bool,
    ) -> Option<Pixmap> {
        let (w, h) = self.coverage_dimensions()?;
        let mut scratch = Pixmap::new(w, h)?;
        let cov_gs = Self::coverage_only_gs(gs);
        let dict = image.as_dict()?;
        let selection = self.image_selection.take();
        if let Some((selected, include)) = selection {
            if (placement == Some(selected)) != include {
                self.image_selection = selection;
                return Some(scratch);
            }
        }
        if dict.get("ImageMask").and_then(Object::as_bool) == Some(true) {
            let _ = self.render_image_mask(
                &mut scratch,
                image,
                image_ref,
                transform,
                doc,
                clip_mask,
                &cov_gs,
                (Transform::identity(), &Object::Dictionary(HashMap::new())),
            );
        } else {
            // Keep image opacity in the mirror replay, independent of knockout geometry. ~keep
            let smask = (!shape_only).then(|| dict.get("SMask").cloned()).flatten();
            let mask = dict.get("Mask").cloned();
            let _ = self.render_image(
                &mut scratch,
                image,
                image_ref,
                transform,
                doc,
                clip_mask,
                smask,
                mask,
                &cov_gs,
            );
        }
        self.image_selection = selection;
        Some(scratch)
    }

    /// Resolve the shading dict's spot-ink list. Returns
    /// `Some(non_empty)` when the shading's `/ColorSpace` is
    /// `/Separation` or a non-process `/DeviceN`, with the tints taken
    /// from the function's `/C0` endpoint (correct for constant
    /// gradients; for varying gradients the C0 tint is the LANE write
    /// the §11.3.3 compose will see — a single tint per ink is the
    /// most the current spot-mirror representation supports).
    ///
    /// Returns `None` when the shading isn't found, has no
    /// `/ColorSpace`, or its CS is a process colour space.
    pub(super) fn resolve_shading_spot_inks(
        &self,
        name: &str,
        resources: &Object,
        doc: &PdfDocument,
    ) -> Option<Vec<(String, f32)>> {
        let res_dict = resources.as_dict()?;
        let shadings_obj = res_dict.get("Shading")?;
        let shadings = doc.resolve_object(shadings_obj).ok()?;
        let shadings_dict = shadings.as_dict()?;
        let sh_obj = shadings_dict.get(name)?;
        let shading = doc.resolve_object(sh_obj).ok()?;
        let shading_dict = shading.as_dict()?;

        let cs_obj = shading_dict.get("ColorSpace")?;
        let cs_resolved = doc.resolve_object(cs_obj).ok()?;

        // The CS might be a Name pointing into the page Resources
        // ColorSpace dict. Walk it to its array form so
        // `extract_paint_spot_inks` can match against the
        // `/Separation` / `/DeviceN` head. ~keep
        let cs_array_object: Object = if let Some(cs_name) = cs_resolved.as_name() {
            let cs_dict_obj = res_dict.get("ColorSpace")?;
            let cs_dict_resolved = doc.resolve_object(cs_dict_obj).ok()?;
            let cs_dict = cs_dict_resolved.as_dict()?;
            let named = cs_dict.get(cs_name)?;
            doc.resolve_object(named).ok()?
        } else {
            cs_resolved
        };

        // Extract the function's /C0 endpoint (used for constant
        // gradients; for Type 2 functions this is the value at
        // /Domain[0]). ~keep
        let func_obj = shading_dict.get("Function")?;
        let func_resolved = doc.resolve_object(func_obj).ok()?;
        let func_dict = func_resolved.as_dict()?;
        let c0_obj = func_dict.get("C0")?;
        let c0_arr = c0_obj.as_array()?;
        let c0_components: Vec<f32> = c0_arr
            .iter()
            .map(|o| match o {
                Object::Real(v) => *v as f32,
                Object::Integer(v) => *v as f32,
                _ => 0.0,
            })
            .collect();

        let inks = crate::rendering::sidecar::extract_paint_spot_inks(&cs_array_object, &c0_components, doc);
        if inks.is_empty() { None } else { Some(inks) }
    }

    /// Rasterise a shading paint (`sh` operator) alone by re-running
    /// `render_shading` into a fresh transparent scratch pixmap with
    /// [`Self::coverage_only_gs`] (fill_alpha = 1, /Normal BM). The
    /// scratch holds the gradient's own premultiplied colour, and its
    /// alpha channel the per-pixel coverage of the gradient geometry
    /// intersected with the active clip (§8.7.4).
    ///
    /// Returns `None` when the sidecar is detection-OFF.
    pub(super) fn rasterise_shading_paint(
        &self,
        name: &str,
        transform: Transform,
        gs: &GraphicsState,
        resources: &Object,
        doc: &PdfDocument,
        clip_mask: Option<&tiny_skia::Mask>,
    ) -> Option<Pixmap> {
        let (w, h) = self.coverage_dimensions()?;
        let mut scratch = Pixmap::new(w, h)?;
        let cov_gs = Self::coverage_only_gs(gs);
        let _ = self.render_shading(&mut scratch, name, transform, &cov_gs, resources, doc, clip_mask);
        Some(scratch)
    }

    /// Coverage-aware compose-first that takes a pre-rasterised path
    /// coverage mask. Used when the CMYK sidecar is allocated so the
    /// "painted region" is identified independent of the snap-vs-dest
    /// diff (which fails when source and backdrop ICC-RGB collide,
    /// producing painted=false at pixels that the path actually
    /// covered). Falls through to the standard
    /// [`Self::apply_cmyk_compose_after_paint`] when the sidecar is
    /// None.
    pub(super) fn apply_cmyk_compose_after_paint_with_coverage(
        &mut self,
        pixmap: &mut Pixmap,
        snapshot: &[u8],
        coverage: Option<&[u8]>,
        gs: &GraphicsState,
        doc: &PdfDocument,
        fill_side: bool,
    ) {
        if self.cmyk_sidecar.is_none() || coverage.is_none() {
            // Fall back to the diff-driven path. Detection-OFF
            // byte-identical behaviour. ~keep
            self.apply_cmyk_compose_after_paint(pixmap, snapshot, gs, doc, fill_side);
            return;
        }

        let (sc, sm, sy, sk) = if fill_side {
            match gs.fill_color_cmyk {
                Some(v) => v,
                None => return,
            }
        } else {
            match gs.stroke_color_cmyk {
                Some(v) => v,
                None => return,
            }
        };
        let alpha_g = if fill_side { gs.fill_alpha } else { gs.stroke_alpha };
        let profile = match doc.output_intent_cmyk_profile() {
            Some(p) => p,
            None => return,
        };
        let intent = crate::color::RenderingIntent::from_pdf_name(&gs.rendering_intent);
        let coverage = coverage.expect("checked above");
        // Hoist the ICC transform out of the per-pixel loop. The cache key
        // includes `profile.content_hash()`, which hashes every byte of the
        // ICC profile blob — a per-pixel lookup on a full-page transparency
        // fill ran tens of GB of hash work for the same (profile, intent)
        // tuple every paint. The sibling diff-driven path
        // (`apply_cmyk_compose_after_paint`) hoists the same way. ~keep
        let transform = self.icc_transform_cache.get_or_build(&profile, intent);
        let dest = pixmap.data_mut();

        for px in 0..(dest.len() / 4) {
            let off = px * 4;
            let cov = coverage[px];
            if cov == 0 {
                continue;
            }
            let coverage_frac = cov as f32 / 255.0;
            let c_alpha = (coverage_frac * alpha_g).clamp(0.0, 1.0);

            let plane = self.cmyk_sidecar.as_ref().expect("checked above").cmyk();
            let dc = plane[off] as f32 / 255.0;
            let dm = plane[off + 1] as f32 / 255.0;
            let dy = plane[off + 2] as f32 / 255.0;
            let dk = plane[off + 3] as f32 / 255.0;

            let mc = c_alpha * sc + (1.0 - c_alpha) * dc;
            let mm = c_alpha * sm + (1.0 - c_alpha) * dm;
            let my = c_alpha * sy + (1.0 - c_alpha) * dy;
            let mk = c_alpha * sk + (1.0 - c_alpha) * dk;

            let mc_u8 = (mc.clamp(0.0, 1.0) * 255.0).round() as u8;
            let mm_u8 = (mm.clamp(0.0, 1.0) * 255.0).round() as u8;
            let my_u8 = (my.clamp(0.0, 1.0) * 255.0).round() as u8;
            let mk_u8 = (mk.clamp(0.0, 1.0) * 255.0).round() as u8;

            let rgb = transform.convert_cmyk_pixel(mc_u8, mm_u8, my_u8, mk_u8);
            // The paint covers the spot inks laid earlier by its own opacity. ~keep
            let factor = self
                .spot_sim_at(px, &snapshot[off..off + 4])
                .map(|f| f + (1.0 - f) * c_alpha);
            let rgb = apply_factor(rgb, factor);

            dest[off] = rgb[0];
            dest[off + 1] = rgb[1];
            dest[off + 2] = rgb[2];
            self.record_spot_sim(px, factor, [dest[off], dest[off + 1], dest[off + 2], dest[off + 3]]);

            let plane = self.cmyk_sidecar.as_mut().expect("re-borrow").cmyk_mut();
            plane[off] = mc_u8;
            plane[off + 1] = mm_u8;
            plane[off + 2] = my_u8;
            plane[off + 3] = mk_u8;
        }
        let _ = snapshot; // diff-path no longer consults the snapshot ~keep
    }

    pub(super) fn apply_cmyk_compose_after_paint(
        &mut self,
        pixmap: &mut Pixmap,
        snapshot: &[u8],
        gs: &GraphicsState,
        doc: &PdfDocument,
        fill_side: bool,
    ) {
        let (sc, sm, sy, sk) = if fill_side {
            match gs.fill_color_cmyk {
                Some(v) => v,
                None => return,
            }
        } else {
            match gs.stroke_color_cmyk {
                Some(v) => v,
                None => return,
            }
        };
        let alpha_g = if fill_side { gs.fill_alpha } else { gs.stroke_alpha };
        let profile = match doc.output_intent_cmyk_profile() {
            Some(p) => p,
            None => return,
        };

        // Build a single ICC transform for this call. The renderer's
        // per-page IccTransformCache holds the compiled qcms transform
        // across the many paint operators on the page; we look it up
        // ONCE here and reuse the Arc<Transform> for every pixel in the
        // loop below. The cache key includes `profile.content_hash()`,
        // which hashes every byte of the profile blob (SipHash over
        // hundreds of KB on a typical CMYK profile); a per-pixel lookup
        // would re-hash the same blob on every paint. ~keep
        let intent = crate::color::RenderingIntent::from_pdf_name(&gs.rendering_intent);
        let transform = self.icc_transform_cache.get_or_build(&profile, intent);

        // Compute the convert-first source RGB the rasteriser actually
        // wrote into the pixmap. We need this to recover the effective
        // coverage `c·α` from the post-paint pixel:
        //   post = (c·α)·src_rgb_ic + (1 - c·α)·snap_rgb
        // The recovery picks the channel with maximum |snap - src| for
        // numerical stability and skips channels where the difference
        // is below a threshold. ~keep
        let src_rgb_ic = {
            let c_u8 = (sc.clamp(0.0, 1.0) * 255.0).round() as u8;
            let m_u8 = (sm.clamp(0.0, 1.0) * 255.0).round() as u8;
            let y_u8 = (sy.clamp(0.0, 1.0) * 255.0).round() as u8;
            let k_u8 = (sk.clamp(0.0, 1.0) * 255.0).round() as u8;
            let rgb = transform.convert_cmyk_pixel(c_u8, m_u8, y_u8, k_u8);
            [rgb[0] as f32 / 255.0, rgb[1] as f32 / 255.0, rgb[2] as f32 / 255.0]
        };

        let dest = pixmap.data_mut();
        debug_assert_eq!(dest.len(), snapshot.len());

        for px in 0..(dest.len() / 4) {
            let off = px * 4;

            // Detect "this pixel was painted": any RGBA byte differs
            // between snapshot and current pixmap. ~keep
            let painted = dest[off] != snapshot[off]
                || dest[off + 1] != snapshot[off + 1]
                || dest[off + 2] != snapshot[off + 2]
                || dest[off + 3] != snapshot[off + 3];
            if !painted {
                continue;
            }

            let snap_r = snapshot[off] as f32 / 255.0;
            let snap_g = snapshot[off + 1] as f32 / 255.0;
            let snap_b = snapshot[off + 2] as f32 / 255.0;
            let post_r = dest[off] as f32 / 255.0;
            let post_g = dest[off + 1] as f32 / 255.0;
            let post_b = dest[off + 2] as f32 / 255.0;

            // Recover effective coverage c·α by inverting the source-
            // over alpha-blend on the channel with maximum |snap -
            // src_rgb_ic| (most numerically stable). Default to the
            // graphics-state alpha when the source RGB matches the
            // snapshot exactly on every channel — in that case the
            // pixel's RGB contribution is zero so any coverage value
            // produces the same result. ~keep
            let diffs = [
                (snap_r - src_rgb_ic[0]).abs(),
                (snap_g - src_rgb_ic[1]).abs(),
                (snap_b - src_rgb_ic[2]).abs(),
            ];
            let (max_idx, max_diff) = diffs
                .iter()
                .enumerate()
                .fold((0usize, 0.0_f32), |acc, (i, &v)| if v > acc.1 { (i, v) } else { acc });

            let c_alpha = if max_diff > 1.0 / 255.0 {
                let (snap_ch, post_ch, src_ch) = match max_idx {
                    0 => (snap_r, post_r, src_rgb_ic[0]),
                    1 => (snap_g, post_g, src_rgb_ic[1]),
                    _ => (snap_b, post_b, src_rgb_ic[2]),
                };
                ((snap_ch - post_ch) / (snap_ch - src_ch)).clamp(0.0, 1.0)
            } else {
                // Source RGB ≈ snapshot RGB — coverage is moot, but use
                // the graphics-state alpha as a sensible fallback so a
                // non-Normal blend mode still gets the right magnitude. ~keep
                alpha_g
            };

            // Backdrop CMYK source. Two paths:
            //
            //  (a) Sidecar plane present — read CMYK quadruple directly
            //      from the page-resident plate buffer. This is the
            //      press-accurate path; under a non-linear ICC the
            //      additive-clamp inversion below is lossy.
            //  (b) No sidecar — fall back to §10.3.5 additive-clamp
            //      inversion of the snapshot RGB. Exact for the
            //      baseline-white backdrop and the additive-clamp
            //      fallback OutputIntent path; bounded-loss when the
            //      backdrop went through a non-linear ICC. Documented
            //      gap, kept for the detection-OFF path. ~keep
            let (dc, dm, dy, dk) = if let Some(plane) = self.cmyk_sidecar.as_ref().map(CmykSidecar::cmyk) {
                (
                    plane[off] as f32 / 255.0,
                    plane[off + 1] as f32 / 255.0,
                    plane[off + 2] as f32 / 255.0,
                    plane[off + 3] as f32 / 255.0,
                )
            } else {
                (
                    (1.0 - snap_r).max(0.0),
                    (1.0 - snap_g).max(0.0),
                    (1.0 - snap_b).max(0.0),
                    0.0_f32,
                )
            };

            let mc = c_alpha * sc + (1.0 - c_alpha) * dc;
            let mm = c_alpha * sm + (1.0 - c_alpha) * dm;
            let my = c_alpha * sy + (1.0 - c_alpha) * dy;
            let mk = c_alpha * sk + (1.0 - c_alpha) * dk;

            // Convert the composed CMYK through the OutputIntent ICC,
            // reusing the loop-hoisted `transform`. ~keep
            let mc_u8 = (mc.clamp(0.0, 1.0) * 255.0).round() as u8;
            let mm_u8 = (mm.clamp(0.0, 1.0) * 255.0).round() as u8;
            let my_u8 = (my.clamp(0.0, 1.0) * 255.0).round() as u8;
            let mk_u8 = (mk.clamp(0.0, 1.0) * 255.0).round() as u8;
            let rgb = transform.convert_cmyk_pixel(mc_u8, mm_u8, my_u8, mk_u8);
            // The paint covers the spot inks laid earlier by its own opacity. ~keep
            let factor = self
                .spot_sim_at(px, &snapshot[off..off + 4])
                .map(|f| f + (1.0 - f) * c_alpha);
            let rgb = apply_factor(rgb, factor);

            dest[off] = rgb[0];
            dest[off + 1] = rgb[1];
            dest[off + 2] = rgb[2];
            self.record_spot_sim(px, factor, [dest[off], dest[off + 1], dest[off + 2], dest[off + 3]]);
            // Alpha unchanged — the source-over alpha rule is identical
            // in convert-first vs compose-first, so the tiny_skia
            // rasteriser's alpha output is correct as-is. ~keep

            // Mirror the composed CMYK into the sidecar so subsequent
            // paints see the press-accurate backdrop. The mirror is
            // bypassed when the sidecar is None (detection-OFF
            // byte-identical path). ~keep
            if let Some(plane) = self.cmyk_sidecar.as_mut().map(CmykSidecar::cmyk_mut) {
                plane[off] = mc_u8;
                plane[off + 1] = mm_u8;
                plane[off + 2] = my_u8;
                plane[off + 3] = mk_u8;
            }
        }
    }

    pub(super) fn overprint_source(
        &self,
        gs: &GraphicsState,
        doc: &PdfDocument,
        fill_side: bool,
    ) -> Option<OverprintSource> {
        let source = source_for_overprint(gs, fill_side)?;
        let (name, components, process_cmyk) = if fill_side {
            (&gs.fill_color_space, &gs.fill_color_components, gs.fill_color_cmyk)
        } else {
            (
                &gs.stroke_color_space,
                &gs.stroke_color_components,
                gs.stroke_color_cmyk,
            )
        };
        let mut space = self.color_spaces.get(name).cloned();
        if self.is_pattern_space(name) {
            // A coloured pattern paints the colours of its own cells or shading (§8.7.3.2, §8.7.4.1),
            // so the current colour is no source. An uncoloured one paints its underlying space. ~keep
            let underlying = space
                .as_ref()
                .and_then(Object::as_array)
                .and_then(|array| array.get(1))?;
            space = Some(doc.resolve_object(underlying).unwrap_or_else(|_| underlying.clone()));
        }
        if source.class == SourceCsClass::DeviceCmykDirect {
            return Some(source);
        }
        let Some((named, tints)) = space.and_then(|space| named_process_plates(&space, components, doc)) else {
            return Some(source);
        };
        // Table 149 row 3: a Separation or DeviceN writes the process plates its colorants name
        // (§8.6.6.4), with the /Process values when it declares them (§8.6.6.5). ~keep
        let cmyk = match (source.class, process_cmyk) {
            (SourceCsClass::OtherProcess, Some(cmyk)) => cmyk,
            _ => (tints[0], tints[1], tints[2], tints[3]),
        };
        Some(OverprintSource {
            class: SourceCsClass::NamedProcess(named),
            cmyk,
        })
    }

    /// Take a snapshot of `pixmap` when the graphics state has the
    /// overprint parameter active for the targeted side. Used by
    /// [`Self::apply_overprint_after_paint`] to recover the pre-paint
    /// pixel state in the painted region so the §11.7.4.3
    /// CompatibleOverprint blend function can be applied.
    ///
    /// The snapshot fires for every source colour space class
    /// classified by [`source_for_overprint`] — DeviceCMYK direct,
    /// DeviceGray/RGB/CIE/ICCBased process spaces, and
    /// Separation/DeviceN. The per-channel blend function dispatches
    /// on the source class; without the snapshot the painted region
    /// could not be identified for compositing.
    pub(super) fn overprint_snapshot(
        &self,
        pixmap: &Pixmap,
        gs: &GraphicsState,
        doc: &PdfDocument,
        fill_side: bool,
    ) -> Option<Vec<u8>> {
        if self.overprint_source(gs, doc, fill_side).is_some() {
            Some(pixmap.data().to_vec())
        } else {
            None
        }
    }

    /// Apply §11.7.4 composite overprint correction to the painted
    /// region. For each pixel where the paint contributed (snapshot
    /// differs from the post-paint pixmap), read the *snapshot's* RGB,
    /// invert to CMYK, and per-plate compose with the new paint's CMYK
    /// quadruple under the active OPM rule:
    ///
    ///   - OPM=0 (standard): non-source plates are knocked out to 0
    ///     except where overprint preserves them; for the composite
    ///     preview the simplest implementation honours "non-zero
    ///     source plate replaces dest" and "zero source plate is
    ///     transparent for that plate, dest preserved".
    ///   - OPM=1 (nonzero): zero source components are transparent for
    ///     their plate (dest preserved); non-zero replace dest plate.
    ///
    /// The merged CMYK is converted back to RGB and written to the
    /// destination pixel, replacing the naïve over-paint result.
    /// Coverage-aware overprint correction. Like
    /// [`Self::apply_cmyk_compose_after_paint_with_coverage`] but for
    /// the §11.7.4 plate merge. Reads backdrop CMYK from the sidecar
    /// instead of the additive-clamp inversion of the snapshot RGB.
    /// Falls back to [`Self::apply_overprint_after_paint`] when the
    /// sidecar is None.
    pub(super) fn apply_overprint_after_paint_with_coverage(
        &mut self,
        pixmap: &mut Pixmap,
        snapshot: &[u8],
        coverage: Option<&[u8]>,
        gs: &GraphicsState,
        doc: &PdfDocument,
        fill_side: bool,
    ) {
        if self.cmyk_sidecar.is_none() || coverage.is_none() {
            self.apply_overprint_after_paint(pixmap, snapshot, gs, doc, fill_side);
            return;
        }

        let Some(source) = self.overprint_source(gs, doc, fill_side) else {
            return;
        };
        let opm = gs.overprint_mode;
        let alpha_g = if fill_side { gs.fill_alpha } else { gs.stroke_alpha };
        let (sc, sm, sy, sk) = source.cmyk;
        let coverage = coverage.expect("checked above");
        let spot_ink = self.spot_overprint_ink(source, gs, doc, fill_side);
        let spot_part = self.spot_part_ink(source, gs, doc, fill_side);

        let icc_path = doc.output_intent_cmyk_profile().is_some();
        let icc_profile = if icc_path {
            doc.output_intent_cmyk_profile()
        } else {
            None
        };
        let icc_intent = if icc_path {
            Some(crate::color::RenderingIntent::from_pdf_name(&gs.rendering_intent))
        } else {
            None
        };
        let icc_transform = match (icc_profile.as_ref(), icc_intent) {
            (Some(profile), Some(intent)) => Some(self.icc_transform_cache.get_or_build(profile, intent)),
            _ => None,
        };

        let dest = pixmap.data_mut();
        for px in 0..(dest.len() / 4) {
            let off = px * 4;
            let cov = coverage[px];
            if cov == 0 {
                continue;
            }
            // Effective alpha for this pixel — §11.3.3's α'. ~keep
            let c_alpha = ((cov as f32 / 255.0) * alpha_g).clamp(0.0, 1.0);
            if let Some(ink) = spot_ink {
                let prior = self.spot_sim_at(px, &snapshot[off..off + 4]);
                lay_spot_ink(&mut dest[off..off + 3], &snapshot[off..off + 4], ink, c_alpha);
                let laid = [dest[off], dest[off + 1], dest[off + 2], dest[off + 3]];
                self.record_spot_sim(px, multiply_factors(prior, ink_factor(ink, c_alpha)), laid);
                continue;
            }

            let prior = self.spot_sim_at(px, &snapshot[off..off + 4]);
            let plane = self.cmyk_sidecar.as_ref().expect("checked above").cmyk();
            let dc = plane[off] as f32 / 255.0;
            let dm = plane[off + 1] as f32 / 255.0;
            let dy = plane[off + 2] as f32 / 255.0;
            let dk_existing = plane[off + 3] as f32 / 255.0;

            // §11.7.4.3 per-channel CompatibleOverprint composed with α. ~keep
            let mc = compose_overprint_channel(source.class, ProcessChannel::C, sc, dc, opm, c_alpha);
            let mm = compose_overprint_channel(source.class, ProcessChannel::M, sm, dm, opm, c_alpha);
            let my = compose_overprint_channel(source.class, ProcessChannel::Y, sy, dy, opm, c_alpha);
            let mk = compose_overprint_channel(source.class, ProcessChannel::K, sk, dk_existing, opm, c_alpha);

            let (r_byte, g_byte, b_byte) = if let Some(transform) = icc_transform.as_ref() {
                let mc_u8 = (mc.clamp(0.0, 1.0) * 255.0).round() as u8;
                let mm_u8 = (mm.clamp(0.0, 1.0) * 255.0).round() as u8;
                let my_u8 = (my.clamp(0.0, 1.0) * 255.0).round() as u8;
                let mk_u8 = (mk.clamp(0.0, 1.0) * 255.0).round() as u8;
                let rgb = transform.convert_cmyk_pixel(mc_u8, mm_u8, my_u8, mk_u8);
                (rgb[0], rgb[1], rgb[2])
            } else {
                let (rr, rg, rb) = cmyk_to_rgb(mc, mm, my, mk);
                (
                    (rr * 255.0).round().clamp(0.0, 255.0) as u8,
                    (rg * 255.0).round().clamp(0.0, 255.0) as u8,
                    (rb * 255.0).round().clamp(0.0, 255.0) as u8,
                )
            };

            // The spot inks laid earlier stay over the process colour rebuilt from the plates. ~keep
            let [r_byte, g_byte, b_byte] = apply_factor([r_byte, g_byte, b_byte], prior);
            dest[off] = r_byte;
            dest[off + 1] = g_byte;
            dest[off + 2] = b_byte;
            let mut factor = prior;
            if let Some(ink) = spot_part {
                // `dest` is premultiplied and its alpha already holds the paint, so the spot part
                // multiplies the premultiplied process colour within that alpha. ~keep
                let alpha = dest[off + 3];
                let process = [r_byte, g_byte, b_byte].map(|value| (u16::from(value) * u16::from(alpha) / 255) as u8);
                let process = [process[0], process[1], process[2], 255];
                lay_spot_ink(&mut dest[off..off + 3], &process, ink, c_alpha);
                factor = multiply_factors(prior, ink_factor(ink, c_alpha));
            }
            self.record_spot_sim(px, factor, [dest[off], dest[off + 1], dest[off + 2], dest[off + 3]]);

            let plane = self.cmyk_sidecar.as_mut().expect("re-borrow").cmyk_mut();
            plane[off] = (mc.clamp(0.0, 1.0) * 255.0).round() as u8;
            plane[off + 1] = (mm.clamp(0.0, 1.0) * 255.0).round() as u8;
            plane[off + 2] = (my.clamp(0.0, 1.0) * 255.0).round() as u8;
            plane[off + 3] = (mk.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }

    /// The spot simulation factor still showing at pixel `px`, whose pre-paint RGBA is `current`:
    /// the spot inks an earlier overprint laid, unless a paint has since replaced the pixel. ~keep
    pub(super) fn spot_sim_at(&self, px: usize, current: &[u8]) -> [f32; 3] {
        self.cmyk_sidecar
            .as_ref()
            .and_then(|sidecar| sidecar.spot_sim_factor(px, current))
            .map_or([1.0; 3], |factor| factor.map(|value| f32::from(value) / 255.0))
    }

    /// Record the spot simulation `factor` at pixel `px`, which now holds `rgba`.
    pub(super) fn record_spot_sim(&mut self, px: usize, factor: [f32; 3], rgba: [u8; 4]) {
        if let Some(sidecar) = self.cmyk_sidecar.as_mut() {
            let factor = factor.map(|value| (value.clamp(0.0, 1.0) * 255.0).round() as u8);
            sidecar.set_spot_sim(px, factor, rgba);
        }
    }

    /// The alternate colour a spot-only overprint lays on the composite, or `None` for a source
    /// that writes process plates. Table 149 row 3 keeps every process plate, so the plates alone
    /// would leave the paint invisible on the RGB raster; a composite device simulates the spot
    /// ink over the backdrop instead (§11.7.4.1), as an overprint preview does. ~keep
    pub(super) fn spot_overprint_ink(
        &self,
        source: OverprintSource,
        gs: &GraphicsState,
        doc: &PdfDocument,
        fill_side: bool,
    ) -> Option<[f32; 3]> {
        if source.class != SourceCsClass::SeparationOrDeviceN {
            return None;
        }
        let side = if fill_side { PaintSide::Fill } else { PaintSide::Stroke };
        let (r, g, b) = self.pipeline_resolve_rgba(doc, gs, side).map_or(
            if fill_side {
                gs.fill_color_rgb
            } else {
                gs.stroke_color_rgb
            },
            |(r, g, b, _)| (r, g, b),
        );
        Some([r, g, b])
    }

    /// The alternate colour of the spot colorants of an overprinted DeviceN that also names process
    /// colorants, or `None`. The process plates show the process part; the spot part is laid over
    /// it as [`Self::spot_overprint_ink`] lays a spot-only paint, evaluated through the tint
    /// transform with the process colorants at zero. ~keep
    pub(super) fn spot_part_ink(
        &self,
        source: OverprintSource,
        gs: &GraphicsState,
        doc: &PdfDocument,
        fill_side: bool,
    ) -> Option<[f32; 3]> {
        let SourceCsClass::NamedProcess(_) = source.class else {
            return None;
        };
        let (name, components) = if fill_side {
            (&gs.fill_color_space, &gs.fill_color_components)
        } else {
            (&gs.stroke_color_space, &gs.stroke_color_components)
        };
        let mut space = self.color_spaces.get(name)?.clone();
        if self.is_pattern_space(name) {
            let underlying = space.as_array()?.get(1)?.clone();
            space = doc.resolve_object(&underlying).unwrap_or(underlying);
        }
        let array = space.as_array()?;
        if array.first()?.as_name()? != "DeviceN" {
            return None;
        }
        let names = doc.resolve_object(array.get(1)?).ok()?;
        let mut spot_only: Vec<f32> = components.to_vec();
        let mut any_spot = false;
        for (index, colorant) in names.as_array()?.iter().enumerate() {
            let Some(tint) = spot_only.get_mut(index) else {
                break;
            };
            match colorant.as_name() {
                Some("Cyan" | "Magenta" | "Yellow" | "Black") => *tint = 0.0,
                Some("None") => {}
                _ => any_spot |= *tint > 0.0,
            }
        }
        if !any_spot {
            return None;
        }
        let (r, g, b) = self.colorant_space_rgb(&space, &spot_only, doc)?;
        Some([r, g, b])
    }

    /// Snapshot the pixmap when the sidecar is active AND the current
    /// paint is an RGB-source paint (DeviceRGB / DeviceGray / CalGray /
    /// RGB ICCBased — i.e. `fill_color_cmyk` is None on the active
    /// side). ISO 32000-1 §11.3.4 defines the §11.3.3 blend / composite
    /// computation that operates inside a single colour space; the
    /// "ONE blend space" mandate itself is §11.4.5.1's `/Group /CS`
    /// definition. On a CMYK OutputIntents page the group blend space
    /// IS CMYK (§11.4.5.1 default for a page-level transparency group
    /// derived from the document's OutputIntent), so an RGB-source
    /// paint must be converted to CMYK at paint-resolution time and
    /// mirrored into the sidecar. The companion helper
    /// [`Self::mirror_rgb_paint_into_sidecar`] runs the conversion +
    /// per-pixel composition.
    pub(super) fn cmyk_sidecar_snapshot_for_rgb_paint(
        &self,
        pixmap: &Pixmap,
        gs: &GraphicsState,
        fill_side: bool,
    ) -> Option<Vec<u8>> {
        self.cmyk_sidecar.as_ref()?;
        let has_cmyk = if fill_side {
            gs.fill_color_cmyk.is_some()
        } else {
            gs.stroke_color_cmyk.is_some()
        };
        if has_cmyk {
            // The CMYK mirror path handles this paint; the RGB mirror
            // must NOT double-touch the sidecar. ~keep
            return None;
        }
        Some(pixmap.data().to_vec())
    }

    /// Convert the active side's RGB colour to a CMYK quadruple using
    /// the document's OutputIntent CMYK profile when available, or the
    /// §10.3.5 inverse `(C, M, Y) = (1-R, 1-G, 1-B)` with `K = 0`
    /// fallback when the active backend has no CMYK output path. The
    /// fallback loses ink-coverage information in the K plane —
    /// documented behaviour, observable only when the destination
    /// press carries non-zero K under the converted RGB region.
    pub(super) fn resolve_rgb_paint_to_cmyk(
        &mut self,
        gs: &GraphicsState,
        doc: &PdfDocument,
        fill_side: bool,
    ) -> (f32, f32, f32, f32) {
        if let Some(cmyk) = self.colorant_paint_process(gs, doc, fill_side) {
            return cmyk;
        }
        let rgb = if fill_side {
            gs.fill_color_rgb
        } else {
            gs.stroke_color_rgb
        };
        self.rgb_to_process(rgb, gs, doc)
    }

    /// The process ink a Separation or DeviceN paint (also as an uncoloured pattern's underlying
    /// space) leaves on the plates without overprint, or `None` for any other space. Its process
    /// colorants write their tints and every other process plate is erased (§8.6.6.4); when a
    /// spot colorant has no sidecar lane, the device lacks that plate and the alternate colour
    /// stands in on the process plates instead (§8.6.6.3). The colour comes from the paint, as
    /// `fill_color_rgb` is not kept for these spaces. ~keep
    pub(super) fn colorant_paint_process(
        &mut self,
        gs: &GraphicsState,
        doc: &PdfDocument,
        fill_side: bool,
    ) -> Option<(f32, f32, f32, f32)> {
        let (name, components, inks) = if fill_side {
            (&gs.fill_color_space, &gs.fill_color_components, &gs.fill_spot_inks)
        } else {
            (
                &gs.stroke_color_space,
                &gs.stroke_color_components,
                &gs.stroke_spot_inks,
            )
        };
        let mut space = self.color_spaces.get(name)?.clone();
        if self.is_pattern_space(name) {
            let underlying = space.as_array()?.get(1)?.clone();
            space = doc.resolve_object(&underlying).unwrap_or(underlying);
        }
        let family = space.as_array()?.first()?.as_name()?;
        if !matches!(family, "Separation" | "DeviceN") || inks.iter().any(|(ink, _)| ink == "None") {
            return None;
        }
        let sidecar = self.cmyk_sidecar.as_ref()?;
        let unplated = inks.iter().any(|(ink, _)| {
            !matches!(ink.as_str(), "Cyan" | "Magenta" | "Yellow" | "Black" | "All")
                && sidecar.spot_index(ink).is_none()
        });
        if unplated {
            let side = if fill_side { PaintSide::Fill } else { PaintSide::Stroke };
            let (r, g, b, _) = self.pipeline_resolve_rgba(doc, gs, side)?;
            return Some(self.rgb_to_process((r, g, b), gs, doc));
        }
        let tints = named_process_plates(&space, components, doc).map_or([0.0; 4], |(_, tints)| tints);
        Some((tints[0], tints[1], tints[2], tints[3]))
    }

    /// [`Self::resolve_rgb_paint_to_cmyk`] for an explicit RGB colour.
    pub(super) fn rgb_to_process(
        &mut self,
        (r, g, b): (f32, f32, f32),
        gs: &GraphicsState,
        doc: &PdfDocument,
    ) -> (f32, f32, f32, f32) {
        let transform = self.rgb_to_process_transform(gs, doc);
        convert_rgb_to_process(transform.as_deref(), (r, g, b))
    }

    /// Compose a stencil mask's current colour into the CMYK sidecar at the stencil's coverage
    /// times the fill alpha (§8.9.6.2): the process colour of the fill, a Separation or DeviceN
    /// fill's as [`Self::resolve_rgb_paint_to_cmyk`] finds it, in the paint's blend mode against
    /// `backdrop_alpha`. `paint` is the stencil alone on a scratch raster. ~keep
    pub(super) fn mirror_stencil_process(
        &mut self,
        paint: &Pixmap,
        backdrop_alpha: Option<&[u8]>,
        gs: &GraphicsState,
        doc: &PdfDocument,
    ) {
        let (c, m, y, k) = gs
            .fill_color_cmyk
            .unwrap_or_else(|| self.resolve_rgb_paint_to_cmyk(gs, doc, true));
        let source = [c, m, y, k].map(|ink| ink.clamp(0.0, 1.0));
        let opacity = gs.fill_alpha.clamp(0.0, 1.0);
        let Some(sidecar) = self.cmyk_sidecar.as_mut() else {
            return;
        };
        let painted = paint.data().as_chunks::<4>().0.iter();
        for (index, (stencil, pixel)) in painted.zip(sidecar.cmyk_mut().as_chunks_mut::<4>().0).enumerate() {
            if stencil[3] == 0 {
                continue;
            }
            let source = match backdrop_alpha {
                Some(alpha) => group_compositing::process_blend(
                    &gs.blend_mode,
                    pixel,
                    f32::from(alpha.get(index).copied().unwrap_or(255)) / 255.0,
                    source,
                ),
                None => source,
            };
            let effective = f32::from(stencil[3]) / 255.0 * opacity;
            for (ink, source) in pixel.iter_mut().zip(source) {
                *ink = (effective * source * 255.0 + (1.0 - effective) * f32::from(*ink))
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
        }
    }

    /// Compose the process colour of an image or shading into the CMYK sidecar. Such a paint takes
    /// its colours from its own samples, not the current colour, so no colour-driven mirror records
    /// it, and a later overprint would compose against the colour it covered (§11.7.4.3). `paint` is
    /// the paint alone on a transparent scratch pixmap ([`Self::rasterise_image_xobject_paint`]),
    /// so the source colour is the paint's own, not the composite over a backdrop the plates may
    /// not hold (a spot ink's simulation). Its RGB maps to process values as RGB paints do, and
    /// composes with the plates at its coverage times the fill alpha in the paint's blend mode
    /// (§11.3.3), against `backdrop_alpha`, the canvas alpha before the paint, which a blend mode
    /// other than Normal needs. Only for paints in a process colour space: a spot paint keeps the
    /// process plates. A soft mask applies after this write, against the plates before the paint.
    pub(super) fn mirror_own_colour_paint_into_sidecar(
        &mut self,
        paint: &Pixmap,
        backdrop_alpha: Option<&[u8]>,
        gs: &GraphicsState,
        doc: &PdfDocument,
    ) {
        // The sidecar is taken out so the plane is written in place while `rgb_to_process` borrows
        // `self`; nothing is buffered per pixel. ~keep
        let Some(mut sidecar) = self.cmyk_sidecar.take() else {
            return;
        };
        let opacity = gs.fill_alpha.clamp(0.0, 1.0);
        let transform = self.rgb_to_process_transform(gs, doc);
        let mut converted: HashMap<[u8; 3], [f32; 4]> = HashMap::new();
        let painted = paint.data().as_chunks::<4>().0.iter();
        for (index, (source, pixel)) in painted.zip(sidecar.cmyk_mut().as_chunks_mut::<4>().0).enumerate() {
            if source[3] == 0 {
                continue;
            }
            let coverage = f32::from(source[3]) / 255.0;
            let rgb = [0, 1, 2].map(|channel| (f32::from(source[channel]) / coverage).round().min(255.0) as u8);
            let process = match converted.get(&rgb) {
                Some(&process) => process,
                None => {
                    let (c, m, y, k) = convert_rgb_to_process(
                        transform.as_deref(),
                        (
                            f32::from(rgb[0]) / 255.0,
                            f32::from(rgb[1]) / 255.0,
                            f32::from(rgb[2]) / 255.0,
                        ),
                    );
                    let process = [c, m, y, k].map(|ink| ink.clamp(0.0, 1.0));
                    if converted.len() < OWN_COLOUR_CACHE_ENTRIES {
                        converted.insert(rgb, process);
                    }
                    process
                }
            };
            let process = match backdrop_alpha {
                Some(alpha) => group_compositing::process_blend(
                    &gs.blend_mode,
                    pixel,
                    f32::from(alpha.get(index).copied().unwrap_or(255)) / 255.0,
                    process,
                ),
                None => process,
            };
            let effective = coverage * opacity;
            for (ink, source) in pixel.iter_mut().zip(process) {
                *ink = (effective * source * 255.0 + (1.0 - effective) * f32::from(*ink))
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
        }
        self.cmyk_sidecar = Some(sidecar);
    }

    /// Mirror an RGB-source paint into the CMYK sidecar via §11.3.4 +
    /// §11.4.5.1 blend-space conversion (§11.4.5.1 defines the group's
    /// /CS as the single blend colour space; §11.3.4 is the per-pixel
    /// compositing computation that runs inside it). Diff-driven
    /// variant for paints with no pre-rasterised coverage; the
    /// with-coverage variant is the hot path under transparency.
    pub(super) fn mirror_rgb_paint_into_sidecar(
        &mut self,
        pixmap: &Pixmap,
        snapshot: &[u8],
        gs: &GraphicsState,
        doc: &PdfDocument,
        fill_side: bool,
    ) {
        if self.cmyk_sidecar.is_none() {
            return;
        }
        let has_cmyk = if fill_side {
            gs.fill_color_cmyk.is_some()
        } else {
            gs.stroke_color_cmyk.is_some()
        };
        if has_cmyk {
            return;
        }
        // Skip overprint paints — overprint is meaningful only on
        // process-channel CMYK sources per §11.7.4.3 Table 149, and
        // the RGB source has no plate assignment to merge. ~keep
        let overprint = if fill_side {
            gs.fill_overprint
        } else {
            gs.stroke_overprint
        };
        if overprint {
            return;
        }

        let alpha = if fill_side { gs.fill_alpha } else { gs.stroke_alpha };
        let (sc, sm, sy, sk) = self.resolve_rgb_paint_to_cmyk(gs, doc, fill_side);

        let post = pixmap.data();
        let plane = match self.cmyk_sidecar.as_mut() {
            Some(s) => s.cmyk_mut(),
            None => return,
        };
        debug_assert_eq!(post.len(), snapshot.len());
        debug_assert_eq!(post.len(), plane.len());

        for px in 0..(post.len() / 4) {
            let off = px * 4;
            let painted = post[off] != snapshot[off]
                || post[off + 1] != snapshot[off + 1]
                || post[off + 2] != snapshot[off + 2]
                || post[off + 3] != snapshot[off + 3];
            if !painted {
                continue;
            }
            // Effective coverage from the alpha-channel delta. For
            // opaque RGB paints the post-alpha is 255 against any
            // backdrop, so coverage = 1. For transparent paints we
            // bound via the alpha; the visible pixmap diff carries
            // alpha edge contributions, but for the §11.3.4 +
            // §11.4.5.1 sidecar mirror the conservative choice is to
            // mirror at the paint's nominal alpha — over-mirroring at
            // an AA-edge pixel still produces a smoothly-graded CMYK
            // backdrop and the next paint's coverage mask defines the
            // final composite. ~keep
            let eff = alpha.clamp(0.0, 1.0);
            let dc = plane[off] as f32 / 255.0;
            let dm = plane[off + 1] as f32 / 255.0;
            let dy = plane[off + 2] as f32 / 255.0;
            let dk = plane[off + 3] as f32 / 255.0;
            let mc = eff * sc + (1.0 - eff) * dc;
            let mm = eff * sm + (1.0 - eff) * dm;
            let my = eff * sy + (1.0 - eff) * dy;
            let mk = eff * sk + (1.0 - eff) * dk;
            plane[off] = (mc.clamp(0.0, 1.0) * 255.0).round() as u8;
            plane[off + 1] = (mm.clamp(0.0, 1.0) * 255.0).round() as u8;
            plane[off + 2] = (my.clamp(0.0, 1.0) * 255.0).round() as u8;
            plane[off + 3] = (mk.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }

    /// Coverage-aware mirror of RGB-source paints into the CMYK
    /// sidecar. Pattern matches [`Self::mirror_cmyk_paint_into_sidecar_with_coverage`].
    pub(super) fn mirror_rgb_paint_into_sidecar_with_coverage(
        &mut self,
        pixmap: &Pixmap,
        snapshot: &[u8],
        coverage: Option<&[u8]>,
        gs: &GraphicsState,
        doc: &PdfDocument,
        fill_side: bool,
    ) {
        if self.cmyk_sidecar.is_none() || coverage.is_none() {
            self.mirror_rgb_paint_into_sidecar(pixmap, snapshot, gs, doc, fill_side);
            return;
        }
        let has_cmyk = if fill_side {
            gs.fill_color_cmyk.is_some()
        } else {
            gs.stroke_color_cmyk.is_some()
        };
        if has_cmyk {
            return;
        }
        let overprint = if fill_side {
            gs.fill_overprint
        } else {
            gs.stroke_overprint
        };
        if overprint {
            return;
        }
        let alpha = if fill_side { gs.fill_alpha } else { gs.stroke_alpha };
        let (sc, sm, sy, sk) = self.resolve_rgb_paint_to_cmyk(gs, doc, fill_side);

        let coverage = coverage.expect("checked above");
        if self.knockout_resources.active() && doc.output_intent_cmyk_profile().is_none() {
            let alpha = snapshot.as_chunks::<4>().0.iter().map(|pixel| pixel[3]);
            self.compose_group_process_path(coverage, alpha, [sc, sm, sy, sk], gs, fill_side);
            return;
        }
        let plane = self.cmyk_sidecar.as_mut().expect("checked above").cmyk_mut();
        for px in 0..(plane.len() / 4) {
            let cov = coverage[px];
            if cov == 0 {
                continue;
            }
            // Effective alpha at this pixel = path coverage · paint alpha. ~keep
            let eff = (cov as f32 / 255.0) * alpha.clamp(0.0, 1.0);
            let off = px * 4;
            let dc = plane[off] as f32 / 255.0;
            let dm = plane[off + 1] as f32 / 255.0;
            let dy = plane[off + 2] as f32 / 255.0;
            let dk = plane[off + 3] as f32 / 255.0;
            let mc = eff * sc + (1.0 - eff) * dc;
            let mm = eff * sm + (1.0 - eff) * dm;
            let my = eff * sy + (1.0 - eff) * dy;
            let mk = eff * sk + (1.0 - eff) * dk;
            plane[off] = (mc.clamp(0.0, 1.0) * 255.0).round() as u8;
            plane[off + 1] = (mm.clamp(0.0, 1.0) * 255.0).round() as u8;
            plane[off + 2] = (my.clamp(0.0, 1.0) * 255.0).round() as u8;
            plane[off + 3] = (mk.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
        let _ = snapshot;
    }

    /// Coverage-aware mirror of opaque CMYK paints into the sidecar.
    /// Like [`Self::mirror_cmyk_paint_into_sidecar`] but uses the
    /// pre-rasterised coverage instead of the snap-vs-dest diff.
    pub(super) fn mirror_cmyk_paint_into_sidecar_with_coverage(
        &mut self,
        pixmap: &Pixmap,
        snapshot: &[u8],
        coverage: Option<&[u8]>,
        gs: &GraphicsState,
        doc: &PdfDocument,
        fill_side: bool,
    ) {
        if self.cmyk_sidecar.is_none() || coverage.is_none() {
            self.mirror_cmyk_paint_into_sidecar(pixmap, snapshot, gs, doc, fill_side);
            return;
        }

        let (sc, sm, sy, sk) = if fill_side {
            match gs.fill_color_cmyk {
                Some(v) => v,
                None => return,
            }
        } else {
            match gs.stroke_color_cmyk {
                Some(v) => v,
                None => return,
            }
        };
        // Skip when the paint is transparent or overprint — those
        // paths handle the sidecar update themselves. ~keep
        let alpha = if fill_side { gs.fill_alpha } else { gs.stroke_alpha };
        let overprint = if fill_side {
            gs.fill_overprint
        } else {
            gs.stroke_overprint
        };
        let transparent = alpha < 1.0 || gs.blend_mode != "Normal" || gs.smask.is_some();
        let group_fallback =
            transparent && self.knockout_resources.active() && doc.output_intent_cmyk_profile().is_none();
        if overprint || (transparent && !group_fallback) {
            return;
        }

        let coverage = coverage.expect("checked above");
        if group_fallback {
            let alpha = snapshot.as_chunks::<4>().0.iter().map(|pixel| pixel[3]);
            self.compose_group_process_path(coverage, alpha, [sc, sm, sy, sk], gs, fill_side);
            return;
        }
        let plane = self.cmyk_sidecar.as_mut().expect("checked above").cmyk_mut();
        let source = [sc, sm, sy, sk];
        for (pixel, &coverage) in plane.as_chunks_mut::<4>().0.iter_mut().zip(coverage) {
            let effective = f32::from(coverage) / 255.0;
            for (ink, source) in pixel.iter_mut().zip(source) {
                *ink = (effective * source * 255.0 + (1.0 - effective) * f32::from(*ink))
                    .clamp(0.0, 255.0)
                    .round() as u8;
            }
        }
    }

    pub(super) fn group_path_snapshot(
        &mut self,
        pixmap: &Pixmap,
        gs: &GraphicsState,
        doc: &PdfDocument,
        fill_side: bool,
    ) -> Result<Option<GroupPathSnapshot>> {
        let (source, _, overprint) = Self::process_path_state(gs, fill_side);
        if !self.knockout_resources.active()
            || self.cmyk_sidecar.is_none()
            || overprint
            || doc.output_intent_cmyk_profile().is_some()
        {
            return Ok(None);
        }
        let (c, m, y, k) = source.unwrap_or_else(|| self.resolve_rgb_paint_to_cmyk(gs, doc, fill_side));
        let workspace = self.knockout_resources.reserve(Some(pixmap.data().len() / 4))?;
        Ok(Some(GroupPathSnapshot {
            alpha: Self::extract_alpha_as_coverage(pixmap),
            source: [c, m, y, k],
            _workspace: workspace,
        }))
    }

    pub(super) fn process_path_state(gs: &GraphicsState, fill_side: bool) -> (Option<(f32, f32, f32, f32)>, f32, bool) {
        if fill_side {
            (gs.fill_color_cmyk, gs.fill_alpha, gs.fill_overprint)
        } else {
            (gs.stroke_color_cmyk, gs.stroke_alpha, gs.stroke_overprint)
        }
    }

    pub(super) fn compose_group_process_path(
        &mut self,
        coverage: &[u8],
        backdrop_alpha: impl Iterator<Item = u8>,
        source: [f32; 4],
        gs: &GraphicsState,
        fill_side: bool,
    ) {
        let (_, opacity, _) = Self::process_path_state(gs, fill_side);
        let Some(sidecar) = self.cmyk_sidecar.as_mut() else {
            return;
        };
        for ((pixel, &coverage), alpha) in sidecar
            .cmyk_mut()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(coverage)
            .zip(backdrop_alpha)
        {
            if coverage == 0 {
                continue;
            }
            let effective = f32::from(coverage) / 255.0 * opacity.clamp(0.0, 1.0);
            let source = group_compositing::process_blend(&gs.blend_mode, pixel, f32::from(alpha) / 255.0, source);
            for (ink, source) in pixel.iter_mut().zip(source) {
                *ink = (effective * source * 255.0 + (1.0 - effective) * f32::from(*ink))
                    .clamp(0.0, 255.0)
                    .round() as u8;
            }
        }
    }

    /// Predicate: should the spot-lane mirror fire for the current paint?
    ///
    /// Returns `true` when:
    /// 1. The sidecar is allocated (page declares transparency / overprint
    ///    AND a CMYK OutputIntent is present).
    /// 2. The active side declares spot inks via `gs.fill_spot_inks` /
    ///    `gs.stroke_spot_inks` (populated by SetFillColorN /
    ///    SetStrokeColorN when the colour space is /Separation or
    ///    /DeviceN per ISO 32000-1 §8.6.6.4 / §8.6.6.5).
    /// 3. At least one of those inks has a corresponding plane in
    ///    `sidecar.spot_names()`. An ink with no plane is the §8.6.6.3
    ///    "device has no plate for this colorant" branch — the
    ///    alternate colour space's CMYK decomposition lands on the
    ///    process plane via the existing CMYK mirror, so there is no
    ///    spot-lane work for this paint.
    pub(super) fn spot_paint_active(&self, gs: &GraphicsState, fill_side: bool) -> bool {
        let Some(sidecar) = self.cmyk_sidecar.as_ref() else {
            return false;
        };
        let inks = if fill_side {
            &gs.fill_spot_inks
        } else {
            &gs.stroke_spot_inks
        };
        if inks.is_empty() {
            return false;
        }
        inks.iter()
            .any(|(name, _)| sidecar.spot_index(name).is_some() || (name == "All" && !sidecar.spot_names().is_empty()))
    }

    /// Apply per-pixel spot lane composition for the most recent paint.
    ///
    /// Composition follows ISO 32000-1 §11.3.3 (basic compositing
    /// formula) + §11.7.4.2 (per-lane BM dispatch). For each active
    /// source spot ink whose plane exists on the page:
    ///
    /// 1. Classify the requested `gs.blend_mode` via
    ///    [`BlendModeClass::from_name`]. The §11.6.3 unknown-name
    ///    fallback keeps unrecognised modes on the /Normal path.
    /// 2. Read the spot's per-lane dispatch
    ///    ([`BlendModeClass::spot_dispatch`]) — for
    ///    [`SpotBlendDispatch::SubstituteNormal`] the §11.7.4.2 rule
    ///    forces /Normal on the spot lane regardless of the requested
    ///    mode.
    /// 3. Compose the new tint per pixel:
    ///    `t_r = (1 - α') · t_b + α' · B(t_b, t_s)` where
    ///    `α' = coverage · gs_alpha`, `t_b` is the stored tint (times the
    ///    backdrop alpha), `t_s` is the source tint, and `B(·, ·)` is the
    ///    dispatched blend function. Per §11.3.5.2 Table 136 the separable
    ///    formulas operate on additive components, so
    ///    [`blend_subtractive_tint`](crate::rendering::sidecar::blend_subtractive_tint)
    ///    complements the tints before the blend and the result after
    ///    it. With nonzero backdrop alpha `a_b`, it blends against the
    ///    unpremultiplied tint `t_b / a_b` and mixes the blend with the
    ///    source by `a_b` (§11.3.6). Only /Normal skips the round trip: `B = c_s`
    ///    holds in both representations. The backdrop alpha is the
    ///    sidecar's per-lane painted plane, so an explicit tint-0 paint
    ///    is a backdrop and untouched paper is not.
    ///
    /// Spot inks active on the source but with no plane in the sidecar
    /// (device does not carry the colorant per §8.6.6.3) are silently
    /// skipped — the composite RGB pixmap already received the
    /// alternate-CS approximation through the rasteriser.
    ///
    /// Other spot inks (in `sidecar.spot_names()` but NOT in the
    /// source's `gs.fill_spot_inks` / `gs.stroke_spot_inks`) are NOT
    /// touched. Per §11.7.3, every paint conceptually hits every
    /// component; for unsourced components the spec assigns "additive
    /// 1.0 / subtractive 0.0". Under /Normal: result = source 0.0
    /// composed against backdrop t_b gives `(1 - α') · t_b + α' · 0 =
    /// (1 - α') · t_b` — which for opaque paints `(α' = 1)` would
    /// ERASE the backdrop. Per §11.7.4.3 CompatibleOverprint, when
    /// overprint is enabled the spec instead preserves the backdrop on
    /// unsourced channels (B(c_b, c_s) = c_b). We adopt the
    /// overprint-preserving semantics unconditionally for unsourced
    /// spot lanes: real-world PDFs that target spot inks almost always
    /// expect "paint only what I said to paint" (the CompatibleOverprint
    /// behaviour), and the erase-on-unsourced policy under /Normal
    /// without overprint produces visually wrong output that no
    /// prepress workflow desires. This is pinned as
    /// [`HONEST_GAP_SPOT_LANE_UNSOURCED_PRESERVE_BACKDROP`] in the
    /// probes.
    pub(super) fn mirror_spot_paint_into_sidecar_with_coverage(
        &mut self,
        pixmap: &Pixmap,
        snapshot: &[u8],
        coverage: Option<&[u8]>,
        gs: &GraphicsState,
        fill_side: bool,
    ) {
        if !self.spot_paint_active(gs, fill_side) {
            return;
        }

        let source_inks: Vec<(String, f32)> = if fill_side {
            gs.fill_spot_inks.clone()
        } else {
            gs.stroke_spot_inks.clone()
        };
        let gs_alpha = if fill_side { gs.fill_alpha } else { gs.stroke_alpha };

        // §11.7.4.2 dispatch: classify the requested BM once. ~keep
        let class = crate::rendering::sidecar::BlendModeClass::from_name(&gs.blend_mode);
        // Per §11.7.4.2 the spot lane either uses the requested BM
        // unchanged, or substitutes /Normal. SubstituteNormal returns
        // "Normal" so the separable_blend helper takes the c_s path
        // identically. ~keep
        let effective_bm: &str = match class.spot_dispatch() {
            crate::rendering::sidecar::SpotBlendDispatch::UseRequested => gs.blend_mode.as_str(),
            crate::rendering::sidecar::SpotBlendDispatch::SubstituteNormal => "Normal",
        };

        // Build a coverage source. Two shapes:
        // * `coverage`: pre-rasterised path coverage from the path-paint
        //   helpers (`rasterise_fill_coverage` / `rasterise_stroke_coverage`).
        //   Bytes are 0..255 effective coverage per pixel.
        // * `None`: paint sites that don't have a separate rasteriser
        //   call (FillStroke combos, text, shading, Do). Fall back to a
        //   snapshot-vs-post diff: any pixel that changed is treated as
        //   "fully painted" (coverage = 255). This loses partial-coverage
        //   fidelity at AA edges; interior pixels are byte-exact. ~keep
        let post = pixmap.data();
        let computed_coverage: Vec<u8>;
        let cov_slice: &[u8] = if let Some(c) = coverage {
            c
        } else {
            debug_assert_eq!(post.len(), snapshot.len());
            computed_coverage = (0..post.len() / 4)
                .map(|px| {
                    let off = px * 4;
                    let changed = post[off] != snapshot[off]
                        || post[off + 1] != snapshot[off + 1]
                        || post[off + 2] != snapshot[off + 2]
                        || post[off + 3] != snapshot[off + 3];
                    if changed { 255 } else { 0 }
                })
                .collect();
            &computed_coverage
        };

        let sidecar = match self.cmyk_sidecar.as_mut() {
            Some(s) => s,
            None => return,
        };

        // §8.6.6.4: the colorant /All paints every spot lane too. ~keep
        let lanes: Vec<(usize, f32)> = source_inks
            .iter()
            .flat_map(|(name, tint)| {
                let lanes: Vec<usize> = if name == "All" {
                    (0..sidecar.spot_names().len()).collect()
                } else {
                    // §8.6.6.3: ink not in the device's plate set → no spot
                    // lane to write. The composite RGB pixmap already carries
                    // the alternate-CS approximation. ~keep
                    sidecar.spot_index(name).into_iter().collect()
                };
                lanes.into_iter().map(move |lane| (lane, *tint))
            })
            .collect();
        for (idx, tint) in lanes {
            let Some((plane, painted)) = sidecar.spot_lane_mut(idx) else {
                continue;
            };
            // The `tint` value is the operator's component for this
            // colorant — already subtractive per §8.6.6.4 / §8.6.6.5. ~keep
            let c_s = tint.clamp(0.0, 1.0);
            debug_assert_eq!(plane.len(), cov_slice.len());

            for (px, cov) in cov_slice.iter().enumerate() {
                let cov = *cov;
                if cov == 0 {
                    continue;
                }
                // Effective coverage·alpha — §11.3.3's α_s. ~keep
                let alpha = (cov as f32 / 255.0) * gs_alpha;
                let alpha = alpha.clamp(0.0, 1.0);
                let t_b = plane[px] as f32 / 255.0;
                let a_b = painted[px] as f32 / 255.0;
                let blended = crate::rendering::sidecar::blend_subtractive_tint(effective_bm, t_b, a_b, c_s);
                let t_r = (1.0 - alpha) * t_b + alpha * blended;
                plane[px] = (t_r.clamp(0.0, 1.0) * 255.0).round() as u8;
                // §11.3.3 union of the backdrop alpha and the source alpha. ~keep
                let a_r = a_b + alpha - a_b * alpha;
                painted[px] = (a_r.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
    }

    /// Apply ISO 32000-1 §11.7.4.3 CompatibleOverprint to every painted
    /// pixel.
    ///
    /// The §11.7.4.3 blend function `B(c_b, c_s)` returns a subtractive
    /// tint per Table 149, dispatched on source colour space × OP × OPM:
    ///
    /// |Source CS                            |Component          |OP=true OPM=0|OP=true OPM=1                |
    /// |-------------------------------------|-------------------|-------------|-----------------------------|
    /// |DeviceCMYK direct                    |C, M, Y, K         |c_s          |c_s if c_s≠0 else c_b        |
    /// |DeviceCMYK direct                    |Process not in CMYK|c_s          |c_s                          |
    /// |DeviceCMYK direct                    |Spot               |c_b          |c_b                          |
    /// |Any other process CS (e.g. DeviceGray|Process            |c_s          |c_s                          |
    /// |  DeviceRGB, ICCBased, DeviceCMYK    |Spot               |c_b          |c_b                          |
    /// |  via sampled image)                 |                   |             |                             |
    /// |Separation / DeviceN                 |Process            |c_b          |c_b                          |
    /// |                                     |Named spot         |c_s          |c_s                          |
    /// |                                     |Unnamed spot       |c_b          |c_b                          |
    ///
    /// The OPM=1 zero-source-preserve rule is specific to row 1
    /// (DeviceCMYK directly specified). §11.7.4.5 makes this explicit:
    /// "Nonzero overprint mode shall apply only to painting operations
    /// that use the current colour in the graphics state when the
    /// current colour space is DeviceCMYK".
    ///
    /// Each painted pixel composes per §11.3.3 as
    /// `c_r = α · B(c_b, c_s) + (1 − α) · c_b`, where α is the effective
    /// shape×opacity at the pixel. This helper recovers α from the
    /// snapshot-vs-post-paint diff like the coverage-less compose path
    /// does; the coverage-aware variant
    /// ([`Self::apply_overprint_after_paint_with_coverage`]) reads α
    /// directly from the path coverage mask + `gs` alpha.
    ///
    /// The process lanes (CMYK) are written to the sidecar plane and
    /// converted to RGB via the OutputIntent ICC (falling back to the
    /// additive-clamp `cmyk_to_rgb` round-trip when no profile is
    /// available). Spot lanes are handled separately by
    /// [`Self::mirror_spot_paint_into_sidecar_with_coverage`] — for
    /// Separation / DeviceN sources the named spot lane carries c_s; for
    /// all other source classes the spot lane is preserved (no write),
    /// matching Table 149's spot row.
    pub(super) fn apply_overprint_after_paint(
        &mut self,
        pixmap: &mut Pixmap,
        snapshot: &[u8],
        gs: &GraphicsState,
        doc: &PdfDocument,
        fill_side: bool,
    ) {
        let Some(source) = self.overprint_source(gs, doc, fill_side) else {
            return;
        };
        let opm = gs.overprint_mode;
        let alpha_g = if fill_side { gs.fill_alpha } else { gs.stroke_alpha };
        let (sc, sm, sy, sk) = source.cmyk;
        // ICC path active when the CMYK sidecar plane is present AND an
        // OutputIntent CMYK profile is available. The merged CMYK then
        // runs through the ICC; otherwise the additive-clamp
        // `cmyk_to_rgb` round-trip stays in place. ~keep
        let icc_path = self.cmyk_sidecar.is_some() && doc.output_intent_cmyk_profile().is_some();
        let icc_profile = if icc_path {
            doc.output_intent_cmyk_profile()
        } else {
            None
        };
        let icc_intent = if icc_path {
            Some(crate::color::RenderingIntent::from_pdf_name(&gs.rendering_intent))
        } else {
            None
        };
        let icc_transform = match (icc_profile.as_ref(), icc_intent) {
            (Some(profile), Some(intent)) => Some(self.icc_transform_cache.get_or_build(profile, intent)),
            _ => None,
        };

        // Pre-compute the convert-first source RGB the rasteriser
        // actually wrote. Used to invert the source-over alpha blend
        // and recover effective coverage·alpha per pixel. Mirrors the
        // `apply_cmyk_compose_after_paint` recovery for byte-identity
        // with the compose-first path. ~keep
        let src_rgb_ic = if matches!(
            source.class,
            SourceCsClass::NamedProcess(_) | SourceCsClass::SeparationOrDeviceN
        ) {
            // Coverage must be recovered from the alternate RGB the paint actually used. ~keep
            let side = if fill_side { PaintSide::Fill } else { PaintSide::Stroke };
            let (r, g, b) = self.pipeline_resolve_rgba(doc, gs, side).map_or(
                if fill_side {
                    gs.fill_color_rgb
                } else {
                    gs.stroke_color_rgb
                },
                |(r, g, b, _)| (r, g, b),
            );
            [r, g, b]
        } else if let Some(transform) = icc_transform.as_ref() {
            let c_u8 = (sc.clamp(0.0, 1.0) * 255.0).round() as u8;
            let m_u8 = (sm.clamp(0.0, 1.0) * 255.0).round() as u8;
            let y_u8 = (sy.clamp(0.0, 1.0) * 255.0).round() as u8;
            let k_u8 = (sk.clamp(0.0, 1.0) * 255.0).round() as u8;
            let rgb = transform.convert_cmyk_pixel(c_u8, m_u8, y_u8, k_u8);
            [rgb[0] as f32 / 255.0, rgb[1] as f32 / 255.0, rgb[2] as f32 / 255.0]
        } else {
            let (r, g, b) = cmyk_to_rgb(sc, sm, sy, sk);
            [r, g, b]
        };

        let spot_ink = self.spot_overprint_ink(source, gs, doc, fill_side);
        let spot_part = self.spot_part_ink(source, gs, doc, fill_side);
        let dest = pixmap.data_mut();
        debug_assert_eq!(dest.len(), snapshot.len());

        for px in 0..(dest.len() / 4) {
            let off = px * 4;

            let painted = dest[off] != snapshot[off]
                || dest[off + 1] != snapshot[off + 1]
                || dest[off + 2] != snapshot[off + 2]
                || dest[off + 3] != snapshot[off + 3];
            if !painted {
                continue;
            }

            let snap_r = snapshot[off] as f32 / 255.0;
            let snap_g = snapshot[off + 1] as f32 / 255.0;
            let snap_b = snapshot[off + 2] as f32 / 255.0;
            let post_r = dest[off] as f32 / 255.0;
            let post_g = dest[off + 1] as f32 / 255.0;
            let post_b = dest[off + 2] as f32 / 255.0;
            let diffs = [
                (snap_r - src_rgb_ic[0]).abs(),
                (snap_g - src_rgb_ic[1]).abs(),
                (snap_b - src_rgb_ic[2]).abs(),
            ];
            let (max_idx, max_diff) = diffs
                .iter()
                .enumerate()
                .fold((0usize, 0.0_f32), |acc, (i, &v)| if v > acc.1 { (i, v) } else { acc });
            let c_alpha = if max_diff > 1.0 / 255.0 {
                let (snap_ch, post_ch, src_ch) = match max_idx {
                    0 => (snap_r, post_r, src_rgb_ic[0]),
                    1 => (snap_g, post_g, src_rgb_ic[1]),
                    _ => (snap_b, post_b, src_rgb_ic[2]),
                };
                ((snap_ch - post_ch) / (snap_ch - src_ch)).clamp(0.0, 1.0)
            } else {
                alpha_g
            };
            if let Some(ink) = spot_ink {
                let prior = self.spot_sim_at(px, &snapshot[off..off + 4]);
                lay_spot_ink(&mut dest[off..off + 3], &snapshot[off..off + 4], ink, c_alpha);
                let laid = [dest[off], dest[off + 1], dest[off + 2], dest[off + 3]];
                self.record_spot_sim(px, multiply_factors(prior, ink_factor(ink, c_alpha)), laid);
                continue;
            }

            let prior = self.spot_sim_at(px, &snapshot[off..off + 4]);
            // Backdrop CMYK from sidecar; additive-clamp fallback when
            // the sidecar is None. ~keep
            let (dc, dm, dy, dk_existing) = if let Some(plane) = self.cmyk_sidecar.as_ref().map(CmykSidecar::cmyk) {
                (
                    plane[off] as f32 / 255.0,
                    plane[off + 1] as f32 / 255.0,
                    plane[off + 2] as f32 / 255.0,
                    plane[off + 3] as f32 / 255.0,
                )
            } else {
                let dr = snapshot[off] as f32 / 255.0;
                let dg = snapshot[off + 1] as f32 / 255.0;
                let db = snapshot[off + 2] as f32 / 255.0;
                ((1.0 - dr).max(0.0), (1.0 - dg).max(0.0), (1.0 - db).max(0.0), 0.0_f32)
            };

            // Per-channel §11.7.4.3 CompatibleOverprint blend function,
            // then §11.3.3 composition with effective alpha. ~keep
            let mc = compose_overprint_channel(source.class, ProcessChannel::C, sc, dc, opm, c_alpha);
            let mm = compose_overprint_channel(source.class, ProcessChannel::M, sm, dm, opm, c_alpha);
            let my = compose_overprint_channel(source.class, ProcessChannel::Y, sy, dy, opm, c_alpha);
            let mk = compose_overprint_channel(source.class, ProcessChannel::K, sk, dk_existing, opm, c_alpha);

            // CMYK → RGB conversion. ICC path for the press-accurate
            // case; additive-clamp `cmyk_to_rgb` for the fallback. ~keep
            let (r_byte, g_byte, b_byte) = if let Some(transform) = icc_transform.as_ref() {
                let mc_u8 = (mc.clamp(0.0, 1.0) * 255.0).round() as u8;
                let mm_u8 = (mm.clamp(0.0, 1.0) * 255.0).round() as u8;
                let my_u8 = (my.clamp(0.0, 1.0) * 255.0).round() as u8;
                let mk_u8 = (mk.clamp(0.0, 1.0) * 255.0).round() as u8;
                let rgb = transform.convert_cmyk_pixel(mc_u8, mm_u8, my_u8, mk_u8);
                (rgb[0], rgb[1], rgb[2])
            } else {
                let (rr, rg, rb) = cmyk_to_rgb(mc, mm, my, mk);
                (
                    (rr * 255.0).round().clamp(0.0, 255.0) as u8,
                    (rg * 255.0).round().clamp(0.0, 255.0) as u8,
                    (rb * 255.0).round().clamp(0.0, 255.0) as u8,
                )
            };

            // Preserve the painted pixel's alpha (post-paint alpha
            // already accounts for the paint's contribution); just
            // overwrite RGB with the per-channel composed value. ~keep
            // The spot inks laid earlier stay over the process colour rebuilt from the plates. ~keep
            let [r_byte, g_byte, b_byte] = apply_factor([r_byte, g_byte, b_byte], prior);
            dest[off] = r_byte;
            dest[off + 1] = g_byte;
            dest[off + 2] = b_byte;
            let mut factor = prior;
            if let Some(ink) = spot_part {
                // `dest` is premultiplied and its alpha already holds the paint, so the spot part
                // multiplies the premultiplied process colour within that alpha. ~keep
                let alpha = dest[off + 3];
                let process = [r_byte, g_byte, b_byte].map(|value| (u16::from(value) * u16::from(alpha) / 255) as u8);
                let process = [process[0], process[1], process[2], 255];
                lay_spot_ink(&mut dest[off..off + 3], &process, ink, c_alpha);
                factor = multiply_factors(prior, ink_factor(ink, c_alpha));
            }
            self.record_spot_sim(px, factor, [dest[off], dest[off + 1], dest[off + 2], dest[off + 3]]);

            // Mirror the composed CMYK into the sidecar so subsequent
            // paints see the post-overprint backdrop. ~keep
            if let Some(plane) = self.cmyk_sidecar.as_mut().map(CmykSidecar::cmyk_mut) {
                plane[off] = (mc.clamp(0.0, 1.0) * 255.0).round() as u8;
                plane[off + 1] = (mm.clamp(0.0, 1.0) * 255.0).round() as u8;
                plane[off + 2] = (my.clamp(0.0, 1.0) * 255.0).round() as u8;
                plane[off + 3] = (mk.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
    }
}

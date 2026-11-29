//! XObject, inline-image and shading operator arms (`Do`, `BI`, `sh`) of the operator loop.

use super::*;

impl PageRenderer {
    pub(super) fn op_do(
        &mut self,
        pixmap: &mut Pixmap,
        st: &mut OpLoopState<'_>,
        env: OpEnv<'_>,
        name: &str,
    ) -> Result<()> {
        let OpEnv {
            base_transform,
            doc,
            page_num,
            resources,
        } = env;
        if st.excluded_layer_depth == 0 {
            let gs_clone = st.gs_stack.current().clone();
            let transform = combine_transforms(base_transform, &gs_clone.ctm);
            let clip = st.clip_stack.last().and_then(|c| c.as_deref());
            tracing::trace!("Do: rendering XObject '{}'", name);
            let (is_form, group_boundary) = self.xobject_kind(name, resources, doc).unwrap_or_default();
            let _image_workspace = if is_form {
                None
            } else {
                self.reserve_raster_workspace(pixmap, &gs_clone, 6, knockout::SIDECAR_SNAPSHOT_COPIES)?
            };
            let _ordinary_form_mask = if is_form && !group_boundary && gs_clone.smask.is_some() {
                Some(self.knockout_resources.reserve(Some(0))?)
            } else {
                None
            };
            let image_mask = !is_form && self.xobject_is_image_mask(name, resources, doc);
            let spot_image = !is_form && !image_mask && self.xobject_paints_spot_colours(name, resources, doc);
            let snapshots =
                self.xobject_paint_snapshots(pixmap, &gs_clone, doc, group_boundary, image_mask, spot_image)?;
            let own_colour = !is_form && !image_mask && !spot_image && self.own_colour_mirrored(&gs_clone);
            // §8.9.5 + §8.9.6.2 + §11.7.3: the Image / ImageMask paint alone gives the spot mirror a
            // geometry-true coverage and an own-colour image its colour for the sidecar. Forms run
            // their own per-paint mirrors (round 3's P0 fix). ~keep
            let coverage_wanted = !is_form && (snapshots.spot.is_some() || self.knockout_shape.is_some());
            let image_paint = (coverage_wanted || own_colour)
                .then(|| self.rasterise_image_xobject_paint(name, transform, &gs_clone, resources, doc, clip, false))
                .flatten();
            let image_coverage = image_paint
                .as_ref()
                .filter(|_| coverage_wanted)
                .map(Self::extract_alpha_as_coverage);
            let backdrop_alpha = self.own_colour_backdrop_alpha(pixmap, &gs_clone, own_colour);
            let image_geometry = (self.knockout_shape.is_some() && !is_form)
                .then(|| self.rasterise_image_xobject_coverage(name, transform, &gs_clone, resources, doc, clip, true))
                .flatten();
            self.render_xobject(
                pixmap,
                name,
                transform,
                &gs_clone,
                resources,
                doc,
                page_num,
                clip,
                base_transform,
            )?;
            self.apply_paint_modulators(
                pixmap,
                snapshots,
                image_coverage.as_deref(),
                PaintModulatorContext {
                    gs: &gs_clone,
                    doc,
                    page_num,
                    resources,
                    base_transform,
                    fill_side: true,
                    knockout_coverage: image_geometry.as_deref(),
                },
            )?;
            if let Some(paint) = image_paint.filter(|_| own_colour) {
                self.mirror_own_colour_paint_into_sidecar(&paint, backdrop_alpha.as_deref(), &gs_clone, doc);
            }
        }
        Ok(())
    }

    pub(super) fn op_inline_image(
        &mut self,
        pixmap: &mut Pixmap,
        st: &mut OpLoopState<'_>,
        env: OpEnv<'_>,
        dict: &std::collections::HashMap<String, Object>,
        data: &[u8],
    ) -> Result<()> {
        let OpEnv {
            base_transform, doc, ..
        } = env;
        if st.excluded_layer_depth == 0 {
            let gs_clone = st.gs_stack.current().clone();
            let transform = combine_transforms(base_transform, &gs_clone.ctm);
            let clip = st.clip_stack.last().and_then(|c| c.as_deref());
            let expanded = crate::extractors::images::expand_inline_image_dict(dict.clone());
            let is_image_mask = expanded
                .get("ImageMask")
                .map(|o| matches!(o, Object::Boolean(true)))
                .unwrap_or(false);
            let synthetic = Object::Stream {
                dict: expanded,
                data: bytes::Bytes::copy_from_slice(data),
            };
            if self.knockout_shape.is_some() {
                self.collect_inline_image_shape(&synthetic, transform, &gs_clone, doc, clip, is_image_mask)?;
            }
            if is_image_mask {
                self.paint_inline_image_mask(pixmap, &synthetic, transform, clip, &gs_clone, env)?;
            } else if let Err(error) =
                self.render_image(pixmap, &synthetic, None, transform, doc, clip, None, None, &gs_clone)
            {
                tracing::warn!(
                    error_code = error.telemetry_code(),
                    error_offset = ?error.telemetry_offset(),
                    "skipping unrenderable inline image"
                );
            }
        }
        Ok(())
    }

    /// Paints an inline stencil mask. It paints the current colour (§8.9.6.2), so it takes the
    /// colour-lane corrections an image-mask XObject takes. ~keep
    fn paint_inline_image_mask(
        &mut self,
        pixmap: &mut Pixmap,
        synthetic: &Object,
        transform: Transform,
        clip: Option<&tiny_skia::Mask>,
        gs_clone: &GraphicsState,
        env: OpEnv<'_>,
    ) -> Result<()> {
        let OpEnv {
            base_transform,
            doc,
            page_num,
            resources,
        } = env;
        let snapshots = PaintModulatorSnapshots {
            process_path: None,
            cmyk_compose: self.cmyk_compose_snapshot(pixmap, gs_clone, doc, true),
            overprint: self.overprint_snapshot(pixmap, gs_clone, doc, true),
            spot: self.spot_paint_snapshot(pixmap, gs_clone, true),
            smask: self.paint_mask_snapshots(pixmap, gs_clone)?,
        };
        // The current colour through the pipeline, as an image-mask XObject paints it. ~keep
        let spliced = self.pipeline_resolve_paint_gs(doc, gs_clone, PipelinePaintKind::ImageMask);
        if let Err(error) = self.render_image_mask(
            pixmap,
            synthetic,
            None,
            transform,
            doc,
            clip,
            spliced.as_ref().unwrap_or(gs_clone),
            (base_transform, resources),
        ) {
            tracing::warn!(
                error_code = error.telemetry_code(),
                error_offset = ?error.telemetry_offset(),
                "skipping unrenderable inline ImageMask"
            );
        }
        self.apply_paint_modulators(
            pixmap,
            snapshots,
            None,
            PaintModulatorContext {
                gs: gs_clone,
                doc,
                page_num,
                resources,
                base_transform,
                fill_side: true,
                knockout_coverage: None,
            },
        )
    }

    pub(super) fn op_paint_shading(
        &mut self,
        pixmap: &mut Pixmap,
        st: &mut OpLoopState<'_>,
        env: OpEnv<'_>,
        name: &str,
    ) -> Result<()> {
        let OpEnv {
            base_transform,
            doc,
            page_num,
            resources,
        } = env;
        if st.excluded_layer_depth == 0 {
            let mut gs_clone = st.gs_stack.current().clone();
            self.seed_shading_spot_inks(&mut gs_clone, name, resources, doc);
            let transform = combine_transforms(base_transform, &gs_clone.ctm);
            let clip = st.clip_stack.last().and_then(|c| c.as_deref());
            // §11.4.7 + §11.7.4 + §11.4 cycle: shading is a fill-side paint, so the snapshot/apply
            // cadence mirrors the path-Fill arm. The shading's per-pixel colour comes from the
            // gradient interpolator, not the current colour, so the fill colour is no source for
            // the overprint and compose-first corrections; a process shading writes its own colour
            // into the sidecar instead (#3530). ~keep
            let smask_snap = self.paint_mask_snapshots(pixmap, &gs_clone)?;
            let spot_snap = self.spot_paint_snapshot(pixmap, &gs_clone, true);
            let own_colour =
                self.own_colour_mirrored(&gs_clone) && !self.shading_paints_spot_colours(name, resources, doc);
            let backdrop_alpha = self.own_colour_backdrop_alpha(pixmap, &gs_clone, own_colour);
            // §8.7.4 + §11.7.3: rasterise the shading
            // geometry (intersected with the active clip)
            // so the spot mirror sees the geometry-true
            // per-pixel coverage of the gradient. ~keep
            let shading_paint = (spot_snap.is_some() || self.knockout_shape.is_some() || own_colour)
                .then(|| self.rasterise_shading_paint(name, transform, &gs_clone, resources, doc, clip))
                .flatten();
            let shading_coverage = shading_paint
                .as_ref()
                .filter(|_| spot_snap.is_some() || self.knockout_shape.is_some())
                .map(Self::extract_alpha_as_coverage);
            self.render_shading(pixmap, name, transform, &gs_clone, resources, doc, clip)?;
            self.apply_paint_modulators(
                pixmap,
                PaintModulatorSnapshots {
                    process_path: None,
                    cmyk_compose: None,
                    overprint: None,
                    spot: spot_snap,
                    smask: smask_snap,
                },
                shading_coverage.as_deref(),
                PaintModulatorContext {
                    gs: &gs_clone,
                    doc,
                    page_num,
                    resources,
                    base_transform,
                    fill_side: true,
                    knockout_coverage: None,
                },
            )?;
            if let Some(paint) = shading_paint.filter(|_| own_colour) {
                self.mirror_own_colour_paint_into_sidecar(&paint, backdrop_alpha.as_deref(), &gs_clone, doc);
            }
        }
        Ok(())
    }

    /// Whether an image or shading in a process colour space writes its own colour into the
    /// sidecar: only with a sidecar, and not under a soft mask, which the scratch paint lacks. ~keep
    fn own_colour_mirrored(&self, gs: &GraphicsState) -> bool {
        self.cmyk_sidecar.is_some() && gs.smask.is_none()
    }

    /// The canvas alpha before an own-colour paint, for a blend mode other than Normal. ~keep
    fn own_colour_backdrop_alpha(&self, pixmap: &Pixmap, gs: &GraphicsState, own_colour: bool) -> Option<Vec<u8>> {
        (own_colour && gs.blend_mode != "Normal").then(|| Self::extract_alpha_as_coverage(pixmap))
    }

    fn xobject_paint_snapshots(
        &mut self,
        pixmap: &mut Pixmap,
        gs_clone: &GraphicsState,
        doc: &PdfDocument,
        group_boundary: bool,
        image_mask: bool,
        spot_image: bool,
    ) -> Result<PaintModulatorSnapshots> {
        // §11.4.7 + §11.7.4 + §11.4 cycle: the entire
        // XObject paint (Form or Image) sits inside the
        // snapshot bracket so a /SMask attached via
        // ExtGState modulates the cumulative
        // contribution. Image XObjects always behave as
        // fill-side paints; Form XObjects honour their
        // own internal ExtGState changes (the snapshot
        // captures the page-level state, the Form runs
        // recursively, and the apply blends the Form's
        // contribution against the captured backdrop).
        //
        // Per-subtype dispatch for the post-Do colour-
        // lane modulators: Image / ImageMask XObjects do
        // NOT execute their own paint operators — their
        // pixel data is painted using the outer
        // graphics state, so the post-Do CMYK compose,
        // overprint and spot-lane mirrors are how those
        // lanes learn about the contribution. Form
        // XObjects DO execute their own paint operators
        // (Fill / Stroke / FillStroke / Do / ShowText /
        // shading), each of which runs its own per-
        // paint sidecar mirror with the FORM's gs at
        // the time of the paint. Re-applying the outer
        // gs's CMYK / overprint / spot mirror after a
        // Form Do would composite the form's region
        // again with whatever colour the OUTER gs had,
        // double-counting (and, when the outer colour
        // differs from the form's, overwriting the
        // form's mirror writes — the QA-6 / QA-6-DIAG-2
        // failure mode where outer /K's iteration 2
        // /Inner Do lost the inner Form's spot
        // contribution). SMask attenuation always
        // applies — an outer /SMask gs in effect at the
        // Do attaches to the Do's entire region
        // regardless of how the inner produced its
        // pixels. ~keep
        let smask_snap = if group_boundary {
            None
        } else {
            self.paint_mask_snapshots(pixmap, gs_clone)?
        };
        // An image that is not a mask paints the colours of its own samples, so the current colour
        // gives it no overprint source, compose-first colour or spot inks (#3530). An image in a
        // Separation or DeviceN space still takes the current spot tints, as its samples are not
        // routed to the spot lanes. ~keep
        let (overprint_snap, cmyk_compose_snap) = if image_mask {
            (
                self.overprint_snapshot(pixmap, gs_clone, doc, true),
                self.cmyk_compose_snapshot(pixmap, gs_clone, doc, true),
            )
        } else {
            (None, None)
        };
        let spot_snap = if image_mask || spot_image {
            self.spot_paint_snapshot(pixmap, gs_clone, true)
        } else {
            None
        };
        Ok(PaintModulatorSnapshots {
            process_path: None,
            cmyk_compose: cmyk_compose_snap,
            overprint: overprint_snap,
            spot: spot_snap,
            smask: smask_snap,
        })
    }

    fn seed_shading_spot_inks(
        &mut self,
        gs_clone: &mut GraphicsState,
        name: &str,
        resources: &Object,
        doc: &PdfDocument,
    ) {
        // §8.7.4 + §11.7.3: when the shading's
        // /ColorSpace is /Separation or non-process
        // /DeviceN, surface the ink-name list (paired
        // with the /Function /C0 endpoint tints) onto
        // `gs_clone.fill_spot_inks` so the spot mirror
        // sees a non-empty source ink set and fires.
        // Without this the shading paint silently
        // bypasses the spot mirror because the gating
        // (`spot_paint_active`) checks
        // `gs.fill_spot_inks`, which is otherwise
        // populated only by `cs`/`scn` colour-set
        // operators — none of which fire before `sh`. ~keep
        // The shading's inks replace the fill's, which the shading does not paint. ~keep
        if self.cmyk_sidecar.is_some() {
            gs_clone.fill_spot_inks = self.resolve_shading_spot_inks(name, resources, doc).unwrap_or_default();
        }
    }
}

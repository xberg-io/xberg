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
            let clip = st.clip.as_deref();
            tracing::trace!("Do: rendering XObject '{}'", name);
            let (is_form, group_boundary) = self.xobject_kind(name, resources, doc).unwrap_or_default();
            let _workspaces = self.reserve_do_workspaces(pixmap, &gs_clone, is_form, group_boundary)?;
            let image_mask = !is_form && self.xobject_is_image_mask(name, resources, doc);
            let spot_image = !is_form && !image_mask && self.xobject_paints_spot_colours(name, resources, doc);
            let bounds = self.do_snapshot_bounds(pixmap, name, &gs_clone, (is_form, group_boundary), env, clip);
            let mut snapshots =
                self.xobject_paint_snapshots(pixmap, &gs_clone, doc, (group_boundary, image_mask), bounds)?;
            let own_colour = !is_form && !image_mask && !spot_image && self.cmyk_sidecar.is_some();
            let stencil = image_mask && self.stencil_writes_process(&gs_clone, doc);
            let ink = ImageInk::of(own_colour, spot_image, stencil);
            // Overprint and compose-first also write a stencil's process plates. ~keep
            self.keep_process_for_mask(&mut snapshots.smask, ink.is_some() || image_mask);
            // §8.9.5 + §8.9.6.2 + §11.7.3: the Image / ImageMask paint alone gives the spot mirror a
            // geometry-true coverage and an own-colour image its colour for the sidecar. Forms run
            // their own per-paint mirrors (round 3's P0 fix). ~keep
            let coverage_wanted = !is_form && (snapshots.spot.is_some() || self.knockout_shape.is_some());
            let image_paint = (coverage_wanted || own_colour || stencil)
                .then(|| self.rasterise_image_xobject_paint(name, transform, &gs_clone, env, clip, false))
                .flatten();
            let image_coverage = image_paint
                .as_ref()
                .filter(|_| coverage_wanted)
                .map(Self::extract_alpha_as_coverage);
            let backdrop_alpha = self.own_colour_backdrop_alpha(pixmap, &gs_clone, own_colour || stencil);
            let image_geometry = (self.knockout_shape.is_some() && !is_form)
                .then(|| self.rasterise_image_xobject_coverage(name, transform, &gs_clone, env, clip, true))
                .flatten();
            self.render_xobject(pixmap, name, transform, &gs_clone, env, clip)?;
            let paint = (
                image_paint.as_ref(),
                backdrop_alpha.as_deref(),
                image_geometry.as_deref(),
            );
            self.mirror_xobject_ink(ink, paint, (name, transform), &gs_clone, env, clip);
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
        }
        Ok(())
    }

    /// The workspaces a `Do` holds while it paints: the raster copies of an image paint, or the
    /// mask slot of an ordinary form under a soft mask.
    fn reserve_do_workspaces(
        &mut self,
        pixmap: &Pixmap,
        gs: &GraphicsState,
        is_form: bool,
        group_boundary: bool,
    ) -> Result<(
        Option<knockout_resources::Reservation>,
        Option<knockout_resources::Reservation>,
    )> {
        let image = if is_form {
            None
        } else {
            self.reserve_raster_workspace(pixmap, gs, 6, knockout::SIDECAR_SNAPSHOT_COPIES)?
        };
        let ordinary_form_mask = if is_form && !group_boundary && gs.smask.is_some() {
            Some(self.knockout_resources.reserve(Some(0))?)
        } else {
            None
        };
        Ok((image, ordinary_form_mask))
    }

    /// Writes an image XObject's ink into the sidecar after it paints, as `ink` says: its own
    /// process colour, its spot tints, or a stencil's current colour. `paint` is the image alone
    /// on a scratch raster, the canvas alpha before it and its knockout geometry. ~keep
    fn mirror_xobject_ink(
        &mut self,
        ink: Option<ImageInk>,
        (paint, backdrop_alpha, geometry): (Option<&Pixmap>, Option<&[u8]>, Option<&[u8]>),
        (name, transform): (&str, Transform),
        gs: &GraphicsState,
        env: OpEnv<'_>,
        clip: Option<&tiny_skia::Mask>,
    ) {
        let OpEnv { doc, resources, .. } = env;
        match (ink, paint) {
            (Some(ImageInk::OwnColour), Some(paint)) => {
                self.mirror_own_colour_paint_into_sidecar(paint, backdrop_alpha, gs, doc);
            }
            (Some(ImageInk::Stencil), Some(paint)) => self.mirror_stencil_process(paint, backdrop_alpha, gs, doc),
            (Some(ImageInk::Spot), _) => {
                if let Some((image, image_ref)) = self.resolve_image_xobject(name, resources, doc) {
                    self.mirror_spot_image_into_sidecar(
                        &image,
                        image_ref,
                        resources,
                        ImagePaint {
                            transform,
                            gs,
                            doc,
                            clip,
                        },
                        geometry,
                    );
                }
            }
            _ => {}
        }
    }

    /// Whether a stencil mask's current colour reaches the process plates here: with a sidecar,
    /// unless overprint or the compose-first correction writes them instead. A pattern fill paints
    /// the pattern's colours, which a uniform write would misstate, so it leaves the plates. ~keep
    fn stencil_writes_process(&self, gs: &GraphicsState, doc: &PdfDocument) -> bool {
        self.cmyk_sidecar.is_some()
            && !gs.fill_overprint
            && !self.cmyk_compose_active(gs, doc, true)
            && !self.is_pattern_space(&gs.fill_color_space)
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
            let clip = st.clip.as_deref();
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
            let replay = ImagePaint {
                transform,
                gs: &gs_clone,
                doc,
                clip,
            };
            if is_image_mask {
                self.paint_inline_image_mask(pixmap, &synthetic, replay, env)?;
            } else {
                self.paint_inline_image(pixmap, &synthetic, replay, env)?;
            }
        }
        Ok(())
    }

    /// Paints an inline image that is not a mask. Like an image XObject, it writes its own colour
    /// into the sidecar and takes the graphics state's soft mask (#3557). ~keep
    fn paint_inline_image(
        &mut self,
        pixmap: &mut Pixmap,
        synthetic: &Object,
        replay: ImagePaint<'_>,
        env: OpEnv<'_>,
    ) -> Result<()> {
        let ImagePaint {
            transform,
            gs: gs_clone,
            doc,
            clip,
        } = replay;
        let OpEnv {
            base_transform,
            page_num,
            resources,
            ..
        } = env;
        let mut smask = self.paint_mask_snapshots(pixmap, gs_clone, image_paint_bounds(pixmap, transform))?;
        let spot_image = synthetic
            .as_dict()
            .and_then(|dict| dict.get("ColorSpace"))
            .is_some_and(|space| space_paints_spot_colours(space, resources, doc));
        let own_colour = !spot_image && self.cmyk_sidecar.is_some();
        self.keep_process_for_mask(&mut smask, own_colour || spot_image);
        let paint = own_colour
            .then(|| self.rasterise_image_object_paint(synthetic, (None, None), replay, false))
            .flatten();
        let backdrop_alpha = self.own_colour_backdrop_alpha(pixmap, gs_clone, own_colour);
        if let Err(error) = self.render_image(pixmap, synthetic, None, replay, None, None) {
            crate::diagnostics::diag_warn!(
                operation = "render_image",
                error_code = error.telemetry_code(),
                error_offset = ?error.telemetry_offset(),
                "skipping unrenderable inline image"
            );
        }
        if let Some(paint) = paint {
            self.mirror_own_colour_paint_into_sidecar(&paint, backdrop_alpha.as_deref(), gs_clone, doc);
        }
        if spot_image {
            self.mirror_spot_image_into_sidecar(
                synthetic,
                None,
                resources,
                ImagePaint {
                    transform,
                    gs: gs_clone,
                    doc,
                    clip,
                },
                None,
            );
        }
        let Some(smask) = smask else {
            return Ok(());
        };
        let ctx = PaintModulatorContext {
            gs: gs_clone,
            doc,
            page_num,
            resources,
            base_transform,
            fill_side: true,
            knockout_coverage: None,
        };
        self.apply_paint_mask(pixmap, smask, ctx)
    }

    /// Paints an inline stencil mask. It paints the current colour (§8.9.6.2), so it takes the
    /// colour-lane corrections an image-mask XObject takes. ~keep
    fn paint_inline_image_mask(
        &mut self,
        pixmap: &mut Pixmap,
        synthetic: &Object,
        replay: ImagePaint<'_>,
        env: OpEnv<'_>,
    ) -> Result<()> {
        let ImagePaint {
            transform,
            gs: gs_clone,
            doc,
            ..
        } = replay;
        let OpEnv {
            base_transform,
            page_num,
            resources,
            ..
        } = env;
        let bounds = image_paint_bounds(pixmap, transform);
        let mut snapshots = PaintModulatorSnapshots {
            process_path: None,
            cmyk_compose: self.cmyk_compose_snapshot(pixmap, gs_clone, doc, true, bounds),
            overprint: self.overprint_snapshot(pixmap, gs_clone, doc, true, bounds),
            spot: self.spot_paint_snapshot(pixmap, gs_clone, true, bounds),
            smask: self.paint_mask_snapshots(pixmap, gs_clone, bounds)?,
        };
        let stencil = self.stencil_writes_process(gs_clone, doc);
        // Overprint and compose-first also write a stencil's process plates. ~keep
        self.keep_process_for_mask(&mut snapshots.smask, true);
        // The stencil's own coverage, as an image-mask XObject's: a diff misses a stencil whose colour
        // matches its backdrop. A knockout group collects the inline shape itself. ~keep
        let spot_coverage = snapshots.spot.is_some() && self.knockout_shape.is_none();
        let paint = (spot_coverage || stencil)
            .then(|| self.rasterise_image_object_paint(synthetic, (None, None), replay, false))
            .flatten();
        let coverage = paint
            .as_ref()
            .filter(|_| spot_coverage)
            .map(Self::extract_alpha_as_coverage);
        let backdrop_alpha = self.own_colour_backdrop_alpha(pixmap, gs_clone, stencil);
        // The current colour through the pipeline, as an image-mask XObject paints it. ~keep
        let spliced = self.pipeline_resolve_paint_gs(doc, gs_clone, PipelinePaintKind::ImageMask);
        if let Err(error) = self.render_image_mask(
            pixmap,
            synthetic,
            None,
            ImagePaint {
                gs: spliced.as_ref().unwrap_or(gs_clone),
                ..replay
            },
            (base_transform, resources),
        ) {
            crate::diagnostics::diag_warn!(
                operation = "render_image",
                error_code = error.telemetry_code(),
                error_offset = ?error.telemetry_offset(),
                "skipping unrenderable inline ImageMask"
            );
        }
        if let (true, Some(paint)) = (stencil, paint.as_ref()) {
            self.mirror_stencil_process(paint, backdrop_alpha.as_deref(), gs_clone, doc);
        }
        self.apply_paint_modulators(
            pixmap,
            snapshots,
            coverage.as_deref(),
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
        if st.excluded_layer_depth == 0 && self.charge_shading(pixmap) {
            let mut gs_clone = st.gs_stack.current().clone();
            self.seed_shading_spot_inks(&mut gs_clone, name, resources, doc);
            // A one-colorant spot shading writes its own tint per pixel, not an endpoint tint. ~keep
            let spot_shading = self
                .cmyk_sidecar
                .is_some()
                .then(|| self.single_colorant_shading(name, resources, doc))
                .flatten();
            if spot_shading.is_some() {
                gs_clone.fill_spot_inks.clear();
            }
            let transform = combine_transforms(base_transform, &gs_clone.ctm);
            let clip = st.clip.as_deref();
            // §11.4.7 + §11.7.4 + §11.4 cycle: shading is a fill-side paint, so the snapshot/apply
            // cadence mirrors the path-Fill arm. The shading's per-pixel colour comes from the
            // gradient interpolator, not the current colour, so the fill colour is no source for
            // the overprint and compose-first corrections; a process shading writes its own colour
            // into the sidecar instead (#3530). ~keep
            let bounds = self.shading_snapshot_bounds(pixmap, &gs_clone, clip);
            let mut smask_snap = self.paint_mask_snapshots(pixmap, &gs_clone, bounds)?;
            let spot_snap = self.spot_paint_snapshot(pixmap, &gs_clone, true, bounds);
            let own_colour = self.cmyk_sidecar.is_some() && !self.shading_paints_spot_colours(name, resources, doc);
            self.keep_process_for_mask(&mut smask_snap, own_colour || spot_shading.is_some());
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
            self.render_shading(
                pixmap,
                name,
                resources,
                ShadingPaint {
                    transform,
                    gs: &gs_clone,
                    doc,
                    clip,
                },
            )?;
            if let Some(paint) = shading_paint.filter(|_| own_colour) {
                self.mirror_own_colour_paint_into_sidecar(&paint, backdrop_alpha.as_deref(), &gs_clone, doc);
            } else if let Some((shading, colorant)) = spot_shading {
                self.mirror_spot_shading_into_sidecar(&shading, &colorant, transform, &gs_clone, doc, clip);
            }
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
        }
        Ok(())
    }

    /// The pixels a `Do` snapshots: an image stays on its unit square. A form takes a snapshot
    /// only when it is an ordinary form under a soft mask (a transparency group applies the mask to
    /// its own result), and reaches what the clip and its `/BBox` allow. A form that cannot be
    /// looked up holds the whole raster. ~keep
    fn do_snapshot_bounds(
        &self,
        pixmap: &Pixmap,
        name: &str,
        gs: &GraphicsState,
        (is_form, group_boundary): (bool, bool),
        env: OpEnv<'_>,
        clip: Option<&tiny_skia::Mask>,
    ) -> Option<PixelRect> {
        let transform = combine_transforms(env.base_transform, &gs.ctm);
        if !is_form {
            return image_paint_bounds(pixmap, transform);
        }
        if gs.smask.is_none() || group_boundary {
            return None;
        }
        let Ok(Some((form, _))) = Self::named_xobject(name, env.resources, env.doc) else {
            return PixelRect::of(pixmap);
        };
        let Object::Stream { ref dict, .. } = *form else {
            return PixelRect::of(pixmap);
        };
        // An inner soft mask whose transfer is NaN at some value blanks those pixels across the
        // whole page (`blend_mask_alpha`), which only a whole-raster restore undoes. ~keep
        let resources = dict.get("Resources").unwrap_or(env.resources);
        if resources_may_blend_non_finite(env.doc, resources, FORM_TRANSFER_SCAN_DEPTH, &mut {
            FORM_TRANSFER_SCAN_BUDGET
        }) {
            return PixelRect::of(pixmap);
        }
        let transform = transform.pre_concat(form_matrix(dict));
        let bbox = form_bbox_rect(dict, env.doc, transform);
        form_paint_bounds(pixmap, bbox, transform, clip)
    }

    /// The pixels an `sh` paint snapshots. Finding the clip's extent scans the mask, so only a
    /// paint that snapshots does it.
    fn shading_snapshot_bounds(
        &self,
        pixmap: &Pixmap,
        gs: &GraphicsState,
        clip: Option<&tiny_skia::Mask>,
    ) -> Option<PixelRect> {
        (gs.smask.is_some() || self.cmyk_sidecar.is_some())
            .then(|| clip_paint_bounds(pixmap, clip))
            .flatten()
    }

    /// A paint that writes the process plates before its soft mask applies keeps their pre-paint
    /// state, so the mask attenuates the write against it (§11.6.5.2). ~keep
    pub(super) fn keep_process_for_mask(&self, mask: &mut Option<PaintMaskSnapshots>, writes_process: bool) {
        if let (true, Some(mask)) = (writes_process, mask.as_mut()) {
            if mask.process.is_none() {
                let bounds = mask.rgba.bounds();
                mask.process = self.cmyk_sidecar.as_ref().map(|sidecar| {
                    let dims = sidecar.dims();
                    let snapshot = RgbaSnapshot::of(sidecar.cmyk(), dims, bounds);
                    #[cfg(test)]
                    self.charge_sidecar_snapshot(snapshot.byte_len());
                    snapshot
                });
            }
        }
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
        (group_boundary, image_mask): (bool, bool),
        bounds: Option<PixelRect>,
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
            self.paint_mask_snapshots(pixmap, gs_clone, bounds)?
        };
        // An image that is not a mask paints the colours of its own samples, so the current colour
        // gives it no overprint source, compose-first colour or spot inks (#3530); one in a
        // Separation or DeviceN space writes its own tints into the spot lanes (#3557). ~keep
        let (overprint_snap, cmyk_compose_snap) = if image_mask {
            (
                self.overprint_snapshot(pixmap, gs_clone, doc, true, bounds),
                self.cmyk_compose_snapshot(pixmap, gs_clone, doc, true, bounds),
            )
        } else {
            (None, None)
        };
        let spot_snap = if image_mask {
            self.spot_paint_snapshot(pixmap, gs_clone, true, bounds)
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

/// How many nested forms deep a form's resources are searched for a soft-mask transfer function.
pub(super) const FORM_TRANSFER_SCAN_DEPTH: u8 = 3;

/// How many resource entries one search reads before it assumes the worst.
pub(super) const FORM_TRANSFER_SCAN_BUDGET: usize = 256;

/// Whether `resources`, or the forms they name down to `depth`, hold an ExtGState soft mask with a
/// `/TR` other than `/Identity`: a transfer function that can return a non-finite value. A search
/// that reads more than `budget` entries, or meets an object it cannot read, answers yes. ~keep
pub(super) fn resources_may_blend_non_finite(
    doc: &PdfDocument,
    resources: &Object,
    depth: u8,
    budget: &mut usize,
) -> bool {
    let Ok(resources) = doc.resolve_borrowed(resources) else {
        return true;
    };
    let Some(entries) = resources.as_dict() else {
        return false;
    };
    if let Some(states) = entries.get("ExtGState") {
        let Ok(states) = doc.resolve_borrowed(states) else {
            return true;
        };
        for state in states.as_dict().into_iter().flat_map(|states| states.values()) {
            if spend(budget) {
                return true;
            }
            let Ok(state) = doc.resolve_borrowed(state) else {
                return true;
            };
            let Some(mask) = state.as_dict().and_then(|state| state.get("SMask")) else {
                continue;
            };
            let Ok(mask) = doc.resolve_borrowed(mask) else {
                return true;
            };
            let transfer = mask.as_dict().and_then(|mask| mask.get("TR"));
            let identity = transfer.and_then(Object::as_name) == Some("Identity");
            if transfer.is_some() && !identity {
                return true;
            }
        }
    }
    if depth == 0 {
        return false;
    }
    let Some(xobjects) = entries.get("XObject") else {
        return false;
    };
    let Ok(xobjects) = doc.resolve_borrowed(xobjects) else {
        return true;
    };
    for xobject in xobjects.as_dict().into_iter().flat_map(|xobjects| xobjects.values()) {
        if spend(budget) {
            return true;
        }
        let Ok(xobject) = doc.resolve_borrowed(xobject) else {
            return true;
        };
        let is_form = xobject
            .as_dict()
            .is_some_and(|dict| dict.get("Subtype").and_then(Object::as_name) == Some("Form"));
        if let (true, Some(inner)) = (is_form, xobject.as_dict().and_then(|dict| dict.get("Resources"))) {
            if resources_may_blend_non_finite(doc, inner, depth - 1, budget) {
                return true;
            }
        }
    }
    false
}

/// Charges one entry to `budget`; true once it is spent.
fn spend(budget: &mut usize) -> bool {
    *budget = budget.saturating_sub(1);
    *budget == 0
}

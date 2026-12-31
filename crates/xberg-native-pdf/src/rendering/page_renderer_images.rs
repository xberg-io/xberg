//! Image and image-mask XObject rendering.

use super::*;

impl PageRenderer {
    /// Whether the named XObject is an image mask (§8.9.6.2), which paints with the current colour.
    pub(super) fn xobject_is_image_mask(&self, name: &str, resources: &Object, doc: &PdfDocument) -> bool {
        let lookup = || -> Option<bool> {
            let (xobj, _) = Self::named_xobject(name, resources, doc).ok()??;
            let Object::Stream { ref dict, .. } = *xobj else {
                return None;
            };
            dict.get("ImageMask").and_then(Object::as_bool)
        };
        lookup().unwrap_or(false)
    }

    /// Render an XObject (image or form).
    /// Resolve the `/Subtype` name of the named XObject in the active
    /// resources without rendering it. The two flags identify a Form and
    /// whether its transparency boundary handles the invocation mask. Used by the `Do` dispatcher
    /// to pick the correct post-Do colour-lane modulators per ISO
    /// 32000-1 §11.4.7 (Image XObjects paint with outer gs; Form
    /// XObjects run their own operators with their own gs).
    pub(super) fn xobject_kind(&self, name: &str, resources: &Object, doc: &PdfDocument) -> Option<(bool, bool)> {
        let (xobj, _) = Self::named_xobject(name, resources, doc).ok()??;
        if let Object::Stream { ref dict, .. } = *xobj {
            let form = dict.get("Subtype").and_then(Object::as_name) == Some("Form");
            let group = form
                && dict
                    .get("Group")
                    .and_then(Object::as_dict)
                    .and_then(|group| group.get("S"))
                    .and_then(Object::as_name)
                    == Some("Transparency");
            return Some((form, group));
        }
        None
    }

    pub(super) fn render_xobject(
        &mut self,
        pixmap: &mut Pixmap,
        name: &str,
        transform: Transform,
        gs: &GraphicsState,
        env: OpEnv<'_>,
        clip_mask: Option<&tiny_skia::Mask>,
    ) -> Result<()> {
        let OpEnv {
            base_transform: mask_transform,
            doc,
            page_num,
            resources,
        } = env;
        if !matches!(resources, Object::Dictionary(_)) {
            return Ok(());
        }
        let Some((xobj, xobj_ref)) = Self::named_xobject(name, resources, doc)? else {
            return Ok(());
        };
        let xobj: &Object = &xobj;
        tracing::trace!("Resolved XObject '{}' type: {:?}", name, xobj);

        if let Object::Stream { ref dict, .. } = *xobj {
            if let Some(smask) = dict.get("SMask") {
                tracing::trace!("Image has SMask: {:?}", smask);
            }
            if let Some(mask) = dict.get("Mask") {
                tracing::trace!("Image has Mask: {:?}", mask);
            }
            if let Some(imask) = dict.get("ImageMask") {
                tracing::trace!("Image is ImageMask: {:?}", imask);
            }
            if let Some(subtype) = dict.get("Subtype").and_then(|o| o.as_name()) {
                match subtype {
                    "Image" => {
                        // ImageMask XObjects (1-bit stencil painted with
                        // the current fill colour) take their fill from
                        // graphics state, not from the pixel data. Route
                        // that fill through the resolution pipeline so a
                        // Type 4 Separation fill paints the mask with the
                        // function-evaluated tint rather than the legacy
                        // `1 - tint` fallback.
                        //
                        // Standard images (`/ImageMask` absent or false)
                        // carry their colour in the pixel data and do
                        // not interact with the pipeline; they pass
                        // straight through to `render_image`. ~keep
                        let is_image_mask = dict
                            .get("ImageMask")
                            .map(|o| matches!(o, Object::Boolean(true)))
                            .unwrap_or(false);
                        if is_image_mask {
                            let spliced = self.pipeline_resolve_paint_gs(doc, gs, PipelinePaintKind::ImageMask);
                            let render_gs: &GraphicsState = spliced.as_ref().unwrap_or(gs);
                            if let Err(error) = self.render_image_mask(
                                pixmap,
                                xobj,
                                xobj_ref,
                                ImagePaint {
                                    transform,
                                    gs: render_gs,
                                    doc,
                                    clip: clip_mask,
                                },
                                (mask_transform, resources),
                            ) {
                                crate::diagnostics::diag_warn!(
                                    operation = "render_image",
                                    error_code = error.telemetry_code(),
                                    error_offset = ?error.telemetry_offset(),
                                    "skipping unrenderable ImageMask XObject"
                                );
                            }
                        } else {
                            let smask = dict.get("SMask").cloned();
                            let mask = dict.get("Mask").cloned();
                            if let Err(error) = self.render_image(
                                pixmap,
                                xobj,
                                xobj_ref,
                                ImagePaint {
                                    transform,
                                    gs,
                                    doc,
                                    clip: clip_mask,
                                },
                                smask,
                                mask,
                            ) {
                                crate::diagnostics::diag_warn!(
                                    operation = "render_image",
                                    error_code = error.telemetry_code(),
                                    error_offset = ?error.telemetry_offset(),
                                    "skipping unrenderable image XObject"
                                );
                            }
                        }
                    }
                    "Form" => {
                        tracing::trace!("XObject '{}' is a Form", name);
                        let stream_data = if let Some(r) = xobj_ref {
                            doc.decode_stream_with_encryption(xobj, r)?
                        } else {
                            doc.decode_stream(xobj)?
                        };

                        let form_resources = dict.get("Resources").unwrap_or(resources);

                        let old_fonts = self.fonts.clone();
                        let old_ext_g_state_fonts = self.ext_g_state_fonts.clone();
                        let old_cs = self.color_spaces.clone();
                        self.load_resources(doc, form_resources)?;

                        if let Err(error) = self.render_form_xobject_with_invocation(
                            pixmap,
                            &dict,
                            &stream_data,
                            OpEnv {
                                base_transform: transform,
                                doc,
                                page_num,
                                resources: form_resources,
                            },
                            Some(FormInvocation {
                                gs,
                                clip: clip_mask,
                                mask_transform,
                                mask_resources: resources,
                            }),
                            true,
                        ) {
                            if matches!(error, Error::Cancelled) {
                                return Err(error);
                            }
                            crate::diagnostics::diag_warn!(
                                error_code = error.telemetry_code(),
                                error_offset = ?error.telemetry_offset(),
                                "skipping malformed Form XObject"
                            );
                        }

                        self.fonts = old_fonts;
                        self.ext_g_state_fonts = old_ext_g_state_fonts;
                        self.color_spaces = old_cs;
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    pub(super) fn skip_image(&mut self, reference: Option<ObjectRef>) -> bool {
        if self.images_suppressed {
            return true;
        }
        let Some((selected, include)) = self.image_selection else {
            return false;
        };
        let matches = reference == Some(selected);
        self.image_selection_matches += usize::from(matches);
        matches != include
    }

    /// Render an image XObject.
    pub(super) fn render_image(
        &mut self,
        pixmap: &mut Pixmap,
        xobject: &Object,
        obj_ref: Option<ObjectRef>,
        paint: ImagePaint<'_>,
        smask_obj: Option<Object>,
        mask_obj: Option<Object>,
    ) -> Result<()> {
        use crate::extractors::images::{ImageData, extract_image_from_xobject, extract_image_from_xobject_at};

        let ImagePaint {
            transform,
            gs,
            doc,
            clip: clip_mask,
        } = paint;
        if self.skip_image(obj_ref)
            || !self.charge_picture(
                pixmap,
                transform,
                doc,
                [Some(xobject), smask_obj.as_ref(), mask_obj.as_ref()],
            )
        {
            return Ok(());
        }
        let color_space_map = self.color_spaces.clone();
        // A /Mask, an /SMask and an in-data soft mask are all sampled against the image's own
        // samples (the referenced ones by nearest neighbour), so only an image free of every one of
        // them may be decoded at its painted footprint. ~keep
        let reduced_target = {
            let full_size_samples_needed = mask_obj.is_some()
                || smask_obj.is_some()
                || xobject
                    .as_dict()
                    .and_then(|dict| dict.get("SMaskInData"))
                    .and_then(Object::as_integer)
                    .is_some_and(|value| value != 0);
            let painted = (transform.sx.hypot(transform.ky), transform.kx.hypot(transform.sy));
            (!full_size_samples_needed
                && painted.0.is_finite()
                && painted.1.is_finite()
                && painted.0 >= 1.0
                && painted.1 >= 1.0)
                .then(|| (painted.0.ceil() as u32, painted.1.ceil() as u32))
        };
        let mut pdf_image = match reduced_target {
            Some(target) => {
                extract_image_from_xobject_at(Some(doc), xobject, obj_ref, Some(&color_space_map), Some(target))?
            }
            None => extract_image_from_xobject(Some(doc), xobject, obj_ref, Some(&color_space_map))?,
        };
        let mut decode = image_budget::JpegDecode::Full;
        let mut blit = image_budget::Blit::PreResize;
        let mut canvas = 0;
        let placement = image_budget::Placement::new(transform);
        if self.source_image_budget.is_some() {
            // Image admission counts only the canvas and sidecar, and a decode never reserves
            // workspace, so the kept mask plane is released here rather than coexisting with it. ~keep
            self.knockout_resources.release_plane();
        }
        let omit_allowed = self.soft_mask_depth == 0;
        if let Some(budget) = self.source_image_budget.as_mut() {
            let sidecar = self.cmyk_sidecar.as_ref().map_or(0, CmykSidecar::image_buffer_bytes);
            canvas = sidecar
                .saturating_add(pixmap.data().len() as u64)
                .max(self.knockout_resources.retained_bytes());
            // A colour-key /Mask and an in-data soft mask index the full-size samples. ~keep
            let admission = if matches!(mask_obj, Some(Object::Array(_))) || pdf_image.soft_mask_in_data().is_some() {
                budget.admit_jpeg_at(&pdf_image, canvas, placement).map(|admitted| {
                    blit = admitted;
                })
            } else {
                let unmasked = mask_obj.is_none() && smask_obj.is_none();
                budget
                    .admit_jpeg_decode(&pdf_image, canvas, placement, unmasked)
                    .map(|admitted| {
                        decode = admitted.decode;
                        blit = admitted.blit;
                    })
            };
            if let Err(error) = admission {
                if omit_allowed && budget.omit_refused() {
                    return Ok(());
                }
                return Err(error);
            }
        }
        // Masks read the full-size RGBA raster and a direct draw resamples it, so only an unmasked
        // pre-resized downscale is resized in the source's own gray or RGB format, widening just the
        // resized raster to RGBA. The JPEG charges above, made for the RGBA path, bound its peak
        // (`image_budget::native_downscale_peak_bytes`). ~keep
        let native = mask_obj.is_none()
            && smask_obj.is_none()
            && pdf_image.soft_mask_in_data().is_none()
            && blit == image_budget::Blit::PreResize;
        let raw_source = (pdf_image.width(), pdf_image.height());
        let raw_transform = image_unit_square_transform(transform, raw_source.0, raw_source.1);
        let resized_raw = native
            .then(|| native_samples(&pdf_image))
            .flatten()
            .and_then(|(samples, components)| {
                native_downscale(samples, components, raw_source, raw_transform).map(|resized| (resized, components))
            });
        if let Some((resized, components)) = resized_raw {
            drop(pdf_image);
            let paint = pixmap_paint_for_image_blit(raw_transform, gs.fill_alpha, &gs.blend_mode);
            blit_native_resized(pixmap, resized, components, raw_transform, paint, clip_mask);
            return Ok(());
        }
        // A colour-key /Mask on a raw CMYK image needs the stored CMYK samples, which the decoded
        // raster no longer carries, so that combination keeps the source raster. Every other mask
        // reads the decoded image or a separate plane, so the raw raster can be moved below.
        let keep_raster_for_color_key = matches!(mask_obj.as_ref(), Some(Object::Array(_)))
            && *pdf_image.color_space() != crate::extractors::images::ColorSpace::Indexed
            && pdf_image.color_key_samples().is_none()
            && pdf_image.samples_are_raw()
            && pdf_image.bits_per_component() == 8
            && matches!(
                pdf_image.data(),
                ImageData::Raw {
                    format: crate::extractors::images::PixelFormat::CMYK,
                    ..
                }
            );
        let decoded = match (pdf_image.data(), decode) {
            (ImageData::Jpeg(bytes), image_budget::JpegDecode::Reduced(denominator)) => {
                image_budget::decode_reduced_jpeg(bytes, denominator)
                    .and_then(|image| match pdf_image.separation_tints() {
                        Some(tints) => tints.map_image(image),
                        None => Ok(image),
                    })
                    .map(|image| (image, None))
            }
            // Only an image without a /Mask or /SMask is decoded in place, and those masks are the
            // only readers of the source raster below, so an empty one stands in for it. ~keep
            (ImageData::Jpeg(bytes), image_budget::JpegDecode::InPlace) => {
                image_budget::decode_jpeg_into_rgba(bytes, (pdf_image.width(), pdf_image.height())).map(|mut rgba| {
                    if let Some(tints) = pdf_image.separation_tints() {
                        tints.map_rgba(&mut rgba);
                    }
                    (image::DynamicImage::new_luma8(0, 0), Some(rgba))
                })
            }
            // A raw raster is moved into the decoded image instead of copied. A colour-key mask
            // reads the moved samples back from that decoded image; the tint transforms do not move.
            // ~keep
            _ if !keep_raster_for_color_key => Ok((pdf_image.take_dynamic_image()?, None)),
            _ => Ok((pdf_image.to_dynamic_image()?, None)),
        };
        let (dynamic_image, rgba_image) = match decoded {
            Ok(decoded) => decoded,
            Err(error) => {
                if let Some(budget) = self.source_image_budget.as_mut() {
                    budget.refuse_failed_reduction(&pdf_image, canvas, placement);
                }
                return Err(error);
            }
        };
        let decoded_source = (dynamic_image.width(), dynamic_image.height());
        let decoded_transform = image_unit_square_transform(transform, decoded_source.0, decoded_source.1);
        let resized_decoded = (native && rgba_image.is_none())
            .then(|| native_decoded_samples(&dynamic_image))
            .flatten()
            .and_then(|(samples, components)| {
                native_downscale(samples, components, decoded_source, decoded_transform)
                    .map(|resized| (resized, components))
            });
        if let Some((resized, components)) = resized_decoded {
            drop(dynamic_image);
            let paint = pixmap_paint_for_image_blit(decoded_transform, gs.fill_alpha, &gs.blend_mode);
            blit_native_resized(pixmap, resized, components, decoded_transform, paint, clip_mask);
            return Ok(());
        }
        let mut rgba_image = rgba_image.unwrap_or_else(|| dynamic_image.to_rgba8());

        // A referenced ImageMask uses stencil polarity: default /Decode [0 1]
        // makes sample 0 opaque, while [1 0] reverses it. ~keep
        if let Some(mask_ref) = mask_obj {
            if let Some(ref_obj) = mask_ref.as_reference() {
                if let Ok(mask_stream) = doc.load_object_shared(ref_obj) {
                    match extract_image_from_xobject(Some(doc), &mask_stream, Some(ref_obj), Some(&color_space_map)) {
                        Ok(mask_image) => {
                            if let Some(budget) = self.source_image_budget.as_mut() {
                                let sidecar = self.cmyk_sidecar.as_ref().map_or(0, CmykSidecar::image_buffer_bytes);
                                budget.admit_referenced_mask(
                                    &mask_image,
                                    &pdf_image,
                                    &dynamic_image,
                                    &rgba_image,
                                    sidecar.saturating_add(pixmap.data().len() as u64),
                                )?;
                            }
                            if let Ok(mask_dyn) = mask_image.into_dynamic_image() {
                                let mask_gray = mask_dyn.into_luma8();
                                let is_image_mask = mask_stream
                                    .as_dict()
                                    .and_then(|dict| dict.get("ImageMask"))
                                    .is_some_and(|value| matches!(value, Object::Boolean(true)));
                                let mw = mask_gray.width();
                                let mh = mask_gray.height();
                                let iw = rgba_image.width();
                                let ih = rgba_image.height();
                                // Extracted ImageMask luma is black for the painting sample,
                                // including after an inverted /Decode is folded in. Alpha has
                                // the opposite polarity: black ink must be fully opaque. ~keep
                                let room = self.masked_raster_limit(
                                    pixmap,
                                    transform,
                                    (&pdf_image, &dynamic_image, &rgba_image),
                                    u64::from(mw).saturating_mul(u64::from(mh)).saturating_mul(2),
                                );
                                let before = rgba_image.dimensions();
                                let applied = fold_mask_into_alpha(&mut rgba_image, &mask_gray, is_image_mask, room);
                                self.charge_widening(before, &rgba_image, (mw, mh), room);
                                if !applied {
                                    // No mask sample to test: leave the base
                                    // image fully opaque rather than guessing. ~keep
                                    crate::diagnostics::diag_warn!(
                                        "Ignoring image Mask: it is {mw}x{mh} and carries \
                                         no sample to test"
                                    );
                                } else {
                                    tracing::trace!("Applied image Mask ({}x{}) to image ({}x{})", mw, mh, iw, ih);
                                }
                            }
                        }
                        Err(_) => {
                            if let Object::Stream { ref dict, .. } = *mask_stream {
                                let mask_dict = dict;
                                let is_image_mask = mask_dict
                                    .get("ImageMask")
                                    .map(|o| matches!(o, Object::Boolean(true)))
                                    .unwrap_or(false);
                                if is_image_mask {
                                    // /Width and /Height may be indirect references
                                    // (ISO 32000-1 §7.3.10); resolve them the same way
                                    // `extract_image_from_xobject` does, or an indirect
                                    // dimension reads as 0 here, the `mw > 0 && mh > 0`
                                    // guard below fails, and the mask is silently
                                    // skipped with no warning at all. ~keep
                                    let resolve_int = |o: &Object| -> Option<i64> {
                                        match o.as_reference() {
                                            Some(r) => doc.load_object(r).ok().and_then(|v| v.as_integer()),
                                            None => o.as_integer(),
                                        }
                                    };
                                    // `as u32` turns a negative /Width into a
                                    // near-u32::MAX stride that passes the
                                    // check below. ~keep
                                    let mw = mask_dict
                                        .get("Width")
                                        .and_then(resolve_int)
                                        .and_then(|v| u32::try_from(v).ok())
                                        .unwrap_or(0);
                                    let mh = mask_dict
                                        .get("Height")
                                        .and_then(resolve_int)
                                        .and_then(|v| u32::try_from(v).ok())
                                        .unwrap_or(0);
                                    if mw > 0 && mh > 0 {
                                        if let Ok(raw_mask_data) =
                                            doc.decode_stream_with_encryption(&mask_stream, ref_obj)
                                        {
                                            // CCITT data may be pass-through (not decompressed).
                                            // Check if we need to decompress Group 4 CCITT. ~keep
                                            let expected_bytes = ((mw as usize + 7) / 8) * mh as usize;
                                            let mask_data = if raw_mask_data.len() < expected_bytes / 2 {
                                                let k = mask_dict
                                                    .get("DecodeParms")
                                                    .and_then(|o| o.as_dict())
                                                    .and_then(|d| d.get("K"))
                                                    .and_then(|o| o.as_integer())
                                                    .unwrap_or(0);
                                                if k == -1 {
                                                    let ccitt_result =
                                                        crate::extractors::ccitt_bilevel::decompress_ccitt_capped(
                                                            &raw_mask_data,
                                                            &crate::decoders::CcittParams {
                                                                columns: mw,
                                                                rows: Some(mh),
                                                                k: -1,
                                                                ..Default::default()
                                                            },
                                                            doc.limits().max_decompressed_size,
                                                        )
                                                        .map(|(packed, _)| packed);
                                                    match ccitt_result {
                                                        Ok(mut decompressed) => {
                                                            tracing::trace!(
                                                                "CCITT Group4 decompressed mask: {} → {} bytes",
                                                                raw_mask_data.len(),
                                                                decompressed.len()
                                                            );
                                                            // The decoder emits 1 for ink; the stencil rule
                                                            // below reads PDF sample values, where 0 marks. ~keep
                                                            for b in &mut decompressed {
                                                                *b = !*b;
                                                            }
                                                            decompressed
                                                        }
                                                        Err(error) => {
                                                            trace_ccitt_mask_decode_failure(&error);
                                                            raw_mask_data
                                                        }
                                                    }
                                                } else {
                                                    raw_mask_data
                                                }
                                            } else {
                                                raw_mask_data
                                            };
                                            // 1-bit mask: each byte has 8 pixels, MSB first ~keep
                                            let iw = rgba_image.width();
                                            let ih = rgba_image.height();
                                            let inverted_decode = mask_dict
                                                .get("Decode")
                                                .and_then(Object::as_array)
                                                .and_then(|decode| decode.first())
                                                .is_some_and(|first| match first {
                                                    Object::Integer(value) => *value > 0,
                                                    Object::Real(value) => *value > 0.5,
                                                    _ => false,
                                                });
                                            let room = self.masked_raster_limit(
                                                pixmap,
                                                transform,
                                                (&pdf_image, &dynamic_image, &rgba_image),
                                                mask_data.len() as u64,
                                            );
                                            let before = rgba_image.dimensions();
                                            fold_bilevel_stencil_into_alpha(
                                                &mut rgba_image,
                                                &mask_data,
                                                (mw, mh),
                                                inverted_decode,
                                                room,
                                            );
                                            self.charge_widening(before, &rgba_image, (mw, mh), room);
                                            tracing::trace!(
                                                "Applied stencil ImageMask ({}x{}) to image ({}x{})",
                                                mw,
                                                mh,
                                                iw,
                                                ih
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            } else if let Object::Array(mask_array) = &mask_ref {
                // Colour-key masking (ISO 32000-1 §8.9.6.4): the /Mask is an
                // array of 2 × ncomp integers [min1 max1 min2 max2 ...] in the
                // image's pre-Decode colour-component space. A source pixel whose
                // raw component samples all fall within their [min,max] range is
                // made fully transparent. ~keep
                let ncomp = pdf_image.color_space().components();
                if *pdf_image.color_space() == crate::extractors::images::ColorSpace::Indexed {
                    // An Indexed image's colour-key range is stated in its raw
                    // INDEX space (ncomp=1), not the palette-expanded RGB
                    // `samples_are_raw` tracks -- that flag is always false here
                    // once the palette lookup runs, which used to make this
                    // masking unreachable. The extractor keeps the index plane
                    // alongside the RGB precisely so this can read it. (GH#1899) ~keep
                    match (pdf_image.raw_indexed_samples(), parse_color_key_mask(mask_array, ncomp)) {
                        (Some(indices), Some(ranges)) => {
                            apply_color_key_mask_to_indices(indices, &ranges, &mut rgba_image);
                        }
                        (None, _) => {
                            crate::diagnostics::diag_warn!(
                                "Skipping colour-key /Mask: no raw index plane recorded for this \
                                 Indexed image (JPX-coded Indexed images are not yet covered)"
                            );
                        }
                        (_, None) => {
                            crate::diagnostics::diag_warn!(
                                "Ignoring malformed color-key /Mask array (ncomp={})",
                                ncomp
                            );
                        }
                    }
                } else if pdf_image.color_key_samples().is_none() && !pdf_image.samples_are_raw() {
                    // The extractor mapped a non-default /Decode into the
                    // stored samples, so they are no longer in the space the
                    // /Mask ranges are expressed in. Masking them here would
                    // hide the wrong pixels; skip and say so rather than
                    // silently inverting the transparent region. ~keep
                    crate::diagnostics::diag_warn!(
                        "Skipping colour-key /Mask: the stored samples are no longer in the \
                         raw sample space the mask ranges are expressed in"
                    );
                } else {
                    match parse_color_key_mask(mask_array, ncomp) {
                        Some(ranges) => {
                            apply_color_key_mask(&pdf_image, &dynamic_image, &ranges, &mut rgba_image);
                        }
                        None => {
                            crate::diagnostics::diag_warn!(
                                "Ignoring malformed color-key /Mask array (ncomp={})",
                                ncomp
                            );
                        }
                    }
                }
            }
        }

        if let Some(smask_ref) = smask_obj {
            if let Ok(resolved_smask) = doc.resolve_object(&smask_ref) {
                let smask_obj_ref = smask_ref.as_reference();
                if let Ok(smask_image) =
                    extract_image_from_xobject(Some(doc), &resolved_smask, smask_obj_ref, Some(&color_space_map))
                {
                    if let Some(budget) = self.source_image_budget.as_mut() {
                        let sidecar = self.cmyk_sidecar.as_ref().map_or(0, CmykSidecar::image_buffer_bytes);
                        budget.admit_referenced_mask(
                            &smask_image,
                            &pdf_image,
                            &dynamic_image,
                            &rgba_image,
                            sidecar.saturating_add(pixmap.data().len() as u64),
                        )?;
                    }
                    if let Ok(smask_dyn) = smask_image.into_dynamic_image() {
                        let smask_gray = smask_dyn.into_luma8();

                        let room = self.masked_raster_limit(
                            pixmap,
                            transform,
                            (&pdf_image, &dynamic_image, &rgba_image),
                            u64::from(smask_gray.width())
                                .saturating_mul(u64::from(smask_gray.height()))
                                .saturating_mul(2),
                        );
                        let before = rgba_image.dimensions();
                        let applied = fold_mask_into_alpha(&mut rgba_image, &smask_gray, false, room);
                        self.charge_widening(before, &rgba_image, (smask_gray.width(), smask_gray.height()), room);
                        if !applied {
                            crate::diagnostics::diag_warn!(
                                "Ignoring image SMask: it is {}x{} and carries no sample to test",
                                smask_gray.width(),
                                smask_gray.height()
                            );
                        }
                    }
                }
            }
        }

        // The extractor keeps the opacity channel only when the image has no /SMask, so the
        // two soft masks never both apply. ~keep
        let mut color_is_premultiplied = false;
        if let Some(soft_mask) = pdf_image.soft_mask_in_data() {
            let opacity = soft_mask.samples();
            // A /Mask the fold above widened leaves the raster larger than the opacity plane,
            // which stays at the image's own size and is read by nearest neighbour. ~keep
            let plane = (pdf_image.width(), pdf_image.height());
            if fold_opacity_into_alpha(&mut rgba_image, opacity, plane, soft_mask.is_premultiplied()) {
                color_is_premultiplied = soft_mask.is_premultiplied();
            } else {
                crate::diagnostics::diag_warn!(
                    "Ignoring /SMaskInData: the opacity channel does not match the image size"
                );
            }
        }
        // Only the mask admissions above read the source raster. The image budget charges the
        // draw below beside the paint raster alone. ~keep
        drop(dynamic_image);

        // A tiny_skia pixmap holds premultiplied RGBA. `/SMaskInData 2` already supplies colour
        // premultiplied by its opacity; every other decoded image needs the conversion here. ~keep
        if !color_is_premultiplied {
            premultiply_rgba(&mut rgba_image);
        }

        let image_transform = image_unit_square_transform(transform, rgba_image.width(), rgba_image.height());
        let paint = pixmap_paint_for_image_blit(image_transform, gs.fill_alpha, &gs.blend_mode);
        blit_rgba(pixmap, rgba_image, image_transform, paint, clip_mask, blit);
        Ok(())
    }

    /// `(width, height, row_bytes, packed_len, rgba_len)` for a 1-bpc stencil,
    /// rejecting geometry that does not fit or that no stream could back —
    /// before anything is allocated from it.
    ///
    /// /Width and /Height may be indirect references (ISO 32000-1 §7.3.10
    /// permits any dict entry to be one), so `dict.get(key).as_integer()`
    /// alone reads `None` for them; resolve the same way
    /// `extract_image_from_xobject` does for the non-mask image path. ~keep
    pub(crate) fn image_mask_layout(
        dict: &HashMap<String, Object>,
        doc: &PdfDocument,
    ) -> Result<(u32, u32, usize, usize, usize)> {
        let dimension = |key: &str| -> Result<u32> {
            let raw = dict
                .get(key)
                .ok_or_else(|| Error::Image(format!("ImageMask missing /{key}")))?;
            let value = match raw.as_reference() {
                Some(r) => doc.load_object(r).ok().and_then(|o| o.as_integer()),
                None => raw.as_integer(),
            }
            .ok_or_else(|| Error::Image(format!("ImageMask missing /{key}")))?;
            let dimension =
                u32::try_from(value).map_err(|_| Error::Image(format!("ImageMask /{key} must be positive")))?;
            if dimension == 0 {
                return Err(Error::Image(format!("ImageMask /{key} must be positive")));
            }
            Ok(dimension)
        };

        let width = dimension("Width")?;
        let height = dimension("Height")?;
        let width_usize =
            usize::try_from(width).map_err(|_| Error::Image("ImageMask /Width exceeds platform limits".to_string()))?;
        let height_usize = usize::try_from(height)
            .map_err(|_| Error::Image("ImageMask /Height exceeds platform limits".to_string()))?;
        let pixel_count = width_usize
            .checked_mul(height_usize)
            .ok_or_else(|| Error::Image("ImageMask pixel count overflow".to_string()))?;
        let rgba_len = pixel_count
            .checked_mul(4)
            .ok_or_else(|| Error::Image("ImageMask RGBA size overflow".to_string()))?;
        let row_bytes = width_usize
            .checked_add(7)
            .ok_or_else(|| Error::Image("ImageMask row size overflow".to_string()))?
            / 8;
        let expected = row_bytes
            .checked_mul(height_usize)
            .ok_or_else(|| Error::Image("ImageMask packed size overflow".to_string()))?;
        Ok((width, height, row_bytes, expected, rgba_len))
    }

    /// Render an Image XObject with `/ImageMask true` — a 1-bit stencil
    /// painted with the current fill colour.
    ///
    /// Per ISO 32000-1 §8.9.6.4, under the default `/Decode [0 1]` a
    /// sample value of `0` paints the destination with the current
    /// nonstroking colour and `1` leaves it unaffected; `/Decode [1 0]`
    /// reverses the polarity. There is no `/ColorSpace`; the colour
    /// comes from `gs.fill_color_rgb` / `gs.fill_alpha`. The caller (the
    /// `Do` arm in `render_page_with_options`) is responsible for
    /// routing that fill through the resolution pipeline, so this
    /// helper consumes whatever `gs` it is handed without re-resolving.
    ///
    /// Supports raw 1-bit samples and CCITT Group 3/4 streams, default
    /// and inverted `/Decode` polarities, and bilinear/bicubic resampling
    /// chosen by the image-space-to-user-space scale (matches
    /// `render_image`).
    pub(super) fn render_image_mask(
        &mut self,
        pixmap: &mut Pixmap,
        xobject: &Object,
        obj_ref: Option<ObjectRef>,
        paint: ImagePaint<'_>,
        pattern_frame: (Transform, &Object),
    ) -> Result<()> {
        let ImagePaint {
            transform,
            gs,
            doc,
            clip: clip_mask,
        } = paint;
        if self.skip_image(obj_ref) || !self.charge_picture(pixmap, transform, doc, [Some(xobject), None, None]) {
            return Ok(());
        }
        let dict = xobject
            .as_dict()
            .ok_or_else(|| Error::Image("ImageMask XObject is not a stream".to_string()))?;

        let (width, height, row_bytes, expected, rgba_len) = Self::image_mask_layout(dict, doc)?;
        let _stencil_workspace = if self.knockout_resources.active() {
            Some(
                self.knockout_resources
                    .reserve(expected.checked_mul(2).and_then(|bytes| bytes.checked_add(rgba_len)))?,
            )
        } else {
            None
        };

        // PDF §8.9.6.4: ImageMask BitsPerComponent must be 1 when present.
        // Some producers omit it; default to 1. Others write it as an
        // indirect reference (ISO 32000-1 §7.3.10), which the plain
        // `as_integer()` read below would silently treat as absent rather
        // than validate — resolve it the same way /Width and /Height are. ~keep
        let resolve_int = |obj: &Object| -> Option<i64> {
            match obj.as_reference() {
                Some(r) => doc.load_object(r).ok().and_then(|o| o.as_integer()),
                None => obj.as_integer(),
            }
        };
        let bpc = dict.get("BitsPerComponent").and_then(resolve_int).unwrap_or(1);
        if bpc != 1 {
            return Err(Error::Image(format!(
                "ImageMask requires BitsPerComponent 1, got {bpc}"
            )));
        }

        // /Decode array: [0 1] means sample 0 paints (default); [1 0]
        // means sample 1 paints. Other forms are spec-illegal for ImageMask. ~keep
        let invert = match dict.get("Decode") {
            Some(Object::Array(arr)) if arr.len() >= 2 => {
                let first = match &arr[0] {
                    Object::Real(v) => *v as f32,
                    Object::Integer(v) => *v as f32,
                    _ => 0.0,
                };
                first > 0.5
            }
            _ => false,
        };

        let mut raw = if let Some(r) = obj_ref {
            doc.decode_stream_with_encryption(xobject, r)?
        } else {
            doc.decode_stream(xobject)?
        };
        if Self::image_mask_is_jbig2(dict) {
            // JBIG2 is a compressed bitstream, so `raw` here is an order of magnitude
            // smaller than the packed bitmap the stencil loop expects; without decoding it
            // first, the length check below rejects every JBIG2 mask as "stream too short". ~keep
            raw = crate::extractors::images::decode_jbig2_image_mask_bits(
                xobject,
                obj_ref,
                dict,
                Some(doc),
                width,
                height,
            )?;
        } else if let Some(params) = Self::image_mask_ccitt_params(dict, width, height, doc)? {
            let (decoded, rows_valid) = crate::extractors::ccitt_bilevel::decompress_ccitt_capped(
                &raw,
                &params,
                doc.limits().max_decompressed_size,
            )?;
            raw = decoded;

            // The shared CCITT image decoder normalises packed rows to
            // 0=white, 1=black. An ImageMask needs the actual PDF sample
            // values instead: with the CCITT default `/BlackIs1 false`,
            // 0 means black and 1 means white; `/BlackIs1 true` reverses
            // that mapping. `decompress_ccitt` already applies BlackIs1
            // while normalising, so one final inversion recovers the sample
            // values consumed by the independent `/Decode` mapping below. ~keep
            for byte in &mut raw {
                *byte = !*byte;
            }

            // Rows past `rows_valid` are padding or a blank substitute, not
            // content; fill them with the sample that paints nothing under this
            // mask's own /Decode so an unreadable stencil does not cover its
            // whole footprint under [1 0]. ~keep
            let row_bytes = (width as usize).div_ceil(8);
            if rows_valid < height as usize && row_bytes > 0 {
                let blank = if invert { 0x00 } else { 0xFF };
                let from = rows_valid.saturating_mul(row_bytes).min(raw.len());
                raw[from..].fill(blank);
            }
        }

        // Stencil pixels → premultiplied RGBA, applying the fill colour
        // to each opaque sample. Rows are packed MSB-first; each row is
        // padded to the next byte boundary. ~keep
        let (fr, fg, fb) = gs.fill_color_rgb;
        let fa = gs.fill_alpha.clamp(0.0, 1.0);
        let pa = (fa * 255.0).round().clamp(0.0, 255.0) as u8;
        // Premultiplied opaque sample: tiny-skia's Pixmap is
        // premultiplied; build the channels accordingly so blends and
        // SMask composition stay correct. ~keep
        let pr = ((fr.clamp(0.0, 1.0) * fa) * 255.0).round().clamp(0.0, 255.0) as u8;
        let pg = ((fg.clamp(0.0, 1.0) * fa) * 255.0).round().clamp(0.0, 255.0) as u8;
        let pb = ((fb.clamp(0.0, 1.0) * fa) * 255.0).round().clamp(0.0, 255.0) as u8;

        if raw.len() < expected {
            return Err(Error::Image(format!(
                "ImageMask stream too short: {} bytes for {}x{} (expected {})",
                raw.len(),
                width,
                height,
                expected
            )));
        }

        // §8.7.4.1: a shading pattern may paint "with an image mask", so the stencil becomes the
        // coverage the gradient is painted through rather than a flat-colour image.
        let (pattern_base, pattern_resources) = pattern_frame;
        let shading_pattern = self
            .fill_shading_pattern(gs, pattern_resources, doc)?
            .filter(|pattern| pattern.as_dict().is_some_and(|dict| dict.get("Shading").is_some()));
        let (pr, pg, pb, pa) = if shading_pattern.is_some() {
            (255, 255, 255, 255)
        } else {
            (pr, pg, pb, pa)
        };

        let mut rgba = Vec::new();
        rgba.try_reserve_exact(rgba_len)
            .map_err(|_| Error::Image(format!("Unable to allocate {rgba_len} ImageMask bytes")))?;
        rgba.resize(rgba_len, 0);
        for y in 0..height {
            let row_off = (y as usize) * row_bytes;
            for x in 0..width {
                let byte_idx = row_off + (x / 8) as usize;
                let bit_idx = 7 - (x % 8);
                let bit = (raw[byte_idx] >> bit_idx) & 1 == 1;
                let opaque = if invert { bit } else { !bit };
                if opaque {
                    let off = ((y as usize * width as usize) + x as usize) * 4;
                    rgba[off] = pr;
                    rgba[off + 1] = pg;
                    rgba[off + 2] = pb;
                    rgba[off + 3] = pa;
                }
            }
        }

        let image_transform = image_unit_square_transform(transform, width, height);
        // Opacity is 1.0 because fill_alpha is already baked into the
        // stencil pixels by the loop above; blend mode + scale-driven
        // quality come from the shared helper. ~keep
        let paint = pixmap_paint_for_image_blit(image_transform, 1.0, &gs.blend_mode);

        if let Some(stencil_pixmap) = Pixmap::from_vec(
            rgba,
            tiny_skia::IntSize::from_wh(width, height)
                .ok_or_else(|| Error::Image("ImageMask invalid dimensions".to_string()))?,
        ) {
            if let Some(pattern) = shading_pattern {
                let Some(mut coverage) = Pixmap::new(pixmap.width(), pixmap.height()) else {
                    return Ok(());
                };
                coverage.draw_pixmap(0, 0, stencil_pixmap.as_ref(), &paint, image_transform, clip_mask);
                let mask = tiny_skia::Mask::from_pixmap(coverage.as_ref(), tiny_skia::MaskType::Alpha);
                self.charge_shading(pixmap);
                self.paint_shading_pattern_through_mask(pixmap, &pattern, pattern_base, &mask, gs, doc)?;
                return Ok(());
            }
            pixmap.draw_pixmap(0, 0, stencil_pixmap.as_ref(), &paint, image_transform, clip_mask);
        }

        Ok(())
    }
}

impl PageRenderer {
    /// What the widening of one masked image may take: the device size it spans, and the bytes of
    /// its raster. That is the room of the page's masked images that is left, held to the room the
    /// source-image budget leaves on a budgeted page. `rasters` are the parent image, its decoded
    /// raster and its paint raster; `mask_bytes` is what the mask's own rasters hold. ~keep
    pub(super) fn masked_raster_limit(
        &self,
        pixmap: &Pixmap,
        transform: Transform,
        rasters: (
            &crate::extractors::images::PdfImage,
            &image::DynamicImage,
            &image::RgbaImage,
        ),
        mask_bytes: u64,
    ) -> MaskRoom {
        let footprint = painted_footprint(
            image_budget::Placement::new(transform).painted(),
            (pixmap.width(), pixmap.height()),
        );
        let page_left = MAX_MASKED_IMAGE_BYTES.saturating_sub(self.masked_widened_bytes);
        let Some(budget) = self.source_image_budget.as_ref() else {
            return MaskRoom {
                footprint,
                max_bytes: page_left,
                page_bound: true,
            };
        };
        let sidecar = self.cmyk_sidecar.as_ref().map_or(0, CmykSidecar::image_buffer_bytes);
        let (parent, dynamic, paint) = rasters;
        let budget_left = budget.masked_raster_room(
            parent,
            dynamic,
            paint,
            sidecar.saturating_add(pixmap.data().len() as u64),
            mask_bytes,
        );
        MaskRoom {
            footprint,
            max_bytes: budget_left.min(page_left),
            page_bound: page_left <= budget_left,
        }
    }

    /// Charge the widening of one draw to the page's masked-raster bytes. A draw that the page's
    /// cap held below the size it wanted counts as a fallback. `mask` is the mask's size. ~keep
    fn charge_widening(&mut self, before: (u32, u32), widened: &image::RgbaImage, mask: (u32, u32), room: MaskRoom) {
        let after = widened.dimensions();
        if after != before {
            self.masked_widened_bytes = self
                .masked_widened_bytes
                .saturating_add(u64::from(after.0) * u64::from(after.1) * 4);
        }
        if room.page_bound && after != widen_target(before, mask, room.footprint) {
            self.masked_fallback_draws = self.masked_fallback_draws.saturating_add(1);
        }
    }
}

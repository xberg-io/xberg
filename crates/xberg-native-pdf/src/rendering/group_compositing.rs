use super::region_snapshot::{PixelRect, RegionSnapshot, RgbaSnapshot};
use super::{FormEntry, OpEnv, PageRenderer};
use crate::content::GraphicsState;
use crate::content::operators::Operator;
use crate::document::PdfDocument;
use crate::error::{Error, Result};
use crate::rendering::sidecar::CmykSidecar;
use crate::rendering::sidecar::{BlendModeClass, SpotBlendDispatch, blend_subtractive_tint};
use tiny_skia::{Mask, Pixmap, PixmapPaint, Transform};

#[derive(Clone, Copy)]
pub(super) struct FormInvocation<'a> {
    pub(super) gs: &'a GraphicsState,
    pub(super) clip: Option<&'a Mask>,
    pub(super) mask_transform: Transform,
    pub(super) mask_resources: &'a crate::object::Object,
}

impl FormInvocation<'_> {
    fn scale(self, pixel: usize) -> f32 {
        self.gs.fill_alpha.clamp(0.0, 1.0) * self.clip.map_or(1.0, |clip| f32::from(clip.data()[pixel]) / 255.0)
    }
}

pub(super) struct GroupSidecar {
    cmyk: RgbaSnapshot,
    spots: RegionSnapshot<1>,
    parent_dims: (u32, u32),
}

impl GroupSidecar {
    pub(super) fn capture(renderer: &PageRenderer, bounds: Option<PixelRect>) -> Option<Self> {
        let sidecar = renderer.cmyk_sidecar.as_ref()?;
        let dims = sidecar.dims();
        let bounds = renderer.snapshot_bounds(dims.0, dims.1, bounds);
        let cmyk = RgbaSnapshot::of(sidecar.cmyk(), dims, bounds);
        let spots = RegionSnapshot::of(sidecar.spot_state(), dims, bounds);
        #[cfg(test)]
        renderer.charge_sidecar_snapshot(cmyk.byte_len() + spots.byte_len());
        Some(Self {
            cmyk,
            spots,
            parent_dims: dims,
        })
    }

    /// The captured spot and process planes as the soft mask's backdrops.
    pub(super) fn into_snapshots(self) -> (RegionSnapshot<1>, RgbaSnapshot) {
        (self.spots, self.cmyk)
    }

    pub(super) fn clear(&self, renderer: &mut PageRenderer) {
        let Some(sidecar) = renderer.cmyk_sidecar.as_mut() else {
            return;
        };
        self.clear_into(sidecar);
    }

    fn clear_into(&self, sidecar: &mut CmykSidecar) {
        let dims = sidecar.dims();
        if dims == self.parent_dims {
            self.cmyk.clear(sidecar.cmyk_mut());
            self.spots.clear(sidecar.spot_state_mut());
            return;
        }
        for (first, bytes) in self.cmyk.rows() {
            if let Some(target) = self.target_index(dims, first) {
                sidecar.cmyk_mut()[target * 4..target * 4 + bytes.len()].fill(0);
            }
        }
        for (first, bytes) in self.spots.rows() {
            if let Some(target) = self.target_plane_index(dims, first) {
                sidecar.spot_state_mut()[target..target + bytes.len()].fill(0);
            }
        }
    }

    pub(super) fn restore(&self, renderer: &mut PageRenderer) {
        let Some(sidecar) = renderer.cmyk_sidecar.as_mut() else {
            return;
        };
        let dims = sidecar.dims();
        for (first, bytes) in self.cmyk.rows() {
            if let Some(target) = self.target_index(dims, first) {
                sidecar.cmyk_mut()[target * 4..target * 4 + bytes.len()].copy_from_slice(bytes);
            }
        }
        for (first, bytes) in self.spots.rows() {
            if let Some(target) = self.target_plane_index(dims, first) {
                sidecar.spot_state_mut()[target..target + bytes.len()].copy_from_slice(bytes);
            }
        }
    }

    /// Target pixel index for a snapshot row start at parent-canvas pixel `parent`.
    fn target_index(&self, target_dims: (u32, u32), parent: usize) -> Option<usize> {
        let rect = self.cmyk.bounds()?;
        let target_pixels = target_dims.0 as usize * target_dims.1 as usize;
        if target_dims == (rect.width() as u32, rect.height() as u32) {
            rect.parent_to_local(parent, self.parent_dims.0 as usize)
        } else if target_dims == self.parent_dims && parent < target_pixels {
            Some(parent)
        } else {
            None
        }
    }

    /// Target pixel index for a stacked spot-plane row start at parent-canvas index `parent`.
    fn target_plane_index(&self, target_dims: (u32, u32), parent: usize) -> Option<usize> {
        let parent_pixels = self.parent_dims.0 as usize * self.parent_dims.1 as usize;
        let plane = parent / parent_pixels;
        let pixel = self.target_index(target_dims, parent % parent_pixels)?;
        let target_pixels = target_dims.0 as usize * target_dims.1 as usize;
        Some(plane * target_pixels + pixel)
    }

    /// Composite the group's RGBA and sidecar over the parent, with the sidecar the group rendered
    /// into already installed on `renderer`.
    pub(super) fn composite(
        &self,
        renderer: &mut PageRenderer,
        parent: &Pixmap,
        group: &Pixmap,
        invocation: Option<FormInvocation<'_>>,
        isolated: bool,
    ) {
        let Some(sidecar) = renderer.cmyk_sidecar.as_mut() else {
            return;
        };
        debug_assert_eq!(sidecar.dims(), self.parent_dims);
        self.composite_in_place(sidecar, parent, group, invocation, isolated);
    }

    fn composite_in_place(
        &self,
        sidecar: &mut CmykSidecar,
        parent: &Pixmap,
        group: &Pixmap,
        invocation: Option<FormInvocation<'_>>,
        isolated: bool,
    ) {
        let mode = invocation.map_or("Normal", |context| context.gs.blend_mode.as_str());
        let parent_pixels = self.parent_dims.0 as usize * self.parent_dims.1 as usize;
        for (first, parent_row) in self.cmyk.rows() {
            let destination_row = &mut sidecar.cmyk_mut()[first * 4..first * 4 + parent_row.len()];
            for (offset, source) in destination_row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let pixel = first + offset;
                let scale = invocation.map_or(1.0, |context| context.scale(pixel));
                composite_process_pixel(
                    source,
                    &parent_row[offset * 4..offset * 4 + 4],
                    (group.data()[pixel * 4 + 3], parent.data()[pixel * 4 + 3]),
                    scale,
                    mode,
                    isolated,
                );
            }
        }
        let lanes = sidecar.spot_names().len();
        if lanes == 0 {
            return;
        }
        let spot_mode = if BlendModeClass::from_name(mode).spot_dispatch() == SpotBlendDispatch::UseRequested {
            mode
        } else {
            "Normal"
        };
        for lane in 0..lanes {
            let (tints, alphas) = sidecar.spot_lane_mut(lane).expect("allocated spot lane");
            let tint_rows = self.spots.plane_rows(lane);
            let alpha_rows = self.spots.plane_rows(lanes + lane);
            for ((first, parent_tint_row), (_, parent_alpha_row)) in tint_rows.zip(alpha_rows) {
                let local = first % parent_pixels;
                let row_len = parent_tint_row.len();
                let tint_row = &mut tints[local..local + row_len];
                let alpha_row = &mut alphas[local..local + row_len];
                for offset in 0..row_len {
                    let pixel = local + offset;
                    let scale = invocation.map_or(1.0, |context| context.scale(pixel));
                    composite_spot_pixel(
                        &mut tint_row[offset],
                        &mut alpha_row[offset],
                        (parent_tint_row[offset], parent_alpha_row[offset]),
                        scale,
                        isolated,
                        spot_mode,
                    );
                }
            }
        }
    }

    /// Composite a cropped group whose sidecar is separate from the destination parent sidecar.
    pub(super) fn composite_cropped(
        &self,
        mut planes: CroppedPlanes<'_>,
        invocation: Option<FormInvocation<'_>>,
        isolated: bool,
    ) {
        let mode = invocation.map_or("Normal", |context| context.gs.blend_mode.as_str());
        self.composite_cropped_process(&mut planes, mode, invocation, isolated);
        let spot_mode = if BlendModeClass::from_name(mode).spot_dispatch() == SpotBlendDispatch::UseRequested {
            mode
        } else {
            "Normal"
        };
        self.composite_cropped_spots(&mut planes, invocation, isolated, spot_mode);
    }

    fn composite_cropped_process(
        &self,
        planes: &mut CroppedPlanes<'_>,
        mode: &str,
        invocation: Option<FormInvocation<'_>>,
        isolated: bool,
    ) {
        let parent_width = self.parent_dims.0 as usize;
        let group_rect = planes.group_rect;
        for (first, parent_row) in self.cmyk.rows() {
            let Some(local) = group_rect.parent_to_local(first, parent_width) else {
                continue;
            };
            let source_row = &planes.group_sidecar.cmyk()[local * 4..local * 4 + parent_row.len()];
            let destination_row = &mut planes.destination.cmyk_mut()[first * 4..first * 4 + parent_row.len()];
            for (offset, background) in parent_row.as_chunks::<4>().0.iter().enumerate() {
                let pixel = first + offset;
                let local_pixel = local + offset;
                let scale = invocation.map_or(1.0, |context| context.scale(pixel));
                let mut source = [
                    source_row[offset * 4],
                    source_row[offset * 4 + 1],
                    source_row[offset * 4 + 2],
                    source_row[offset * 4 + 3],
                ];
                composite_process_pixel(
                    &mut source,
                    background,
                    (
                        planes.group.data()[local_pixel * 4 + 3],
                        planes.parent.data()[pixel * 4 + 3],
                    ),
                    scale,
                    mode,
                    isolated,
                );
                destination_row[offset * 4..offset * 4 + 4].copy_from_slice(&source);
            }
        }
    }

    fn composite_cropped_spots(
        &self,
        planes: &mut CroppedPlanes<'_>,
        invocation: Option<FormInvocation<'_>>,
        isolated: bool,
        spot_mode: &str,
    ) {
        let parent_width = self.parent_dims.0 as usize;
        let parent_pixels = parent_width * self.parent_dims.1 as usize;
        let group_rect = planes.group_rect;
        let group_pixels = group_rect.width() * group_rect.height();
        let lanes = planes.destination.spot_names().len();
        if lanes == 0 {
            return;
        }
        let source_spots = planes.group_sidecar.spot_state();
        for lane in 0..lanes {
            let (tints, alphas) = planes.destination.spot_lane_mut(lane).expect("allocated spot lane");
            let tint_rows = self.spots.plane_rows(lane);
            let alpha_rows = self.spots.plane_rows(lanes + lane);
            let source_tints = &source_spots[lane * group_pixels..(lane + 1) * group_pixels];
            let source_alphas = &source_spots[(lanes + lane) * group_pixels..(lanes + lane + 1) * group_pixels];
            for ((first, parent_tint_row), (_, parent_alpha_row)) in tint_rows.zip(alpha_rows) {
                let parent_start = first % parent_pixels;
                let Some(local) = group_rect.parent_to_local(parent_start, parent_width) else {
                    continue;
                };
                let row_len = parent_tint_row.len();
                for offset in 0..row_len {
                    let pixel = parent_start + offset;
                    let local_pixel = local + offset;
                    let scale = invocation.map_or(1.0, |context| context.scale(pixel));
                    let mut tint = source_tints[local_pixel];
                    let mut alpha = source_alphas[local_pixel];
                    composite_spot_pixel(
                        &mut tint,
                        &mut alpha,
                        (parent_tint_row[offset], parent_alpha_row[offset]),
                        scale,
                        isolated,
                        spot_mode,
                    );
                    tints[pixel] = tint;
                    alphas[pixel] = alpha;
                }
            }
        }
    }
}

pub(super) struct CroppedPlanes<'a> {
    pub(super) destination: &'a mut CmykSidecar,
    pub(super) parent: &'a Pixmap,
    pub(super) group: &'a Pixmap,
    pub(super) group_sidecar: &'a CmykSidecar,
    pub(super) group_rect: PixelRect,
}

fn composite_process_pixel(
    source: &mut [u8],
    background: &[u8],
    alphas: (u8, u8),
    scale: f32,
    mode: &str,
    isolated: bool,
) {
    let (group_alpha, parent_alpha) = alphas;
    if !isolated {
        interpolate(source, background, scale);
        return;
    }
    let alpha = f32::from(group_alpha) / 255.0;
    let backdrop_alpha = f32::from(parent_alpha) / 255.0;
    let straight = std::array::from_fn(|index| {
        if alpha == 0.0 {
            0.0
        } else {
            f32::from(source[index]) / 255.0 / alpha
        }
    });
    let blended = process_blend(mode, background, backdrop_alpha, straight);
    for index in 0..4 {
        source[index] =
            byte(alpha * scale * blended[index] + (1.0 - alpha * scale) * f32::from(background[index]) / 255.0);
    }
}

fn composite_spot_pixel(tint: &mut u8, alpha: &mut u8, parent: (u8, u8), scale: f32, isolated: bool, mode: &str) {
    let (parent_tint, parent_alpha) = parent;
    if !isolated {
        *tint = byte((f32::from(*tint) * scale + f32::from(parent_tint) * (1.0 - scale)) / 255.0);
        *alpha = byte((f32::from(*alpha) * scale + f32::from(parent_alpha) * (1.0 - scale)) / 255.0);
        return;
    }
    let source_alpha = f32::from(*alpha) / 255.0;
    let backdrop_alpha = f32::from(parent_alpha) / 255.0;
    let source_tint = if source_alpha == 0.0 {
        0.0
    } else {
        f32::from(*tint) / 255.0 / source_alpha
    };
    let backdrop_tint = f32::from(parent_tint) / 255.0;
    let blended = blend_subtractive_tint(mode, backdrop_tint, backdrop_alpha, source_tint);
    *tint = byte(source_alpha * scale * blended + (1.0 - source_alpha * scale) * backdrop_tint);
    *alpha = byte(source_alpha * scale + (1.0 - source_alpha * scale) * backdrop_alpha);
}

fn interpolate(destination: &mut [u8], parent: &[u8], scale: f32) {
    for (destination, parent) in destination.iter_mut().zip(parent) {
        *destination = (f32::from(*destination) * scale + f32::from(*parent) * (1.0 - scale)).round() as u8;
    }
}

fn byte(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

pub(super) fn process_blend(mode: &str, parent: &[u8], alpha: f32, source: [f32; 4]) -> [f32; 4] {
    let Some(nonseparable) = crate::rendering::pdf_blend_mode_is_nonseparable(mode) else {
        return std::array::from_fn(|index| {
            blend_subtractive_tint(mode, f32::from(parent[index]) / 255.0, alpha, source[index])
        });
    };
    if alpha == 0.0 {
        return source;
    };
    let mut background = [
        byte(1.0 - f32::from(parent[0]) / 255.0 / alpha),
        byte(1.0 - f32::from(parent[1]) / 255.0 / alpha),
        byte(1.0 - f32::from(parent[2]) / 255.0 / alpha),
        255,
    ];
    let foreground = [byte(1.0 - source[0]), byte(1.0 - source[1]), byte(1.0 - source[2]), 255];
    crate::rendering::blend_nonsep::compose_in_place(&mut background, &foreground, nonseparable);
    std::array::from_fn(|index| {
        let blended = if index < 3 {
            1.0 - f32::from(background[index]) / 255.0
        } else if mode == "Luminosity" {
            source[3]
        } else {
            f32::from(parent[3]) / 255.0 / alpha
        };
        (1.0 - alpha) * source[index] + alpha * blended
    })
}

pub(super) fn composite_rgb(
    parent: &mut Pixmap,
    group: &Pixmap,
    invocation: Option<FormInvocation<'_>>,
    isolated: bool,
    resources: &mut super::knockout_resources::KnockoutResources,
    group_rect: PixelRect,
) -> Result<()> {
    let full = group_rect.left() == 0
        && group_rect.top() == 0
        && group_rect.width() == parent.width() as usize
        && group_rect.height() == parent.height() as usize;
    if !isolated {
        composite_rgb_scaled(parent, group, invocation, group_rect, full);
        return Ok(());
    }
    let mode = invocation.map_or("Normal", |context| context.gs.blend_mode.as_str());
    let mut paint = PixmapPaint::default();
    paint.opacity = invocation.map_or(1.0, |context| context.gs.fill_alpha.clamp(0.0, 1.0));
    paint.blend_mode = crate::rendering::pdf_blend_mode_to_skia(mode);
    let clip = invocation.and_then(|context| context.clip);
    if let Some(nonseparable) = crate::rendering::pdf_blend_mode_is_nonseparable(mode) {
        let _workspace = resources.reserve(Some(group.data().len()))?;
        let mut source = Pixmap::new(group.width(), group.height())
            .ok_or_else(|| Error::InvalidPdf("group blend allocation failed".into()))?;
        if full {
            source.draw_pixmap(0, 0, group.as_ref(), &paint, Transform::identity(), clip);
            crate::rendering::blend_nonsep::compose_in_place(parent.data_mut(), source.data(), nonseparable);
        } else {
            let cropped_clip = clip.map(|clip| crop_mask(clip, group_rect));
            source.draw_pixmap(
                0,
                0,
                group.as_ref(),
                &paint,
                Transform::identity(),
                cropped_clip.as_ref(),
            );
            let parent_width = parent.width() as usize;
            let row_bytes = group.width() as usize * 4;
            for (local_row, source_row) in source.data().chunks_exact(row_bytes).enumerate() {
                let parent_start = (group_rect.top() + local_row) * parent_width * 4 + group_rect.left() * 4;
                crate::rendering::blend_nonsep::compose_in_place(
                    &mut parent.data_mut()[parent_start..parent_start + row_bytes],
                    source_row,
                    nonseparable,
                );
            }
        }
    } else if full {
        parent.draw_pixmap(0, 0, group.as_ref(), &paint, Transform::identity(), clip);
    } else {
        parent.draw_pixmap(
            group_rect.left() as i32,
            group_rect.top() as i32,
            group.as_ref(),
            &paint,
            Transform::identity(),
            clip,
        );
    }
    Ok(())
}

fn composite_rgb_scaled(
    parent: &mut Pixmap,
    group: &Pixmap,
    invocation: Option<FormInvocation<'_>>,
    group_rect: PixelRect,
    full: bool,
) {
    if full {
        for (pixel, destination) in parent.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let scale = invocation.map_or(1.0, |context| context.scale(pixel));
            let source = &group.data()[pixel * 4..pixel * 4 + 4];
            for index in 0..4 {
                destination[index] =
                    (f32::from(source[index]) * scale + f32::from(destination[index]) * (1.0 - scale)).round() as u8;
            }
        }
        return;
    }
    let parent_width = parent.width() as usize;
    for (local_row, source_row) in group.data().chunks_exact(group.width() as usize * 4).enumerate() {
        let parent_row = group_rect.top() + local_row;
        for (local_col, source) in source_row.as_chunks::<4>().0.iter().enumerate() {
            let pixel = parent_width * parent_row + group_rect.left() + local_col;
            let scale = invocation.map_or(1.0, |context| context.scale(pixel));
            let destination = &mut parent.data_mut()[(pixel * 4)..pixel * 4 + 4];
            for index in 0..4 {
                destination[index] =
                    (f32::from(source[index]) * scale + f32::from(destination[index]) * (1.0 - scale)).round() as u8;
            }
        }
    }
}

pub(super) fn crop_mask(mask: &Mask, rect: PixelRect) -> Mask {
    let mut cropped = Mask::new(rect.width() as u32, rect.height() as u32).expect("cropped clip");
    let source_width = mask.width() as usize;
    for row in 0..rect.height() {
        let from = (rect.top() + row) * source_width + rect.left();
        let to = row * rect.width();
        cropped.data_mut()[to..to + rect.width()].copy_from_slice(&mask.data()[from..from + rect.width()]);
    }
    cropped
}

fn recover_byte(result: u8, parent: u8, alpha: u8) -> u8 {
    (f32::from(result) - f32::from(255 - alpha) * f32::from(parent) / 255.0)
        .round()
        .clamp(0.0, f32::from(alpha)) as u8
}

fn recover_rgba(parent: &Pixmap, group: &mut Pixmap, alpha: &Pixmap, group_rect: PixelRect) {
    let full = group_rect.left() == 0
        && group_rect.top() == 0
        && group_rect.width() == parent.width() as usize
        && group_rect.height() == parent.height() as usize;
    if full {
        for (pixel, source) in group.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let source_alpha = alpha.data()[pixel * 4 + 3];
            for (channel, component) in source[..3].iter_mut().enumerate() {
                *component = recover_byte(*component, parent.data()[pixel * 4 + channel], source_alpha);
            }
            source[3] = source_alpha;
        }
        return;
    }
    let parent_width = parent.width() as usize;
    let group_width = group.width() as usize;
    let row_bytes = group_width * 4;
    for (row, source_row) in group.data_mut().chunks_exact_mut(row_bytes).enumerate() {
        let local_row_start = row * group_width;
        let parent_row_start = (group_rect.top() + row) * parent_width + group_rect.left();
        for col in 0..group_width {
            let local_pixel = local_row_start + col;
            let pixel = parent_row_start + col;
            let off = local_pixel * 4;
            let source_alpha = alpha.data()[off + 3];
            for channel in 0..3 {
                source_row[col * 4 + channel] = recover_byte(
                    source_row[col * 4 + channel],
                    parent.data()[pixel * 4 + channel],
                    source_alpha,
                );
            }
            source_row[col * 4 + 3] = source_alpha;
        }
    }
}

impl GroupSidecar {
    fn recover_source(
        &self,
        renderer: &mut PageRenderer,
        alpha: &Pixmap,
        alpha_sidecar: Option<&CmykSidecar>,
    ) -> Result<()> {
        let Some(sidecar) = renderer.cmyk_sidecar.as_mut() else {
            return Ok(());
        };
        let target_dims = sidecar.dims();
        let alpha_data = alpha.data();
        for (first, parent_row) in self.cmyk.rows() {
            let Some(local_first) = self.target_index(target_dims, first) else {
                continue;
            };
            let destination_row = &mut sidecar.cmyk_mut()[local_first * 4..local_first * 4 + parent_row.len()];
            for (offset, (destination, &parent)) in destination_row.iter_mut().zip(parent_row).enumerate() {
                let pixel = local_first + offset / 4;
                *destination = recover_byte(*destination, parent, alpha_data[pixel * 4 + 3]);
            }
        }
        let pixels = target_dims.0 as usize * target_dims.1 as usize;
        let lanes = sidecar.spot_names().len();
        if lanes == 0 {
            return Ok(());
        }
        let alpha_sidecar = alpha_sidecar.ok_or_else(|| Error::InvalidOperation("missing group ink alpha".into()))?;
        let source_spots = alpha_sidecar.spot_state();
        let parent_pixels = self.parent_dims.0 as usize * self.parent_dims.1 as usize;
        for (first, parent_row) in self.spots.rows() {
            let plane = first / parent_pixels;
            let parent_pixel = first % parent_pixels;
            let Some(local_pixel) = self.target_index(target_dims, parent_pixel) else {
                continue;
            };
            let lane = plane % lanes;
            let local_plane = plane * pixels + local_pixel;
            let source_alpha_start = (lanes + lane) * pixels + local_pixel;
            let source_alpha = &source_spots[source_alpha_start..source_alpha_start + parent_row.len()];
            let destination_row = &mut sidecar.spot_state_mut()[local_plane..local_plane + parent_row.len()];
            if plane < lanes {
                for ((destination, &parent), &source_alpha) in
                    destination_row.iter_mut().zip(parent_row).zip(source_alpha)
                {
                    *destination = recover_byte(*destination, parent, source_alpha);
                }
            } else {
                destination_row.copy_from_slice(source_alpha);
            }
        }
        Ok(())
    }
}

pub(super) struct GroupReplay<'a> {
    pub(super) operators: &'a [Operator],
    pub(super) transform: Transform,
    pub(super) doc: &'a PdfDocument,
    pub(super) page_num: usize,
    pub(super) resources: &'a crate::object::Object,
    pub(super) knockout: bool,
    pub(super) entry: &'a FormEntry,
    pub(super) group_rect: PixelRect,
    /// The page's Type 3 glyph allowance when the group was first painted, so that a replay
    /// draws the same glyphs.
    pub(super) type3_glyphs_left: u32,
}

pub(super) fn sidecar_replay_bytes(renderer: &PageRenderer) -> Option<usize> {
    let Some(sidecar) = renderer.cmyk_sidecar.as_ref() else {
        return Some(0);
    };
    let buffers = sidecar.cmyk().len().checked_add(sidecar.spot_state().len())?;
    sidecar.spot_names().iter().try_fold(buffers, |total, name| {
        total
            .checked_add(name.capacity())?
            .checked_add(std::mem::size_of::<String>())
    })
}

impl PageRenderer {
    pub(super) fn recover_nonisolated_source(
        &mut self,
        parent: &Pixmap,
        group: &mut Pixmap,
        backdrop: Option<&GroupSidecar>,
        replay: GroupReplay<'_>,
    ) -> Result<()> {
        let bytes = sidecar_replay_bytes(self).and_then(|bytes| bytes.checked_add(group.data().len()));
        let _workspace = self.knockout_resources.reserve(bytes)?;
        let mut alpha = Pixmap::new(group.width(), group.height())
            .ok_or_else(|| Error::InvalidPdf("group alpha allocation failed".into()))?;
        #[cfg(test)]
        self.group_canvas_bytes
            .fetch_add(alpha.data().len(), std::sync::atomic::Ordering::Relaxed);
        let group_rect = replay.group_rect;
        let before_replay = self.knockout_resources.degradations();
        let (mut alpha_sidecar, work_fallback) = self.render_source_alpha(&mut alpha, &replay)?;
        let alpha_already_degraded = work_fallback.is_some();
        if alpha_already_degraded || self.knockout_resources.degradations() != before_replay {
            let _fallback = match work_fallback {
                Some(fallback) => fallback,
                None => self.knockout_resources.fallback()?,
            };
            self.rerender_group_without_knockout(parent, group, backdrop, &replay)?;
            if !alpha_already_degraded {
                // A descendant can have degraded after earlier alpha paints. Replay the entire
                // source under the same ordinary compositing mode on both surfaces. ~keep
                drop(alpha_sidecar.take());
                alpha.data_mut().fill(0);
                let ordinary = GroupReplay {
                    knockout: false,
                    ..replay
                };
                alpha_sidecar = self.render_source_alpha(&mut alpha, &ordinary)?.0;
            }
        }
        recover_rgba(parent, group, &alpha, group_rect);
        if let Some(backdrop) = backdrop {
            backdrop.recover_source(self, &alpha, alpha_sidecar.as_ref())?;
        }
        Ok(())
    }

    fn render_source_alpha(
        &mut self,
        alpha: &mut Pixmap,
        replay: &GroupReplay<'_>,
    ) -> Result<(Option<CmykSidecar>, Option<super::knockout_resources::WorkFallback>)> {
        let saved_sidecar = self.cmyk_sidecar.take();
        let saved_shape = self.knockout_shape.take();
        self.cmyk_sidecar = saved_sidecar
            .as_ref()
            .map(|sidecar| CmykSidecar::new(alpha.width(), alpha.height(), sidecar.spot_names().to_vec()));
        self.form_entry = Some(replay.entry.clone());
        let spent = std::mem::replace(&mut self.type3_glyphs_left, replay.type3_glyphs_left);
        let rendered = if replay.knockout {
            self.execute_knockout_group(
                alpha,
                replay.operators,
                OpEnv {
                    base_transform: replay.transform,
                    doc: replay.doc,
                    page_num: replay.page_num,
                    resources: replay.resources,
                },
                None,
            )
        } else {
            self.execute_operators(
                alpha,
                replay.transform,
                replay.operators,
                replay.doc,
                replay.page_num,
                replay.resources,
            )
            .map(|_| None)
        };
        self.type3_glyphs_left = spent;
        let alpha_sidecar = self.cmyk_sidecar.take();
        self.cmyk_sidecar = saved_sidecar;
        self.knockout_shape = saved_shape;
        Ok((alpha_sidecar, rendered?))
    }

    fn rerender_group_without_knockout(
        &mut self,
        parent: &Pixmap,
        group: &mut Pixmap,
        backdrop: Option<&GroupSidecar>,
        replay: &GroupReplay<'_>,
    ) -> Result<()> {
        let group_rect = replay.group_rect;
        let full = group_rect.left() == 0
            && group_rect.top() == 0
            && group_rect.width() == parent.width() as usize
            && group_rect.height() == parent.height() as usize;
        if full {
            group.data_mut().copy_from_slice(parent.data());
        } else {
            let parent_width = parent.width() as usize;
            let row_bytes = group_rect.width() * 4;
            for row in 0..group_rect.height() {
                let from = ((group_rect.top() + row) * parent_width + group_rect.left()) * 4;
                let to = row * row_bytes;
                group.data_mut()[to..to + row_bytes].copy_from_slice(&parent.data()[from..from + row_bytes]);
            }
        }
        if let Some(backdrop) = backdrop {
            backdrop.restore(self);
        }
        let shape = self.knockout_shape.take();
        self.form_entry = Some(replay.entry.clone());
        let spent = std::mem::replace(&mut self.type3_glyphs_left, replay.type3_glyphs_left);
        let result = self.execute_operators(
            group,
            replay.transform,
            replay.operators,
            replay.doc,
            replay.page_num,
            replay.resources,
        );
        self.type3_glyphs_left = spent;
        self.knockout_shape = shape;
        result
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
use crate::extraction::image_decode::probe_standard_image_with_security_limits;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
use crate::extractors::security::SecurityLimits;

/// Fraction of the page a painted image must cover for its scale to stand for the page's scan.
#[cfg(feature = "pdf")]
const PAGE_COVERING_MIN: f32 = 0.80;
/// Largest relative difference between the horizontal and vertical resolution of an image
/// whose placement still counts as proven.
#[cfg(feature = "pdf")]
const SOURCE_DPI_ANISOTROPY_MAX: f64 = 0.01;

/// Points per inch: the unit of a placed extent, and the resolution below which the unknown-DPI
/// estimator never goes (it caps its upscale at `target_dpi / 72`), so a smaller one is not a scan
/// resolution but a thumbnail stretched over the page.
#[cfg(feature = "pdf")]
const POINTS_PER_INCH: f64 = 72.0;

/// A page-covering image whose placement fixes its resolution, with the pixel size the
/// dictionary declared for it.
#[cfg(feature = "pdf")]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ProvenPlacement {
    dpi: f64,
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    declared_width: u32,
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    declared_height: u32,
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
impl ProvenPlacement {
    /// The proven resolution, only when the bytes handed to the backend have the pixel size the
    /// dictionary declared. A dictionary that disagrees with its stream proves nothing about the
    /// stream the backend decodes. JPEG 2000 is not read here, so it never confirms.
    pub(crate) fn confirmed_by(&self, format: &str, bytes: &[u8], limits: &SecurityLimits) -> Option<f64> {
        let expected = match format {
            "jpeg" => image::ImageFormat::Jpeg,
            "png" => image::ImageFormat::Png,
            _ => return None,
        };
        let (width, height, found) = probe_standard_image_with_security_limits(bytes, limits).ok()?;
        (found == expected && width == self.declared_width && height == self.declared_height).then_some(self.dpi)
    }
}

/// The resolution an image of `width` x `height` pixels painted at `width_pt` x `height_pt`
/// points has, when both axes agree within [`SOURCE_DPI_ANISOTROPY_MAX`] and it is at least
/// [`POINTS_PER_INCH`].
#[cfg(feature = "pdf")]
fn placement_dpi(width: u32, height: u32, width_pt: f64, height_pt: f64) -> Option<f64> {
    let across = f64::from(width) * POINTS_PER_INCH / width_pt;
    let down = f64::from(height) * POINTS_PER_INCH / height_pt;
    let usable = across.is_finite()
        && down.is_finite()
        && across > 0.0
        && down > 0.0
        && (across - down).abs() <= across.max(down) * SOURCE_DPI_ANISOTROPY_MAX;
    let dpi = (across + down) / 2.0;
    (usable && dpi >= POINTS_PER_INCH).then_some(dpi)
}

/// The media box of a page whose placed extents are in points.
#[cfg(feature = "pdf")]
struct PageFrame {
    area: f32,
    left: f32,
    right: f32,
    bottom: f32,
    top: f32,
}

#[cfg(feature = "pdf")]
impl PageFrame {
    fn of(doc: &xberg_native_pdf::PdfDocument, page_idx: usize) -> Option<Self> {
        // Placed extents are in default user space units; only a unit of exactly one point makes
        // them comparable to the 72-per-inch constant below, so other pages prove nothing. ~keep
        if !doc
            .get_page_user_unit(page_idx)
            .is_ok_and(|unit| (unit - 1.0).abs() < f64::EPSILON)
        {
            return None;
        }
        let (x0, y0, x1, y1) = doc.get_page_media_box(page_idx).ok()?;
        let area = ((x1 - x0) * (y1 - y0)).abs();
        (area.is_finite() && area > f32::EPSILON).then(|| Self {
            area,
            left: x0.min(x1),
            right: x0.max(x1),
            bottom: y0.min(y1),
            top: y0.max(y1),
        })
    }

    /// The placements of the handles whose visible area is at least `min_cover` of the page.
    fn placements(
        &self,
        handles: &[xberg_native_pdf::PdfImageHandle<'_>],
        min_cover: f32,
    ) -> std::collections::HashMap<usize, ProvenPlacement> {
        let mut proven = std::collections::HashMap::new();
        for handle in handles {
            let Some((width_pt, height_pt)) = handle.placed_extent_points() else {
                continue;
            };
            let bbox = &handle.bbox;
            let visible_width = ((bbox.x + bbox.width).min(self.right) - bbox.x.max(self.left)).max(0.0);
            let visible_height = ((bbox.y + bbox.height).min(self.top) - bbox.y.max(self.bottom)).max(0.0);
            if visible_width * visible_height < self.area * min_cover {
                continue;
            }
            let Some(dpi) = placement_dpi(handle.width, handle.height, width_pt, height_pt) else {
                continue;
            };
            proven.insert(
                handle.paint_order,
                ProvenPlacement {
                    dpi,
                    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
                    declared_width: handle.width,
                    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
                    declared_height: handle.height,
                },
            );
        }
        proven
    }
}

/// Placement-proven resolution, by paint order, of each page-covering image whose placement is
/// exactly known.
///
/// An image counts only when its matrix is an unsheared quarter-turn multiple (see
/// `PdfImageHandle::placed_extent_points`), its pixel size over its painted size gives the same
/// resolution along both axes (see [`placement_dpi`]), and its painted area covers at least
/// [`PAGE_COVERING_MIN`] of the media box. Any other image is absent, and the caller then leaves
/// the resolution unknown. `paint_order` is unique per image on a page.
#[cfg(feature = "pdf")]
pub(crate) fn proven_source_dpis(
    doc: &xberg_native_pdf::PdfDocument,
    page_idx: usize,
) -> std::collections::HashMap<usize, ProvenPlacement> {
    let Some(frame) = PageFrame::of(doc, page_idx) else {
        return std::collections::HashMap::new();
    };
    let Ok(handles) = doc.page_image_handles(page_idx) else {
        return std::collections::HashMap::new();
    };
    frame.placements(&handles, PAGE_COVERING_MIN)
}

/// Placement-proven resolution, in DPI, of the page as a scan: `Some(dpi)` when the page paints
/// at least one page-covering image whose placement is exactly known and every such proven
/// image agrees on the resolution; `None` when nothing is proven or the proven placements
/// disagree.
#[cfg(feature = "pdf")]
pub(crate) fn proven_page_source_dpi(doc: &xberg_native_pdf::PdfDocument, page_idx: usize) -> Option<f64> {
    let mut proven = proven_source_dpis(doc, page_idx).into_values();
    let first = proven.next()?;
    proven
        .all(|placement| placement.dpi.to_bits() == first.dpi.to_bits())
        .then_some(first.dpi)
}

/// Placement-proven resolution, by paint order, of each of `handles` on the page, whatever share
/// of the page it covers: the same placement rules as [`proven_source_dpis`] without its
/// page-covering filter. `handles` are the page's image handles, so a caller that has them does
/// not walk the content stream again.
#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) fn placed_source_dpis(
    doc: &xberg_native_pdf::PdfDocument,
    page_idx: usize,
    handles: &[xberg_native_pdf::PdfImageHandle<'_>],
) -> std::collections::HashMap<usize, ProvenPlacement> {
    PageFrame::of(doc, page_idx).map_or_else(std::collections::HashMap::new, |frame| frame.placements(handles, 0.0))
}

/// The resolution each extracted picture takes from its placement, by `image_index`.
///
/// A picture matches the handle with its page, its pixel size and its painted box. It has a
/// resolution only when every handle that matches has the same placed resolution and the bytes
/// of the picture have the pixel size the PDF declares for it. Any other picture is absent, and
/// the OCR read then keeps today's assumption about it.
#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) fn placed_picture_dpis(
    doc: &xberg_native_pdf::PdfDocument,
    images: &[crate::types::ExtractedImage],
    limits: &SecurityLimits,
) -> std::collections::HashMap<u32, f64> {
    type PagePlacements<'a> = (
        Vec<xberg_native_pdf::PdfImageHandle<'a>>,
        std::collections::HashMap<usize, ProvenPlacement>,
    );
    let mut pages: std::collections::HashMap<usize, Option<PagePlacements<'_>>> = std::collections::HashMap::new();
    let mut dpis = std::collections::HashMap::new();
    for image in images {
        let (Some(page_number), Some(bbox), Some(width), Some(height)) =
            (image.page_number, image.bounding_box, image.width, image.height)
        else {
            continue;
        };
        if page_number == 0 {
            continue;
        }
        let page_idx = (page_number - 1) as usize;
        let Some((handles, placements)) = pages
            .entry(page_idx)
            .or_insert_with(|| {
                let handles = doc.page_image_handles(page_idx).ok()?;
                let placements = placed_source_dpis(doc, page_idx, &handles);
                Some((handles, placements))
            })
            .as_ref()
        else {
            continue;
        };
        let matched: Vec<Option<&ProvenPlacement>> = handles
            .iter()
            .filter(|handle| {
                handle.width == width
                    && handle.height == height
                    && bbox
                        == crate::types::BoundingBox {
                            x0: handle.bbox.x as f64,
                            y0: handle.bbox.y as f64,
                            x1: (handle.bbox.x + handle.bbox.width) as f64,
                            y1: (handle.bbox.y + handle.bbox.height) as f64,
                        }
            })
            .map(|handle| placements.get(&handle.paint_order))
            .collect();
        let Some(Some(first)) = matched.first().copied() else {
            continue;
        };
        if matched.iter().any(|placement| placement != &Some(first)) {
            continue;
        }
        if let Some(dpi) = first.confirmed_by(&image.format, &image.data, limits) {
            dpis.insert(image.image_index, dpi);
        }
    }
    dpis
}

#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
mod proven_source_dpi_tests {
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    use super::placed_source_dpis;
    use super::{placement_dpi, proven_source_dpis};

    const PLACEMENT: &[u8] = b"q 612 0 0 5760 0 0 cm /Scan Do Q";
    const SCAN: &[u8] = include_bytes!("../../../../../fixtures/repros/tall-scan-strips/jpeg-tall.pdf");

    fn patched(placement: &[u8]) -> xberg_native_pdf::PdfDocument {
        let mut padded = placement.to_vec();
        assert!(
            padded.len() <= PLACEMENT.len(),
            "the stream length is fixed by the fixture"
        );
        padded.resize(PLACEMENT.len(), b' ');
        let start = SCAN
            .windows(PLACEMENT.len())
            .position(|window| window == PLACEMENT)
            .expect("the fixture paints its scan with a known matrix");
        let mut bytes = SCAN.to_vec();
        bytes[start..start + PLACEMENT.len()].copy_from_slice(&padded);
        xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("patched fixture opens")
    }

    fn dpis_with_placement(placement: &[u8]) -> std::collections::HashMap<usize, super::ProvenPlacement> {
        proven_source_dpis(&patched(placement), 0)
    }

    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    fn placed_dpis_with_placement(placement: &[u8]) -> std::collections::HashMap<usize, super::ProvenPlacement> {
        let document = patched(placement);
        let handles = document.page_image_handles(0).expect("one painted image");
        placed_source_dpis(&document, 0, &handles)
    }

    fn extent(placement: &[u8]) -> Option<(f64, f64)> {
        let document = patched(placement);
        let handles = document.page_image_handles(0).expect("one painted image");
        let [handle] = handles.as_slice() else {
            panic!("one image")
        };
        handle.placed_extent_points()
    }

    #[test]
    fn placed_extent_follows_the_image_axes_through_turns_mirrors_and_tolerance() {
        assert_eq!(extent(PLACEMENT), Some((612.0, 5760.0)));
        assert_eq!(extent(b"q 0 612 5760 0 0 0 cm /Scan Do Q"), Some((612.0, 5760.0)));
        assert_eq!(extent(b"-612 0 0 5760 612 0 cm /Scan Do"), Some((612.0, 5760.0)));
        // Shear is tolerated up to 1e-4 of the largest scale (0.576 here) and no further.
        assert_eq!(extent(b"612 0 0.5 5760 0 0 cm /Scan Do"), Some((612.0, 5760.0)));
        assert_eq!(extent(b"612 0 0.6 5760 0 0 cm /Scan Do"), None);
    }

    #[test]
    fn page_covering_scan_resolution_comes_from_its_placement() {
        let dpis = dpis_with_placement(PLACEMENT);
        assert_eq!(dpis.len(), 1, "{dpis:?}");
        assert!((dpis[&0].dpi - 150.0).abs() < 1e-6, "{dpis:?}");
    }

    #[test]
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    fn a_picture_that_does_not_cover_the_page_has_a_placed_resolution_and_no_proven_one() {
        // 1275 x 12000 pixels over 153 x 1440 points: 600 ppi on both axes, a quarter of the page width.
        let placement = &b"q 153 0 0 1440 0 0 cm /Scan Do Q"[..];
        assert!(dpis_with_placement(placement).is_empty());
        let placed = placed_dpis_with_placement(placement);
        assert_eq!(placed.len(), 1, "{placed:?}");
        assert!((placed[&0].dpi - 600.0).abs() < 1e-6, "{placed:?}");
    }

    #[test]
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    fn a_page_covering_scan_has_the_same_resolution_placed_and_proven() {
        let placed = placed_dpis_with_placement(PLACEMENT);
        let proven = dpis_with_placement(PLACEMENT);
        assert_eq!(placed, proven);
    }

    #[test]
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    fn a_sheared_or_anisotropic_picture_has_no_placed_resolution() {
        for (name, placement) in [
            ("shear", &b"q 612 0 9 5760 0 0 cm /Scan Do Q"[..]),
            ("anisotropic", &b"q 612 0 0 5000 0 0 cm /Scan Do Q"[..]),
        ] {
            assert!(placed_dpis_with_placement(placement).is_empty(), "{name}");
        }
    }

    #[test]
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    fn a_page_with_a_user_unit_has_no_placed_resolution() {
        const PARENT: &[u8] = b"/Parent 2 0 R";
        let start = SCAN.windows(PARENT.len()).position(|w| w == PARENT).unwrap();
        let mut bytes = SCAN.to_vec();
        bytes[start..start + PARENT.len()].copy_from_slice(b"/UserUnit 2  ");
        let document = xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("patched fixture opens");
        let handles = document.page_image_handles(0).expect("one painted image");
        assert!(placed_source_dpis(&document, 0, &handles).is_empty());
    }

    #[test]
    fn a_page_with_a_user_unit_proves_nothing() {
        const PARENT: &[u8] = b"/Parent 2 0 R";
        let start = SCAN.windows(PARENT.len()).position(|w| w == PARENT).unwrap();
        let mut bytes = SCAN.to_vec();
        bytes[start..start + PARENT.len()].copy_from_slice(b"/UserUnit 2  ");
        let document = xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("patched fixture opens");
        assert_eq!(document.get_page_user_unit(0).unwrap(), 2.0);
        assert!(proven_source_dpis(&document, 0).is_empty());
    }

    #[test]
    fn sheared_anisotropic_or_partial_placements_prove_nothing() {
        for (name, placement) in [
            ("shear", &b"q 612 0 9 5760 0 0 cm /Scan Do Q"[..]),
            ("anisotropic", &b"q 612 0 0 5000 0 0 cm /Scan Do Q"[..]),
            ("quarter of the page", &b"q 153 0 0 1440 0 0 cm /Scan Do Q"[..]),
        ] {
            assert!(dpis_with_placement(placement).is_empty(), "{name}");
        }
    }

    #[test]
    fn a_dictionary_that_disagrees_with_its_stream_is_not_confirmed() {
        const DECLARED: &[u8] = b"/Width 1275";
        let fallback = |bytes: Vec<u8>| {
            let document = xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("fixture opens");
            let proven = proven_source_dpis(&document, 0);
            let images = crate::pdf::native::images::page_ocr_fallback_image_bytes(&document, 0, None, None).0;
            (proven, images)
        };
        let (proven, images) = fallback(SCAN.to_vec());
        let [image] = images.as_slice() else {
            panic!("one image")
        };
        assert_eq!(
            proven[&0].confirmed_by(
                image.format,
                &image.bytes,
                &crate::extractors::security::SecurityLimits::default()
            ),
            Some(proven[&0].dpi)
        );

        let start = SCAN.windows(DECLARED.len()).position(|w| w == DECLARED).unwrap();
        let mut patched = SCAN.to_vec();
        patched[start..start + DECLARED.len()].copy_from_slice(b"/Width 1276");
        let (proven, images) = fallback(patched);
        let [image] = images.as_slice() else {
            panic!("one image")
        };
        assert!(
            proven.contains_key(&0),
            "the placement alone still proves a resolution: {proven:?}"
        );
        assert_eq!(
            proven[&0].confirmed_by(
                image.format,
                &image.bytes,
                &crate::extractors::security::SecurityLimits::default()
            ),
            None
        );
        assert_eq!(
            proven[&0].confirmed_by(
                "jpeg2000",
                &image.bytes,
                &crate::extractors::security::SecurityLimits::default()
            ),
            None
        );
    }

    #[test]
    fn a_stretched_thumbnail_is_not_a_scan_resolution() {
        let points = (612.0, 792.0);
        assert_eq!(placement_dpi(100, 130, points.0, points.1).map(|d| d.round()), None);
        assert!(placement_dpi(612, 792, points.0, points.1).is_some_and(|d| (d - 72.0).abs() < 1e-9));
        assert_eq!(placement_dpi(611, 791, points.0, points.1), None);
        assert!(placement_dpi(2550, 3300, points.0, points.1).is_some_and(|d| (d - 300.0).abs() < 1e-9));
    }
}

#[cfg(all(test, feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod placed_picture_dpi_tests {
    use super::placed_picture_dpis;
    use crate::extractors::security::SecurityLimits;
    use crate::types::{BoundingBox, ExtractedImage};

    const WIDTH_PX: u32 = 300;
    const HEIGHT_PX: u32 = 420;
    /// 300 x 420 pixels over 100 x 140 points: 216 ppi on both axes.
    const AT_216: &str = "100 0 0 140 20 20";
    /// The same picture over 150 x 210 points: 144 ppi.
    const AT_144: &str = "150 0 0 210 200 20";
    /// A 140 x 100 point box at (20, 20) that is unrotated: the axes disagree, so no resolution.
    const BOX_NO_PLACEMENT: &str = "140 0 0 100 20 20";
    /// The same 140 x 100 point box at (20, 20), with the picture turned a quarter: 216 ppi.
    const BOX_AT_216: &str = "0 100 -140 0 160 20";

    /// A one-page PDF with one grey raster, painted once for each entry of `paints`.
    fn pdf(page_entries: &str, paints: &[&str]) -> Vec<u8> {
        let raster = vec![0xA0u8; (WIDTH_PX * HEIGHT_PX) as usize];
        let content: String = paints.iter().map(|paint| format!("q {paint} cm /Im0 Do Q\n")).collect();
        let objects: [Vec<u8>; 5] = [
            b"1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n".to_vec(),
            b"2 0 obj\n<</Type /Pages /Kids [3 0 R] /Count 1>>\nendobj\n".to_vec(),
            format!(
                "3 0 obj\n<</Type /Page /MediaBox [0 0 400 400] /Parent 2 0 R /Contents 4 0 R {page_entries} \
                 /Resources <</XObject <</Im0 5 0 R>>>>>>\nendobj\n"
            )
            .into_bytes(),
            format!(
                "4 0 obj\n<</Length {}>>\nstream\n{content}\nendstream\nendobj\n",
                content.len()
            )
            .into_bytes(),
            [
                format!(
                    "5 0 obj\n<</Type /XObject /Subtype /Image /Width {WIDTH_PX} /Height {HEIGHT_PX} \
                     /ColorSpace /DeviceGray /BitsPerComponent 8 /Length {}>>\nstream\n",
                    raster.len()
                )
                .into_bytes(),
                raster,
                b"\nendstream\nendobj\n".to_vec(),
            ]
            .concat(),
        ];
        let mut bytes = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for object in &objects {
            offsets.push(bytes.len());
            bytes.extend_from_slice(object);
        }
        let xref_offset = bytes.len();
        bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
        for offset in &offsets {
            bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        bytes.extend_from_slice(
            format!(
                "trailer\n<</Size {} /Root 1 0 R>>\nstartxref\n{xref_offset}\n%%EOF\n",
                offsets.len() + 1
            )
            .as_bytes(),
        );
        bytes
    }

    fn png() -> bytes::Bytes {
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::GrayImage::from_pixel(WIDTH_PX, HEIGHT_PX, image::Luma([0xA0]))
            .write_to(&mut encoded, image::ImageFormat::Png)
            .expect("the picture encodes as a PNG");
        encoded.into_inner().into()
    }

    /// The pictures the extractor hands on for `document`: one per painted handle, with the
    /// page, the pixel size and the painted box of its handle.
    fn pictures(document: &xberg_native_pdf::PdfDocument) -> Vec<ExtractedImage> {
        let data = png();
        let handles = document.page_image_handles(0).expect("the page paints pictures");
        handles
            .iter()
            .enumerate()
            .map(|(index, handle)| ExtractedImage {
                data: data.clone(),
                format: "png".into(),
                image_index: index as u32,
                page_number: Some(1),
                width: Some(handle.width),
                height: Some(handle.height),
                bounding_box: Some(BoundingBox {
                    x0: handle.bbox.x as f64,
                    y0: handle.bbox.y as f64,
                    x1: (handle.bbox.x + handle.bbox.width) as f64,
                    y1: (handle.bbox.y + handle.bbox.height) as f64,
                }),
                ..Default::default()
            })
            .collect()
    }

    fn dpis(page_entries: &str, paints: &[&str], edit: impl FnOnce(&mut [ExtractedImage])) -> Vec<(u32, f64)> {
        let document = xberg_native_pdf::PdfDocument::from_bytes(pdf(page_entries, paints)).expect("fixture opens");
        let mut images = pictures(&document);
        edit(&mut images);
        let mut dpis: Vec<(u32, f64)> = placed_picture_dpis(&document, &images, &SecurityLimits::default())
            .into_iter()
            .collect();
        dpis.sort_by_key(|(index, _)| *index);
        dpis
    }

    fn rounded(dpis: Vec<(u32, f64)>) -> Vec<(u32, f64)> {
        dpis.into_iter().map(|(index, dpi)| (index, dpi.round())).collect()
    }

    #[test]
    fn each_picture_takes_the_resolution_of_the_handle_with_its_painted_box() {
        let found = rounded(dpis("", &[AT_216, AT_144], |_| {}));
        assert_eq!(found, [(0, 216.0), (1, 144.0)]);
    }

    #[test]
    fn a_picture_whose_box_matches_no_handle_has_no_resolution() {
        let found = dpis("", &[AT_216, AT_144], |images| {
            images[0].bounding_box.as_mut().expect("a box").x0 += 1.0;
        });
        assert_eq!(rounded(found), [(1, 144.0)]);
    }

    #[test]
    fn a_picture_without_a_page_a_box_or_a_size_has_no_resolution() {
        for (name, edit) in [
            (
                "page",
                (|image: &mut ExtractedImage| image.page_number = None) as fn(&mut ExtractedImage),
            ),
            ("page zero", |image| image.page_number = Some(0)),
            ("box", |image| image.bounding_box = None),
            ("width", |image| image.width = None),
            ("height", |image| image.height = None),
            ("data", |image| image.data = bytes::Bytes::new()),
        ] {
            let found = dpis("", &[AT_216], |images| edit(&mut images[0]));
            assert!(found.is_empty(), "{name}: {found:?}");
        }
    }

    #[test]
    fn a_picture_whose_pixel_size_differs_from_the_handle_has_no_resolution() {
        let wider = dpis("", &[AT_216], |images| images[0].width = Some(WIDTH_PX + 1));
        assert!(wider.is_empty(), "{wider:?}");
        let taller = dpis("", &[AT_216], |images| images[0].height = Some(HEIGHT_PX + 1));
        assert!(taller.is_empty(), "{taller:?}");
    }

    #[test]
    fn bytes_whose_pixel_size_differs_from_the_dictionary_have_no_resolution() {
        let found = dpis("", &[AT_216], |images| {
            let mut encoded = std::io::Cursor::new(Vec::new());
            image::GrayImage::from_pixel(WIDTH_PX + 1, HEIGHT_PX, image::Luma([0xA0]))
                .write_to(&mut encoded, image::ImageFormat::Png)
                .expect("the picture encodes as a PNG");
            images[0].data = encoded.into_inner().into();
        });
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn two_handles_with_one_box_and_two_resolutions_give_no_resolution() {
        // Control: each paint alone has its own outcome, on the same painted box.
        assert_eq!(rounded(dpis("", &[BOX_AT_216], |_| {})), [(0, 216.0)]);
        assert!(dpis("", &[BOX_NO_PLACEMENT], |_| {}).is_empty());
        let both = dpis("", &[BOX_AT_216, BOX_NO_PLACEMENT], |_| {});
        assert!(both.is_empty(), "{both:?}");
    }

    #[test]
    fn two_handles_with_one_box_and_one_resolution_give_that_resolution() {
        let found = rounded(dpis("", &[AT_216, AT_216], |_| {}));
        assert_eq!(found, [(0, 216.0), (1, 216.0)]);
    }

    #[test]
    fn a_page_with_a_user_unit_gives_no_resolution() {
        assert_eq!(rounded(dpis("", &[AT_216], |_| {})), [(0, 216.0)]);
        let found = dpis("/UserUnit 2", &[AT_216], |_| {});
        assert!(found.is_empty(), "{found:?}");
    }
}

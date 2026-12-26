use crate::api::TesseractAPI;
use crate::enums::{
    TessOrientation, TessPageIteratorLevel, TessParagraphJustification, TessPolyBlockType, TessTextlineOrder,
    TessWritingDirection,
};
use crate::error::Result;
use crate::native_iterator::NativeIterator;
use std::os::raw::{c_float, c_int, c_void};

/// Block-level layout information from Tesseract.
#[derive(Debug, Clone)]
pub struct BlockInfo {
    pub block_type: TessPolyBlockType,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Paragraph-level information from Tesseract.
#[derive(Debug, Clone)]
pub struct ParaInfo {
    pub justification: TessParagraphJustification,
    pub is_list_item: bool,
    pub is_crown: bool,
    pub first_line_indent: i32,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Outcome of a full-page paragraph extraction pass over the `PageIterator`.
///
/// The skip counts distinguish "the page has no paragraphs" from "paragraphs
/// exist but Tesseract declined to describe them" — both previously collapsed
/// into an empty `Vec<ParaInfo>` with no signal, which silently stripped
/// `is_crown`/`is_list_item`/`justification` from every OCR element on builds
/// where Tesseract has no paragraph model.
#[derive(Debug, Clone, Default)]
pub struct ParagraphExtractionOutcome {
    /// Successfully described paragraphs, in iterator order.
    pub paragraphs: Vec<ParaInfo>,
    /// Count of paragraphs that have no paragraph model.
    pub skipped_no_para_info: usize,
    /// Count of paragraphs that reported metadata but no bounding box, and so
    /// could not be matched to a word.
    pub skipped_no_bbox: usize,
}

/// Owns a native Tesseract page iterator allocation.
///
/// The iterator borrows the [`TesseractAPI`](crate::TesseractAPI) that produced it, so it cannot
/// outlive the engine. It also reads one recognition result: once the engine runs Init, SetImage,
/// Recognize, Clear, End, DetectOS, layout analysis or any other operation that replaces the
/// result, every query returns
/// [`TesseractError::StaleIterator`](crate::TesseractError::StaleIterator) instead of reading
/// freed data.
///
/// ```compile_fail,E0515
/// use xberg_tesseract::{PageIterator, TesseractAPI};
///
/// fn escape() -> PageIterator<'static> {
///     let api = TesseractAPI::new().unwrap();
///     api.get_page_iterator().unwrap()
/// }
/// ```
///
/// The same function compiles once the iterator stays within the engine's scope:
///
/// ```no_run
/// use xberg_tesseract::{PageIterator, TesseractAPI};
///
/// fn within(api: &TesseractAPI) -> PageIterator<'_> {
///     api.get_page_iterator().unwrap()
/// }
/// ```
pub struct PageIterator<'api> {
    inner: NativeIterator<'api>,
}

impl<'api> PageIterator<'api> {
    /// Wraps a page iterator created by `api` from the recognition result at `epoch`.
    ///
    /// # Safety
    ///
    /// `raw` must be a non-null `TessPageIterator` (or a `TessResultIterator`, whose single-inheritance
    /// base is the page iterator) that `api`'s engine created from the result at `epoch`, owned by nothing else.
    pub(crate) unsafe fn from_raw(api: &'api TesseractAPI, epoch: u64, raw: *mut c_void) -> Self {
        PageIterator {
            // SAFETY: forwarded from this function's contract. ~keep
            inner: unsafe { NativeIterator::new(api, epoch, raw) },
        }
    }

    /// Begins the iteration.
    pub fn begin(&self) -> Result<()> {
        let handle = self.inner.lock()?;
        // SAFETY: Reset the live iterator while holding its mutex. Its backing page must remain valid.
        // The lock guard proves the handle is live and its recognition result current. ~keep
        unsafe { TessPageIteratorBegin(*handle) };
        Ok(())
    }

    /// Gets the next iterator.
    ///
    /// # Arguments
    ///
    /// * `level` - Level of the iterator.
    ///
    /// # Returns
    ///
    /// Returns `Result<bool>` - `Ok(true)` if the next iterator is successful, `Ok(false)` otherwise.
    pub fn next(&self, level: TessPageIteratorLevel) -> Result<bool> {
        let handle = self.inner.lock()?;
        // SAFETY: The guard serializes advancement, and the level is a native iterator enum value.
        // The lock guard proves the handle is live and its recognition result current. ~keep
        Ok(unsafe { TessPageIteratorNext(*handle, level as c_int) != 0 })
    }

    /// Gets the block type of the current iterator.
    ///
    /// # Returns
    ///
    /// Returns the block type as a `TessPolyBlockType`.
    pub fn block_type(&self) -> Result<TessPolyBlockType> {
        let handle = self.inner.lock()?;
        // SAFETY: Read the current block type while the live iterator is locked.
        // The lock guard proves the handle is live and its recognition result current. ~keep
        let block_type = unsafe { TessPageIteratorBlockType(*handle) };
        Ok(TessPolyBlockType::from_int(block_type))
    }

    /// Gets the orientation of the current iterator.
    ///
    /// # Returns
    ///
    /// Returns the orientation as a tuple if successful, otherwise returns an error.
    pub fn orientation(&self) -> Result<(TessOrientation, TessWritingDirection, TessTextlineOrder, f32)> {
        let mut orientation = 0;
        let mut writing_direction = 0;
        let mut textline_order = 0;
        let mut deskew_angle = 0.0;
        let handle = self.inner.lock()?;
        // SAFETY: The locked call writes three enum outputs with C int layout and one C float output.
        // The lock guard proves the handle is live and its recognition result current. ~keep
        unsafe {
            TessPageIteratorOrientation(
                *handle,
                &mut orientation,
                &mut writing_direction,
                &mut textline_order,
                &mut deskew_angle,
            )
        };
        Ok((
            TessOrientation::from_int(orientation),
            TessWritingDirection::from_int(writing_direction),
            TessTextlineOrder::from_int(textline_order),
            deskew_angle,
        ))
    }

    /// Extracts all blocks from the page in a single mutex-locked pass.
    ///
    /// Resets the iterator to the beginning, then iterates at `RIL_BLOCK` level,
    /// collecting block type and bounding box for each block found.
    ///
    /// # Returns
    ///
    /// Returns `Ok(Vec<BlockInfo>)` with one entry per block, or an error if the
    /// mutex cannot be acquired.
    pub fn extract_all_blocks(&self) -> Result<Vec<BlockInfo>> {
        let handle = self.inner.lock()?;
        let level = TessPageIteratorLevel::RIL_BLOCK as c_int;
        let mut blocks = Vec::new();

        // SAFETY: Reset the live iterator while holding its mutex. Its backing page must remain valid.
        // The lock guard proves the handle is live and its recognition result current. ~keep
        unsafe { TessPageIteratorBegin(*handle) };

        loop {
            // SAFETY: Read the current block type while the live iterator is locked.
            // The lock guard proves the handle is live and its recognition result current. ~keep
            let block_type = unsafe { TessPageIteratorBlockType(*handle) };

            let mut left: c_int = 0;
            let mut top: c_int = 0;
            let mut right: c_int = 0;
            let mut bottom: c_int = 0;

            // SAFETY: The locked iterator is queried with four writable C int outputs on the stack.
            // The lock guard proves the handle is live and its recognition result current. ~keep
            let bbox_ok =
                unsafe { TessPageIteratorBoundingBox(*handle, level, &mut left, &mut top, &mut right, &mut bottom) };

            if bbox_ok != 0 {
                blocks.push(BlockInfo {
                    block_type: TessPolyBlockType::from_int(block_type),
                    left,
                    top,
                    right,
                    bottom,
                });
            }

            // SAFETY: The guard serializes advancement, and the level is a native iterator enum value.
            // The lock guard proves the handle is live and its recognition result current. ~keep
            let has_next = unsafe { TessPageIteratorNext(*handle, level) };
            if has_next == 0 {
                break;
            }
        }

        Ok(blocks)
    }

    /// Extracts all paragraphs from the page in a single mutex-locked pass.
    ///
    /// Resets the iterator to the beginning, then iterates at `RIL_PARA` level,
    /// collecting paragraph metadata and bounding box for each paragraph found.
    ///
    /// # Returns
    ///
    /// Returns `Ok(ParagraphExtractionOutcome)`, or an error if the mutex cannot be
    /// acquired. Paragraphs whose FFI calls fail are dropped and counted rather than
    /// silently discarded — see [`ParagraphExtractionOutcome`].
    pub fn extract_all_paragraphs(&self) -> Result<ParagraphExtractionOutcome> {
        let handle = self.inner.lock()?;
        let level = TessPageIteratorLevel::RIL_PARA as c_int;
        let mut paragraphs = Vec::new();
        let mut skipped_no_para_info = 0usize;
        let mut skipped_no_bbox = 0usize;

        // SAFETY: Reset the live iterator while holding its mutex. Its backing page must remain valid.
        // The lock guard proves the handle is live and its recognition result current. ~keep
        unsafe { TessPageIteratorBegin(*handle) };

        // A page that recognised nothing has no paragraph to decline. ~keep
        let mut has_element = !handle.past_last_block();
        while has_element {
            let paragraph = read_paragraph_info(*handle);

            let mut left: c_int = 0;
            let mut top: c_int = 0;
            let mut right: c_int = 0;
            let mut bottom: c_int = 0;

            // SAFETY: The locked iterator is queried with four writable C int outputs on the stack.
            // The lock guard proves the handle is live and its recognition result current. ~keep
            let bbox_ok =
                unsafe { TessPageIteratorBoundingBox(*handle, level, &mut left, &mut top, &mut right, &mut bottom) };

            if let (Some((justification, is_list_item, is_crown, first_line_indent)), true) = (paragraph, bbox_ok != 0)
            {
                paragraphs.push(ParaInfo {
                    justification,
                    is_list_item,
                    is_crown,
                    first_line_indent,
                    left,
                    top,
                    right,
                    bottom,
                });
            } else if paragraph.is_none() {
                skipped_no_para_info += 1;
            } else {
                skipped_no_bbox += 1;
            }

            // SAFETY: The guard serializes advancement, and the level is a native iterator enum value.
            // The lock guard proves the handle is live and its recognition result current. ~keep
            has_element = unsafe { TessPageIteratorNext(*handle, level) } != 0;
        }

        Ok(ParagraphExtractionOutcome {
            paragraphs,
            skipped_no_para_info,
            skipped_no_bbox,
        })
    }
}

/// Sentinel preloaded into `first_line_indent`. A paragraph with a model always overwrites it
/// with `first_indent - body_indent`, a small page-geometry difference. ~keep
const NO_PARAGRAPH_MODEL: c_int = c_int::MIN;

/// Reads paragraph metadata for the iterator's current position.
///
/// `TessPageIteratorParagraphInfo` returns `void` and, when the paragraph has no model, writes
/// only `justification`; its C wrapper then copies uninitialized `bool` locals into the list-item
/// and crown outputs. The untouched indent sentinel is therefore the only signal that those
/// outputs are meaningless, and `None` is returned instead of reading them. ~keep
fn read_paragraph_info(handle: *mut c_void) -> Option<(TessParagraphJustification, bool, bool, i32)> {
    let mut justification: c_int = 0;
    let mut is_list_item_raw: c_int = 0;
    let mut is_crown_raw: c_int = 0;
    let mut first_line_indent: c_int = NO_PARAGRAPH_MODEL;
    // SAFETY: The caller holds the iterator lock. The four stack outputs match the C enum, BOOL and int slots.
    // The lock guard proves the handle is live and its recognition result current. ~keep
    unsafe {
        TessPageIteratorParagraphInfo(
            handle,
            &mut justification,
            &mut is_list_item_raw,
            &mut is_crown_raw,
            &mut first_line_indent,
        )
    };
    decode_paragraph_info(justification, is_list_item_raw, is_crown_raw, first_line_indent)
}

fn decode_paragraph_info(
    justification: c_int,
    is_list_item_raw: c_int,
    is_crown_raw: c_int,
    first_line_indent: c_int,
) -> Option<(TessParagraphJustification, bool, bool, i32)> {
    if first_line_indent == NO_PARAGRAPH_MODEL {
        return None;
    }
    Some((
        TessParagraphJustification::from_int(justification),
        is_list_item_raw != 0,
        is_crown_raw != 0,
        first_line_indent,
    ))
}

impl Drop for PageIterator<'_> {
    fn drop(&mut self) {
        if let Some(handle) = self.inner.lock_for_release() {
            // SAFETY: The handle must be an owned PageIterator pointer or its compatible base.
            // get_page_iterator uses an unadjusted ResultIterator pointer and relies on that ABI's
            // single-inheritance base layout. Deletion through PageIterator uses its virtual destructor. ~keep
            unsafe { TessPageIteratorDelete(*handle) };
        }
    }
}

ffi_extern! {
    pub fn TessPageIteratorDelete(handle: *mut c_void);
    pub fn TessPageIteratorBegin(handle: *mut c_void);
    pub fn TessPageIteratorNext(handle: *mut c_void, level: c_int) -> c_int;
    pub fn TessPageIteratorBoundingBox(
        handle: *mut c_void,
        level: c_int,
        left: *mut c_int,
        top: *mut c_int,
        right: *mut c_int,
        bottom: *mut c_int,
    ) -> c_int;
    pub fn TessPageIteratorBlockType(handle: *mut c_void) -> c_int;
    pub fn TessPageIteratorOrientation(
        handle: *mut c_void,
        orientation: *mut c_int,
        writing_direction: *mut c_int,
        textline_order: *mut c_int,
        deskew_angle: *mut c_float,
    );
    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIGetIterator")]
    pub fn TessBaseAPIGetIterator(handle: *mut c_void) -> *mut c_void;
    #[cfg(all(
        test,
        feature = "bundle-tessdata-eng",
        any(feature = "build-tesseract", feature = "build-tesseract-wasm")
    ))]
    fn TessBaseAPIAnalyseLayout(handle: *mut c_void) -> *mut c_void;
    pub fn TessPageIteratorParagraphInfo(
        handle: *mut c_void,
        justification: *mut c_int,
        is_list_item: *mut c_int,
        is_crown: *mut c_int,
        first_line_indent: *mut c_int,
    );
}

#[cfg(test)]
mod native_signature_contract_tests {
    use super::*;

    #[test]
    fn orientation_fills_outputs_without_returning_a_status() {
        #[cfg(not(target_arch = "wasm32"))]
        type NativeFunction =
            unsafe extern "C-unwind" fn(*mut c_void, *mut c_int, *mut c_int, *mut c_int, *mut c_float);
        #[cfg(target_arch = "wasm32")]
        type NativeFunction = unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int, *mut c_int, *mut c_float);

        let _: NativeFunction = super::TessPageIteratorOrientation;
    }

    #[test]
    fn paragraph_info_fills_outputs_without_returning_a_status() {
        #[cfg(not(target_arch = "wasm32"))]
        type NativeFunction = unsafe extern "C-unwind" fn(*mut c_void, *mut c_int, *mut c_int, *mut c_int, *mut c_int);
        #[cfg(target_arch = "wasm32")]
        type NativeFunction = unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int, *mut c_int, *mut c_int);

        let _: NativeFunction = super::TessPageIteratorParagraphInfo;
    }
}

#[cfg(test)]
mod paragraph_decoding_tests {
    use super::*;

    #[test]
    fn untouched_indent_sentinel_means_no_paragraph_model() {
        assert!(decode_paragraph_info(0, 1, 1, NO_PARAGRAPH_MODEL).is_none());
    }

    #[test]
    fn written_indent_decodes_every_output() {
        let (justification, is_list_item, is_crown, indent) =
            decode_paragraph_info(1, 1, 0, -12).expect("paragraph with a model");
        assert_eq!(justification, TessParagraphJustification::JUSTIFICATION_LEFT);
        assert!(is_list_item);
        assert!(!is_crown);
        assert_eq!(indent, -12);
    }
}

/// Layout-only results, where paragraphs may have no model. No public method produces one, so
/// these tests call the native layout analysis themselves. They load the bundled English model.
#[cfg(all(
    test,
    feature = "bundle-tessdata-eng",
    any(feature = "build-tesseract", feature = "build-tesseract-wasm")
))]
mod layout_paragraph_tests {
    use super::*;

    /// An engine that has `name` from `test_documents/images` set as its image.
    fn engine_with_image(name: &str) -> TesseractAPI {
        let models = tempfile::tempdir().expect("temporary model directory");
        std::fs::write(
            models.path().join("eng.traineddata"),
            crate::bundled_eng_traineddata().expect("the bundled English model"),
        )
        .expect("write the English model");
        let api = TesseractAPI::new().expect("create engine");
        api.init(models.path(), "eng").expect("initialize engine");
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../test_documents/images")
            .join(name);
        let image = image::open(path).expect("open image").to_rgb8();
        let (width, height) = (image.width() as i32, image.height() as i32);
        api.set_image(image.as_raw(), width, height, 3, 3 * width)
            .expect("set image");
        api
    }

    fn analyse_layout(api: &TesseractAPI) -> PageIterator<'_> {
        let handle = api.handle.lock().expect("engine lock");
        // SAFETY: the held lock keeps the engine live; a non-null result is a new iterator.
        let raw = unsafe { TessBaseAPIAnalyseLayout(*handle) };
        assert!(!raw.is_null(), "layout analysis found nothing");
        // SAFETY: `raw` was just created by this engine under its lock and nothing else owns it.
        unsafe { PageIterator::from_raw(api, api.results_epoch(), raw) }
    }

    fn current_paragraph(layout: &PageIterator<'_>) -> Option<(TessParagraphJustification, bool, bool, i32)> {
        read_paragraph_info(*layout.inner.lock().expect("iterator lock"))
    }

    /// `simple_table.png` has no paragraph model. Tesseract 5.5.0 left the list-item and crown outputs
    /// uninitialised for such a paragraph, so the wrapper skipped it through a sentinel; 5.5.5 defines
    /// every output instead and the paragraph is reported with those defaults. Either way the result
    /// must be one fixed paragraph or one fixed skip, never a value that changes between reads.
    #[test]
    fn paragraphs_without_a_model_report_defaults_or_are_skipped() {
        let api = engine_with_image("simple_table.png");
        let layout = analyse_layout(&api);

        // A leaked stack value is random, so a single pass could match by luck; repeating makes it show. ~keep
        for _ in 0..50 {
            let outcome = layout.extract_all_paragraphs().expect("paragraphs");
            assert_eq!(
                outcome.paragraphs.len() + outcome.skipped_no_para_info,
                1,
                "{outcome:?}"
            );
            assert_eq!(outcome.skipped_no_bbox, 0);
            for paragraph in &outcome.paragraphs {
                assert_eq!(
                    paragraph.justification,
                    TessParagraphJustification::JUSTIFICATION_UNKNOWN
                );
                assert!(!paragraph.is_list_item && !paragraph.is_crown, "{paragraph:?}");
                assert_eq!(paragraph.first_line_indent, 0);
            }
            layout.begin().expect("rewind");
            match current_paragraph(&layout) {
                Some((justification, is_list_item, is_crown, indent)) => {
                    assert_eq!(outcome.skipped_no_para_info, 0);
                    assert_eq!(justification, TessParagraphJustification::JUSTIFICATION_UNKNOWN);
                    assert!(!is_list_item && !is_crown);
                    assert_eq!(indent, 0);
                }
                None => assert_eq!(outcome.skipped_no_para_info, 1),
            }
        }
    }

    #[test]
    fn paragraph_metadata_is_read_from_the_native_outputs() {
        let api = engine_with_image("invoice_image.png");
        api.recognize().expect("recognize");
        let page = analyse_layout(&api);

        let outcome = page.extract_all_paragraphs().expect("paragraphs");
        assert_eq!(outcome.skipped_no_para_info, 0);
        assert_eq!(outcome.skipped_no_bbox, 0);
        assert_eq!(outcome.paragraphs.len(), 3);
        for paragraph in &outcome.paragraphs {
            assert_eq!(paragraph.justification, TessParagraphJustification::JUSTIFICATION_LEFT);
            assert!(paragraph.right > paragraph.left && paragraph.bottom > paragraph.top);
        }

        page.begin().expect("rewind");
        let (justification, _is_list_item, _is_crown, indent) = current_paragraph(&page).expect("paragraph info");
        assert_eq!(justification, TessParagraphJustification::JUSTIFICATION_LEFT);
        assert_eq!(indent, outcome.paragraphs[0].first_line_indent);
    }
}

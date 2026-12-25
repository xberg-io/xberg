//! Image and embedded-file extraction, including form-XObject traversal.
//!
//! Split out of the parent's single 18,544-line `impl PdfDocument`, which made
//! `document.rs` 1.2 MiB and tripped the 500 KiB file-safety limit. A child module's
//! `impl` is the same inherent impl and sees the parent's private items unchanged. ~keep

use super::paths::MAX_FORM_VISITS_PER_PAGE;
use super::*;

/// Images one read of a page returns.
const MAX_IMAGES_PER_PAGE: usize = 65_536;

/// What one read of a page's images may still do, and the Forms it is inside.
pub(super) struct ImageWalk {
    /// Forms the walk is inside, for cycle detection.
    stack: Vec<ObjectRef>,
    pub(super) visits_left: usize,
    form_bytes_left: usize,
    images_left: usize,
    image_bytes_left: usize,
    /// Forms and images left out so far. A Form during whose read this grew was not read in full.
    refused: usize,
    /// Set when no further image can be returned: a budget is spent or the caller asked to stop.
    pub(super) stopped: bool,
    /// Set once something was left out for a budget.
    reported: bool,
}

impl ImageWalk {
    pub(super) fn new(limits: &crate::ResourceLimits) -> Self {
        let unbounded_at_zero = |bytes: usize| if bytes == 0 { usize::MAX } else { bytes };
        Self {
            stack: Vec::new(),
            visits_left: MAX_FORM_VISITS_PER_PAGE,
            form_bytes_left: unbounded_at_zero(limits.max_form_content_bytes),
            images_left: MAX_IMAGES_PER_PAGE,
            image_bytes_left: unbounded_at_zero(limits.max_image_bytes.saturating_mul(4)),
            refused: 0,
            stopped: false,
            reported: false,
        }
    }

    /// Whether the walk may read the Form `form`; counts the visit.
    pub(super) fn enter_form(&mut self, document: &PdfDocument, form: ObjectRef) -> bool {
        let limits = document.limits();
        if self.stopped || self.stack.contains(&form) || self.stack.len() >= limits.max_form_depth as usize {
            self.refused += 1;
            return false;
        }
        if limits.check_interrupt().is_err() {
            self.stopped = true;
            self.refused += 1;
            return false;
        }
        if self.visits_left == 0 {
            self.refused += 1;
            self.report(document, "Form XObject count");
            return false;
        }
        self.visits_left -= 1;
        true
    }

    /// Whether `len` more bytes of Form content may be parsed.
    fn charge_form_bytes(&mut self, document: &PdfDocument, len: usize) -> bool {
        if len <= self.form_bytes_left {
            self.form_bytes_left -= len;
            return true;
        }
        self.visits_left = 0;
        self.refused += 1;
        self.report(document, "Form XObject content");
        false
    }

    /// Whether one more image holding `bytes` bytes may be returned.
    fn admit_image(&mut self, document: &PdfDocument, bytes: usize) -> bool {
        if self.stopped {
            return false;
        }
        if self.images_left == 0 || bytes > self.image_bytes_left {
            self.stopped = true;
            self.refused += 1;
            self.report(document, "image count or size");
            return false;
        }
        self.images_left -= 1;
        self.image_bytes_left -= bytes;
        true
    }

    fn report(&mut self, document: &PdfDocument, budget: &str) {
        if std::mem::replace(&mut self.reported, true) {
            return;
        }
        let message = format!("page image read reached its {budget} budget; further images are omitted");
        crate::diagnostics::diag_warn!(target: LOG_TARGET, "{}", message);
        document.push_structured_warning(crate::extractors::warnings::Warning {
            category: crate::extractors::warnings::WarningCategory::OperatorCapExceeded,
            page: crate::extractors::warnings::current_page(),
            message,
            spec_section: None,
        });
    }
}

/// The bytes of image data `image` holds.
fn held_image_bytes(image: &crate::extractors::PdfImage) -> usize {
    match image.data() {
        crate::extractors::images::ImageData::Jpeg(data) => data.len(),
        crate::extractors::images::ImageData::Raw { pixels, .. } => pixels.len(),
    }
}

impl PdfDocument {
    /// Check for circular references in the object graph.
    ///
    /// This is a diagnostic method that performs a depth-first search
    /// through the object graph to detect cycles.
    ///
    /// # Returns
    ///
    /// A vector of tuples representing edges that create cycles.
    /// Each tuple is (from_object, to_object) where to_object is
    /// already in the path when encountered again.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use xberg_native_pdf::document::PdfDocument;
    /// # let mut doc = PdfDocument::open("sample.pdf")?;
    /// let cycles = doc.check_for_circular_references();
    /// if !cycles.is_empty() {
    ///     println!("Found {} circular references", cycles.len());
    /// }
    /// # Ok::<(), xberg_native_pdf::error::Error>(())
    /// ```
    pub fn check_for_circular_references(&self) -> Vec<(ObjectRef, ObjectRef)> {
        let mut cycles = Vec::new();
        let mut visited = HashSet::new();
        let mut path = Vec::new();

        let obj_nums: Vec<u32> = self.xref.entries.keys().collect();
        for obj_num in obj_nums {
            let obj_ref = ObjectRef::new(obj_num, 0);
            if !visited.contains(&obj_ref) {
                self.dfs_check_cycles(obj_ref, &mut visited, &mut path, &mut cycles);
            }
        }

        cycles
    }

    /// Depth-first search helper for cycle detection.
    fn dfs_check_cycles(
        &self,
        obj_ref: ObjectRef,
        visited: &mut HashSet<ObjectRef>,
        path: &mut Vec<ObjectRef>,
        cycles: &mut Vec<(ObjectRef, ObjectRef)>,
    ) {
        if path.contains(&obj_ref) {
            if let Some(&prev) = path.last() {
                cycles.push((prev, obj_ref));
            }
            return;
        }

        if visited.contains(&obj_ref) {
            return;
        }

        visited.insert(obj_ref);
        path.push(obj_ref);

        if let Ok(obj) = self.load_object(obj_ref) {
            for ref_found in Self::find_references(&obj) {
                self.dfs_check_cycles(ref_found, visited, path, cycles);
            }
        }

        path.pop();
    }

    /// Find all object references within an object.
    pub(super) fn find_references(obj: &Object) -> Vec<ObjectRef> {
        let mut refs = Vec::new();

        match obj {
            Object::Reference(r) => refs.push(*r),
            Object::Array(arr) => {
                for item in arr {
                    refs.extend(Self::find_references(item));
                }
            }
            Object::Dictionary(dict) => {
                for value in dict.values() {
                    refs.extend(Self::find_references(value));
                }
            }
            Object::Stream { dict, .. } => {
                for value in dict.values() {
                    refs.extend(Self::find_references(value));
                }
            }
            _ => {}
        }

        refs
    }

    /// Extract images from a page.
    ///
    /// Extracts all images from the specified page by processing the content stream.
    /// This includes:
    /// - Images referenced via `Do` operators (XObject calls)
    /// - Images in nested Form XObjects (with recursion)
    /// - Inline images (BI...ID...EI sequences)
    ///
    /// This method processes PDF content streams instead of only iterating the XObject
    /// dictionary. This ensures that images referenced via the `Do` operator in the content
    /// stream are properly extracted, including those in nested Form XObjects. ColorSpace
    /// indirect references are also resolved.
    ///
    /// Returns a vector of PdfImage objects representing the extracted images.
    ///
    /// Image XObjects narrower or shorter than 8 pixels are left out. Inline images are
    /// returned whatever their size.
    ///
    /// # Arguments
    ///
    /// * `page_index` - Zero-based page index
    ///
    /// # Returns
    ///
    /// A vector of PdfImage objects, one for each image found on the page that the size floor
    /// above keeps.
    ///
    /// # Errors
    ///
    /// Returns an error if the page cannot be accessed or if image extraction fails.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use xberg_native_pdf::document::PdfDocument;
    /// # let mut doc = PdfDocument::open("sample.pdf")?;
    /// let images = doc.extract_images(0)?;
    /// println!("Found {} images on page 1", images.len());
    /// for (i, image) in images.iter().enumerate() {
    ///     image.save_as_png(&format!("image_{}.png", i))?;
    /// }
    /// # Ok::<(), xberg_native_pdf::error::Error>(())
    /// ```
    pub fn extract_images(&self, page_index: usize) -> Result<Vec<crate::extractors::PdfImage>> {
        self.require_authenticated()?;
        self.extract_images_filtered(page_index, &ImageExtractFilter::default())
    }

    /// Extract embedded files / attachments (WS1.8a, ISO 32000-1 §7.11.4).
    ///
    /// Walks the catalog's `/Names /EmbeddedFiles` name tree and returns
    /// `(filename, decoded bytes)` for each `/Filespec`'s `/EF /F` (or `/UF`)
    /// embedded-file stream. Complements the existing embedded-file writer.
    /// Returns an empty vector when the document has no attachments.
    pub fn extract_embedded_files(&self) -> Result<Vec<(String, Vec<u8>)>> {
        self.require_authenticated()?;
        let catalog = self.catalog()?;
        let Some(cat_dict) = catalog.as_dict() else {
            return Ok(Vec::new());
        };
        let names = cat_dict.get("Names").and_then(|n| self.resolve_object(n).ok());
        let Some(ef_root) = names
            .as_ref()
            .and_then(|n| n.as_dict())
            .and_then(|d| d.get("EmbeddedFiles"))
        else {
            return Ok(Vec::new());
        };

        let mut filespecs: Vec<Object> = Vec::new();
        let mut budget = crate::outline::NameTreeBudget::default();
        if budget.admit(ef_root) {
            self.collect_embedded_filespecs(ef_root, &mut filespecs, 0, &mut budget);
        }

        let mut out = Vec::new();
        for fs in &filespecs {
            let Some(fs_dict) = fs.as_dict() else {
                continue;
            };
            let filename = fs_dict
                .get("UF")
                .or_else(|| fs_dict.get("F"))
                .and_then(|n| self.resolve_object(n).ok())
                .and_then(|n| n.as_string().map(|s| String::from_utf8_lossy(s).into_owned()))
                .unwrap_or_else(|| "attachment".to_string());
            let Some(ef) = fs_dict.get("EF").and_then(|e| self.resolve_object(e).ok()) else {
                continue;
            };
            let Some(ef_dict) = ef.as_dict() else {
                continue;
            };
            let Some(stream_ref) = ef_dict
                .get("F")
                .or_else(|| ef_dict.get("UF"))
                .and_then(|r| r.as_reference())
            else {
                continue;
            };
            if let Ok(stream_obj) = self.load_object(stream_ref)
                && let Ok(bytes) = self.decode_stream_with_encryption(&stream_obj, stream_ref)
            {
                out.push((filename, bytes));
            }
        }
        Ok(out)
    }

    /// Recursively collect `/Filespec` objects from an `/EmbeddedFiles`
    /// name-tree node: leaf `/Names [key filespec …]` pairs plus `/Kids`.
    fn collect_embedded_filespecs(
        &self,
        node: &Object,
        out: &mut Vec<Object>,
        depth: u8,
        budget: &mut crate::outline::NameTreeBudget,
    ) {
        if depth > 32 {
            return;
        }
        let Ok(node) = self.resolve_object(node) else {
            return;
        };
        let Some(dict) = node.as_dict() else {
            return;
        };
        if let Some(names) = dict.get("Names").and_then(|n| self.resolve_object(n).ok())
            && let Some(arr) = names.as_array()
        {
            // Flat [key1 filespec1 key2 filespec2 …]: the odd indices. ~keep
            let mut i = 1;
            while i < arr.len() {
                if let Ok(fs) = self.resolve_object(&arr[i]) {
                    out.push(fs);
                }
                i += 2;
            }
        }
        if let Some(kids) = dict.get("Kids").and_then(|k| self.resolve_object(k).ok())
            && let Some(arr) = kids.as_array()
        {
            for kid in arr {
                if budget.admit(kid) {
                    self.collect_embedded_filespecs(kid, out, depth + 1, budget);
                }
            }
        }
    }

    /// Build the resource-name → colour-space-object map from a resolved
    /// `/Resources` dictionary's `/ColorSpace` subdictionary (§8.6.3 / §7.8.3),
    /// resolving one indirect-ref hop per entry so the stored value is a colour
    /// space name or array. Empty when there is no `/ColorSpace` subdictionary;
    /// the standard device names parse directly and need no entry. Consumed by
    /// the image-handle builders so `decode()` / the handle's `color_space` can
    /// resolve names like `/CS0` (§8.6.6, §8.9.7).
    fn build_color_space_map(&self, resources: Option<&Object>) -> std::collections::HashMap<String, Object> {
        let mut map = std::collections::HashMap::new();
        let Some(res) = resources else {
            return map;
        };
        let Ok(res) = self.resolve_borrowed(res) else {
            return map;
        };
        let Some(cs_entry) = res.as_dict().and_then(|dict| dict.get("ColorSpace")) else {
            return map;
        };
        let Ok(cs_obj) = self.resolve_borrowed(cs_entry) else {
            return map;
        };
        let Some(cs_dict) = cs_obj.as_dict() else {
            return map;
        };
        for (name, value) in cs_dict.iter() {
            let resolved = if let Some(r) = value.as_reference() {
                self.load_object(r).unwrap_or_else(|_| value.clone())
            } else {
                value.clone()
            };
            map.insert(name.clone(), resolved);
        }
        map
    }

    /// Enumerate images on a page without decompressing any stream (Phase 1).
    ///
    /// Walks the page content stream once and reads image metadata (dimensions,
    /// colour space, filter chain, compressed size) directly from each Image
    /// XObject dictionary. No pixel data is decoded. Returns a handle per image
    /// in content-stream paint order.
    ///
    /// Call [`crate::PdfImageHandle::decode`] on individual handles to materialise only
    /// the images you need, or [`crate::PdfImageHandle::raw_compressed_bytes`] to forward
    /// compressed data (e.g. JPEG bytes) without recompression.
    ///
    /// Form XObjects (subtype `/Form`) are recursed into, matching the behaviour
    /// of [`PdfDocument::extract_images`]. Cycle detection (depth limit 100) and
    /// the document's Form stream cache are used. Images inside nested or shared
    /// Forms receive the correct final CTM-composed `bbox` / `rotation_degrees`.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use xberg_native_pdf::PdfDocument;
    /// # let bytes = std::fs::read("page.pdf").unwrap();
    /// let doc = PdfDocument::from_bytes(bytes).unwrap();
    ///
    /// // Decode only images larger than a thumbnail threshold
    /// let images: Vec<_> = doc.page_image_handles(0)?
    ///     .into_iter()
    ///     .filter(|h| h.width >= 200 && h.height >= 200)
    ///     .map(|h| h.decode())
    ///     .collect::<Result<_, _>>()?;
    /// # Ok::<(), xberg_native_pdf::error::Error>(())
    /// ```
    pub fn page_image_handles(&self, page_index: usize) -> Result<Vec<crate::extractors::images::PdfImageHandle<'_>>> {
        let handles = self.read_page_image_handles(page_index);
        // A read that was cancelled part way leaves images out. ~keep
        self.limits().check_interrupt()?;
        handles
    }

    fn read_page_image_handles(&self, page_index: usize) -> Result<Vec<crate::extractors::images::PdfImageHandle<'_>>> {
        let _warnings = self.warning_scope();
        let _page = crate::extractors::warnings::page_scope(page_index);
        use crate::content::Operator;
        use crate::content::parser::parse_content_stream_images_only_with_limit;
        use crate::extractors::images::image_handle_from_inline;

        self.require_authenticated()?;

        let page = self.get_page_shared(page_index)?;
        let page_dict = page.as_dict().ok_or_else(|| Error::ParseError {
            offset: 0,
            reason: "Page is not a dictionary".to_string(),
        })?;

        let content_data = self.get_page_content_shared(page_index)?;

        let resources = match page_dict.get("Resources") {
            Some(res) => {
                if let Some(ref_obj) = res.as_reference() {
                    Some(self.load_object_shared(ref_obj)?)
                } else {
                    Some(Arc::new(res.clone()))
                }
            }
            None => None,
        };

        let operators = match parse_content_stream_images_only_with_limit(&content_data, self.limits()) {
            Ok(ops) => ops,
            Err(_) => return Ok(Vec::new()),
        };

        // Resource-name colour-space map for this page scope (§8.6.6 / §8.9.7). ~keep
        let cs_map = std::sync::Arc::new(self.build_color_space_map(resources.as_deref()));

        let xobjects_loaded;
        let xobject_dict = match resources.as_deref().and_then(|res| res.as_dict()?.get("XObject")) {
            Some(xobj_entry) => {
                let resolved: &Object = match xobj_entry.as_reference() {
                    Some(ref_obj) => {
                        xobjects_loaded = self.load_object_shared(ref_obj)?;
                        &xobjects_loaded
                    }
                    None => xobj_entry,
                };
                resolved.as_dict()
            }
            None => None,
        };

        let mut handles = Vec::new();
        let mut ctm_stack = vec![crate::content::Matrix::identity()];
        let mut paint_order: usize = 0;
        let mut walk = ImageWalk::new(self.limits());

        for op in operators {
            if walk.stopped {
                break;
            }
            match op {
                Operator::SaveState => {
                    if let Some(current) = ctm_stack.last() {
                        ctm_stack.push(*current);
                    }
                }
                Operator::RestoreState => {
                    if ctm_stack.len() > 1 {
                        ctm_stack.pop();
                    }
                }
                Operator::Cm { a, b, c, d, e, f } => {
                    if let Some(current) = ctm_stack.last_mut() {
                        let m = crate::content::Matrix { a, b, c, d, e, f };
                        *current = m.multiply(current);
                    }
                }
                Operator::Do { name } => {
                    if let Some(xobj_dict_map) = xobject_dict {
                        let ctm = ctm_stack
                            .last()
                            .copied()
                            .unwrap_or_else(crate::content::Matrix::identity);
                        if let Ok(mut more) = self.collect_handles_from_do(
                            &name,
                            xobj_dict_map,
                            resources.as_deref(),
                            ctm,
                            &mut paint_order,
                            &mut walk,
                        ) {
                            handles.append(&mut more);
                        }
                    }
                }
                Operator::InlineImage { dict, data } => {
                    let ctm = ctm_stack
                        .last()
                        .copied()
                        .unwrap_or_else(crate::content::Matrix::identity);
                    if let Some(handle) = image_handle_from_inline(self, &dict, data, ctm, paint_order, &cs_map)
                        && walk.admit_image(self, handle.byte_size_compressed as usize)
                    {
                        handles.push(handle);
                        paint_order += 1;
                    }
                }
                _ => {}
            }
        }

        for handle in &mut handles {
            handle.page_index = Some(page_index);
        }
        Ok(handles)
    }

    /// Collect zero or more image handles for a `Do` operator.
    ///
    /// If the target is an Image XObject, returns a vec containing one handle
    /// (paint_order is advanced). If it is a Form XObject, recurses and returns
    /// all image handles found inside (including nested Forms), with correct
    /// paint_order and CTM composition for every handle.
    fn collect_handles_from_do<'s>(
        &'s self,
        name: &str,
        xobject_dict: &std::collections::HashMap<String, Object>,
        resources: Option<&Object>,
        ctm: crate::content::Matrix,
        paint_order: &mut usize,
        walk: &mut ImageWalk,
    ) -> Result<Vec<crate::extractors::images::PdfImageHandle<'s>>> {
        use crate::extractors::images::image_handle_from_xobject;

        let xobject_ref_obj = match xobject_dict.get(name) {
            Some(o) => o,
            None => return Ok(Vec::new()),
        };

        let xobject_ref_opt = xobject_ref_obj.as_reference();
        let xobject_loaded;
        let xobject: &Object = match xobject_ref_opt {
            Some(ref_obj) => {
                xobject_loaded = self.load_object_shared(ref_obj)?;
                &xobject_loaded
            }
            None => xobject_ref_obj,
        };
        let xobj_dict = match xobject.as_dict() {
            Some(d) => d,
            None => return Ok(Vec::new()),
        };

        let subtype = xobj_dict.get("Subtype").and_then(|s| s.as_name()).unwrap_or("");

        match subtype {
            "Image" => {
                if let Some(ref_obj) = xobject_ref_opt {
                    let cs_map = std::sync::Arc::new(self.build_color_space_map(resources));
                    match image_handle_from_xobject(self, ref_obj, xobj_dict, ctm, *paint_order, &cs_map) {
                        Some(h) if walk.admit_image(self, 0) => {
                            *paint_order += 1;
                            let mut handles = vec![h];
                            let masks = self.collect_referenced_mask_handles(xobj_dict, ctm, paint_order, &cs_map);
                            handles.extend(masks.into_iter().take_while(|_| walk.admit_image(self, 0)));
                            Ok(handles)
                        }
                        _ => Ok(Vec::new()),
                    }
                } else {
                    Ok(Vec::new())
                }
            }
            "Form" => {
                if let (Some(ref_obj), Some(parent_res)) = (xobject_ref_opt, resources) {
                    self.collect_image_handles_from_form_xobject(ref_obj, xobject, parent_res, ctm, paint_order, walk)
                } else {
                    Ok(Vec::new())
                }
            }
            _ => Ok(Vec::new()),
        }
    }

    fn collect_referenced_mask_handles<'s>(
        &'s self,
        image_dict: &std::collections::HashMap<String, Object>,
        ctm: crate::content::Matrix,
        paint_order: &mut usize,
        color_spaces: &std::collections::HashMap<String, Object>,
    ) -> Vec<crate::extractors::images::PdfImageHandle<'s>> {
        use crate::extractors::images::image_handle_from_xobject;

        let mut handles = Vec::new();
        for key in ["Mask", "SMask"] {
            let Some(mask_ref) = image_dict.get(key).and_then(Object::as_reference) else {
                continue;
            };
            let Ok(mask) = self.load_object(mask_ref) else {
                continue;
            };
            let Some(mask_dict) = mask.as_dict() else {
                continue;
            };
            if mask_dict.get("Subtype").and_then(Object::as_name) != Some("Image") {
                continue;
            }
            if let Some(mut handle) = image_handle_from_xobject(
                self,
                mask_ref,
                mask_dict,
                ctm,
                *paint_order,
                &std::sync::Arc::new(color_spaces.clone()),
            ) {
                handle.referenced_mask = true;
                handle.referenced_soft_mask = key == "SMask";
                handles.push(handle);
                *paint_order += 1;
            }
        }
        handles
    }

    /// Recursively collect image handles from a Form XObject.
    ///
    /// This is the handles-side equivalent of `extract_images_from_form_xobject`.
    /// It uses the same cycle detection and per-page budget ([`ImageWalk`]), the same
    /// Form Resources fallback rules, the same Form /Matrix handling, and reuses
    /// the document's xobject_stream_cache (50 MiB bound) for decompressed Form
    /// content.
    ///
    /// Unlike the materialised path, we do not cache "raw" handles — we compose
    /// the full CTM (`parent_ctm * form_matrix`) at entry and let every inner
    /// handle (and nested Form) naturally receive the final geometry. This is
    /// simpler for the two-phase API and produces correct `bbox`/`rotation_degrees`
    /// / `ctm` fields on the returned handles.
    fn collect_image_handles_from_form_xobject<'s>(
        &'s self,
        xobject_ref: crate::object::ObjectRef,
        xobject: &Object,
        parent_resources: &Object,
        parent_ctm: crate::content::Matrix,
        paint_order: &mut usize,
        walk: &mut ImageWalk,
    ) -> Result<Vec<crate::extractors::images::PdfImageHandle<'s>>> {
        if !walk.enter_form(self, xobject_ref) {
            return Ok(Vec::new());
        }
        walk.stack.push(xobject_ref);
        let handles =
            self.read_form_image_handles(xobject_ref, xobject, parent_resources, parent_ctm, paint_order, walk);
        walk.stack.pop();
        handles
    }

    fn read_form_image_handles<'s>(
        &'s self,
        xobject_ref: crate::object::ObjectRef,
        xobject: &Object,
        parent_resources: &Object,
        parent_ctm: crate::content::Matrix,
        paint_order: &mut usize,
        walk: &mut ImageWalk,
    ) -> Result<Vec<crate::extractors::images::PdfImageHandle<'s>>> {
        use crate::content::Operator;
        use crate::content::parser::parse_content_stream_images_only_with_limit;
        use crate::extractors::images::image_handle_from_inline;

        let xobj_dict = match xobject.as_dict() {
            Some(d) => d,
            None => return Ok(Vec::new()),
        };

        // Borrow the Form's resources instead of cloning them: a page that invokes a Form
        // under thousands of nested `Do` operators cloned the shared (165-entry) resource and
        // XObject dictionaries on every traversal, which is what made one document peak at
        // 13 GB in `page_image_handles`. ~keep
        let form_resources_loaded;
        let form_resources: &Object = if let Some(form_res) = xobj_dict.get("Resources") {
            if let Some(ref_obj) = form_res.as_reference() {
                form_resources_loaded = self.load_object_shared(ref_obj)?;
                &form_resources_loaded
            } else {
                form_res
            }
        } else {
            parent_resources
        };

        let form_xobject_loaded;
        let form_xobject_dict = match form_resources.as_dict().and_then(|res| res.get("XObject")) {
            Some(xobj_entry) => {
                let resolved: &Object = if let Some(ref_obj) = xobj_entry.as_reference() {
                    form_xobject_loaded = self.load_object_shared(ref_obj)?;
                    &form_xobject_loaded
                } else {
                    xobj_entry
                };
                resolved.as_dict()
            }
            None => None,
        };

        let form_matrix = if let Some(matrix_obj) = xobj_dict.get("Matrix") {
            self.parse_matrix_from_object(matrix_obj)
                .unwrap_or_else(crate::content::Matrix::identity)
        } else {
            crate::content::Matrix::identity()
        };

        let cached_stream = self.xobject_stream_cache.lock_or_recover().get(&xobject_ref).cloned();
        // Share the decoded stream instead of deep-copying it on every traversal: a page
        // that places a heavy Form under many nested `Do` operators would copy its whole
        // decoded content per invocation, which is what made one 165-page document peak at
        // 13 GB. The parser only reads the bytes. ~keep
        let stream_data = if let Some(cached) = cached_stream {
            cached
        } else {
            match self.decode_stream_with_encryption(xobject, xobject_ref) {
                Ok(data) => self.share_decoded_form_stream(xobject_ref, data),
                Err(error) => {
                    crate::diagnostics::diag_warn!(target: LOG_TARGET,
                        error_code = error.telemetry_code(),
                        error_offset = ?error.telemetry_offset(),
                        "failed to decode Form XObject stream; skipping"
                    );
                    return Ok(Vec::new());
                }
            }
        };

        if !walk.charge_form_bytes(self, stream_data.len()) {
            return Ok(Vec::new());
        }

        let operators = match parse_content_stream_images_only_with_limit(&stream_data, self.limits()) {
            Ok(ops) => ops,
            Err(_) => return Ok(Vec::new()),
        };

        // Critical CTM composition (ISO 32000-1 §8.10.1): the form /Matrix is applied
        // before the CTM in effect at `Do`. `a.multiply(b)` applies `a` first, so this is
        // `form_matrix.multiply(parent_ctm)`; the reverse scales the page translation
        // by the form matrix (GH#2103).
        // Start the form's internal graphics state with that composition.
        // Every image (and nested Form) discovered inside will then have its
        // handle's bbox/rotation/ctm computed with the *final* transform that
        // will be active when the image is painted on the page. ~keep
        let start_ctm = form_matrix.multiply(&parent_ctm);
        let mut ctm_stack = vec![start_ctm];
        let mut handles = Vec::new();
        let cs_map = std::sync::Arc::new(self.build_color_space_map(Some(form_resources)));

        for op in operators {
            if walk.stopped {
                break;
            }
            match op {
                Operator::SaveState => {
                    if let Some(current) = ctm_stack.last() {
                        ctm_stack.push(*current);
                    }
                }
                Operator::RestoreState => {
                    if ctm_stack.len() > 1 {
                        ctm_stack.pop();
                    }
                }
                Operator::Cm { a, b, c, d, e, f } => {
                    if let Some(current) = ctm_stack.last_mut() {
                        let m = crate::content::Matrix { a, b, c, d, e, f };
                        *current = m.multiply(current);
                    }
                }

                Operator::Do { name } => {
                    if let Some(xobj_d) = form_xobject_dict {
                        let current_ctm = ctm_stack
                            .last()
                            .copied()
                            .unwrap_or_else(crate::content::Matrix::identity);
                        if let Ok(mut more) = self.collect_handles_from_do(
                            &name,
                            xobj_d,
                            Some(form_resources),
                            current_ctm,
                            paint_order,
                            walk,
                        ) {
                            handles.append(&mut more);
                        }
                    }
                }

                Operator::InlineImage { dict, data } => {
                    let current_ctm = ctm_stack
                        .last()
                        .copied()
                        .unwrap_or_else(crate::content::Matrix::identity);
                    if let Some(h) = image_handle_from_inline(self, &dict, data, current_ctm, *paint_order, &cs_map)
                        && walk.admit_image(self, h.byte_size_compressed as usize)
                    {
                        handles.push(h);
                        *paint_order += 1;
                    }
                }

                _ => {}
            }
        }

        Ok(handles)
    }

    /// Share a freshly decoded Form XObject stream through `xobject_stream_cache`.
    ///
    /// The lookup, the budget check, the insert and the byte charge happen under the cache lock,
    /// so two threads that decode the same Form cannot both charge it, and concurrent inserts
    /// cannot overshoot the budget through a stale counter read. When another thread cached the
    /// Form first, its copy is returned and `data` is dropped. An admitted stream is shrunk to its
    /// length first, so the charge is the memory the cache holds.
    pub(crate) fn share_decoded_form_stream(
        &self,
        xobject_ref: ObjectRef,
        mut data: Vec<u8>,
    ) -> std::sync::Arc<Vec<u8>> {
        const MAX_STREAM_CACHE_BYTES: usize = 50 * 1024 * 1024;
        let mut streams = self.xobject_stream_cache.lock_or_recover();
        if let Some(cached) = streams.get(&xobject_ref) {
            return std::sync::Arc::clone(cached);
        }
        let used = self.xobject_stream_cache_bytes.load(Ordering::Relaxed);
        if used + data.len() > MAX_STREAM_CACHE_BYTES {
            return std::sync::Arc::new(data);
        }
        data.shrink_to_fit();
        let shared = std::sync::Arc::new(data);
        self.xobject_stream_cache_bytes
            .store(used + shared.len(), Ordering::Relaxed);
        streams.insert(xobject_ref, std::sync::Arc::clone(&shared));
        shared
    }

    /// Extract images with pre-decompression filtering.
    ///
    /// Applies dimension and pixel-count checks using XObject dictionary metadata
    /// BEFORE expensive stream decompression. This avoids decompressing oversized
    /// images (e.g., 36MP presentation slides) or tiny glyph fragments that will
    /// be discarded downstream.
    fn extract_images_filtered(
        &self,
        page_index: usize,
        filter: &ImageExtractFilter,
    ) -> Result<Vec<crate::extractors::PdfImage>> {
        let images = self.read_images_filtered(page_index, filter);
        // A read that was cancelled part way leaves images out. ~keep
        self.limits().check_interrupt()?;
        images
    }

    fn read_images_filtered(
        &self,
        page_index: usize,
        filter: &ImageExtractFilter,
    ) -> Result<Vec<crate::extractors::PdfImage>> {
        let _warnings = self.warning_scope();
        let _page = crate::extractors::warnings::page_scope(page_index);
        use crate::content::Operator;
        use crate::content::parser::parse_content_stream_images_only_with_limit;

        let page = self.get_page_shared(page_index)?;
        let page_dict = page.as_dict().ok_or_else(|| Error::ParseError {
            offset: 0,
            reason: "Page is not a dictionary".to_string(),
        })?;

        let content_data = self.get_page_content_shared(page_index)?;

        let resources = match page_dict.get("Resources") {
            Some(res) => {
                if let Some(ref_obj) = res.as_reference() {
                    Some(self.load_object_shared(ref_obj)?)
                } else {
                    Some(Arc::new(res.clone()))
                }
            }
            None => None,
        };

        // Parse content stream with image-only fast path (skips BT/ET text blocks) ~keep
        let operators = match parse_content_stream_images_only_with_limit(&content_data, self.limits()) {
            Ok(ops) => ops,
            Err(_) => {
                return Ok(Vec::new());
            }
        };

        let mut images = Vec::new();
        let mut ctm_stack = vec![crate::content::Matrix::identity()];
        let mut walk = ImageWalk::new(self.limits());

        // Pre-resolve XObject dictionary once (avoids re-resolving per Do operator) ~keep
        let xobjects_loaded;
        let xobject_dict = match resources.as_deref().and_then(|res| res.as_dict()?.get("XObject")) {
            Some(xobj_entry) => {
                let resolved: &Object = match xobj_entry.as_reference() {
                    Some(ref_obj) => {
                        xobjects_loaded = self.load_object_shared(ref_obj)?;
                        &xobjects_loaded
                    }
                    None => xobj_entry,
                };
                resolved.as_dict()
            }
            None => None,
        };

        for op in operators {
            if walk.stopped {
                break;
            }
            match op {
                Operator::SaveState => {
                    if let Some(current_ctm) = ctm_stack.last() {
                        ctm_stack.push(*current_ctm);
                    }
                }
                Operator::RestoreState => {
                    if ctm_stack.len() > 1 {
                        ctm_stack.pop();
                    }
                }
                Operator::Cm { a, b, c, d, e, f } => {
                    if let Some(current_ctm) = ctm_stack.last_mut() {
                        let matrix = crate::content::Matrix { a, b, c, d, e, f };
                        // PDF spec ISO 32000-1:2008 §8.3.4: cm concatenates as M_cm × CTM ~keep
                        *current_ctm = matrix.multiply(current_ctm);
                    }
                }

                Operator::Do { name } => {
                    if let Some(xobj_dict) = xobject_dict {
                        let current_ctm = ctm_stack
                            .last()
                            .copied()
                            .unwrap_or_else(crate::content::Matrix::identity);
                        if let Ok(mut xobj_images) = self.extract_images_from_xobject_do(
                            &name,
                            xobj_dict,
                            resources.as_deref(),
                            current_ctm,
                            &mut walk,
                            filter,
                        ) {
                            images.append(&mut xobj_images);
                        }
                    }
                }

                Operator::InlineImage { dict, data } => {
                    let current_ctm = ctm_stack
                        .last()
                        .copied()
                        .unwrap_or_else(crate::content::Matrix::identity);
                    if let Ok(image) = self.extract_image_from_inline(&dict, &data, current_ctm)
                        && walk.admit_image(self, held_image_bytes(&image))
                    {
                        images.push(image);
                    }
                }

                _ => {}
            }
        }

        Ok(images)
    }

    /// Extract images referenced by a Do operator in the content stream.
    ///
    /// Accepts a pre-resolved XObject dictionary to avoid redundant lookups
    /// when called repeatedly (e.g., 194 Do operators on a single page).
    fn extract_images_from_xobject_do(
        &self,
        name: &str,
        xobject_dict: &std::collections::HashMap<String, Object>,
        resources: Option<&Object>,
        ctm: crate::content::Matrix,
        walk: &mut ImageWalk,
        filter: &ImageExtractFilter,
    ) -> Result<Vec<crate::extractors::PdfImage>> {
        use crate::extractors::extract_image_from_xobject;

        let mut images = Vec::new();
        if walk.stopped {
            return Ok(images);
        }

        let xobject_ref_obj = match xobject_dict.get(name) {
            Some(obj) => obj,
            None => return Ok(images),
        };

        let xobject_ref_opt = xobject_ref_obj.as_reference();
        let xobject_loaded;
        let xobject: &Object = match xobject_ref_opt {
            Some(ref_obj) => {
                xobject_loaded = self.load_object_shared(ref_obj)?;
                &xobject_loaded
            }
            None => xobject_ref_obj,
        };
        let xobject_dict = xobject.as_dict().ok_or_else(|| Error::ParseError {
            offset: 0,
            reason: "XObject is not a dictionary".to_string(),
        })?;

        let subtype = xobject_dict.get("Subtype").and_then(|s| s.as_name()).unwrap_or("");

        match subtype {
            "Image" => {
                // Pre-decompression filtering using dictionary metadata.
                // These checks use Width/Height/ColorSpace from the XObject dictionary
                // which are available WITHOUT decompressing the image stream data.
                // /Width and /Height may themselves be indirect references
                // (ISO 32000-1 §7.3.10); resolve them the same way
                // `extract_image_from_xobject` does, so an indirect width
                // doesn't fall through to the `unwrap_or(0)` default and get
                // silently filtered out by the `min_width`/`min_height` gate
                // below. ~keep
                let resolve_int = |o: &Object| -> Option<i64> {
                    match o.as_reference() {
                        Some(r) => self.load_object(r).ok().and_then(|v| v.as_integer()),
                        None => o.as_integer(),
                    }
                };
                let w = xobject_dict.get("Width").and_then(resolve_int).unwrap_or(0);
                let h = xobject_dict.get("Height").and_then(resolve_int).unwrap_or(0);
                if w < filter.min_width || h < filter.min_height {
                    return Ok(images);
                }
                if (w as u64) * (h as u64) > filter.max_pixels {
                    return Ok(images);
                }
                // Skip small Indexed colorspace images (Type3 font glyph fragments) ~keep
                if filter.skip_indexed_small > 0
                    && (w < filter.skip_indexed_small || h < filter.skip_indexed_small)
                    && let Some(cs_obj) = xobject_dict.get("ColorSpace")
                {
                    let is_indexed = match cs_obj {
                        Object::Name(n) => n == "Indexed",
                        Object::Array(arr) if !arr.is_empty() => arr[0].as_name() == Some("Indexed"),
                        _ => false,
                    };
                    if is_indexed {
                        return Ok(images);
                    }
                }

                // Only clone+modify when ColorSpace needs resolving from indirect ref ~keep
                let needs_cs_resolve = matches!(
                    &xobject,
                    Object::Stream { dict, .. } if matches!(dict.get("ColorSpace"), Some(Object::Reference(_)))
                );

                let resolved_xobject;
                let xobject_for_extract = if needs_cs_resolve {
                    if let Object::Stream { dict, data } = &xobject {
                        let mut new_dict = dict.clone();
                        if let Some(Object::Reference(cs_ref)) = dict.get("ColorSpace")
                            && let Ok(resolved_cs) = self.load_object(*cs_ref)
                        {
                            new_dict.insert("ColorSpace".to_string(), resolved_cs);
                        }
                        resolved_xobject = Object::Stream {
                            dict: new_dict,
                            data: data.clone(),
                        };
                        &resolved_xobject
                    } else {
                        xobject
                    }
                } else {
                    xobject
                };

                if let Ok(mut image) =
                    extract_image_from_xobject(Some(self), xobject_for_extract, xobject_ref_opt, None)
                {
                    // In PDF, images are mapped from unit square (0,0 to 1,1) to the CTM. ~keep
                    let unit_rect = crate::geometry::Rect::new(0.0, 0.0, 1.0, 1.0);
                    let bbox = self.transform_bbox_with_ctm(&unit_rect, ctm);
                    image.set_bbox(bbox);

                    image.set_matrix([ctm.a, ctm.b, ctm.c, ctm.d, ctm.e, ctm.f]);
                    image.set_rotation_degrees(Self::matrix_to_rotation(ctm));

                    if walk.admit_image(self, held_image_bytes(&image)) {
                        images.push(image);
                    }
                }
            }
            "Form" => {
                if let (Some(ref_obj), Some(parent_res)) = (xobject_ref_opt, resources)
                    && let Ok(mut form_images) =
                        self.extract_images_from_form_xobject(ref_obj, xobject, parent_res, ctm, walk, filter)
                {
                    images.append(&mut form_images);
                }
            }
            _ => {}
        }

        Ok(images)
    }

    /// Recursively extract images from a Form XObject.
    ///
    /// Uses a document-level cache: images are extracted using only the Form's
    /// own Matrix, then cached when the result does not depend on the caller. On subsequent
    /// references, cached images are cloned and placed with the caller's CTM.
    fn extract_images_from_form_xobject(
        &self,
        xobject_ref: ObjectRef,
        xobject: &Object,
        parent_resources: &Object,
        parent_ctm: crate::content::Matrix,
        walk: &mut ImageWalk,
        filter: &ImageExtractFilter,
    ) -> Result<Vec<crate::extractors::PdfImage>> {
        if !walk.enter_form(self, xobject_ref) {
            return Ok(Vec::new());
        }

        // Check image result cache — images stored with Form's own Matrix only.
        // Scope the borrow to ensure it's dropped before potential recursion. ~keep
        {
            if let Some(cached_images) = self.form_xobject_images_cache.lock_or_recover().get(&xobject_ref) {
                let images = cached_images
                    .iter()
                    .take_while(|img| walk.admit_image(self, held_image_bytes(img)))
                    .map(|img| {
                        let mut cloned = img.clone();
                        self.place_form_image(&mut cloned, parent_ctm);
                        cloned
                    })
                    .collect();
                return Ok(images);
            }
        }

        walk.stack.push(xobject_ref);
        let images = self.read_form_images(xobject_ref, xobject, parent_resources, parent_ctm, walk, filter);
        walk.stack.pop();
        images
    }

    fn read_form_images(
        &self,
        xobject_ref: ObjectRef,
        xobject: &Object,
        parent_resources: &Object,
        parent_ctm: crate::content::Matrix,
        walk: &mut ImageWalk,
        filter: &ImageExtractFilter,
    ) -> Result<Vec<crate::extractors::PdfImage>> {
        use crate::content::Operator;
        use crate::content::parser::parse_content_stream_images_only_with_limit;

        let xobj_dict = xobject.as_dict().ok_or_else(|| Error::ParseError {
            offset: 0,
            reason: "Form XObject is not a dictionary".to_string(),
        })?;

        // Borrow the Form's resources instead of cloning them: a page that invokes a Form
        // under thousands of nested `Do` operators cloned the shared (165-entry) resource and
        // XObject dictionaries on every traversal, which is what made one document peak at
        // 13 GB in `page_image_handles`. ~keep
        let form_resources_loaded;
        let form_resources: &Object = if let Some(form_res) = xobj_dict.get("Resources") {
            if let Some(ref_obj) = form_res.as_reference() {
                form_resources_loaded = self.load_object_shared(ref_obj)?;
                &form_resources_loaded
            } else {
                form_res
            }
        } else {
            parent_resources
        };

        let form_xobject_loaded;
        let form_xobject_dict = match form_resources.as_dict().and_then(|res| res.get("XObject")) {
            Some(xobj_entry) => {
                let resolved: &Object = if let Some(ref_obj) = xobj_entry.as_reference() {
                    form_xobject_loaded = self.load_object_shared(ref_obj)?;
                    &form_xobject_loaded
                } else {
                    xobj_entry
                };
                resolved.as_dict()
            }
            None => None,
        };

        let form_matrix = if let Some(matrix_obj) = xobj_dict.get("Matrix") {
            self.parse_matrix_from_object(matrix_obj)
                .unwrap_or_else(crate::content::Matrix::identity)
        } else {
            crate::content::Matrix::identity()
        };

        let cached_stream = self.xobject_stream_cache.lock_or_recover().get(&xobject_ref).cloned();
        // Share the decoded stream instead of deep-copying it on every traversal: a page
        // that places a heavy Form under many nested `Do` operators would copy its whole
        // decoded content per invocation, which is what made one 165-page document peak at
        // 13 GB. The parser only reads the bytes. ~keep
        let stream_data = if let Some(cached) = cached_stream {
            cached
        } else {
            match self.decode_stream_with_encryption(xobject, xobject_ref) {
                Ok(data) => self.share_decoded_form_stream(xobject_ref, data),
                Err(error) => {
                    crate::diagnostics::diag_warn!(target: LOG_TARGET,
                        error_code = error.telemetry_code(),
                        error_offset = ?error.telemetry_offset(),
                        "failed to decode Form XObject stream; skipping"
                    );
                    return Ok(Vec::new());
                }
            }
        };

        if !walk.charge_form_bytes(self, stream_data.len()) {
            return Ok(Vec::new());
        }

        // Parse operators using fast image-only path (skips text operators) ~keep
        let operators = match parse_content_stream_images_only_with_limit(&stream_data, self.limits()) {
            Ok(ops) => ops,
            Err(_) => return Ok(Vec::new()),
        };

        // Extract using only the Form's own Matrix (no parent_ctm yet).
        // This allows caching the results and applying different parent CTMs later. ~keep
        let mut raw_images = Vec::new();
        let mut ctm_stack = vec![form_matrix];
        let refused_before = walk.refused;

        for op in operators {
            if walk.stopped {
                break;
            }
            match op {
                Operator::SaveState => {
                    if let Some(current_ctm) = ctm_stack.last() {
                        ctm_stack.push(*current_ctm);
                    }
                }
                Operator::RestoreState => {
                    if ctm_stack.len() > 1 {
                        ctm_stack.pop();
                    }
                }
                Operator::Cm { a, b, c, d, e, f } => {
                    if let Some(current_ctm) = ctm_stack.last_mut() {
                        let matrix = crate::content::Matrix { a, b, c, d, e, f };
                        // PDF spec ISO 32000-1:2008 §8.3.4: cm concatenates as M_cm × CTM ~keep
                        *current_ctm = matrix.multiply(current_ctm);
                    }
                }

                Operator::Do { name } => {
                    if let Some(xobj_d) = form_xobject_dict {
                        let current_ctm = ctm_stack
                            .last()
                            .copied()
                            .unwrap_or_else(crate::content::Matrix::identity);
                        // For nested Do operators, pass identity as parent_ctm since
                        // we're building raw (un-transformed) images for caching ~keep
                        if let Ok(mut xobj_images) = self.extract_images_from_xobject_do(
                            &name,
                            xobj_d,
                            Some(form_resources),
                            current_ctm,
                            walk,
                            filter,
                        ) {
                            raw_images.append(&mut xobj_images);
                        }
                    }
                }

                Operator::InlineImage { dict, data } => {
                    let current_ctm = ctm_stack
                        .last()
                        .copied()
                        .unwrap_or_else(crate::content::Matrix::identity);
                    if let Ok(image) = self.extract_image_from_inline(&dict, &data, current_ctm)
                        && walk.admit_image(self, held_image_bytes(&image))
                    {
                        raw_images.push(image);
                    }
                }

                _ => {}
            }
        }

        // Cache the raw images (with Form's own Matrix applied, but no parent CTM). A Form without
        // /Resources names its images through its caller, and a walk that left something out must
        // not be replayed as complete. ~keep
        if xobj_dict.contains_key("Resources")
            && walk.refused == refused_before
            && self.limits().check_interrupt().is_ok()
        {
            self.form_xobject_images_cache
                .lock_or_recover()
                .insert(xobject_ref, raw_images.clone());
        }

        let images = raw_images
            .into_iter()
            .map(|mut img| {
                self.place_form_image(&mut img, parent_ctm);
                img
            })
            .collect();

        Ok(images)
    }

    /// Move an image placed within a Form to where `parent_ctm` paints that Form. Its matrix,
    /// rotation and bbox all come from the composed transform.
    fn place_form_image(&self, image: &mut crate::extractors::PdfImage, parent_ctm: crate::content::Matrix) {
        let [a, b, c, d, e, f] = image.matrix();
        let ctm = crate::content::Matrix { a, b, c, d, e, f }.multiply(&parent_ctm);
        let unit_rect = crate::geometry::Rect::new(0.0, 0.0, 1.0, 1.0);
        image.set_bbox(self.transform_bbox_with_ctm(&unit_rect, ctm));
        image.set_matrix([ctm.a, ctm.b, ctm.c, ctm.d, ctm.e, ctm.f]);
        image.set_rotation_degrees(Self::matrix_to_rotation(ctm));
    }

    /// Extract an inline image from the content stream.
    fn extract_image_from_inline(
        &self,
        dict: &std::collections::HashMap<String, Object>,
        data: &[u8],
        ctm: crate::content::Matrix,
    ) -> Result<crate::extractors::PdfImage> {
        use crate::extractors::expand_inline_image_dict;

        let expanded_dict = expand_inline_image_dict(dict.clone());

        let stream_obj = Object::Stream {
            dict: expanded_dict,
            data: bytes::Bytes::copy_from_slice(data),
        };

        let mut image = crate::extractors::extract_image_from_xobject(Some(self), &stream_obj, None, None)?;

        // In PDF, images are mapped from unit square (0,0 to 1,1) to the CTM. ~keep
        let unit_rect = crate::geometry::Rect::new(0.0, 0.0, 1.0, 1.0);
        let bbox = self.transform_bbox_with_ctm(&unit_rect, ctm);
        image.set_bbox(bbox);

        image.set_matrix([ctm.a, ctm.b, ctm.c, ctm.d, ctm.e, ctm.f]);
        image.set_rotation_degrees(Self::matrix_to_rotation(ctm));

        Ok(image)
    }

    /// Helper to derive rotation angle from transformation matrix.
    fn matrix_to_rotation(m: crate::content::Matrix) -> i32 {
        let angle_rad = m.b.atan2(m.a);
        let angle_deg = (angle_rad.to_degrees().round() as i32) % 360;
        if angle_deg < 0 { angle_deg + 360 } else { angle_deg }
    }

    /// Transform a bounding box using CTM.
    ///
    /// Transforms all four corners and computes the axis-aligned bounding box,
    /// which correctly handles rotation, shear, and negative scaling.
    pub(super) fn transform_bbox_with_ctm(
        &self,
        rect: &crate::geometry::Rect,
        ctm: crate::content::Matrix,
    ) -> crate::geometry::Rect {
        let x0 = rect.x;
        let y0 = rect.y;
        let x1 = rect.x + rect.width;
        let y1 = rect.y + rect.height;

        let tx0 = ctm.a * x0 + ctm.c * y0 + ctm.e;
        let ty0 = ctm.b * x0 + ctm.d * y0 + ctm.f;

        let tx1 = ctm.a * x1 + ctm.c * y0 + ctm.e;
        let ty1 = ctm.b * x1 + ctm.d * y0 + ctm.f;

        let tx2 = ctm.a * x0 + ctm.c * y1 + ctm.e;
        let ty2 = ctm.b * x0 + ctm.d * y1 + ctm.f;

        let tx3 = ctm.a * x1 + ctm.c * y1 + ctm.e;
        let ty3 = ctm.b * x1 + ctm.d * y1 + ctm.f;

        let min_x = tx0.min(tx1).min(tx2).min(tx3);
        let max_x = tx0.max(tx1).max(tx2).max(tx3);
        let min_y = ty0.min(ty1).min(ty2).min(ty3);
        let max_y = ty0.max(ty1).max(ty2).max(ty3);

        crate::geometry::Rect {
            x: min_x,
            y: min_y,
            width: max_x - min_x,
            height: max_y - min_y,
        }
    }

    /// Parse a Matrix object from PDF.
    pub(super) fn parse_matrix_from_object(&self, obj: &Object) -> Option<crate::content::Matrix> {
        if let Some(array) = obj.as_array()
            && array.len() >= 6
        {
            let mut values = [0.0f32; 6];
            for (i, val) in array.iter().take(6).enumerate() {
                let num = if let Some(f) = val.as_real() {
                    f as f32
                } else {
                    let i_val = val.as_integer()?;
                    i_val as f32
                };
                values[i] = num;
            }

            return Some(crate::content::Matrix {
                a: values[0],
                b: values[1],
                c: values[2],
                d: values[3],
                e: values[4],
                f: values[5],
            });
        }
        None
    }

    /// Extract images from a page and save them to files.
    ///
    /// Each image is saved as a separate file in `output_dir` with the given
    /// `prefix` and an incrementing index starting from `start_index`.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn extract_images_to_files(
        &self,
        page_index: usize,
        output_dir: impl AsRef<Path>,
        prefix: Option<&str>,
        start_index: Option<usize>,
    ) -> Result<Vec<ExtractedImageRef>> {
        use std::fs;

        let images = self.extract_images(page_index)?;

        let output_dir = output_dir.as_ref();
        if !output_dir.exists() {
            fs::create_dir_all(output_dir).map_err(Error::Io)?;
        }

        let prefix = prefix.unwrap_or("img");
        let mut index = start_index.unwrap_or(1);
        let mut result = Vec::new();

        for image in images {
            let (format, extension) = match image.data() {
                crate::extractors::ImageData::Jpeg(_) => (ImageFormat::Jpeg, "jpg"),
                _ => (ImageFormat::Png, "png"),
            };

            let filename = format!("{}_{:03}.{}", prefix, index, extension);
            let filepath = output_dir.join(&filename);

            match format {
                ImageFormat::Jpeg => image.save_as_jpeg(&filepath)?,
                ImageFormat::Png => image.save_as_png(&filepath)?,
            }

            result.push(ExtractedImageRef {
                filename,
                format,
                width: image.width(),
                height: image.height(),
                bbox: image.bbox().cloned(),
                rotation: image.rotation_degrees(),
                matrix: image.matrix(),
            });

            index += 1;
        }

        Ok(result)
    }

    /// Public wrapper for `get_page` (normally private).
    /// Exposed for profiling examples that need to time page tree lookup separately.
    pub fn get_page_for_debug(&self, page_index: usize) -> Result<Object> {
        self.get_page(page_index)
    }

    /// Public wrapper for `may_contain_text` (normally pub(crate)).
    /// Returns true if the content stream might contain text operators (BT or Do).
    pub fn may_contain_text_public(data: &[u8]) -> bool {
        Self::may_contain_text(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal one-page PDF whose content stream paints two inline images.
    fn pdf_with_two_inline_images() -> Vec<u8> {
        let content = b"q 10 0 0 10 0 0 cm BI /W 1 /H 1 /BPC 8 /CS /G ID \x00 EI Q\n\
                        q 10 0 0 10 20 0 cm BI /W 1 /H 1 /BPC 8 /CS /G ID \x00 EI Q\n";
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = vec![0usize];

        offsets.push(pdf.len());
        pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        offsets.push(pdf.len());
        pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
        offsets.push(pdf.len());
        pdf.extend_from_slice(
            b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R >>\nendobj\n",
        );
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("4 0 obj\n<< /Length {} >>\nstream\n", content.len()).as_bytes());
        pdf.extend_from_slice(content);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");

        let xref_pos = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
        pdf.extend_from_slice(b"0000000000 65535 f\r\n");
        for &offset in &offsets[1..] {
            pdf.extend_from_slice(format!("{offset:010} 00000 n\r\n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
                offsets.len()
            )
            .as_bytes(),
        );
        pdf
    }

    /// Every handle of a page shares one color-space resource map. Cloning it per handle made a
    /// page with 20k inline images retain hundreds of kilobytes each (issue #3310).
    #[test]
    fn handles_of_a_page_share_the_color_space_resources() {
        let document = PdfDocument::from_bytes(pdf_with_two_inline_images()).expect("open");
        let handles = document.page_image_handles(0).expect("handles");
        assert_eq!(handles.len(), 2, "both inline images must be enumerated");
        assert!(
            std::sync::Arc::ptr_eq(&handles[0].color_space_resources, &handles[1].color_space_resources),
            "each handle must share the page's color-space map instead of cloning it"
        );
    }

    /// Threads that decode the same Form at once share one cached copy and charge it once, and a
    /// stream past the budget is returned uncached without a charge.
    #[test]
    fn decoded_form_streams_are_charged_once_and_within_the_budget() {
        let document = PdfDocument::from_bytes(pdf_with_two_inline_images()).expect("open");
        let form = ObjectRef::new(90, 0);
        let shared: Vec<_> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| document.share_decoded_form_stream(form, b"q Q".to_vec())))
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().expect("worker"))
                .collect()
        });
        assert!(shared.iter().all(|stream| std::sync::Arc::ptr_eq(stream, &shared[0])));
        assert_eq!(document.xobject_stream_cache_bytes.load(Ordering::Relaxed), 3);

        let oversized = ObjectRef::new(91, 0);
        let stream = document.share_decoded_form_stream(oversized, vec![0; 50 * 1024 * 1024]);
        assert_eq!(stream.len(), 50 * 1024 * 1024);
        assert!(!document.xobject_stream_cache.lock_or_recover().contains_key(&oversized));
        assert_eq!(document.xobject_stream_cache_bytes.load(Ordering::Relaxed), 3);
    }

    /// One-page PDF painting a `width` x `height` DCT image XObject (object 5) over its whole
    /// 200 x 100 media box. The payload is filler: enumerating handles must never decode it.
    fn pdf_with_one_image_xobject(width: u32, height: u32, payload_len: usize) -> Vec<u8> {
        let content = b"q 200 0 0 100 0 0 cm /Im0 Do Q\n";
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = vec![0usize];

        offsets.push(pdf.len());
        pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        offsets.push(pdf.len());
        pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
        offsets.push(pdf.len());
        pdf.extend_from_slice(
            b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] \
              /Resources << /XObject << /Im0 5 0 R >> >> /Contents 4 0 R >>\nendobj\n",
        );
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("4 0 obj\n<< /Length {} >>\nstream\n", content.len()).as_bytes());
        pdf.extend_from_slice(content);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");
        offsets.push(pdf.len());
        pdf.extend_from_slice(
            format!(
                "5 0 obj\n<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /BitsPerComponent 8 \
                 /ColorSpace /DeviceRGB /Filter /DCTDecode /Length {payload_len} >>\nstream\n"
            )
            .as_bytes(),
        );
        pdf.resize(pdf.len() + payload_len, 0xAB);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");

        let xref_pos = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
        pdf.extend_from_slice(b"0000000000 65535 f\r\n");
        for &offset in &offsets[1..] {
            pdf.extend_from_slice(format!("{offset:010} 00000 n\r\n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
                offsets.len()
            )
            .as_bytes(),
        );
        pdf
    }

    /// Scan detection measures a page's raster geometry from its image handles. That reads the
    /// image dictionary only: the payload the object cache keeps is a slice of the document bytes,
    /// not a copy, and no stream is decoded.
    #[test]
    fn image_handles_keep_the_image_payload_in_the_source_bytes() {
        const PAYLOAD_LEN: usize = 1 << 20;
        let document = PdfDocument::from_bytes(pdf_with_one_image_xobject(4000, 2000, PAYLOAD_LEN)).expect("open");

        let handles = document.page_image_handles(0).expect("handles");
        assert_eq!(handles.len(), 1, "the image XObject must be enumerated");
        assert_eq!((handles[0].width, handles[0].height), (4000, 2000));
        assert_eq!(handles[0].byte_size_compressed, PAYLOAD_LEN as u64);
        assert!((handles[0].bbox.width - 200.0).abs() < 1e-3 && (handles[0].bbox.height - 100.0).abs() < 1e-3);

        let image = document
            .object_cache
            .lock_or_recover()
            .get_shared(&ObjectRef::new(5, 0))
            .expect("the image XObject must be cached as parsed");
        let Object::Stream { data, .. } = image.as_ref() else {
            panic!("the image XObject must load as a stream");
        };
        assert_eq!(data.len(), PAYLOAD_LEN);
        let source = document.source_bytes.as_ptr_range();
        let payload = data.as_ptr_range();
        assert!(
            source.start <= payload.start && payload.end <= source.end,
            "the cached payload must be a slice of the document bytes, not a copy"
        );
        assert!(
            document.xobject_stream_cache.lock_or_recover().is_empty(),
            "enumerating image handles must not decode any stream"
        );
        assert_eq!(document.xobject_stream_cache_bytes.load(Ordering::Relaxed), 0);
    }
}

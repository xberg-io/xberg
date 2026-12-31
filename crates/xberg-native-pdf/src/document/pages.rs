//! Page tree traversal, counting, and per-page geometry.
//!
//! Split out of the parent's single 18,544-line `impl PdfDocument`, which made
//! `document.rs` 1.2 MiB and tripped the 500 KiB file-safety limit. A child module's
//! `impl` is the same inherent impl and sees the parent's private items unchanged. ~keep

use super::*;

/// A `/Kids` array, shared with the object cache when it is indirect so no walk copies it.
pub(super) enum PageKids<'a> {
    Direct(&'a [Object]),
    Indirect(std::sync::Arc<Object>),
}

impl std::ops::Deref for PageKids<'_> {
    type Target = [Object];

    fn deref(&self) -> &[Object] {
        match self {
            Self::Direct(kids) => kids,
            Self::Indirect(object) => object.as_array().map_or(&[], Vec::as_slice),
        }
    }
}

impl PdfDocument {
    fn inheritable_value_is_resolvable(&self, value: &Object) -> bool {
        let Some(reference) = value.as_reference() else {
            return true;
        };
        // ~keep Free xref slots load as Null rather than Err; neither can supply an inherited value.
        matches!(self.load_object_shared(reference), Ok(resolved) if !matches!(*resolved, Object::Null | Object::Reference(_)))
    }

    /// Restrict subsequent page reads to a prefix. Returns the original count when truncated.
    /// Call once on a freshly opened, authenticated document, before starting page work.
    pub fn limit_pages(&mut self, limit: usize) -> Result<Option<usize>> {
        let count = self.page_count()?;
        if limit < count {
            self.page_limit = Some(limit);
            self.page_annotations_cache.lock_or_recover().clear();
            return Ok(Some(count));
        }
        Ok(None)
    }

    /// Get the number of visible pages in the document.
    ///
    /// This function:
    /// 1. Loads the catalog (root object)
    /// 2. Follows the /Pages reference to the page tree root
    /// 3. Extracts the /Count value from the page tree
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - The catalog cannot be loaded
    /// - The /Pages entry is missing or invalid
    /// - The page tree root does not contain a /Count entry
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use xberg_native_pdf::document::PdfDocument;
    /// # let mut doc = PdfDocument::open("sample.pdf")?;
    /// let count = doc.page_count()?;
    /// println!("Document has {} pages", count);
    /// # Ok::<(), xberg_native_pdf::error::Error>(())
    /// ```
    pub fn page_count(&self) -> Result<usize> {
        if let Some(count) = self.page_limit {
            return Ok(count);
        }
        if let Some(count) = *self.page_count_cache.lock_or_recover() {
            return Ok(count);
        }
        let generation = self.page_cache_generation();
        let count = self.count_visible_pages()?;
        self.cache_page_count(count, generation);
        Ok(count)
    }

    /// Caches the page count unless `authenticate` cleared the caches since `generation`.
    pub(super) fn cache_page_count(&self, count: usize, generation: u64) {
        let mut cached = self.page_count_cache.lock_or_recover();
        if self.page_cache_generation() == generation {
            *cached = Some(count);
        }
    }

    fn count_visible_pages(&self) -> Result<usize> {
        let primary: Result<usize> = match self.get_page_count_standard() {
            Ok(count) if let Some(pages) = self.page_count_disagreeing_with(count) => {
                crate::diagnostics::diag_warn!(target: LOG_TARGET,
                    "Page tree /Count {} disagrees with the pages the tree holds; counted {} pages", count, pages
                );
                Ok(pages)
            }
            Ok(count) => {
                tracing::debug!(target: LOG_TARGET, "Page count from /Count: {}", count);
                Ok(count)
            }
            Err(Error::EncryptedPdf) => return Err(Error::EncryptedPdf),
            Err(e) => {
                // For encrypted PDFs any failure to read the page tree means we
                // cannot access the content, so surface it immediately. ~keep
                if self.is_encrypted() {
                    trace_recoverable_pdf_error("count_encrypted_pages", &e);
                    return Err(Error::EncryptedPdf);
                }
                trace_recoverable_pdf_error("count_pages_from_tree", &e);
                match self.get_page_count_by_scanning() {
                    Ok(count) => {
                        crate::diagnostics::diag_warn!(target: LOG_TARGET, "Page count from scanning: {}", count);
                        Ok(count)
                    }
                    Err(scan_err) => {
                        crate::diagnostics::diag_error!(target: LOG_TARGET,
                            operation = "count_pages",
                            primary_error_code = e.telemetry_code(),
                            primary_error_offset = ?e.telemetry_offset(),
                            fallback_error_code = scan_err.telemetry_code(),
                            fallback_error_offset = ?scan_err.telemetry_offset(),
                            "all PDF page count strategies failed"
                        );
                        Err(e)
                    }
                }
            }
        };

        // Enumerator rescue. A count of 0 from the /Count-based readers on a
        // non-encrypted document is almost always a page tree they could not
        // resolve - `/Pages` packed inside an object stream, or a deeply nested
        // `/Pages` -> `/Pages` -> `/Page` tree - not a genuinely empty document.
        // The /Count readers and `all_page_refs` (which walks `/Pages` -> `/Kids`
        // via `collect_page_refs`) both MISS such a tree; `get_page` still reaches
        // every page through its own per-page traversal / `collect_all_pages` bulk
        // walk, so count by agreeing with what it can actually reach. Gated on a
        // primary result of 0, so every document the standard reader counts
        // normally is unchanged. ~keep
        if matches!(primary, Ok(0)) && !self.is_encrypted() {
            // The /Count readers - and `all_page_refs`, which walks
            // `/Pages` -> `/Kids` via `collect_page_refs` - miss a page tree
            // packed inside an object stream. `get_page` still resolves every
            // such page through its own per-page traversal / `collect_all_pages`
            // bulk walk, so count by probing it: the definitive agreement with
            // the pages the rest of the API can actually reach. `get_page` never
            // calls back into `page_count` (no recursion) and caches each page
            // (repeat probes are cheap). For an ObjStm-packed tree each `get_page`
            // can fall back to a full object scan, so counting this way is
            // O(n * objects) - bounded by the sanity cap, and only ever on an
            // already-broken document. Only runs when the primary count is 0, so
            // normally-counted documents are byte-identical. ~keep
            let mut n = 0usize;
            while n < 1_000_000 && self.get_page_shared(n).is_ok() {
                n += 1;
            }
            if n > 0 {
                crate::diagnostics::diag_warn!(target: LOG_TARGET, "Page /Count was 0; enumerated {} pages via get_page", n);
                return Ok(n);
            }
        }
        primary
    }

    /// Get the MediaBox of a page.
    ///
    /// MediaBox defines the physical boundaries of the page in user space units.
    pub fn get_page_media_box(&self, page_index: usize) -> Result<(f32, f32, f32, f32)> {
        let page = self.get_page_shared(page_index)?;
        let page_dict = page
            .as_dict()
            .ok_or_else(|| Error::InvalidPdf("Page is not a dictionary".to_string()))?;

        // Resolve indirect reference if present — PDF spec §7.3.10 permits any value
        // to be an indirect reference, e.g. `/MediaBox 174 0 R` where 174 0 R is `[0 0 612 792]`.
        // ~keep
        let media_box_obj_raw = page_dict
            .get("MediaBox")
            .ok_or_else(|| Error::InvalidPdf("MediaBox not found or not an array".to_string()))?;
        let media_box_obj = self.resolve_obj_ref(media_box_obj_raw);
        let media_box = media_box_obj
            .as_array()
            .ok_or_else(|| Error::InvalidPdf("MediaBox not found or not an array".to_string()))?;

        if media_box.len() < 4 {
            return Err(Error::InvalidPdf("MediaBox must have at least 4 elements".to_string()));
        }

        fn to_f32(obj: &Object) -> f32 {
            match obj {
                Object::Integer(v) => *v as f32,
                Object::Real(v) => *v as f32,
                _ => 0.0,
            }
        }

        // §7.3.10: *any* element of the rectangle array may itself be an
        // indirect reference (pdf.js issue7872 stores `/MediaBox
        // [4 0 R 5 0 R 6 0 R 7 0 R]`). Resolve each element before
        // coercing — otherwise an unresolved Reference reads as 0.0 and
        // the page collapses to a zero-area box that clips all content. ~keep
        let (x0, y0, x1, y1) = (
            to_f32(&self.resolve_obj_ref(&media_box[0])),
            to_f32(&self.resolve_obj_ref(&media_box[1])),
            to_f32(&self.resolve_obj_ref(&media_box[2])),
            to_f32(&self.resolve_obj_ref(&media_box[3])),
        );

        // §7.9.5: any two diagonally opposite corners are valid. Callers compute
        // `urx - llx`, so a `[612 792 0 0]` box must not leak negative extents. ~keep
        Ok((x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)))
    }

    /// The region of a page a reader can see: its CropBox reduced to the
    /// MediaBox, as normalised corners `(llx, lly, urx, ury)`.
    ///
    /// A CropBox that is missing, malformed, degenerate or disjoint from the
    /// MediaBox falls back to the MediaBox so it never blanks a page.
    pub fn get_page_visible_box(&self, page_index: usize) -> Result<(f32, f32, f32, f32)> {
        let (mx0, my0, mx1, my1) = self.get_page_media_box(page_index)?;
        let page = self.get_page_shared(page_index)?;
        let Some(crop) = page
            .as_dict()
            .and_then(|d| d.get("CropBox"))
            .map(|o| self.resolve_obj_ref(o))
            .as_ref()
            .and_then(|o| o.as_array().map(|a| a.to_owned()))
            .filter(|a| a.len() >= 4)
        else {
            return Ok((mx0, my0, mx1, my1));
        };
        let coord = |o: &Object| match self.resolve_obj_ref(o) {
            Object::Integer(v) => Some(v as f32),
            Object::Real(v) => Some(v as f32),
            _ => None,
        };
        let (Some(a), Some(b), Some(c), Some(d)) = (coord(&crop[0]), coord(&crop[1]), coord(&crop[2]), coord(&crop[3]))
        else {
            return Ok((mx0, my0, mx1, my1));
        };
        let (cx0, cy0, cx1, cy1) = (a.min(c), b.min(d), a.max(c), b.max(d));
        let (x0, y0, x1, y1) = (cx0.max(mx0), cy0.max(my0), cx1.min(mx1), cy1.min(my1));
        if x1 <= x0 || y1 <= y0 {
            return Ok((mx0, my0, mx1, my1));
        }
        Ok((x0, y0, x1, y1))
    }

    /// Page `/UserUnit` (ISO 32000-1 §14.11.2): the size of a default user space unit in
    /// 1/72 inch. `1.0` when absent; a non-numeric or non-positive value is an error. The key
    /// is page-only, not inherited.
    pub fn get_page_user_unit(&self, page_index: usize) -> Result<f64> {
        let page = self.get_page_shared(page_index)?;
        let dict = page
            .as_dict()
            .ok_or_else(|| Error::InvalidPdf("Page is not a dictionary".to_string()))?;
        match dict.get("UserUnit").map(|raw| self.resolve_obj_ref(raw)) {
            None => Ok(1.0),
            Some(Object::Integer(v)) if v > 0 => Ok(v as f64),
            Some(Object::Real(v)) if v.is_finite() && v > 0.0 => Ok(v),
            Some(_) => Err(Error::InvalidPdf("UserUnit is not a positive number".to_string())),
        }
    }

    /// Page `/Rotate` normalised to one of `{0, 90, 180, 270}`
    /// (ISO 32000-1 §7.7.3.3); `0` when absent or invalid.
    ///
    /// Pure inspection (no feature gate) for the auto-extraction
    /// classifier (case I — transformed-bbox coverage / OCR
    /// orientation). Resolves via [`get_page`](Self::get_page), so the
    /// inheritable `/Rotate` attribute (ISO 32000-1 §7.7.3.4) is walked
    /// up the page tree — a `/Rotate` set on an ancestor `/Pages` node
    /// is honoured, not just one on the leaf page object.
    pub fn get_page_rotation(&self, page_index: usize) -> Result<i32> {
        let page = self.get_page_shared(page_index)?;
        let dict = page
            .as_dict()
            .ok_or_else(|| Error::InvalidPdf("Page is not a dictionary".to_string()))?;
        let raw = match dict.get("Rotate") {
            Some(r) => match self.resolve_obj_ref(r) {
                Object::Integer(v) => v as i32,
                Object::Real(v) => v as i32,
                _ => 0,
            },
            None => 0,
        };
        // `/Rotate` shall be a multiple of 90 (ISO 32000-1 §7.7.3.3);
        // a non-multiple is invalid → `0` (per this fn's contract),
        // NOT silently floored (e.g. 135 must not become 90). ~keep
        let n = ((raw % 360) + 360) % 360;
        Ok(if n % 90 == 0 { n } else { 0 })
    }

    /// Sibling of [`get_page_rotation`](Self::get_page_rotation) that keeps the
    /// three cases the latter folds into `0` (absent, non-numeric, and a
    /// numeric value that is not a multiple of 90) distinct. Same inheritance
    /// resolution via [`get_page`](Self::get_page).
    pub fn get_page_rotation_status(&self, page_index: usize) -> Result<PageRotation> {
        let page = self.get_page_shared(page_index)?;
        let dict = page
            .as_dict()
            .ok_or_else(|| Error::InvalidPdf("Page is not a dictionary".to_string()))?;
        let Some(r) = dict.get("Rotate") else {
            return Ok(PageRotation::Absent);
        };
        let raw = match self.resolve_obj_ref(r) {
            Object::Integer(v) => v as i32,
            // ~keep A non-integral `/Rotate` (e.g. `90.5`) is out of spec. `get_page_rotation`
            // truncates it because it folds everything invalid to 0 anyway; here truncating
            // would report `Valid(90)` and re-introduce the exact conflation this type exists
            // to remove, so only an integral Real is accepted.
            Object::Real(v) if v.fract() == 0.0 => v as i32,
            _ => return Ok(PageRotation::Malformed),
        };
        let n = ((raw % 360) + 360) % 360;
        Ok(if n % 90 == 0 {
            PageRotation::Valid(n)
        } else {
            PageRotation::Malformed
        })
    }

    /// Get page count using the standard /Count field
    pub(super) fn get_page_count_standard(&self) -> Result<usize> {
        let catalog = self.catalog_shared()?;
        let catalog_dict = catalog.as_dict().ok_or_else(|| Error::InvalidObjectType {
            expected: "Dictionary".to_string(),
            found: catalog.type_name().to_string(),
        })?;

        let pages_ref = catalog_dict
            .get("Pages")
            .ok_or_else(|| Error::InvalidPageTree("Catalog missing /Pages entry".to_string()))?
            .as_reference()
            .ok_or_else(|| Error::InvalidPageTree("/Pages is not a reference".to_string()))?;

        let pages_obj = self.load_object_shared(pages_ref)?;
        let pages_dict = match pages_obj.as_dict() {
            Some(d) => d,
            None => {
                // If the page tree root resolved to Null it usually means the
                // PDF is encrypted and the page tree could not be decrypted.
                // Surface the real error instead of silently reporting 0 pages. ~keep
                if matches!(*pages_obj, crate::object::Object::Null) && self.is_encrypted() {
                    return Err(Error::EncryptedPdf);
                }
                crate::diagnostics::diag_warn!(target: LOG_TARGET,
                    "Page tree root is {} (expected Dictionary), treating as 0 pages",
                    pages_obj.type_name()
                );
                return Ok(0);
            }
        };

        let count = pages_dict
            .get("Count")
            .ok_or_else(|| Error::InvalidPageTree("Page tree missing /Count entry".to_string()))?
            .as_integer()
            .ok_or_else(|| Error::InvalidPageTree("/Count is not an integer".to_string()))?;

        // Validate /Count against PDF spec limits (Annex C.2: max 8,388,607 indirect objects) ~keep
        const MAX_PAGES: i64 = 8_388_607;
        if !(0..=MAX_PAGES).contains(&count) {
            crate::diagnostics::diag_warn!(target: LOG_TARGET,
                "/Count value {} is unreasonable (max {}), falling back to tree scan",
                count,
                MAX_PAGES
            );
            return self.get_page_count_by_scanning();
        }

        let max_objects = self.xref.len();
        if (count as usize) > max_objects {
            crate::diagnostics::diag_warn!(target: LOG_TARGET,
                "/Count {} exceeds total objects {}, falling back to tree scan",
                count,
                max_objects
            );
            return self.get_page_count_by_scanning();
        }

        Ok(count as usize)
    }

    /// The `/Kids` of a page tree node. Like any object it may be an indirect reference (ISO 32000-1
    /// §7.3.10), which every page walk must follow or pages come out in the object scan's order.
    pub(super) fn page_kids<'a>(&self, node: &'a std::collections::HashMap<String, Object>) -> Option<PageKids<'a>> {
        match node.get("Kids")? {
            Object::Array(kids) => Some(PageKids::Direct(kids)),
            Object::Reference(reference) => {
                let target = self.load_object_shared(*reference).ok()?;
                target.as_array().is_some().then_some(PageKids::Indirect(target))
            }
            _ => None,
        }
    }

    /// [`Self::page_kids`] for a walk over the whole tree. Each node has its own `/Kids`, so an
    /// indirect array that a second node names is refused: walking it again for every such node
    /// costs nodes times entries. ~keep
    pub(super) fn unwalked_page_kids<'a>(
        &self,
        node: &'a std::collections::HashMap<String, Object>,
        visited: &mut HashSet<ObjectRef>,
    ) -> Option<PageKids<'a>> {
        if let Some(Object::Reference(reference)) = node.get("Kids")
            && !visited.insert(*reference)
        {
            return None;
        }
        self.page_kids(node)
    }

    /// The page count when the root's `declared` `/Count` disagrees with the leaves the tree holds
    /// (#3969): the leaves, and orphan pages after them up to `declared`, so an understated count
    /// keeps every leaf and an overstated one is filled only to what it declares. A root with exactly
    /// `declared` kids whose first kid is a `Page` is taken as an intact flat tree and is not walked:
    /// the first page lookup loads that kid anyway, so the common case costs nothing more. A `Pages`
    /// node later among such kids that miscounts goes unseen here.
    fn page_count_disagreeing_with(&self, declared: usize) -> Option<usize> {
        let root = self
            .catalog_shared()
            .ok()
            .and_then(|catalog| catalog.as_dict()?.get("Pages")?.as_reference())
            .and_then(|pages_ref| self.load_object_shared(pages_ref).ok())?;
        let kids = self.page_kids(root.as_dict()?)?;
        if kids.len() == declared && self.first_kid_is_a_page(&kids) {
            return None;
        }
        let leaves = self.tree_page_refs().0.len();
        if leaves == declared {
            return None;
        }
        Some(leaves.max(self.recovered_page_refs().len().min(declared)))
    }

    /// Whether the first of a root's `kids` loads as a `Page`.
    fn first_kid_is_a_page(&self, kids: &[Object]) -> bool {
        kids.first()
            .and_then(Object::as_reference)
            .and_then(|kid_ref| self.load_object_shared(kid_ref).ok())
            .is_some_and(|kid| kid.as_dict().and_then(page_tree_node_type) == Some("Page"))
    }

    /// Get page count by scanning the page tree (fallback method)
    fn get_page_count_by_scanning(&self) -> Result<usize> {
        let catalog = self.catalog_shared()?;
        let catalog_dict = catalog.as_dict().ok_or_else(|| Error::InvalidObjectType {
            expected: "Dictionary".to_string(),
            found: catalog.type_name().to_string(),
        })?;

        let pages_ref = catalog_dict
            .get("Pages")
            .ok_or_else(|| Error::InvalidPageTree("Catalog missing /Pages entry".to_string()))?
            .as_reference()
            .ok_or_else(|| Error::InvalidPageTree("/Pages is not a reference".to_string()))?;

        self.count_pages_recursive(pages_ref, 0, &mut HashSet::new())
    }

    /// Recursively count pages in the page tree
    pub(super) fn count_pages_recursive(
        &self,
        node_ref: ObjectRef,
        depth: u32,
        visited: &mut HashSet<ObjectRef>,
    ) -> Result<usize> {
        if depth >= MAX_PAGE_TREE_DEPTH {
            crate::diagnostics::diag_warn!(target: LOG_TARGET,
                object_id = node_ref.id,
                max_depth = MAX_PAGE_TREE_DEPTH,
                "page tree depth limit exceeded while counting pages"
            );
            return Err(Error::RecursionLimitExceeded(MAX_PAGE_TREE_DEPTH));
        }
        if !visited.insert(node_ref) {
            return Ok(0);
        }

        let node = match self.load_object(node_ref) {
            Ok(n) => n,
            Err(error) => {
                crate::diagnostics::diag_warn!(target: LOG_TARGET,
                    object_id = node_ref.id,
                    generation = node_ref.generation,
                    error_code = error.telemetry_code(),
                    error_offset = ?error.telemetry_offset(),
                    "failed to load page tree node"
                );
                return Ok(0);
            }
        };

        let node_dict = match node.as_dict() {
            Some(d) => d,
            None => {
                crate::diagnostics::diag_warn!(target: LOG_TARGET, "Page tree node {} is not a dictionary", node_ref);
                return Ok(0);
            }
        };

        let node_type = page_tree_node_type(node_dict);

        match node_type {
            Some("Page") => Ok(1),
            Some("Pages") => {
                let kids = match self.unwalked_page_kids(node_dict, visited) {
                    Some(k) => k,
                    None => {
                        crate::diagnostics::diag_warn!(target: LOG_TARGET, "Pages node {} missing /Kids array", node_ref);
                        return Ok(0);
                    }
                };

                let mut count = 0;
                for kid in kids.iter() {
                    if let Some(kid_ref) = kid.as_reference() {
                        match self.count_pages_recursive(kid_ref, depth + 1, visited) {
                            Ok(page_count) => count += page_count,
                            Err(Error::CircularReference(obj_ref)) => {
                                crate::diagnostics::diag_warn!(target: LOG_TARGET, "Circular reference in page tree at object {}, skipping", obj_ref);
                                continue;
                            }
                            // GH#1755: RecursionLimitExceeded used to get its own arm here,
                            // but it only ever changed the log line — telemetry_code()
                            // already reports "recursion_limit_exceeded" through the
                            // general arm below, so the split was dead. ~keep
                            Err(error) => {
                                crate::diagnostics::diag_warn!(target: LOG_TARGET,
                                    error_code = error.telemetry_code(),
                                    error_offset = ?error.telemetry_offset(),
                                    "error counting pages in branch; skipping"
                                );
                                continue;
                            }
                        }
                    }
                }
                Ok(count)
            }
            _ => {
                crate::diagnostics::diag_warn!(
                    target: crate::LOG_TARGET_ROOT,
                    operation = "traverse_page_tree",
                    error_code = "unknown_node_type",
                    "skipping unknown page tree node"
                );
                Ok(0)
            }
        }
    }

    /// Returns the page index range `0..page_count`, or an empty range
    /// when `page_count()` fails.
    ///
    /// Designed for `for i in doc.page_indices() { ... }` so callers
    /// don't have to write `for i in 0..doc.page_count()?`. The
    /// fallible-vs-iterator tension that motivated the issue is
    /// resolved by treating a metadata-broken document as having no
    /// pages at the iteration level — every per-page extraction call
    /// is already fallible and surfaces the real error.
    ///
    /// # Example
    ///
    /// ```ignore
    /// for i in doc.page_indices() {
    ///     let text = doc.extract_text(i)?;
    ///     println!("page {}: {} chars", i, text.len());
    /// }
    /// ```
    pub fn page_indices(&self) -> std::ops::Range<usize> {
        0..self.page_count().unwrap_or(0)
    }

    /// Get a page object by index (0-based).
    ///
    /// # Arguments
    ///
    /// * `page_index` - Zero-based page index
    ///
    /// # Returns
    ///
    /// The page dictionary object.
    ///
    /// # Errors
    ///
    /// Returns an error if the page index is out of bounds or if the page
    /// tree structure is invalid.
    pub fn get_page(&self, page_index: usize) -> Result<Object> {
        self.get_page_shared(page_index).map(|page| {
            Arc::try_unwrap(page).unwrap_or_else(|shared| {
                self.count_cached_object_clone(None);
                Object::clone(&shared)
            })
        })
    }

    /// Like [`Self::get_page`] but shares the cached page dictionary instead of deep-copying it.
    #[doc(hidden)]
    pub fn get_page_shared(&self, page_index: usize) -> Result<Arc<Object>> {
        if self.page_limit.is_some_and(|count| page_index >= count) {
            return Err(Error::InvalidPdf(format!(
                "Page index {page_index} exceeds extraction range"
            )));
        }
        // A read that `authenticate` overtakes stores nothing. ~keep
        let generation = self.page_cache_generation();
        if let Some(cached) = self.bulk_walk_if_due(generation, page_index, |cache| cache.len() >= LAZY_THRESHOLD) {
            return Ok(cached);
        }

        let catalog = self.catalog_shared()?;
        let catalog_dict = catalog.as_dict().ok_or_else(|| Error::InvalidObjectType {
            expected: "Dictionary".to_string(),
            found: catalog.type_name().to_string(),
        })?;

        let pages_ref = catalog_dict
            .get("Pages")
            .ok_or_else(|| Error::InvalidPdf("Catalog missing /Pages entry".to_string()))?
            .as_reference()
            .ok_or_else(|| Error::InvalidPdf("/Pages is not a reference".to_string()))?;

        if page_index >= LAZY_THRESHOLD
            && let Ok((page_ref, inherited)) = self.page_by_checked_counts(pages_ref, page_index, generation)
        {
            let page = Arc::new(self.page_with_inherited(page_ref, &inherited)?);
            self.cache_counted_page(page_index, Arc::clone(&page), generation);
            return Ok(page);
        }

        // The counts cannot be trusted, so a walk to this page would pass every leaf before it:
        // past the threshold that costs as much as the bulk walk, which then serves every page. ~keep
        if let Some(cached) = self.bulk_walk_if_due(generation, page_index, |_| page_index >= LAZY_THRESHOLD) {
            return Ok(cached);
        }

        if let Some(damage) = self.walked_past_the_end(page_index) {
            let error = Self::page_tree_recovery_reason(Ok(()), damage, page_index)?;
            self.trace_page_tree_fallback(&error);
            let page = Arc::new(self.get_page_by_recovery(page_index)?);
            self.cache_page(page_index, Arc::clone(&page), generation);
            return Ok(page);
        }

        let mut inherited = HashMap::new();

        let mut damage = WalkDamage::default();
        let page = match self.get_page_from_tree(pages_ref, page_index, &mut inherited, &mut damage, generation) {
            Ok(Some(page)) => {
                if let Some(dict) = page.as_dict() {
                    tracing::debug!(target: LOG_TARGET, "Collected page {}, keys: {:?}", page_index, dict.keys());
                    if let Some(contents) = dict.get("Contents") {
                        tracing::debug!(target: LOG_TARGET, "  -> /Contents: {:?}", contents);
                    }
                    if let Some(rotate) = dict.get("Rotate") {
                        tracing::debug!(target: LOG_TARGET, "  -> /Rotate: {:?}", rotate);
                    }
                }
                page
            }
            outcome => {
                let error = Self::page_tree_recovery_reason(outcome.map(|_| ()), damage, page_index)?;
                self.trace_page_tree_fallback(&error);
                self.get_page_by_recovery(page_index)?
            }
        };

        let page = Arc::new(page);
        self.cache_page(page_index, Arc::clone(&page), generation);
        Ok(page)
    }

    /// Walk the page tree once and populate page_cache for ALL pages.
    /// This avoids O(n²) cost when pages are accessed sequentially.
    fn populate_page_cache(&self, generation: u64) -> Result<()> {
        #[cfg(test)]
        BULK_PAGE_WALKS.set(BULK_PAGE_WALKS.get() + 1);
        let catalog = self.catalog_shared()?;
        let catalog_dict = catalog.as_dict().ok_or_else(|| Error::InvalidObjectType {
            expected: "Dictionary".to_string(),
            found: catalog.type_name().to_string(),
        })?;

        let pages_ref = catalog_dict
            .get("Pages")
            .ok_or_else(|| Error::InvalidPdf("Catalog missing /Pages entry".to_string()))?
            .as_reference()
            .ok_or_else(|| Error::InvalidPdf("/Pages is not a reference".to_string()))?;

        let mut inherited = HashMap::new();
        let mut walk = BulkWalk {
            page_index: 0,
            visited: HashSet::new(),
            generation,
        };
        self.collect_all_pages(pages_ref, &mut inherited, &mut walk, 0)?;
        let page_index = walk.page_index;
        tracing::debug!(target: LOG_TARGET, "Populated page cache with {} pages", page_index);
        Ok(())
    }

    /// Pre-populate `image_xobject_cache` for all XObject refs across all cached pages.
    /// Collects all unique XObject references, sorts them by xref offset for sequential
    /// I/O (avoids random seeking in large files), then peeks each one via `is_form_xobject()`.
    #[allow(dead_code)]
    fn prefetch_xobject_subtypes(&self) {
        let mut xobj_refs: Vec<ObjectRef> = Vec::new();
        let page_dicts: Vec<Arc<Object>> = self.page_cache.lock_or_recover().values().cloned().collect();

        for page_obj in &page_dicts {
            let page_dict = match page_obj.as_dict() {
                Some(d) => d,
                None => continue,
            };
            let resources = match page_dict.get("Resources") {
                Some(r) => {
                    if let Some(ref_obj) = r.as_reference() {
                        match self.load_object(ref_obj) {
                            Ok(obj) => obj,
                            Err(_) => continue,
                        }
                    } else {
                        r.clone()
                    }
                }
                None => continue,
            };
            let res_dict = match resources.as_dict() {
                Some(d) => d,
                None => continue,
            };
            let xobj_obj = match res_dict.get("XObject") {
                Some(x) => {
                    if let Some(ref_obj) = x.as_reference() {
                        match self.load_object(ref_obj) {
                            Ok(obj) => obj,
                            Err(_) => continue,
                        }
                    } else {
                        x.clone()
                    }
                }
                None => continue,
            };
            if let Some(xobj_dict) = xobj_obj.as_dict() {
                for val in xobj_dict.values() {
                    if let Some(obj_ref) = val.as_reference()
                        && !self.image_xobject_cache.lock_or_recover().contains(&obj_ref)
                    {
                        xobj_refs.push(obj_ref);
                    }
                }
            }
        }

        xobj_refs.sort_unstable_by_key(|r| (r.id, r.generation));
        xobj_refs.dedup();

        xobj_refs.sort_by_key(|r| self.xref.get(r.id).map(|e| e.offset).unwrap_or(u64::MAX));

        tracing::debug!(target: LOG_TARGET, "Prefetching XObject subtypes for {} unique refs", xobj_refs.len());

        // Peek each ref — populates image_xobject_cache as a side effect ~keep
        for obj_ref in xobj_refs {
            self.is_form_xobject(obj_ref);
        }
    }

    /// Recursively walk the page tree and collect all pages into page_cache.
    fn collect_all_pages(
        &self,
        node_ref: ObjectRef,
        inherited: &mut HashMap<String, Object>,
        walk: &mut BulkWalk,
        depth: u32,
    ) -> Result<()> {
        if depth >= MAX_PAGE_TREE_DEPTH {
            crate::diagnostics::diag_warn!(target: LOG_TARGET,
                object_id = node_ref.id,
                max_depth = MAX_PAGE_TREE_DEPTH,
                "page tree depth limit exceeded while collecting pages"
            );
            return Err(Error::RecursionLimitExceeded(MAX_PAGE_TREE_DEPTH));
        }
        if !walk.visited.insert(node_ref) {
            return Err(Error::CircularReference(node_ref));
        }

        let node = self.load_object_shared(node_ref)?;
        let node_dict = match node.as_dict() {
            Some(d) => d,
            None => return Ok(()),
        };

        let node_type = page_tree_node_type(node_dict).unwrap_or("");

        match node_type {
            "Page" => {
                let mut page_dict = node_dict.clone();
                for attr_name in &["Resources", "MediaBox", "CropBox", "Rotate"] {
                    if !page_dict
                        .get(*attr_name)
                        .is_some_and(|value| self.inheritable_value_is_resolvable(value))
                        && let Some(inherited_value) = inherited.get(*attr_name)
                    {
                        tracing::debug!(target: LOG_TARGET, "Page {} inheriting {}: {:?}", walk.page_index, attr_name, inherited_value);
                        page_dict.insert(attr_name.to_string(), inherited_value.clone());
                    }
                }
                tracing::debug!(target: LOG_TARGET, "Collected page {}, keys: {:?}", walk.page_index, page_dict.keys());
                if let Some(contents) = page_dict.get("Contents") {
                    tracing::debug!(target: LOG_TARGET, "  -> /Contents: {:?}", contents);
                }
                if let Some(rotate) = page_dict.get("Rotate") {
                    tracing::debug!(target: LOG_TARGET, "  -> /Rotate: {:?}", rotate);
                }
                self.cache_page(
                    walk.page_index,
                    Arc::new(Object::Dictionary(page_dict)),
                    walk.generation,
                );
                walk.page_index += 1;
            }
            "Pages" => {
                // Save inherited state so siblings don't see each other's overrides ~keep
                let saved = inherited.clone();

                // Nearest ancestor's attributes override more distant ones (PDF spec §7.7.3.4).
                // insert() is correct here because we snapshot/restore `inherited` around
                // the recursion, so this node's values apply only to its subtree. ~keep
                for attr_name in &["Resources", "MediaBox", "CropBox", "Rotate"] {
                    if let Some(attr_value) = node_dict
                        .get(*attr_name)
                        .filter(|value| self.inheritable_value_is_resolvable(value))
                    {
                        tracing::debug!(target: LOG_TARGET,
                            "Pages node at {:?} providing inheritable {}: {:?}",
                            node_ref,
                            attr_name,
                            attr_value
                        );
                        inherited.insert(attr_name.to_string(), attr_value.clone());
                    }
                }

                let first_leaf = walk.page_index;
                if let Some(kids) = self.unwalked_page_kids(node_dict, &mut walk.visited) {
                    for kid in kids.iter() {
                        if self.page_limit.is_some_and(|count| walk.page_index >= count) {
                            break;
                        }
                        if let Some(kid_ref) = kid.as_reference()
                            && let Err(error) = self.collect_all_pages(kid_ref, inherited, walk, depth + 1)
                        {
                            crate::diagnostics::diag_warn!(target: LOG_TARGET,
                                error_code = error.telemetry_code(),
                                error_offset = ?error.telemetry_offset(),
                                "error collecting page from tree; skipping branch"
                            );
                        }
                    }
                }
                if self.page_limit.is_none_or(|count| walk.page_index < count) {
                    self.verify_subtree_count(node_dict, walk.page_index - first_leaf, walk.generation);
                }

                *inherited = saved;
            }
            _ => {}
        }

        Ok(())
    }

    /// Why a page lookup leaves the page tree for the recovered page list, or the error it returns
    /// instead. A walk that skipped no branch and ran out of pages is past the end of an intact tree,
    /// so the page does not exist; only a fault, a walk that skipped a broken branch, or a root
    /// `/Count` larger than the leaves the walk passed (#3969), recovers.
    fn page_tree_recovery_reason(walk: Result<()>, damage: WalkDamage, page_index: usize) -> Result<Error> {
        match walk {
            Ok(()) if damage.skipped_branch => Ok(Error::InvalidPdf(format!(
                "Page index {} not found in tree after skipping a broken branch",
                page_index
            ))),
            Ok(()) if damage.overcounted => Ok(Error::InvalidPdf(format!(
                "Page index {} not found in tree whose /Count exceeds its leaves",
                page_index
            ))),
            Ok(()) => Err(Error::InvalidPdf(format!(
                "Page index {} not found in tree",
                page_index
            ))),
            Err(
                error @ (Error::InvalidPdf(_)
                | Error::InvalidObjectType { .. }
                | Error::CircularReference(_)
                | Error::ObjectNotFound(_, _)),
            ) => Ok(error),
            Err(error) => Err(error),
        }
    }

    /// The page at `target_index` of the recovered page list (fallback for broken page trees), with
    /// the attributes it inherits from its `/Parent` chain merged in as a tree walk merges them.
    fn get_page_by_recovery(&self, target_index: usize) -> Result<Object> {
        let page_ref = self.page_ref_by_recovery(target_index)?;
        self.page_with_inherited_attributes(page_ref)
    }

    /// The page at `page_ref` with each inheritable attribute it lacks taken from its nearest
    /// `/Parent` ancestor that has one, walking at most [`MAX_PAGE_TREE_DEPTH`] ancestors.
    fn page_with_inherited_attributes(&self, page_ref: ObjectRef) -> Result<Object> {
        let page = self.load_object(page_ref)?;
        let Some(page_dict) = page.as_dict() else {
            return Ok(page);
        };
        let mut merged = page_dict.clone();
        let mut visited = HashSet::from([page_ref]);
        let mut parent = page_dict.get("Parent").and_then(Object::as_reference);
        for _ in 0..MAX_PAGE_TREE_DEPTH {
            let Some(parent_ref) = parent.filter(|parent_ref| visited.insert(*parent_ref)) else {
                break;
            };
            let Ok(node) = self.load_object(parent_ref) else {
                break;
            };
            let Some(node_dict) = node.as_dict().filter(|node| page_tree_node_type(node) == Some("Pages")) else {
                break;
            };
            for attr_name in INHERITABLE_PAGE_ATTRIBUTES {
                if !merged
                    .get(attr_name)
                    .is_some_and(|value| self.inheritable_value_is_resolvable(value))
                    && let Some(value) = node_dict
                        .get(attr_name)
                        .filter(|value| self.inheritable_value_is_resolvable(value))
                {
                    merged.insert(attr_name.to_string(), value.clone());
                }
            }
            parent = node_dict.get("Parent").and_then(Object::as_reference);
        }
        Ok(Object::Dictionary(merged))
    }

    /// The reference of the page [`Self::get_page_by_recovery`] returns, so a caller that needs
    /// the page's reference finds the same page `get_page` does when the page tree is broken.
    fn page_ref_by_recovery(&self, target_index: usize) -> Result<ObjectRef> {
        self.recovered_page_refs()
            .get(target_index)
            .copied()
            .ok_or_else(|| Error::InvalidPdf(format!("Page index {} not found by scanning", target_index)))
    }

    /// The pages of a broken tree: those the tree still reaches, in tree order, then every other
    /// page a scan of the file's objects finds, in object order. One index space for every lookup
    /// that falls back, so no page is returned twice or lost. Built once per document while holding
    /// its lock: concurrent lookups share one scan, and `authenticate` clears it under the same
    /// lock, so a list built before authentication is never stored after it (#3947).
    fn recovered_page_refs(&self) -> Arc<Vec<ObjectRef>> {
        let mut recovered = self.recovered_page_refs.lock_or_recover();
        if let Some(pages) = recovered.as_ref() {
            return Arc::clone(pages);
        }
        let (mut pages, _) = self.tree_page_refs();
        let reachable: HashSet<ObjectRef> = pages.iter().copied().collect();
        pages.extend(
            self.scan_for_page_refs()
                .into_iter()
                .filter(|page_ref| !reachable.contains(page_ref)),
        );
        let pages = Arc::new(pages);
        *recovered = Some(Arc::clone(&pages));
        pages
    }

    /// Every leaf page the tree reaches, in tree order, skipping a branch that fails as the
    /// per-page walks do, and whether any branch was skipped. Silent: the walk that triggered
    /// recovery has already reported the faults.
    fn tree_page_refs(&self) -> (Vec<ObjectRef>, bool) {
        self.tree_page_refs_up_to(usize::MAX)
    }

    /// Internal Core bridge for bounded rendering. Walk actual leaves rather than trust `/Count`.
    /// A count above the limit represents a truncated walk. A damaged tree fails admission.
    #[doc(hidden)]
    pub fn render_page_census(&self, max_pages: usize) -> Result<usize> {
        let (pages, damaged) = self.tree_page_refs_up_to(max_pages.saturating_add(1));
        if damaged {
            return Err(Error::InvalidPageTree(
                "Cannot census every PDF page for bounded rendering".into(),
            ));
        }
        Ok(pages.len())
    }

    fn tree_page_refs_up_to(&self, leaf_limit: usize) -> (Vec<ObjectRef>, bool) {
        #[cfg(test)]
        LEAF_REF_WALKS.set(LEAF_REF_WALKS.get() + 1);
        let generation = self.page_cache_generation();
        let mut pages = Vec::new();
        let mut damaged = true;
        if let Ok(catalog) = self.catalog_shared()
            && let Some(pages_ref) = catalog
                .as_dict()
                .and_then(|catalog| catalog.get("Pages"))
                .and_then(Object::as_reference)
        {
            let mut walk = LeafRefWalk {
                leaf_limit,
                visited: HashSet::new(),
                damaged: false,
                generation,
            };
            self.collect_tree_page_refs(pages_ref, &mut pages, &mut walk, 0);
            damaged = walk.damaged;
        }
        (pages, damaged)
    }

    fn collect_tree_page_refs(
        &self,
        node_ref: ObjectRef,
        pages: &mut Vec<ObjectRef>,
        walk: &mut LeafRefWalk,
        depth: u32,
    ) {
        if depth >= MAX_PAGE_TREE_DEPTH || !walk.visited.insert(node_ref) {
            walk.damaged = true;
            return;
        }
        let Ok(node) = self.load_object_shared(node_ref) else {
            walk.damaged = true;
            return;
        };
        let Some(node_dict) = node.as_dict() else {
            walk.damaged = true;
            return;
        };
        match page_tree_node_type(node_dict) {
            Some("Page") => pages.push(node_ref),
            Some("Pages") => {
                let Some(kids) = self.unwalked_page_kids(node_dict, &mut walk.visited) else {
                    walk.damaged = true;
                    return;
                };
                let first_leaf = pages.len();
                for kid in kids.iter() {
                    if pages.len() >= walk.leaf_limit {
                        return;
                    }
                    match kid.as_reference() {
                        Some(kid_ref) => self.collect_tree_page_refs(kid_ref, pages, walk, depth + 1),
                        None => walk.damaged = true,
                    }
                }
                if pages.len() >= walk.leaf_limit {
                    return;
                }
                self.verify_subtree_count(node_dict, pages.len() - first_leaf, walk.generation);
                walk.damaged |= depth == 0 && overstates(node_dict, pages.len());
            }
            _ => walk.damaged = true,
        }
    }

    fn scan_for_page_refs(&self) -> Vec<ObjectRef> {
        #[cfg(test)]
        PAGE_OBJECT_SCANS.set(PAGE_OBJECT_SCANS.get() + 1);
        let mut pages = Vec::new();

        // Prime the ObjStm recovery cache up front when the xref looks
        // unreliable. Without this, the first pass below iterates only
        // `xref.all_object_numbers()` — which misses compressed objects
        // whose xref slots have been mis-flagged free. The sweep is a
        // one-shot, guarded by `objstm_recovery_done`, so this is cheap
        // if recovery already happened. ~keep
        self.recover_from_object_streams();

        // Collect all object numbers first to avoid borrow checker issues.
        // Sort for deterministic iteration order (HashMap iteration is
        // non-deterministic). We union the xref-listed ids with the object
        // ids recovered from the ObjStm sweep so that pages compressed in
        // streams whose xref slots were mis-flagged free still get visited. ~keep
        let mut obj_nums: Vec<u32> = self.xref.all_object_numbers().collect();
        for r in self.object_cache.lock_or_recover().keys() {
            obj_nums.push(r.id);
        }
        obj_nums.sort_unstable();
        obj_nums.dedup();

        for &obj_num in &obj_nums {
            let obj_ref = ObjectRef {
                id: obj_num,
                generation: 0,
            };
            if let Ok(obj) = self.load_object_shared(obj_ref)
                && let Some(dict) = obj.as_dict()
                && let Some(type_obj) = dict.get("Type")
                && let Some(type_name) = type_obj.as_name()
                && type_name == "Page"
            {
                pages.push(obj_ref);
            }
        }

        // Second pass: heuristic detection for pages without /Type entry.
        // Runs as a complement to pass 1 — counts page-like dicts that lack
        // a /Type entry alongside the /Type /Page matches, so that PDFs
        // whose corruption stripped /Type from some page dicts still reach
        // the full page count. Previously this pass only ran when pass 1
        // found zero pages, which meant any partial pass-1 match (e.g. 200
        // of 253 pages) would silently short pass 2 and fail. ~keep
        for &obj_num in &obj_nums {
            let obj_ref = ObjectRef {
                id: obj_num,
                generation: 0,
            };
            if let Ok(obj) = self.load_object_shared(obj_ref)
                && let Some(dict) = obj.as_dict()
            {
                let has_no_type = dict.get("Type").is_none();
                // Also handle /Type that is an unresolvable reference (Null) ~keep
                let type_is_null = dict.get("Type").is_some_and(|t| matches!(t, Object::Null));
                if (has_no_type || type_is_null)
                    && dict.contains_key("Parent")
                    && !dict.contains_key("Subtype")
                    && (dict.contains_key("MediaBox")
                        || dict.contains_key("Contents")
                        || (dict.contains_key("Resources") && dict.contains_key("Parent")))
                {
                    self.warn_page_tree_once(format!(
                        "Heuristic page candidate: object {} (page-like keys without valid /Type)",
                        obj_num
                    ));
                    pages.push(obj_ref);
                }
            }
        }

        if pages.is_empty()
            && let Ok(catalog) = self.catalog_shared()
            && let Some(catalog_dict) = catalog.as_dict()
            && let Some(pages_ref) = catalog_dict.get("Pages").and_then(|p| p.as_reference())
            && let Ok(pages_obj) = self.load_object_shared(pages_ref)
            && let Some(pages_dict) = pages_obj.as_dict()
            && let Some(kids) = self.page_kids(pages_dict)
        {
            for kid in kids.iter() {
                if let Some(kid_ref) = kid.as_reference() {
                    // Skip self-referencing kids (cycle detection) ~keep
                    if kid_ref == pages_ref {
                        continue;
                    }
                    if let Ok(kid_obj) = self.load_object_shared(kid_ref)
                        && let Some(kid_dict) = kid_obj.as_dict()
                    {
                        let is_pages_node = kid_dict
                            .get("Type")
                            .and_then(|t| t.as_name())
                            .is_some_and(|n| n == "Pages");
                        if is_pages_node {
                            continue;
                        }
                        self.warn_page_tree_once(format!(
                            "Found page {} via direct /Kids resolution of object {}",
                            pages.len(),
                            kid_ref.id
                        ));
                        pages.push(kid_ref);
                    }
                }
            }
        }

        pages
    }

    /// Runs the bulk page-tree walk when `due` says so and no walk has been claimed under
    /// `generation`, then returns the page at `page_index` if the cache holds it.
    fn bulk_walk_if_due(
        &self,
        generation: u64,
        page_index: usize,
        due: impl FnOnce(&PageCache) -> bool,
    ) -> Option<Arc<Object>> {
        {
            // Check page cache first — page tree is static per §7.7.3.2 ~keep
            let mut cache = self.page_cache.lock_or_recover();
            if let Some(cached) = cache.get(&page_index) {
                return Some(Arc::clone(cached));
            }
            if cache.is_populated(generation) || !due(&cache) {
                return None;
            }
            cache.populated = Some(generation);
        }
        if let Err(e) = self.populate_page_cache(generation) {
            trace_recoverable_pdf_error("populate_page_cache", &e);
        }
        self.page_cache.lock_or_recover().get(&page_index).cloned()
    }

    /// The page at `target_index` found by descending through `/Count`s, and the attributes it
    /// inherits on the way, or `None` when the counts cannot be trusted to number the leaves.
    ///
    /// Each `Pages` node on the path has its direct kids loaded: a `Page` counts 1 and a `Pages`
    /// node its `/Count`. Only when they sum to the node's own `/Count` does the descent skip to
    /// the one kid that holds the target. Any mismatch, missing or non-integer count, kid that
    /// fails to load or repeats, cycle, or page past the depth limit gives `None`, and the caller
    /// numbers the lookup by walking the leaves instead. A node's kids are loaded and checked once
    /// per generation, and a lookup then costs O(depth × fanout) instead of O(index).
    ///
    /// Such a refusal, or a full walk that finds a node whose leaves differ from its `/Count`,
    /// distrusts the counts for the rest of the generation and drops every page cached by them,
    /// so lookups converge on leaf numbering. A count that lies only off the path of every lookup
    /// so far goes unseen until the first full walk: until then lookups number pages as the
    /// count-descent on main did. That includes a subtree shared by two parents, which the counts
    /// hold twice and the leaf walks visit once. Silent: the full walk reports any fault. ~keep
    fn page_by_checked_counts(
        &self,
        root: ObjectRef,
        target_index: usize,
        generation: u64,
    ) -> std::result::Result<(ObjectRef, HashMap<String, Object>), CountsRefused> {
        if self.page_cache.lock_or_recover().counts_untrusted {
            return Err(CountsRefused::Untrusted);
        }
        let descent = self.descend_by_counts(root, target_index, generation);
        if matches!(descent, Err(CountsRefused::Untrusted)) {
            self.distrust_page_counts(generation);
        }
        // Another lookup may have distrusted the counts while this one descended. ~keep
        if descent.is_ok() && self.page_cache.lock_or_recover().counts_untrusted {
            return Err(CountsRefused::Untrusted);
        }
        descent
    }

    fn descend_by_counts(
        &self,
        root: ObjectRef,
        target_index: usize,
        generation: u64,
    ) -> std::result::Result<(ObjectRef, HashMap<String, Object>), CountsRefused> {
        let untrusted = || CountsRefused::Untrusted;
        let mut node_ref = root;
        let mut remaining = target_index;
        let mut inherited = HashMap::new();
        let mut path = HashSet::from([root]);
        for depth in 0..MAX_PAGE_TREE_DEPTH {
            let node = self.load_object_shared(node_ref).map_err(|_| untrusted())?;
            let node_dict = node.as_dict().ok_or_else(untrusted)?;
            if page_tree_node_type(node_dict) != Some("Pages") {
                return Err(untrusted());
            }
            let declared = declared_count(node_dict)?;
            if remaining >= declared {
                return Err(if depth == 0 {
                    CountsRefused::PastTheEnd
                } else {
                    untrusted()
                });
            }
            let kids = self.checked_kids(node_ref, node_dict, declared, generation)?;
            for attr_name in INHERITABLE_PAGE_ATTRIBUTES {
                if let Some(value) = node_dict
                    .get(attr_name)
                    .filter(|value| self.inheritable_value_is_resolvable(value))
                {
                    inherited.insert(attr_name.to_string(), value.clone());
                }
            }
            let mut next = None;
            for &(kid_ref, count, is_page) in kids.iter() {
                if remaining < count {
                    if !is_page {
                        next = Some(kid_ref);
                    } else if depth + 1 < MAX_PAGE_TREE_DEPTH {
                        return Ok((kid_ref, inherited));
                    } else {
                        // The leaf walks stop before a page this deep. ~keep
                        return Err(untrusted());
                    }
                    break;
                }
                remaining -= count;
            }
            node_ref = next.ok_or_else(untrusted)?;
            // A kid that is its own ancestor: the leaf walks stop at the cycle. An ancestor among
            // the kids not taken already broke the node's sum, since it holds this node. ~keep
            if !path.insert(node_ref) {
                return Err(untrusted());
            }
        }
        Err(untrusted())
    }

    /// The kids of `Pages` node `node_ref` with the pages each holds, once their counts are checked
    /// to sum to the node's `declared` `/Count`, kept for the generation so a wide node's kids are
    /// loaded once rather than on every lookup through it.
    fn checked_kids(
        &self,
        node_ref: ObjectRef,
        node: &HashMap<String, Object>,
        declared: usize,
        generation: u64,
    ) -> std::result::Result<CheckedKids, CountsRefused> {
        if let Some(kids) = self.page_cache.lock_or_recover().checked_kids.get(&node_ref) {
            return Ok(Arc::clone(kids));
        }
        let untrusted = || CountsRefused::Untrusted;
        // As in `unwalked_page_kids`: a second node naming one indirect array is left to the walks. ~keep
        if !self.claim_kids_array(node_ref, node) {
            return Err(untrusted());
        }
        let mut kids = Vec::new();
        let mut seen = HashSet::new();
        let mut sum = 0usize;
        for kid in self.page_kids(node).ok_or_else(untrusted)?.iter() {
            let kid_ref = kid.as_reference().ok_or_else(untrusted)?;
            // The leaf walks skip a repeated kid, so counting it twice would renumber. ~keep
            if !seen.insert(kid_ref) || kid_ref == node_ref {
                return Err(untrusted());
            }
            let kid_object = self.load_object_shared(kid_ref).map_err(|_| untrusted())?;
            let kid_dict = kid_object.as_dict().ok_or_else(untrusted)?;
            let (count, is_page) = match page_tree_node_type(kid_dict) {
                Some("Page") => (1, true),
                // Claimed before a count skips this kid, so a later sibling cannot take its array. ~keep
                Some("Pages") if self.claim_kids_array(kid_ref, kid_dict) => (declared_count(kid_dict)?, false),
                _ => return Err(untrusted()),
            };
            sum = sum.checked_add(count).ok_or_else(untrusted)?;
            kids.push((kid_ref, count, is_page));
        }
        if sum != declared {
            return Err(untrusted());
        }
        let kids: CheckedKids = kids.into();
        let mut cache = self.page_cache.lock_or_recover();
        if self.page_cache_generation() == generation {
            cache.checked_kids.insert(node_ref, Arc::clone(&kids));
        }
        Ok(kids)
    }

    /// Records `node_ref` as the node naming its indirect `/Kids` array: `false` when another
    /// node already does.
    fn claim_kids_array(&self, node_ref: ObjectRef, node: &HashMap<String, Object>) -> bool {
        let Some(Object::Reference(array)) = node.get("Kids") else {
            return true;
        };
        let mut cache = self.page_cache.lock_or_recover();
        *cache.checked_kid_arrays.entry(*array).or_insert(node_ref) == node_ref
    }

    /// Distrusts the `/Count`s when a walk that finished a `Pages` node's subtree found a number of
    /// leaves other than the node's declared `/Count`.
    pub(super) fn verify_subtree_count(&self, node: &HashMap<String, Object>, leaves: usize, generation: u64) {
        if node
            .get("Count")
            .and_then(Object::as_integer)
            .is_some_and(|count| usize::try_from(count).ok() != Some(leaves))
        {
            self.distrust_page_counts(generation);
        }
    }

    /// Stops `/Count` descents for this generation and drops the pages they cached.
    fn distrust_page_counts(&self, generation: u64) {
        let mut cache = self.page_cache.lock_or_recover();
        if self.page_cache_generation() != generation || cache.counts_untrusted {
            return;
        }
        cache.counts_untrusted = true;
        for page_index in std::mem::take(&mut cache.counted) {
            cache.pages.remove(&page_index);
        }
    }

    /// The page at `page_ref` with each inheritable attribute it lacks taken from `inherited`.
    fn page_with_inherited(&self, page_ref: ObjectRef, inherited: &HashMap<String, Object>) -> Result<Object> {
        let page = self.load_object(page_ref)?;
        let Some(page_dict) = page.as_dict() else {
            return Ok(page);
        };
        let mut merged = page_dict.clone();
        for attr_name in INHERITABLE_PAGE_ATTRIBUTES {
            if !merged
                .get(attr_name)
                .is_some_and(|value| self.inheritable_value_is_resolvable(value))
                && let Some(value) = inherited.get(attr_name)
            {
                merged.insert(attr_name.to_string(), value.clone());
            }
        }
        Ok(Object::Dictionary(merged))
    }

    /// The generation a page read that starts now stores under; `authenticate` moves it on.
    pub(super) fn page_cache_generation(&self) -> u64 {
        self.page_cache_generation.load(Ordering::Acquire)
    }

    /// Caches `page` at `page_index` unless `authenticate` cleared the cache since `generation`.
    pub(super) fn cache_page(&self, page_index: usize, page: Arc<Object>, generation: u64) {
        let mut cache = self.page_cache.lock_or_recover();
        if self.page_cache_generation() == generation {
            cache.counted.remove(&page_index);
            cache.pages.insert(page_index, page);
        }
    }

    /// Caches a page found by `/Count` descent, unless the counts were distrusted meanwhile.
    fn cache_counted_page(&self, page_index: usize, page: Arc<Object>, generation: u64) {
        let mut cache = self.page_cache.lock_or_recover();
        if self.page_cache_generation() == generation && !cache.counts_untrusted {
            cache.counted.insert(page_index);
            cache.pages.insert(page_index, page);
        }
    }

    /// Records a page-tree recovery report for this document: `true` only the first time, and
    /// only for the first [`PAGE_TREE_REPORT_CAP`] reports; the next logs one notice instead.
    pub(super) fn first_page_tree_report(&self, report: String) -> bool {
        let mut reports = self.page_tree_reports.lock_or_recover();
        if reports.contains(&report) {
            return false;
        }
        if reports.len() < PAGE_TREE_REPORT_CAP {
            return reports.insert(report);
        }
        if reports.insert(PAGE_TREE_REPORTS_SUPPRESSED.to_string()) {
            crate::diagnostics::diag_warn!(target: LOG_TARGET,
                cap = PAGE_TREE_REPORT_CAP,
                "further page-tree warnings for this document are suppressed"
            );
        }
        false
    }

    fn warn_page_tree_once(&self, message: String) {
        if self.first_page_tree_report(message.clone()) {
            crate::diagnostics::diag_warn!(target: LOG_TARGET, "{message}");
        }
    }

    /// Reports a page lookup that leaves the page tree for the scan, once per kind of failure.
    fn trace_page_tree_fallback(&self, error: &Error) {
        if self.first_page_tree_report(format!("traverse_page_tree {}", error.telemetry_code())) {
            trace_recoverable_pdf_error("traverse_page_tree", error);
        }
    }

    /// Recursively traverse page tree to find a specific page.
    ///
    /// PDF Spec: ISO 32000-1:2008, Section 7.7.3.3 - Page Objects
    /// Implements attribute inheritance for /Resources, /MediaBox, /CropBox, /Rotate.
    ///
    /// Inheritable attributes from parent Pages nodes are collected as we traverse down
    /// the tree. When a Page is found, inherited attributes are merged in (only if the
    /// Page doesn't already have them - child values override parent values).
    /// `Ok(None)` when the tree holds no such page; `damage` says whether the walk skipped a broken
    /// branch on the way, which may have held it, or found the root `/Count` larger than its leaves.
    fn get_page_from_tree(
        &self,
        node_ref: ObjectRef,
        target_index: usize,
        inherited: &mut HashMap<String, Object>,
        damage: &mut WalkDamage,
        generation: u64,
    ) -> Result<Option<Object>> {
        let mut walk = TreeWalk {
            current_index: 0,
            visited: HashSet::new(),
            damage: WalkDamage::default(),
            generation,
            recovery_epoch: self.object_recovery_epoch(),
        };
        let page = self.get_page_from_tree_inner(node_ref, target_index, inherited, &mut walk, 0);
        walk.distrust_counts_if_damaged(self, page.is_err());
        if matches!(page, Ok(None)) {
            self.remember_walked_leaves(&walk);
        }
        *damage = walk.damage;
        page
    }

    /// Keeps what a walk that reached the end of the tree found, so no later lookup past its last
    /// leaf walks the tree again: each such walk passes every entry of every `/Kids`, which a
    /// damaged tree can make far more numerous than its pages. ~keep
    fn remember_walked_leaves(&self, walk: &TreeWalk) {
        let mut cache = self.page_cache.lock_or_recover();
        if self.page_cache_generation() == walk.generation && self.object_recovery_epoch() == walk.recovery_epoch {
            cache.walked_leaves = Some((walk.current_index, walk.damage, walk.recovery_epoch));
        }
    }

    /// The damage the remembered walk found, when `page_index` is past its last leaf.
    fn walked_past_the_end(&self, page_index: usize) -> Option<WalkDamage> {
        let (leaves, damage, recovery_epoch) = self.page_cache.lock_or_recover().walked_leaves?;
        (recovery_epoch == self.object_recovery_epoch() && page_index >= leaves).then_some(damage)
    }

    /// Moves on when object-stream recovery replaces missing objects, which can change the tree.
    fn object_recovery_epoch(&self) -> usize {
        self.object_recovery_epoch.load(Ordering::Acquire)
    }

    /// `Ok(None)` means "the target page is not under this node" — an ordinary
    /// traversal outcome for a leaf that is not the target, or a `Pages` node whose
    /// kids were all tried. `Err` is reserved for a real fault: a load failure, a
    /// cycle, the depth limit, or a node that fails a structural check (not a
    /// dictionary, missing `/Type`, missing `/Kids`, an unknown node type); a kid
    /// that is not a reference is skipped and recorded in `walk`. GH#1798: before
    /// this split, "not found here" and "real fault" were the same `Err` variant, so
    /// the ordinary case logged as a warning once for every branch the walk passed —
    /// up to n(n-1)/2 times for an n-page flat tree. ~keep
    fn get_page_from_tree_inner(
        &self,
        node_ref: ObjectRef,
        target_index: usize,
        inherited: &mut HashMap<String, Object>,
        walk: &mut TreeWalk,
        depth: u32,
    ) -> Result<Option<Object>> {
        if depth >= MAX_PAGE_TREE_DEPTH {
            if self.first_page_tree_report(format!("depth limit {}", node_ref.id)) {
                crate::diagnostics::diag_warn!(target: LOG_TARGET,
                    object_id = node_ref.id,
                    max_depth = MAX_PAGE_TREE_DEPTH,
                    "page tree depth limit exceeded while resolving a page"
                );
            }
            return Err(Error::RecursionLimitExceeded(MAX_PAGE_TREE_DEPTH));
        }
        if !walk.visited.insert(node_ref) {
            return Err(Error::CircularReference(node_ref));
        }
        let node = self.load_object_shared(node_ref)?;
        let node_dict = match node.as_dict() {
            Some(d) => d,
            None => {
                self.warn_page_tree_once(format!(
                    "Page tree node {} is {} (expected Dictionary), skipping",
                    node_ref.id,
                    node.type_name()
                ));
                return Err(Error::InvalidPdf(format!(
                    "Page tree node {} is not a dictionary",
                    node_ref.id
                )));
            }
        };

        let node_type = page_tree_node_type(node_dict)
            .ok_or_else(|| Error::InvalidPdf("Page tree node /Type is not a name".to_string()))?;

        // No subtree is skipped by its /Count: an understated /Count would number the pages after it
        // differently from `get_page_ref`, the bulk walk and recovery, which all count the leaves the
        // tree holds (review of #3953). ~keep
        match node_type {
            "Page" => {
                if walk.current_index == target_index {
                    // Apply inherited attributes to this page
                    // PDF Spec: "If not present in the page dictionary, the value is inherited
                    // from an ancestor node in the page tree" ~keep
                    let mut page_dict = node_dict.clone();

                    // Inheritable attributes per PDF Spec Table 30:
                    // - Resources (required, can be inherited)
                    // - MediaBox (required, can be inherited)
                    // - CropBox (optional, can be inherited)
                    // - Rotate (optional, can be inherited) ~keep
                    let inheritable_attrs = ["Resources", "MediaBox", "CropBox", "Rotate"];

                    for attr_name in &inheritable_attrs {
                        if !page_dict
                            .get(*attr_name)
                            .is_some_and(|value| self.inheritable_value_is_resolvable(value))
                            && let Some(inherited_value) = inherited.get(*attr_name)
                        {
                            tracing::debug!(target: LOG_TARGET,
                                "Page {} inheriting /{} from ancestor Pages node",
                                target_index,
                                attr_name
                            );
                            page_dict.insert(attr_name.to_string(), inherited_value.clone());
                        }
                    }

                    Ok(Some(Object::Dictionary(page_dict)))
                } else {
                    walk.current_index += 1;
                    Ok(None)
                }
            }
            "Pages" => {
                let kids = match self.unwalked_page_kids(node_dict, &mut walk.visited) {
                    Some(k) => k,
                    None => {
                        self.warn_page_tree_once("Malformed PDF: Pages node missing /Kids array".to_string());
                        // Malformed PDF: Pages node has no /Kids array
                        // Gracefully return without error to allow other recovery paths
                        // The scanning method will find pages eventually ~keep
                        return Err(Error::InvalidPdf(
                            "Pages node missing /Kids array - try fallback method".to_string(),
                        ));
                    }
                };

                // This node's attributes apply to its subtree only: snapshot once per node and
                // restore after its kids, as `collect_all_pages` does, rather than copy per kid.
                // A kid hands `inherited` back unchanged whether it is found wanting or fails. ~keep
                let saved = inherited.clone();
                for attr_name in INHERITABLE_PAGE_ATTRIBUTES {
                    if let Some(attr_value) = node_dict
                        .get(attr_name)
                        .filter(|value| self.inheritable_value_is_resolvable(value))
                    {
                        inherited.insert(attr_name.to_string(), attr_value.clone());
                    }
                }

                let first_leaf = walk.current_index;
                for kid in kids.iter() {
                    let Some(kid_ref) = kid.as_reference() else {
                        walk.damage.skipped_branch = true;
                        self.warn_page_tree_once("Kid in /Kids array is not a reference, skipping".to_string());
                        continue;
                    };

                    match self.get_page_from_tree_inner(kid_ref, target_index, inherited, walk, depth + 1) {
                        Ok(Some(page)) => return Ok(Some(page)),
                        // Ordinary traversal: the target is not under this kid. GH#1798:
                        // this used to be an `Err` arm and logged here on every branch
                        // the walk passed, which is not a fault. ~keep
                        Ok(None) => continue,
                        Err(Error::CircularReference(obj_ref)) => {
                            walk.damage.skipped_branch = true;
                            self.warn_page_tree_once(format!(
                                "Circular reference in page tree at object {}, skipping",
                                obj_ref
                            ));
                            continue;
                        }
                        // GH#1755: RecursionLimitExceeded used to get its own arm here,
                        // but it only ever changed the log line (and the previous
                        // catch-all below logged nothing at all) — fold both into one
                        // arm with the same structured logging `count_pages_recursive`
                        // uses for its equivalent catch-all. ~keep
                        Err(error) => {
                            walk.damage.skipped_branch = true;
                            if self.first_page_tree_report(format!(
                                "skipped branch {} {:?}",
                                error.telemetry_code(),
                                error.telemetry_offset()
                            )) {
                                crate::diagnostics::diag_warn!(target: LOG_TARGET,
                                    error_code = error.telemetry_code(),
                                    error_offset = ?error.telemetry_offset(),
                                    "error walking to page in tree; skipping branch"
                                );
                            }
                            continue;
                        }
                    }
                }
                self.verify_subtree_count(node_dict, walk.current_index - first_leaf, walk.generation);
                walk.damage.overcounted |= depth == 0 && overstates(node_dict, walk.current_index);

                *inherited = saved;
                Ok(None)
            }
            _ => Err(Error::InvalidPdf(format!("Unknown page tree node type: {}", node_type))),
        }
    }

    /// Get the object reference for a page by index.
    ///
    /// This is used by outline and annotations to find page references.
    pub(crate) fn get_page_ref(&self, page_index: usize) -> Result<ObjectRef> {
        if self.page_limit.is_some_and(|count| page_index >= count) {
            return Err(Error::InvalidPdf(format!(
                "Page index {page_index} exceeds extraction range"
            )));
        }
        let catalog = self.catalog_shared()?;
        let catalog_dict = catalog.as_dict().ok_or_else(|| Error::InvalidObjectType {
            expected: "Dictionary".to_string(),
            found: catalog.type_name().to_string(),
        })?;

        let pages_ref = catalog_dict
            .get("Pages")
            .ok_or_else(|| Error::InvalidPdf("Catalog missing /Pages entry".to_string()))?
            .as_reference()
            .ok_or_else(|| Error::InvalidPdf("/Pages is not a reference".to_string()))?;

        let generation = self.page_cache_generation();
        if page_index >= LAZY_THRESHOLD
            && let Ok((page_ref, _)) = self.page_by_checked_counts(pages_ref, page_index, generation)
        {
            return Ok(page_ref);
        }

        // The same fallback `get_page_shared` takes, so a page it reads from a broken tree also has
        // a reference to render and annotate (#3923), including a page under a skipped missing or
        // looping kid (#3948). ~keep
        let (outcome, damage) = match self.walked_past_the_end(page_index) {
            Some(damage) => (Ok(()), damage),
            None => {
                let mut walk = TreeWalk {
                    current_index: 0,
                    visited: HashSet::new(),
                    damage: WalkDamage::default(),
                    generation,
                    recovery_epoch: self.object_recovery_epoch(),
                };
                let found = self.get_page_ref_recursive(pages_ref, page_index, &mut walk, 0);
                walk.distrust_counts_if_damaged(self, found.is_err());
                let outcome = match found {
                    Ok(Some(page_ref)) => return Ok(page_ref),
                    Ok(None) => {
                        self.remember_walked_leaves(&walk);
                        Ok(())
                    }
                    Err(error) => Err(error),
                };
                (outcome, walk.damage)
            }
        };
        let error = Self::page_tree_recovery_reason(outcome, damage, page_index)?;
        self.trace_page_tree_fallback(&error);
        self.page_ref_by_recovery(page_index)
    }

    /// Recursively find page reference in the page tree.
    ///
    /// `Ok(None)` means the target is not under this node (an ordinary leaf mismatch
    /// or an exhausted `Kids` array); `Err` is a real fault. Same shape as
    /// [`Self::get_page_from_tree_inner`] — see GH#1798. ~keep
    fn get_page_ref_recursive(
        &self,
        node_ref: ObjectRef,
        target_index: usize,
        walk: &mut TreeWalk,
        depth: u32,
    ) -> Result<Option<ObjectRef>> {
        if depth >= MAX_PAGE_TREE_DEPTH {
            if self.first_page_tree_report(format!("depth limit {}", node_ref.id)) {
                crate::diagnostics::diag_warn!(target: LOG_TARGET,
                    object_id = node_ref.id,
                    max_depth = MAX_PAGE_TREE_DEPTH,
                    "page tree depth limit exceeded while resolving a page reference"
                );
            }
            return Err(Error::RecursionLimitExceeded(MAX_PAGE_TREE_DEPTH));
        }
        if !walk.visited.insert(node_ref) {
            return Err(Error::CircularReference(node_ref));
        }
        let node = self.load_object_shared(node_ref)?;
        let node_dict = match node.as_dict() {
            Some(d) => d,
            None => {
                self.warn_page_tree_once(format!(
                    "Page tree node {} is {} (expected Dictionary), skipping",
                    node_ref.id,
                    node.type_name()
                ));
                return Err(Error::InvalidPdf(format!(
                    "Page tree node {} is not a dictionary",
                    node_ref.id
                )));
            }
        };

        let node_type =
            page_tree_node_type(node_dict).ok_or_else(|| Error::InvalidPdf("Node /Type is not a name".to_string()))?;

        match node_type {
            "Page" => {
                if walk.current_index == target_index {
                    Ok(Some(node_ref))
                } else {
                    walk.current_index += 1;
                    Ok(None)
                }
            }
            "Pages" => {
                let kids = self
                    .unwalked_page_kids(node_dict, &mut walk.visited)
                    .ok_or_else(|| Error::InvalidPdf("Pages node missing Kids".to_string()))?;

                let first_leaf = walk.current_index;
                for kid_obj in kids.iter() {
                    let Some(kid_ref) = kid_obj.as_reference() else {
                        walk.damage.skipped_branch = true;
                        continue;
                    };
                    match self.get_page_ref_recursive(kid_ref, target_index, walk, depth + 1) {
                        Ok(Some(page_ref)) => return Ok(Some(page_ref)),
                        Ok(None) => continue,
                        Err(_) => walk.damage.skipped_branch = true,
                    }
                }
                self.verify_subtree_count(node_dict, walk.current_index - first_leaf, walk.generation);
                walk.damage.overcounted |= depth == 0 && overstates(node_dict, walk.current_index);

                Ok(None)
            }
            _ => Err(Error::InvalidPdf(format!("Unknown node type: {}", node_type))),
        }
    }

    /// The index of every page, numbered as [`Self::page_index_of_ref`] numbers them, from one
    /// walk of the tree for callers that look up many references.
    pub(crate) fn page_indices_by_ref(&self) -> HashMap<ObjectRef, usize> {
        let (tree, damaged) = self.tree_page_refs();
        // The recovered list starts with the pages the tree reaches, in tree order. ~keep
        let refs = if damaged {
            self.recovered_page_refs()
        } else {
            Arc::new(tree)
        };
        let count = self.page_count().unwrap_or(refs.len());
        let count = self.page_limit.map_or(count, |limit| count.min(limit));
        let mut indices = HashMap::with_capacity(refs.len().min(count));
        for (index, page_ref) in refs.iter().enumerate().take(count) {
            indices.entry(*page_ref).or_insert(index);
        }
        indices
    }

    /// The leaf positions of one walk of the tree, shared by every reference lookup until
    /// `authenticate` replaces the page cache or object recovery publishes a missing object.
    fn leaf_index(&self) -> Arc<LeafIndex> {
        let epoch = self.object_recovery_epoch();
        if let Some(index) = &self.page_cache.lock_or_recover().leaf_index
            && index.epoch == epoch
        {
            return Arc::clone(index);
        }
        // The walk takes the page cache lock itself, so it runs unlocked. ~keep
        let generation = self.page_cache_generation();
        let (tree, damaged) = self.tree_page_refs();
        let mut positions = HashMap::with_capacity(tree.len());
        for (position, leaf) in tree.into_iter().enumerate() {
            positions.entry(leaf).or_insert(position);
        }
        let index = Arc::new(LeafIndex {
            positions,
            damaged,
            epoch,
        });
        let mut cache = self.page_cache.lock_or_recover();
        if self.page_cache_generation() == generation {
            cache.leaf_index = Some(Arc::clone(&index));
        }
        index
    }

    /// 0-based page-tree position of a page object: the inverse of [`Self::get_page_ref`].
    ///
    /// Numbers the leaves the tree reaches as the per-page walks do, and on a damaged tree
    /// falls back to the same recovered page list they do, so a link, bookmark or tagged `/Pg`
    /// lands on the page `get_page_ref` names. On an intact tree a page whose object is not in the
    /// tree is an error, never a guess — a plausible-but-wrong page number is worse than no
    /// destination. A recovered page at or past [`Self::page_count`], such as an orphan beyond an
    /// overstated `/Count`, has no index either; a leaf the tree holds keeps its leaf number.
    pub(crate) fn page_index_of_ref(&self, page_ref: ObjectRef) -> Result<usize> {
        let leaves = self.leaf_index();
        let index = match leaves.positions.get(&page_ref) {
            Some(index) => Some(*index),
            None if leaves.damaged => self
                .recovered_page_refs()
                .iter()
                .position(|candidate| *candidate == page_ref)
                .filter(|index| self.page_count().ok().is_none_or(|count| *index < count)),
            None => None,
        };
        index
            .filter(|index| self.page_limit.is_none_or(|count| *index < count))
            .ok_or_else(|| Error::InvalidPdf(format!("object {} is not a page in the page tree", page_ref.id)))
    }
}

/// Pages read by index, and the cache generation the bulk walk last ran under. `authenticate`
/// replaces it with a fresh one when it moves the generation on.
#[derive(Default)]
pub(super) struct PageCache {
    pages: HashMap<usize, Arc<Object>>,
    /// The generation whose bulk walk has been claimed. Any other value, including one from
    /// before `authenticate` moved the generation on, means the walk is still due.
    pub(super) populated: Option<u64>,
    /// A walk found a `Pages` node whose leaves differ from its `/Count`: number by leaves only.
    pub(super) counts_untrusted: bool,
    /// Indices whose cached page was found by `/Count` descent, dropped when counts are distrusted.
    counted: HashSet<usize>,
    /// `Pages` nodes whose kids' counts were checked against the node's `/Count`.
    checked_kids: HashMap<ObjectRef, CheckedKids>,
    /// The node that each indirect `/Kids` array was checked under.
    checked_kid_arrays: HashMap<ObjectRef, ObjectRef>,
    /// The leaves a page walk that reached the end of the tree passed, what it found wrong, and
    /// the object-recovery epoch it walked under.
    walked_leaves: Option<(usize, WalkDamage, usize)>,
    /// The reverse of the leaf walk, kept so reference lookups do not each walk the tree.
    leaf_index: Option<Arc<LeafIndex>>,
}

/// Each leaf the tree reaches mapped to its position, whether a branch was skipped, and the
/// object-recovery epoch the walk started under.
struct LeafIndex {
    positions: HashMap<ObjectRef, usize>,
    damaged: bool,
    epoch: usize,
}

/// Each kid of a `Pages` node, the pages it holds, and whether it is itself a page.
type CheckedKids = Arc<[(ObjectRef, usize, bool)]>;

/// A page-tree node's `/Count` as a page total.
fn declared_count(dict: &HashMap<String, Object>) -> std::result::Result<usize, CountsRefused> {
    dict.get("Count")
        .and_then(Object::as_integer)
        .and_then(|count| usize::try_from(count).ok())
        .ok_or(CountsRefused::Untrusted)
}

/// Whether a node's `/Count` is larger than the `leaves` a walk found under it.
fn overstates(dict: &HashMap<String, Object>, leaves: usize) -> bool {
    declared_count(dict).is_ok_and(|declared| declared > leaves)
}

/// Why a `/Count` descent gave no page.
enum CountsRefused {
    /// The index is past the root's `/Count`.
    PastTheEnd,
    /// The counts on the path do not describe the leaves.
    Untrusted,
}

impl PageCache {
    pub(super) fn is_populated(&self, generation: u64) -> bool {
        self.populated == Some(generation)
    }
}

impl std::ops::Deref for PageCache {
    type Target = HashMap<usize, Arc<Object>>;

    fn deref(&self) -> &Self::Target {
        &self.pages
    }
}

impl std::ops::DerefMut for PageCache {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.pages
    }
}

/// Pages read before the bulk page-tree walk runs, and the first index looked up by `/Count`
/// descent: below it a walk over the leaves before the page is cheap and numbers pages by leaves,
/// while checking a wide node's kids for the descent would load every one of them. ~keep
const LAZY_THRESHOLD: usize = 64;

/// Attributes a page inherits from its nearest ancestor that sets one (ISO 32000-1 Table 30).
const INHERITABLE_PAGE_ATTRIBUTES: [&str; 4] = ["Resources", "MediaBox", "CropBox", "Rotate"];

// Object scans for unreachable pages and bulk page-tree walks this thread ran, so a test can count
// the work a run of lookups does without timing it. ~keep
#[cfg(test)]
thread_local! {
    pub(super) static PAGE_OBJECT_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static BULK_PAGE_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static LEAF_REF_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The state the bulk walk that fills the page cache carries down the tree.
struct BulkWalk {
    /// Pages cached so far, and the index of the next.
    page_index: usize,
    visited: HashSet<ObjectRef>,
    /// The page-cache generation the walk started under.
    generation: u64,
}

/// The state the walk listing every leaf reference carries down the tree.
struct LeafRefWalk {
    leaf_limit: usize,
    visited: HashSet<ObjectRef>,
    /// Whether a branch failed and was skipped.
    damaged: bool,
    /// The page-cache generation the walk started under.
    generation: u64,
}

/// The state one page walk carries down the tree.
struct TreeWalk {
    /// Leaf pages passed so far.
    current_index: usize,
    visited: HashSet<ObjectRef>,
    damage: WalkDamage,
    /// The page-cache generation the walk started under.
    generation: u64,
    /// The object-recovery epoch the walk started under.
    recovery_epoch: usize,
}

/// What a page walk found wrong with the tree on its way, so a page may be missing from it.
#[derive(Clone, Copy, Default)]
struct WalkDamage {
    /// A branch failed and was skipped.
    skipped_branch: bool,
    /// The walk finished the root and found fewer leaves than its `/Count` (#3969).
    overcounted: bool,
}

impl TreeWalk {
    /// A walk that skipped a branch, or failed, saw leaves the `/Count`s may still count.
    fn distrust_counts_if_damaged(&self, document: &PdfDocument, failed: bool) {
        if self.damage.skipped_branch || failed {
            document.distrust_page_counts(self.generation);
        }
    }
}

/// How many distinct page-tree warnings one document logs before suppressing the rest.
pub(super) const PAGE_TREE_REPORT_CAP: usize = 256;
const PAGE_TREE_REPORTS_SUPPRESSED: &str = "\0suppressed";

/// A page-tree node's kind: its /Type name, or when /Type is absent (a common
/// producer defect) `Pages` for a node with /Kids and `Page` otherwise.
pub(super) fn page_tree_node_type(dict: &HashMap<String, Object>) -> Option<&str> {
    match dict.get("Type") {
        None => Some(if dict.contains_key("Kids") { "Pages" } else { "Page" }),
        Some(value) => value.as_name(),
    }
}

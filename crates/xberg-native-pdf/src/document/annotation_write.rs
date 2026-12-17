//! Incremental-update writer for polygon annotations.
//!
//! Split from the parent annotation module for file size; a child module's
//! `impl` is the same inherent impl and sees the parent's private items.

use super::*;
use crate::annotations::PolygonAnnotation;

/// Appending a polygon annotation to an existing document.
impl PdfDocument {
    /// Append a Polygon annotation to one page and return the complete PDF bytes.
    ///
    /// The original bytes are preserved verbatim; the page dictionary is
    /// rewritten as a single incremental-update object with the new annotation
    /// reference appended to `/Annots`, and a new xref section plus trailer is
    /// added. Every other object, the document's `/Root`, `/Info`, `/ID` and any
    /// existing incremental updates stay untouched.
    ///
    /// The supplied measure dictionary is copied onto the annotation, so a
    /// measured takeoff tool that opens the result keeps the scale. Encrypted
    /// documents are rejected rather than written unencrypted: without a
    /// re-encryption pass the output would not open in the source document's
    /// context.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Unsupported`] for an encrypted document, and
    /// [`Error::InvalidPdf`] when the page, page dictionary, trailer or
    /// `/Annots` array is unusable, the source has no readable `startxref`, or
    /// the annotation geometry is not representable (fewer than three vertices,
    /// a non-finite vertex or `/Rect`, or a colour component outside
    /// `0.0..=1.0`).
    pub fn append_polygon_annotation(&self, page_index: usize, annotation: &PolygonAnnotation) -> Result<Vec<u8>> {
        self.append_polygon_annotations(&[(page_index, annotation)])
    }

    /// Append several Polygon annotations in one incremental update and return the
    /// complete PDF bytes.
    ///
    /// Each entry is a zero-based page index and the annotation to add to that
    /// page. The source bytes are copied once, each touched page dictionary is
    /// rewritten once, and one xref section plus trailer covers every new object.
    /// Annotations for one page keep their order in `/Annots`. An empty slice
    /// returns the source bytes unchanged.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::append_polygon_annotation`], plus
    /// [`Error::InvalidPdf`] when the object numbers would overflow or two
    /// annotated pages share an object number under different generations.
    /// Nothing is written unless every entry is valid.
    pub fn append_polygon_annotations(&self, annotations: &[(usize, &PolygonAnnotation)]) -> Result<Vec<u8>> {
        use crate::object::ObjectRef;
        use crate::redaction::serialize::serialize_object;

        if self.is_encrypted() {
            return Err(crate::error::Error::Unsupported(
                "appending an annotation to an encrypted PDF is not supported".to_string(),
            ));
        }
        let pages = self.group_by_page(annotations)?;
        let Some(&(highest_page_id, _)) = pages.keys().next_back() else {
            return Ok(self.source_bytes.to_vec());
        };

        let trailer_dict = self
            .trailer
            .as_dict()
            .ok_or_else(|| crate::error::Error::InvalidPdf("the trailer is not a dictionary".to_string()))?;
        // Every page is resolved before any number is allocated: `/Size` can be stale and the xref
        // can omit an `/Annots` array or entry, so what the pages reference bounds the new numbers
        // too. An object the xref omits can also sit behind a nested dictionary or an indirect
        // array, so every object header the file holds bounds them as well. ~keep
        let updates = pages
            .into_iter()
            .map(|((page_id, generation), additions)| {
                self.load_page_update(ObjectRef::new(page_id, generation), additions)
            })
            .collect::<Result<Vec<_>>>()?;
        let highest_id = updates
            .iter()
            .map(PageUpdate::highest_referenced_id)
            .chain(self.all_object_ids().last().copied())
            .chain(Some(self.highest_scanned_object_id()))
            .fold(highest_page_id, u32::max);
        let (first_annotation_id, next_size) = new_object_numbers(trailer_dict, highest_id, annotations.len())?;

        // The new xref must chain to the previous one. Without `/Prev` the
        // rewritten page objects would be the only reachable definitions and every
        // other object would read as free, so a source whose startxref cannot be
        // located is rejected instead of written as an invalid file. ~keep
        let previous_xref = last_startxref_offset(&self.source_bytes)
            .filter(|offset| *offset > 0)
            .ok_or_else(|| {
                crate::error::Error::InvalidPdf(
                    "the source PDF has no readable startxref offset to chain from".to_string(),
                )
            })?;
        // Headroom for the newline, the new objects and the xref section, so a small update does
        // not reallocate and copy the whole source a second time. A large batch, long
        // `/Contents` or a large page dictionary can exceed it and reallocate. ~keep
        let mut output = Vec::with_capacity(self.source_bytes.len() + APPEND_HEADROOM);
        output.extend_from_slice(&self.source_bytes);
        if !output.ends_with(b"\n") {
            output.push(b'\n');
        }
        // Each entry carries its real generation: a page whose object has a
        // non-zero generation must read back as in use under that generation. ~keep
        let mut entries: Vec<(u32, u16, u64)> = Vec::with_capacity(annotations.len() + updates.len());
        let mut annotation_id = first_annotation_id;
        for update in updates {
            write_page_update(&mut output, &mut entries, update, &mut annotation_id);
        }

        entries.sort_by_key(|(id, _, _)| *id);
        entries.dedup_by_key(|(id, _, _)| *id);
        write_xref_and_trailer(
            &mut output,
            &entries,
            next_size,
            previous_xref,
            trailer_dict,
            &serialize_object,
        );
        Ok(output)
    }

    /// Validate every entry and group the annotations by the page object that takes them.
    fn group_by_page<'a>(
        &self,
        annotations: &[(usize, &'a PolygonAnnotation)],
    ) -> Result<std::collections::BTreeMap<(u32, u16), Vec<&'a PolygonAnnotation>>> {
        // Grouped by page object, not page index, so no page is rewritten twice. ~keep
        let mut pages = std::collections::BTreeMap::<(u32, u16), Vec<&PolygonAnnotation>>::new();
        for &(page_index, annotation) in annotations {
            validate_annotation(annotation)?;
            let page_ref = self.get_page_ref(page_index)?;
            pages
                .entry((page_ref.id, page_ref.generation))
                .or_default()
                .push(annotation);
        }
        // One xref section holds one entry per object number, so two generations of a number
        // cannot both be rewritten. ~keep
        if pages
            .keys()
            .zip(pages.keys().skip(1))
            .any(|(left, right)| left.0 == right.0)
        {
            return Err(crate::error::Error::InvalidPdf(
                "the annotated pages use two generations of one object number".to_string(),
            ));
        }
        Ok(pages)
    }

    /// Resolve one touched page's dictionary and `/Annots` entries.
    fn load_page_update<'a>(
        &self,
        page_ref: crate::object::ObjectRef,
        additions: Vec<&'a PolygonAnnotation>,
    ) -> Result<PageUpdate<'a>> {
        let page_obj = self.load_object_shared(page_ref)?;
        let dict = page_obj
            .as_dict()
            .ok_or_else(|| crate::error::Error::InvalidPdf("page object is not a dictionary".to_string()))?
            .clone();
        let annots = self.existing_annots(&dict)?;
        Ok(PageUpdate {
            page_ref,
            dict,
            annots,
            additions,
        })
    }

    /// The page's current `/Annots` entries, resolved when the array is indirect.
    fn existing_annots(
        &self,
        page_dict: &std::collections::HashMap<String, crate::object::Object>,
    ) -> Result<Vec<crate::object::Object>> {
        use crate::object::Object;

        match page_dict.get("Annots") {
            Some(Object::Array(array)) => Ok(array.clone()),
            Some(Object::Reference(reference)) => match self.load_object(*reference)? {
                Object::Array(array) => Ok(array),
                _ => Err(crate::error::Error::InvalidPdf(
                    "the page's /Annots reference does not hold an array".to_string(),
                )),
            },
            Some(Object::Null) | None => Ok(Vec::new()),
            Some(_) => Err(crate::error::Error::InvalidPdf(
                "the page's /Annots entry is not an array".to_string(),
            )),
        }
    }
}

/// One page to rewrite and the annotations it takes.
struct PageUpdate<'a> {
    page_ref: crate::object::ObjectRef,
    dict: std::collections::HashMap<String, crate::object::Object>,
    annots: Vec<crate::object::Object>,
    additions: Vec<&'a PolygonAnnotation>,
}

impl PageUpdate<'_> {
    /// The highest object number the page's dictionary values, its `/Annots` array or one of its
    /// entries uses. A page's `/Contents` can name a stream the xref omits, which a new number must
    /// not replace.
    fn highest_referenced_id(&self) -> u32 {
        use crate::object::Object;

        let direct = self.dict.values().flat_map(|value| match value {
            Object::Array(items) => items.iter().collect::<Vec<_>>(),
            other => vec![other],
        });
        self.annots
            .iter()
            .chain(direct)
            .filter_map(Object::as_reference)
            .map(|reference| reference.id)
            .max()
            .unwrap_or(0)
    }
}

/// Append one page's new annotation objects and its rewritten dictionary, recording their xref entries.
fn write_page_update(
    output: &mut Vec<u8>,
    entries: &mut Vec<(u32, u16, u64)>,
    update: PageUpdate<'_>,
    annotation_id: &mut u32,
) {
    use crate::object::{Object, ObjectRef};
    use crate::redaction::serialize::serialize_object;

    let PageUpdate {
        page_ref,
        mut dict,
        mut annots,
        additions,
    } = update;
    for annotation in additions {
        let dictionary = Object::Dictionary(polygon_dictionary(annotation, page_ref));
        let offset = write_indirect_object(output, *annotation_id, 0, &dictionary, &serialize_object);
        entries.push((*annotation_id, 0, offset));
        annots.push(Object::Reference(ObjectRef::new(*annotation_id, 0)));
        *annotation_id += 1;
    }
    dict.insert("Annots".to_string(), Object::Array(annots));
    let offset = write_indirect_object(
        output,
        page_ref.id,
        page_ref.generation,
        &Object::Dictionary(dict),
        &serialize_object,
    );
    entries.push((page_ref.id, page_ref.generation, offset));
}

/// The first free object number for `count` new annotations, and the trailer `/Size` that follows them.
fn new_object_numbers(
    trailer: &std::collections::HashMap<String, crate::object::Object>,
    highest_id: u32,
    count: usize,
) -> Result<(u32, u32)> {
    let size = trailer
        .get("Size")
        .and_then(crate::object::Object::as_integer)
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(0);
    let first = size.max(highest_id.saturating_add(1)).max(1);
    let next_size = u32::try_from(count)
        .ok()
        .and_then(|count| first.checked_add(count))
        .ok_or_else(|| crate::error::Error::InvalidPdf("the PDF has no free object numbers".to_string()))?;
    Ok((first, next_size))
}

/// Build the annotation object for one validated polygon on `page_ref`.
fn polygon_dictionary(
    annotation: &PolygonAnnotation,
    page_ref: crate::object::ObjectRef,
) -> std::collections::HashMap<String, crate::object::Object> {
    use std::collections::HashMap;

    use crate::object::{Object, encode_pdf_text_string};

    let rect = annotation.rect.unwrap_or_else(|| polygon_rect(&annotation.vertices));
    let mut annot_dict: HashMap<String, Object> = HashMap::new();
    annot_dict.insert("Type".to_string(), Object::Name("Annot".to_string()));
    annot_dict.insert("Subtype".to_string(), Object::Name("Polygon".to_string()));
    annot_dict.insert(
        "Rect".to_string(),
        Object::Array(rect.iter().map(|value| Object::Real(*value)).collect()),
    );
    annot_dict.insert(
        "Vertices".to_string(),
        Object::Array(
            annotation
                .vertices
                .iter()
                .flat_map(|[x, y]| [Object::Real(*x), Object::Real(*y)])
                .collect(),
        ),
    );
    // Print flag (bit 3): the annotation is part of the printable page.
    annot_dict.insert("F".to_string(), Object::Integer(4));
    annot_dict.insert("P".to_string(), Object::Reference(page_ref));
    if let Some(contents) = &annotation.contents {
        annot_dict.insert("Contents".to_string(), Object::String(encode_pdf_text_string(contents)));
    }
    if let Some(subject) = &annotation.subject {
        annot_dict.insert("Subj".to_string(), Object::String(encode_pdf_text_string(subject)));
    }
    if let Some(color) = &annotation.color {
        annot_dict.insert(
            "C".to_string(),
            Object::Array(color.iter().map(|value| Object::Real(*value)).collect()),
        );
    }
    if let Some(measure) = &annotation.measure {
        annot_dict.insert("Measure".to_string(), measure_to_object(measure));
    }
    annot_dict
}

/// Spare capacity reserved after the source bytes for one incremental update.
const APPEND_HEADROOM: usize = 64 * 1024;

/// Reject a polygon whose geometry the PDF cannot represent.
///
/// A `NaN` or infinite coordinate would be serialised verbatim and make the
/// annotation unreadable, and a colour component outside `0.0..=1.0` violates
/// the device colour space, so both are refused at the boundary.
fn validate_annotation(annotation: &PolygonAnnotation) -> Result<()> {
    if annotation.vertices.len() < 3 {
        return Err(crate::error::Error::InvalidPdf(format!(
            "a Polygon annotation needs at least three vertices, got {}",
            annotation.vertices.len()
        )));
    }
    if let Some([x, y]) = annotation
        .vertices
        .iter()
        .copied()
        .find(|[x, y]| !x.is_finite() || !y.is_finite())
    {
        return Err(crate::error::Error::InvalidPdf(format!(
            "Polygon annotation vertices must be finite, got ({x}, {y})"
        )));
    }
    if let Some([x0, y0, x1, y1]) = annotation.rect
        && ![x0, y0, x1, y1].iter().all(|value| value.is_finite())
    {
        return Err(crate::error::Error::InvalidPdf(
            "the Polygon annotation Rect must be finite".to_string(),
        ));
    }
    if let Some(component) = annotation
        .color
        .iter()
        .flatten()
        .copied()
        .find(|value| !value.is_finite() || !(0.0..=1.0).contains(value))
    {
        return Err(crate::error::Error::InvalidPdf(format!(
            "Polygon annotation colour components must lie in 0.0..=1.0, got {component}"
        )));
    }
    Ok(())
}

/// Tight bounding box of a polygon, ordered `[x0, y0, x1, y1]`.
fn polygon_rect(vertices: &[[f64; 2]]) -> [f64; 4] {
    let mut rect = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for [x, y] in vertices {
        rect[0] = rect[0].min(*x);
        rect[1] = rect[1].min(*y);
        rect[2] = rect[2].max(*x);
        rect[3] = rect[3].max(*y);
    }
    if rect.iter().all(|value| value.is_finite()) {
        rect
    } else {
        [0.0, 0.0, 0.0, 0.0]
    }
}

/// Build the PDF `/Measure` dictionary from the public measure shape.
fn measure_to_object(measure: &crate::annotations::MeasureDictionary) -> crate::object::Object {
    use std::collections::HashMap;

    use crate::object::Object;

    let number_array = |values: &Option<Vec<f64>>| {
        values
            .as_ref()
            .map(|values| Object::Array(values.iter().map(|value| Object::Real(*value)).collect()))
    };
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert("Type".to_string(), Object::Name("Measure".to_string()));
    if let Some(subtype) = &measure.subtype {
        dict.insert("Subtype".to_string(), Object::Name(subtype.clone()));
    }
    if let Some(ratio) = &measure.scale_ratio {
        dict.insert(
            "R".to_string(),
            Object::String(crate::object::encode_pdf_text_string(ratio)),
        );
    }
    for (key, value) in [
        ("X", number_array(&measure.x)),
        ("Y", number_array(&measure.y)),
        ("D", number_array(&measure.distance)),
        ("A", number_array(&measure.area)),
        ("T", number_array(&measure.angle)),
        ("S", number_array(&measure.slope)),
    ] {
        if let Some(value) = value {
            dict.insert(key.to_string(), value);
        }
    }
    if let Some(origin) = &measure.origin {
        dict.insert("O".to_string(), Object::Name(origin.clone()));
    }
    Object::Dictionary(dict)
}

/// Write one indirect object and return its byte offset.
fn write_indirect_object(
    output: &mut Vec<u8>,
    id: u32,
    generation: u16,
    object: &crate::object::Object,
    serialize: &dyn Fn(&mut Vec<u8>, &crate::object::Object),
) -> u64 {
    let offset = output.len() as u64;
    output.extend_from_slice(format!("{id} {generation} obj\n").as_bytes());
    serialize(output, object);
    output.extend_from_slice(b"\nendobj\n");
    offset
}

/// Append a classic xref table and trailer for the objects rewritten above.
fn write_xref_and_trailer(
    output: &mut Vec<u8>,
    entries: &[(u32, u16, u64)],
    size: u32,
    previous_xref: u64,
    trailer: &std::collections::HashMap<String, crate::object::Object>,
    serialize: &dyn Fn(&mut Vec<u8>, &crate::object::Object),
) {
    use std::collections::HashMap;

    use crate::object::Object;

    let xref_offset = output.len() as u64;
    output.extend_from_slice(b"xref\n");

    let mut index = 0;
    while index < entries.len() {
        let start = entries[index].0;
        let mut end = start;
        while index + 1 < entries.len() && entries[index + 1].0 == end.saturating_add(1) {
            index += 1;
            end = entries[index].0;
        }
        output.extend_from_slice(format!("{} {}\n", start, end - start + 1).as_bytes());
        for &(_, generation, offset) in &entries[index - (end - start) as usize..=index] {
            output.extend_from_slice(format!("{offset:010} {generation:05} n \n").as_bytes());
        }
        index += 1;
    }

    let mut trailer_dict: HashMap<String, Object> = HashMap::new();
    for key in ["Root", "Info", "ID"] {
        if let Some(value) = trailer.get(key) {
            trailer_dict.insert(key.to_string(), value.clone());
        }
    }
    trailer_dict.insert("Size".to_string(), Object::Integer(i64::from(size)));
    trailer_dict.insert("Prev".to_string(), Object::Integer(previous_xref as i64));

    output.extend_from_slice(b"trailer\n");
    serialize(output, &Object::Dictionary(trailer_dict));
    output.extend_from_slice(format!("\nstartxref\n{xref_offset}\n%%EOF\n").as_bytes());
}

/// Read the last `startxref` offset in the source bytes.
fn last_startxref_offset(source: &[u8]) -> Option<u64> {
    let needle = b"startxref";
    let start = source.len().saturating_sub(1024 * 1024);
    let window = &source[start..];
    let position = window.windows(needle.len()).rposition(|slice| slice == needle)?;
    let digits = &window[position + needle.len()..];
    let text = std::str::from_utf8(digits).ok()?;
    let number: String = text.trim_start().chars().take_while(char::is_ascii_digit).collect();
    number.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_without_startxref_has_no_trailer_offset() {
        assert_eq!(
            last_startxref_offset(b"%PDF-1.6\nxref\n0 1\ntrailer\n<< /Size 1 >>\n"),
            None
        );
    }

    #[test]
    fn the_last_startxref_offset_wins_in_an_incremental_file() {
        let source = b"%PDF-1.6\nstartxref\n10\n%%EOF\n1 0 obj\n<< >>\nendobj\nstartxref\n42\n%%EOF\n";
        assert_eq!(last_startxref_offset(source), Some(42));
    }

    #[test]
    fn the_annots_array_reference_bounds_the_highest_number_alongside_its_entries() {
        use crate::object::{Object, ObjectRef};

        let mut dict = std::collections::HashMap::new();
        dict.insert("Annots".to_string(), Object::Reference(ObjectRef::new(9, 0)));
        let update = PageUpdate {
            page_ref: ObjectRef::new(3, 0),
            dict,
            annots: vec![Object::Reference(ObjectRef::new(5, 0))],
            additions: Vec::new(),
        };
        assert_eq!(update.highest_referenced_id(), 9);
    }
}

//! Derivation pipeline: converts `InternalDocument` → `DocumentStructure` + `ExtractedDocument`.
//!
//! This module bridges the internal flat document representation produced by extractors
//! and the public-facing types consumed by callers. It handles:
//!
//! - **Relationship resolution**: `RelationshipTarget::Key` → `RelationshipTarget::Index`
//! - **Tree reconstruction**: Flat elements → hierarchical `DocumentStructure`
//! - **Content string derivation**: Concatenation of text-carrying elements
//! - **ExtractedDocument assembly**: Combining all outputs into the final result

use std::borrow::Cow;

use ahash::AHashMap;

use crate::types::document_structure::{
    DocumentNode, DocumentRelationship, DocumentStructure, GridCell, NodeContent, NodeId, NodeIndex, TableGrid,
};
use crate::types::extraction::{ExtractedDocument, ExtractionMethod};
use crate::types::internal::{
    ADMONITION_BLOCKS_ATTRIBUTE, ElementKind, InternalDocument, InternalElement, PICTURE_PLACEHOLDER_ATTRIBUTE,
    RelationshipTarget,
};
use crate::types::tables::{Table, native_grid_matches_table, validated_table_grid_occupancy};
use std::sync::Arc;

mod formulas;
#[cfg(feature = "ocr-pipeline")]
mod ocr_document;
mod pages;
pub(crate) mod surfaces;
use formulas::derive_formulas;
pub(crate) use formulas::strip_math_delimiters;
#[cfg(any(feature = "xml", all(feature = "pdf", feature = "formula-recognition")))]
pub(crate) use formulas::tag_equation;
#[cfg(feature = "ocr-pipeline")]
pub(crate) use ocr_document::adopt_public_ocr_document;
#[cfg(pdf_ocr)]
pub(crate) use ocr_document::is_invalid_public_ocr_document;
#[cfg(all(
    test,
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "bundle-tessdata-eng",
    not(target_arch = "wasm32")
))]
pub(crate) use pages::FINAL_OCR_REPLAY;
pub(crate) use pages::build_ocr_elements;
#[cfg(test)]
use pages::build_pages;
use pages::derive_pages;
#[cfg(feature = "quality")]
pub(crate) use pages::drop_unusable_page_boundaries;
pub(crate) use pages::reconcile_page_boundaries;
#[cfg(pdf_ocr)]
pub(crate) use pages::render_plain_page_elements;
#[cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
pub(crate) use pages::render_plain_selected_pages;
#[cfg(pdf_ocr)]
pub(crate) use pages::source_short_circuits_ocr_page_text;

/// Add the OCR text of a picture to the prebuilt content of its page, if the document has one.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
pub(crate) fn append_page_picture_text(
    prebuilt_pages: &mut Option<Vec<crate::types::PageContent>>,
    ocr_text_pages: &mut Vec<u32>,
    page_number: u32,
    text: &str,
) {
    let Some(page) = prebuilt_pages
        .as_mut()
        .and_then(|pages| pages.iter_mut().find(|page| page.page_number == page_number))
    else {
        return;
    };
    if !page.content.is_empty() {
        page.content.push_str("\n\n");
    }
    page.content.push_str(text);
    if !ocr_text_pages.contains(&page_number) {
        ocr_text_pages.push(page_number);
    }
}

/// Whether a backend contributed its own page structure: a public `DocumentStructure`, or a
/// crate-built OCR document marked as adopted (the VLM backend's parsed Markdown, whose tables
/// and lists the public structure cannot express). Such a document is kept as built instead of
/// being rebuilt from the transcript. ~keep
#[cfg(any(feature = "ocr", pdf_ocr))]
pub(crate) fn has_ocr_structure(result: &ExtractedDocument) -> bool {
    result.document.is_some()
        || result
            .ocr_internal_document
            .as_ref()
            .is_some_and(is_adopted_ocr_document)
}

#[cfg(any(feature = "ocr", pdf_ocr))]
pub(crate) fn is_adopted_ocr_document(document: &InternalDocument) -> bool {
    document.adopted_ocr_document
}

/// Copy the tables of a marked OCR document into the public `tables` of a result that holds them
/// only there, so a result stored whole on an embedded image (`ExtractedImage::ocr_result`) still
/// lists them. A result that already lists tables is left alone. ~keep
#[cfg(any(feature = "ocr", pdf_ocr))]
pub(crate) fn backfill_public_tables(result: &mut ExtractedDocument) {
    if result.tables.is_empty()
        && let Some(document) = result
            .ocr_internal_document
            .as_ref()
            .filter(|d| is_adopted_ocr_document(d))
    {
        result.tables = document.tables.iter().cloned().map(Arc::new).collect();
    }
}

#[cfg(all(feature = "pdf", feature = "ocr", feature = "layout-detection"))]
pub(crate) fn proof_5749_grid(stage: &str, slot: usize, table: &Table) {
    if std::env::var_os("XBERG_PROOF_5749_PUBLISHERS").is_none() {
        return;
    }
    use sha2::{Digest, Sha256};

    let origin = if table.ocr_read.layout_words().is_some() {
        "layout"
    } else if table.ocr_read.backend_read().is_some() {
        "backend"
    } else {
        "unattributed"
    };
    let frame = table
        .bounding_box
        .map(|bbox| [bbox.x0, bbox.y0, bbox.x1, bbox.y1].map(f64::to_bits));
    let Ok(data) = serde_json::to_vec(&(table.page_number, frame, &table.cells)) else {
        return;
    };
    let digest = hex::encode(Sha256::digest(data));
    let rows = table.cells.len();
    let cols = table.cells.iter().map(Vec::len).max().unwrap_or_default();
    let framed = frame.is_some();
    eprintln!(
        "proof5749 stage={stage} slot={slot} page={} rows={rows} cols={cols} framed={framed} origin={origin} sha={digest}",
        table.page_number
    );
}

/// Drop the OCR read that each table carries to the page assembly, which is over here. A table of a
/// prebuilt page and its equal in `doc.tables` both lose it, so they still compare equal. ~keep
fn drop_table_reads(doc: &mut InternalDocument) {
    for table in &mut doc.tables {
        table.ocr_read.0 = None;
    }
    let pages = doc.prebuilt_pages.iter_mut().flatten();
    for table in pages.flat_map(|page| page.tables.iter_mut()) {
        if table.ocr_read.0.is_some() {
            Arc::make_mut(table).ocr_read.0 = None;
        }
    }
}

#[cfg(feature = "pdf")]
fn layout_table_position_key(table: &Table) -> Option<(u32, [u64; 4])> {
    let bbox = table.bounding_box?;
    let coordinates = [bbox.x0, bbox.y0, bbox.x1, bbox.y1];
    // Match exact coordinate equality, including either sign of zero.
    (!coordinates.into_iter().any(f64::is_nan)).then(|| {
        (
            table.page_number,
            coordinates.map(|coordinate| if coordinate == 0.0 { 0 } else { coordinate.to_bits() }),
        )
    })
}

/// Take out the lines that a table of the page prints: the one place where they leave the text.
///
/// The page assembly noted on each element what it is without them. An element takes that form only
/// when it still reads as it did then and the document still holds every table that the assembly
/// asked. A step that changed the element or a table keeps the lines, so they print twice and are
/// never lost. An element without a line left goes, and the relationships follow the elements. ~keep
pub(crate) fn take_out_table_lines(doc: &mut InternalDocument) {
    if doc.elements.iter().all(|element| element.without_table_lines.is_none()) {
        return;
    }
    #[cfg(feature = "pdf")]
    let published_tables: ahash::AHashSet<_> = doc
        .elements
        .iter()
        .filter_map(|element| {
            let ElementKind::Table { table_index } = &element.kind else {
                return None;
            };
            Some((*table_index as usize, element.page?))
        })
        .collect();
    #[cfg(feature = "pdf")]
    let (tables_at_position, mut retained_owners) = {
        let mut tables_at_position = AHashMap::<_, Vec<_>>::new();
        if doc
            .elements
            .iter()
            .filter_map(|element| element.without_table_lines.as_ref())
            .any(|note| !note.layout_tables.is_empty())
        {
            for (index, table) in doc.tables.iter().enumerate() {
                if let Some(position) = layout_table_position_key(table) {
                    tables_at_position.entry(position).or_default().push((index, table));
                }
            }
        }
        (tables_at_position, AHashMap::<_, bool>::new())
    };
    let mut gone = vec![false; doc.elements.len()];
    for index in 0..doc.elements.len() {
        let Some(note) = doc.elements[index].without_table_lines.take() else {
            continue;
        };
        let holds = |cells: &Vec<Vec<String>>| doc.tables.iter().any(|table| table.cells == *cells);
        if doc.elements[index].text != note.with_lines || !note.tables.iter().all(holds) {
            continue;
        }
        #[cfg(feature = "pdf")]
        if !note.layout_tables.iter().all(|owner| {
            *retained_owners.entry(Arc::as_ptr(owner)).or_insert_with(|| {
                let Some(tables) = layout_table_position_key(owner).and_then(|key| tables_at_position.get(&key)) else {
                    return false;
                };
                let mut matching = tables.iter().filter(|(_, table)| {
                    table.cells == owner.cells && table.ocr_read.layout_words() == owner.ocr_read.layout_words()
                });
                matching
                    .next()
                    .is_some_and(|(index, _)| published_tables.contains(&(*index, owner.page_number)))
                    && matching.next().is_none()
            })
        }) {
            continue;
        }
        let element = &mut doc.elements[index];
        match note.rest {
            Some(rest) => {
                element.text = rest.text;
                element.annotations = rest.annotations;
                element.bbox = rest.bbox;
                element.ocr_source_spans = rest.ocr_source_spans;
            }
            None => gone[index] = true,
        }
    }
    if !gone.contains(&true) {
        return;
    }
    // The place of each element that stays, counted without the elements that go. ~keep
    let mut kept = 0u32;
    let places: Vec<Option<u32>> = gone
        .iter()
        .map(|&gone| {
            (!gone).then(|| {
                kept += 1;
                kept - 1
            })
        })
        .collect();
    let place = |index: u32| places.get(index as usize).copied().flatten();
    doc.relationships.retain_mut(|relationship| {
        let Some(source) = place(relationship.source) else {
            return false;
        };
        relationship.source = source;
        match &mut relationship.target {
            RelationshipTarget::Index(target) => match place(*target) {
                Some(moved) => {
                    *target = moved;
                    true
                }
                None => false,
            },
            RelationshipTarget::Key(_) => true,
        }
    });
    let mut index = 0;
    doc.elements.retain(|_| {
        index += 1;
        !gone[index - 1]
    });
}

/// The public `tables` of a derived document: a table that a page already holds an equal `Arc` of
/// takes that allocation instead of keeping a second copy of the grid, so `tables` and
/// `pages[n].tables` are stored (and held in memory) once. A table on no page keeps its own
/// allocation. Matching is by content, so it covers pages built here and pages an extractor
/// prebuilt alike. ~keep
fn share_tables_with_pages(tables: Vec<Table>, pages: Option<&[crate::types::PageContent]>) -> Vec<Arc<Table>> {
    let page_tables = || pages.into_iter().flatten().flat_map(|page| page.tables.iter());
    if tables.is_empty() || page_tables().next().is_none() {
        return tables.into_iter().map(Arc::new).collect();
    }
    // Each distinct allocation is indexed once (by pointer), under a hash of its content, so
    // neither deduplicating the pages' tables nor finding an equal one scans a bucket.
    let mut seen: std::collections::HashSet<*const Table> = std::collections::HashSet::new();
    let mut held: std::collections::HashMap<u64, Vec<&Arc<Table>>> = std::collections::HashMap::new();
    for table in page_tables() {
        if seen.insert(Arc::as_ptr(table)) {
            held.entry(table_key(table)).or_default().push(table);
        }
    }
    tables
        .into_iter()
        .map(|table| {
            held.get(&table_key(&table))
                .and_then(|bucket| bucket.iter().find(|candidate| candidate.as_ref() == &table))
                .map_or_else(|| Arc::new(table), |shared| Arc::clone(shared))
        })
        .collect()
}

/// A cheap content key for [`share_tables_with_pages`]: equal tables share a key, and the full
/// equality check still decides whether an allocation is reused.
fn table_key(table: &Table) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    table.page_number.hash(&mut hasher);
    table.cells.hash(&mut hasher);
    hasher.finish()
}

/// Cap on how many unresolvable keys a single warning names before it summarises
/// the rest as a count, so a badly broken document cannot produce an unbounded
/// message.
const MAX_REPORTED_UNRESOLVED_KEYS: usize = 10;

/// Resolve `RelationshipTarget::Key` entries to `RelationshipTarget::Index`.
///
/// Builds an anchor index from elements with non-`None` anchors, then resolves
/// each key-based relationship target. Unresolvable keys are skipped — the
/// relationship is left as `Key` and excluded from the final `DocumentStructure`
/// relationships — and reported in one `ProcessingWarning` naming them.
pub(crate) fn resolve_relationships(doc: &mut InternalDocument) {
    let mut anchor_map: AHashMap<&str, u32> = AHashMap::new();
    for (idx, elem) in doc.elements.iter().enumerate() {
        if matches!(elem.kind, ElementKind::FootnoteRef | ElementKind::CommentRef) {
            continue;
        }
        if let Some(anchor) = elem.anchor.as_deref() {
            anchor_map.entry(anchor).or_insert(idx as u32);
        }
    }

    let mut unresolved: Vec<String> = Vec::new();
    for rel in &mut doc.relationships {
        if let RelationshipTarget::Key(ref key) = rel.target {
            match anchor_map.get(key.as_str()) {
                Some(&idx) => {
                    rel.target = RelationshipTarget::Index(idx);
                }
                None => {
                    log::debug!("Unresolvable relationship key: {}", key);
                    unresolved.push(key.clone());
                }
            }
        }
    }

    if !unresolved.is_empty() {
        unresolved.sort();
        unresolved.dedup();
        let total = unresolved.len();
        unresolved.truncate(MAX_REPORTED_UNRESOLVED_KEYS);
        let listed = unresolved.join(", ");
        let suffix = if total > unresolved.len() {
            format!(" (and {} more)", total - unresolved.len())
        } else {
            String::new()
        };
        // One warning for the document rather than one per key: cross-references usually
        // break as a set, and a per-key warning would flood `processing_warnings` on a
        // large document. Previously this was `log::debug!` only, so a citation or
        // cross-reference that failed to resolve vanished from `DocumentStructure` with
        // no diagnostic at all (#74). ~keep
        crate::core::diagnostics::push_warning(
            &mut doc.processing_warnings,
            "relationships",
            format!(
                "{total} cross-reference target(s) could not be resolved and were dropped from the \
                 document structure: {listed}{suffix}"
            ),
        );
    }
}

/// Open a list, quote or group node for a container-start element and push it on `stack`.
fn push_container_start(
    ds: &mut DocumentStructure,
    stack: &mut Vec<(u16, NodeIndex)>,
    elem_to_node: &mut [Option<NodeIndex>],
    elem: &InternalElement,
    elem_idx: usize,
) {
    pop_stack_to_depth(stack, elem.depth);
    let is_record = crate::types::internal::is_record_group(elem.attributes.as_ref());
    let content = match elem.kind {
        ElementKind::ListStart { ordered } => NodeContent::List { ordered },
        ElementKind::QuoteStart => NodeContent::Quote,
        ElementKind::GroupStart => NodeContent::Group {
            label: elem
                .attributes
                .as_ref()
                .and_then(|a| a.get("label").cloned())
                .filter(|_| !is_record),
            heading_level: None,
            heading_text: None,
        },
        _ => unreachable!("variant already checked by is_container_start()"),
    };
    let node_idx = push_node(ds, stack, content, elem, elem_idx as u32);
    if is_record {
        drop_record_label(&mut ds.nodes[node_idx.0 as usize]);
    }
    elem_to_node[elem_idx] = Some(node_idx);
    stack.push((elem.depth, node_idx));
}

/// A record's group label is an internal rendering marker, not a source label, so it
/// stays out of the public node.
fn drop_record_label(node: &mut DocumentNode) {
    if let Some(attributes) = node.attributes.as_mut() {
        attributes.remove("label");
        if attributes.is_empty() {
            node.attributes = None;
        }
    }
}

/// Inner implementation that assumes relationships are already resolved.
///
/// Takes `&mut` so it can move data out of elements via `std::mem::take`,
/// avoiding clones. Callers that still need `elem.text` (build_pages,
/// build_ocr_elements) must run before this function.
/// Handle one element of the flat `InternalDocument`, appending nodes to `ds` and
/// updating `stack`/`elem_to_node` as needed.
///
/// Called once per non-consumed element (a definition description already folded into
/// its paired term via `def_pairs` is skipped by the caller) by
/// [`derive_document_structure_inner`]'s main loop -- pulled into a named helper per
/// element kind rather than left as one large loop body.
fn process_document_element(
    ds: &mut DocumentStructure,
    stack: &mut Vec<(u16, NodeIndex)>,
    elem_to_node: &mut [Option<NodeIndex>],
    doc: &mut InternalDocument,
    elem_idx: usize,
    def_pairs: &AHashMap<usize, usize>,
) {
    match doc.elements[elem_idx].kind {
        ElementKind::ListEnd | ElementKind::QuoteEnd | ElementKind::GroupEnd => {
            close_container(stack, ds, doc.elements[elem_idx].kind);
            return;
        }
        ElementKind::FootnoteRef | ElementKind::CommentRef => {
            return;
        }
        _ => {}
    }

    let elem = &doc.elements[elem_idx];

    if elem.kind.is_container_start() {
        push_container_start(ds, stack, elem_to_node, elem, elem_idx);
        return;
    }

    if let ElementKind::Heading { level } = elem.kind {
        handle_heading_element(ds, stack, elem_to_node, doc, elem_idx, level);
        return;
    }

    if let Some(&desc_idx) = def_pairs.get(&elem_idx) {
        handle_definition_pair(ds, stack, elem_to_node, doc, elem_idx, desc_idx);
        return;
    }

    if matches!(
        elem.kind,
        ElementKind::DefinitionTerm | ElementKind::DefinitionDescription
    ) {
        handle_definition_term_or_description(ds, stack, elem_to_node, doc, elem_idx);
        return;
    }

    if stack
        .last()
        .is_some_and(|(_, idx)| matches!(ds.nodes[idx.0 as usize].content, NodeContent::DefinitionList))
    {
        stack.pop();
    }

    // The public structure has no node for a thematic break.
    if elem.is_thematic_break() {
        return;
    }

    pop_stack_to_depth(stack, elem.depth);
    let content = element_to_node_content(&mut doc.elements[elem_idx], &doc.tables, &doc.images);
    let annotations = std::mem::take(&mut doc.elements[elem_idx].annotations);
    let node_idx = push_node_with_annotations(
        ds,
        stack,
        content,
        &doc.elements[elem_idx],
        annotations,
        elem_idx as u32,
    );
    elem_to_node[elem_idx] = Some(node_idx);
    if matches!(doc.elements[elem_idx].kind, ElementKind::Admonition) {
        push_admonition_body(ds, node_idx, &mut doc.elements[elem_idx], elem_idx as u32);
    }
}

/// Give an admonition node its body as a `Paragraph` child. `push_admonition` stores
/// the label (title or kind) as the element text, so the text is a body only where the
/// extractor recorded one; the body of a Markdown alert is in the elements that follow it, which
/// become children too (see [`OpenAdmonition`]).
fn push_admonition_body(ds: &mut DocumentStructure, admonition_idx: NodeIndex, elem: &mut InternalElement, index: u32) {
    if elem.admonition_body().is_none() {
        return;
    }
    let text = std::mem::take(&mut elem.text);
    let annotations = std::mem::take(&mut ds.nodes[admonition_idx.0 as usize].annotations);
    let body_idx = push_node_with_annotations(
        ds,
        &[(elem.depth, admonition_idx)],
        NodeContent::Paragraph { text },
        elem,
        annotations,
        index,
    );
    // The `kind` and `title` attributes describe the admonition, not its body.
    ds.nodes[body_idx.0 as usize].attributes = None;
}

/// Handle a `Heading` element: wraps it in a derived `Group` node (so later siblings
/// nest under the heading) with the heading itself as that group's first child.
fn handle_heading_element(
    ds: &mut DocumentStructure,
    stack: &mut Vec<(u16, NodeIndex)>,
    elem_to_node: &mut [Option<NodeIndex>],
    doc: &mut InternalDocument,
    elem_idx: usize,
    level: u8,
) {
    let elem = &doc.elements[elem_idx];
    pop_stack_to_depth(stack, elem.depth);

    let text = std::mem::take(&mut doc.elements[elem_idx].text);
    let annotations = std::mem::take(&mut doc.elements[elem_idx].annotations);
    let elem = &doc.elements[elem_idx];

    let group_content = NodeContent::Group {
        label: None,
        heading_level: Some(level),
        heading_text: Some(text.clone()),
    };

    let group_idx = push_node(ds, stack, group_content, elem, elem_idx as u32);

    let heading_node_index = ds.len() as u32;
    let heading_node = DocumentNode {
        id: NodeId::generate("heading", &text, elem.page, heading_node_index).to_string(),
        content: NodeContent::Heading { level, text },
        parent: Some(group_idx),
        children: vec![],
        content_layer: elem.layer,
        page: elem.page,
        page_end: None,
        bbox: elem.bbox,
        annotations,
        attributes: elem.public_attributes(),
    };
    let heading_idx = ds.push_node(heading_node);
    ds.nodes[group_idx.0 as usize].children.push(heading_idx);

    elem_to_node[elem_idx] = Some(group_idx);
    stack.push((elem.depth, group_idx));
}

/// Handle a `DefinitionTerm` element already paired with its following
/// `DefinitionDescription` (see `def_pairs`): both fold into one `DefinitionItem` node.
fn handle_definition_pair(
    ds: &mut DocumentStructure,
    stack: &mut Vec<(u16, NodeIndex)>,
    elem_to_node: &mut [Option<NodeIndex>],
    doc: &mut InternalDocument,
    elem_idx: usize,
    desc_idx: usize,
) {
    let elem = &doc.elements[elem_idx];
    pop_stack_to_depth(stack, elem.depth);

    let is_in_def_list = stack
        .last()
        .is_some_and(|(_, idx)| matches!(ds.nodes[idx.0 as usize].content, NodeContent::DefinitionList));
    if !is_in_def_list {
        let dl_idx = push_node(ds, stack, NodeContent::DefinitionList, elem, elem_idx as u32);
        stack.push((elem.depth, dl_idx));
    }

    let term = std::mem::take(&mut doc.elements[elem_idx].text);
    let definition = std::mem::take(&mut doc.elements[desc_idx].text);
    let elem = &doc.elements[elem_idx];
    let content = NodeContent::DefinitionItem { term, definition };
    let node_idx = push_node(ds, stack, content, elem, elem_idx as u32);
    elem_to_node[elem_idx] = Some(node_idx);
    elem_to_node[desc_idx] = Some(node_idx);
}

/// Handle a `DefinitionTerm` or `DefinitionDescription` element that arrived without its
/// pair (an unmatched term, or a description whose preceding element was not a term).
fn handle_definition_term_or_description(
    ds: &mut DocumentStructure,
    stack: &mut Vec<(u16, NodeIndex)>,
    elem_to_node: &mut [Option<NodeIndex>],
    doc: &mut InternalDocument,
    elem_idx: usize,
) {
    let elem = &doc.elements[elem_idx];
    pop_stack_to_depth(stack, elem.depth);

    let is_in_def_list = stack
        .last()
        .is_some_and(|(_, idx)| matches!(ds.nodes[idx.0 as usize].content, NodeContent::DefinitionList));
    if !is_in_def_list {
        let dl_idx = push_node(ds, stack, NodeContent::DefinitionList, elem, elem_idx as u32);
        stack.push((elem.depth, dl_idx));
    }

    let content = element_to_node_content(&mut doc.elements[elem_idx], &doc.tables, &doc.images);
    let annotations = std::mem::take(&mut doc.elements[elem_idx].annotations);
    let node_idx = push_node_with_annotations(
        ds,
        stack,
        content,
        &doc.elements[elem_idx],
        annotations,
        elem_idx as u32,
    );
    elem_to_node[elem_idx] = Some(node_idx);
}

#[cfg(test)]
fn derive_document_structure_inner(doc: &mut InternalDocument) -> DocumentStructure {
    derive_document_structure_with_nodes(doc).0
}

/// The structure, and the node of each element by element index.
fn derive_document_structure_with_nodes(doc: &mut InternalDocument) -> (DocumentStructure, Vec<Option<NodeIndex>>) {
    let mut ds = DocumentStructure::with_capacity(doc.elements.len());
    ds.source_format = Some(doc.source_format.to_string());

    let mut stack: Vec<(u16, NodeIndex)> = Vec::new();

    let mut elem_to_node: Vec<Option<NodeIndex>> = vec![None; doc.elements.len()];

    let mut consumed: Vec<bool> = vec![false; doc.elements.len()];

    let mut def_pairs: AHashMap<usize, usize> = AHashMap::new();
    for i in 0..doc.elements.len().saturating_sub(1) {
        if matches!(doc.elements[i].kind, ElementKind::DefinitionTerm)
            && matches!(doc.elements[i + 1].kind, ElementKind::DefinitionDescription)
        {
            def_pairs.insert(i, i + 1);
            consumed[i + 1] = true;
        }
    }

    let mut open_admonitions: Vec<OpenAdmonition> = Vec::new();
    for (elem_idx, &was_consumed) in consumed.iter().enumerate() {
        if was_consumed {
            continue;
        }
        let admonition_depth = doc.elements[elem_idx].admonition_depth();
        while let Some(admonition) = open_admonitions.pop_if(|open| admonition_depth <= open.depth) {
            admonition.close(&mut ds, &mut stack);
        }
        process_document_element(&mut ds, &mut stack, &mut elem_to_node, doc, elem_idx, &def_pairs);
        let holds_blocks = doc.elements[elem_idx]
            .attributes
            .as_ref()
            .is_some_and(|attributes| attributes.contains_key(ADMONITION_BLOCKS_ATTRIBUTE));
        if let Some(node) = elem_to_node[elem_idx].filter(|_| holds_blocks) {
            open_admonitions.push(OpenAdmonition {
                depth: admonition_depth,
                node,
                outer_stack: std::mem::take(&mut stack),
            });
        }
    }
    while let Some(admonition) = open_admonitions.pop() {
        admonition.close(&mut ds, &mut stack);
    }

    for rel in &doc.relationships {
        if let RelationshipTarget::Index(target_elem_idx) = rel.target {
            let source_node = elem_to_node
                .get(rel.source as usize)
                .and_then(|n| *n)
                .or_else(|| (0..rel.source as usize).rev().find_map(|i| elem_to_node[i]));
            let target_node = elem_to_node.get(target_elem_idx as usize).and_then(|n| *n);
            if let (Some(src), Some(tgt)) = (source_node, target_node) {
                ds.relationships.push(DocumentRelationship {
                    source: src,
                    target: tgt,
                    kind: rel.kind,
                });
            }
        }
    }

    debug_assert!(
        ds.validate().is_ok(),
        "DocumentStructure validation failed: {:?}",
        ds.validate()
    );

    ds.finalize_node_types();
    (ds, elem_to_node)
}

/// An admonition whose body is in the elements that follow it. The body is built on a stack of
/// its own, so that nothing in it joins or closes a container outside the admonition.
struct OpenAdmonition {
    /// How many admonitions hold the admonition itself; its body is deeper.
    depth: usize,
    node: NodeIndex,
    outer_stack: Vec<(u16, NodeIndex)>,
}

impl OpenAdmonition {
    /// Make the body's top-level nodes children of the admonition and restore the outer stack.
    fn close(self, ds: &mut DocumentStructure, stack: &mut Vec<(u16, NodeIndex)>) {
        for index in self.node.0 + 1..ds.len() as u32 {
            if ds.nodes[index as usize].parent.is_none() {
                ds.add_child(self.node, NodeIndex(index));
            }
        }
        *stack = self.outer_stack;
    }
}

/// Close the nearest explicit container matching an end marker.
///
/// Derived heading groups may sit above an explicit container on the stack. An
/// end marker closes both those derived groups and its matching container,
/// rather than mistaking the heading group for the explicit group itself.
fn close_container(stack: &mut Vec<(u16, NodeIndex)>, ds: &DocumentStructure, end_kind: ElementKind) {
    let Some(container_position) = stack.iter().rposition(|(_, node_idx)| {
        let content = &ds.nodes[node_idx.0 as usize].content;
        matches!(
            (end_kind, content),
            (ElementKind::ListEnd, NodeContent::List { .. })
                | (ElementKind::QuoteEnd, NodeContent::Quote)
                | (
                    ElementKind::GroupEnd,
                    NodeContent::Group {
                        heading_level: None,
                        ..
                    }
                )
        )
    }) else {
        return;
    };

    stack.truncate(container_position);
}

/// Pop the stack until the top has depth strictly less than `target_depth`.
fn pop_stack_to_depth(stack: &mut Vec<(u16, NodeIndex)>, target_depth: u16) {
    while stack.last().is_some_and(|(d, _)| *d >= target_depth) {
        stack.pop();
    }
}

/// Push a DocumentNode under the current stack top (or as root if stack is empty).
/// Clones annotations from the element. For cases where annotations have already
/// been taken, use `push_node_with_annotations` instead.
fn push_node(
    ds: &mut DocumentStructure,
    stack: &[(u16, NodeIndex)],
    content: NodeContent,
    elem: &InternalElement,
    _index: u32,
) -> NodeIndex {
    push_node_with_annotations(ds, stack, content, elem, elem.annotations.clone(), _index)
}

/// The public attributes of `elem`, without the picture record of an image placeholder: its
/// address and title are one encoded string that redaction cannot read a value through.
fn node_attributes(elem: &InternalElement) -> Option<std::collections::HashMap<String, String>> {
    let mut attributes = elem.public_attributes()?;
    let had_record = attributes.remove(PICTURE_PLACEHOLDER_ATTRIBUTE).is_some();
    (!had_record || !attributes.is_empty()).then_some(attributes)
}

/// Push a DocumentNode with explicitly provided annotations (avoids cloning when
/// annotations have already been taken from the element).
fn push_node_with_annotations(
    ds: &mut DocumentStructure,
    stack: &[(u16, NodeIndex)],
    content: NodeContent,
    elem: &InternalElement,
    annotations: Vec<crate::types::document_structure::TextAnnotation>,
    _index: u32,
) -> NodeIndex {
    let node_type = content.node_type_str();
    let text_for_id = content.text().unwrap_or("");

    let node_index_val = ds.len() as u32;
    let node = DocumentNode {
        id: NodeId::generate(node_type, text_for_id, elem.page, node_index_val).to_string(),
        content,
        parent: None,
        children: vec![],
        content_layer: elem.layer,
        page: elem.page,
        page_end: None,
        bbox: elem.bbox,
        annotations,
        attributes: node_attributes(elem),
    };

    let node_idx = ds.push_node(node);

    if let Some((_, parent_idx)) = stack.last() {
        ds.add_child(*parent_idx, node_idx);
    }

    node_idx
}

/// Convert an `InternalElement` + `ElementKind` into `NodeContent`.
///
/// Takes `&mut` so it can move text out via `std::mem::take` (pages/OCR have
/// already consumed what they need before this is called).
fn element_to_node_content(
    elem: &mut InternalElement,
    tables: &[Table],
    images: &[crate::types::ExtractedImage],
) -> NodeContent {
    match elem.kind {
        ElementKind::Title => NodeContent::Title {
            text: std::mem::take(&mut elem.text),
        },
        ElementKind::Paragraph => NodeContent::Paragraph {
            text: std::mem::take(&mut elem.text),
        },
        ElementKind::ListItem { .. } => NodeContent::ListItem {
            text: std::mem::take(&mut elem.text),
        },
        ElementKind::Code => NodeContent::Code {
            text: std::mem::take(&mut elem.text),
            language: elem.attributes.as_ref().and_then(|a| a.get("language").cloned()),
        },
        ElementKind::Formula => NodeContent::Formula {
            text: std::mem::take(&mut elem.text),
        },
        ElementKind::FootnoteDefinition => NodeContent::Footnote {
            text: std::mem::take(&mut elem.text),
        },
        ElementKind::CommentDefinition => NodeContent::Comment {
            text: std::mem::take(&mut elem.text),
        },
        ElementKind::Citation => NodeContent::Citation {
            key: elem.anchor.clone().unwrap_or_default(),
            text: std::mem::take(&mut elem.text),
        },
        ElementKind::Table { table_index } => table_node_content(elem, table_index, tables),
        ElementKind::Image { image_index } => image_node_content(elem, image_index, images),
        ElementKind::PageBreak => NodeContent::PageBreak,
        ElementKind::Slide { number } => NodeContent::Slide {
            number,
            title: if elem.text.is_empty() {
                None
            } else {
                Some(std::mem::take(&mut elem.text))
            },
        },
        ElementKind::DefinitionTerm | ElementKind::DefinitionDescription => {
            definition_term_or_description_content(elem)
        }
        ElementKind::Admonition => admonition_node_content(elem),
        ElementKind::RawBlock => raw_block_node_content(elem),
        ElementKind::MetadataBlock => {
            let entries = parse_metadata_entries(&elem.text).into_iter().map(Into::into).collect();
            NodeContent::MetadataBlock { entries }
        }
        ElementKind::OcrText { .. } => NodeContent::Paragraph {
            text: std::mem::take(&mut elem.text),
        },
        ElementKind::ListStart { ordered } => NodeContent::List { ordered },
        ElementKind::QuoteStart => NodeContent::Quote,
        ElementKind::GroupStart => NodeContent::Group {
            label: None,
            heading_level: None,
            heading_text: None,
        },
        ElementKind::Heading { level } => NodeContent::Heading {
            level,
            text: std::mem::take(&mut elem.text),
        },
        ElementKind::FootnoteRef | ElementKind::CommentRef => NodeContent::Paragraph {
            text: std::mem::take(&mut elem.text),
        },
        ElementKind::ListEnd | ElementKind::QuoteEnd | ElementKind::GroupEnd => {
            unreachable!("container end markers should be filtered before this point")
        }
    }
}

fn table_node_content(elem: &mut InternalElement, table_index: u32, tables: &[Table]) -> NodeContent {
    let native_grid = elem
        .attributes
        .as_mut()
        .and_then(|attributes| attributes.remove(crate::types::internal::NATIVE_TABLE_GRID_ATTRIBUTE))
        .and_then(|encoded| match serde_json::from_str::<TableGrid>(&encoded) {
            Ok(grid) => Some(grid),
            Err(error) => {
                tracing::warn!(table_index, %error, "discarding invalid internal native table grid");
                None
            }
        });
    let grid = if let Some(table) = tables.get(table_index as usize) {
        table_to_grid(table, native_grid.as_ref())
    } else {
        TableGrid {
            rows: 0,
            cols: 0,
            cells: vec![],
        }
    };
    NodeContent::Table { grid }
}

fn image_node_content(
    elem: &InternalElement,
    image_index: u32,
    images: &[crate::types::ExtractedImage],
) -> NodeContent {
    let description = images.get(image_index as usize).and_then(|img| img.description.clone());
    let src = elem.attributes.as_ref().and_then(|attrs| attrs.get("src").cloned());
    NodeContent::Image {
        description,
        image_index: Some(image_index),
        src,
    }
}

fn definition_term_or_description_content(elem: &mut InternalElement) -> NodeContent {
    let text = std::mem::take(&mut elem.text);
    if matches!(elem.kind, ElementKind::DefinitionTerm) {
        NodeContent::DefinitionItem {
            term: text,
            definition: String::new(),
        }
    } else {
        NodeContent::DefinitionItem {
            term: String::new(),
            definition: text,
        }
    }
}

fn admonition_node_content(elem: &InternalElement) -> NodeContent {
    let attrs = elem.attributes.as_ref();
    NodeContent::Admonition {
        kind: attrs
            .and_then(|a| a.get("kind").cloned())
            .unwrap_or_else(|| "note".to_string()),
        title: attrs.and_then(|a| a.get("title").cloned()),
    }
}

fn raw_block_node_content(elem: &mut InternalElement) -> NodeContent {
    let attrs = elem.attributes.as_ref();
    NodeContent::RawBlock {
        format: attrs.and_then(|a| a.get("format").cloned()).unwrap_or_default(),
        content: std::mem::take(&mut elem.text),
    }
}

/// A valid retained grid records the source's per-cell header roles and decides the header row of
/// the rendered table, so the published `has_header` must say the same, or `table_to_markdown`
/// promotes a first row the document renderer wrote as data. ~keep
fn align_header_flag_with_retained_grids(doc: &mut InternalDocument) {
    // The renderer keeps a DOCX table's first row as its header whatever the grid says; see
    // `build_comrak_ast_with_table_mode`. ~keep
    if doc.source_format == "docx" {
        return;
    }
    for element in &doc.elements {
        let ElementKind::Table { table_index } = element.kind else {
            continue;
        };
        let Some(table) = doc.tables.get_mut(table_index as usize) else {
            continue;
        };
        let Some(grid) = crate::types::document_structure::decode_retained_grid(element.attributes.as_ref()) else {
            continue;
        };
        if validated_table_grid_occupancy(table, &grid).is_none() || !grid.cells.iter().any(|cell| cell.row == 0) {
            continue;
        }
        let has_header = grid.cells.iter().any(|cell| cell.row == 0 && cell.is_header);
        if table.has_header == has_header {
            continue;
        }
        table.has_header = has_header;
    }
}

fn table_to_grid(table: &Table, native_grid: Option<&TableGrid>) -> TableGrid {
    if let Some(grid) = native_grid.filter(|grid| native_grid_matches_table(table, grid)) {
        return grid.clone();
    }

    let rows = table.cells.len() as u32;
    let cols = table.cells.iter().map(|r| r.len()).max().unwrap_or(0) as u32;

    let has_header_row = table.has_header_row();
    let mut cells = Vec::new();
    for (row_idx, row) in table.cells.iter().enumerate() {
        for (col_idx, cell_content) in row.iter().enumerate() {
            let style = table
                .cell_styles
                .iter()
                .find(|s| s.row as usize == row_idx && s.col as usize == col_idx);
            cells.push(GridCell {
                content: cell_content.clone(),
                row: row_idx as u32,
                col: col_idx as u32,
                row_span: 1,
                col_span: 1,
                is_header: row_idx == 0 && has_header_row,
                bbox: None,
                heading_level: style.and_then(|s| s.heading_level),
                style_name: style.and_then(|s| s.style_name.clone()),
            });
        }
    }

    TableGrid { rows, cols, cells }
}

/// Parse "key: value" lines from metadata text into `(key, value)` pairs.
fn parse_metadata_entries(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() {
                return None;
            }
            if let Some(colon_pos) = line.find(':') {
                let key = line[..colon_pos].trim().to_string();
                let value = line[colon_pos + 1..].trim().to_string();
                Some((key, value))
            } else {
                Some((line.to_string(), String::new()))
            }
        })
        .collect()
}

/// Derive the plain-text `content` and its `mime_type`.
///
/// A document produced by `From<ExtractedDocument> for InternalDocument` has no element
/// tree, so `render_plain` yields nothing. Its already-extracted text lives in
/// `supplied_content` and must be returned verbatim rather than dropped. Only the
/// empty rendering falls back, so a document that does have elements always wins.
///
/// The element spans say where each element is in `content`. They are `None` when `content`
/// is not the rendering of the elements.
fn derive_content_and_mime_type(
    doc: &mut InternalDocument,
    output_format: &crate::core::config::OutputFormat,
    observer: &mut impl surfaces::DerivationObserver,
) -> (String, Cow<'static, str>, Option<crate::rendering::ElementSpans>) {
    let rendering = crate::rendering::render_plain_with_spans(doc);
    let annotation_separator = rendering.annotation_separator;
    let (content, spans) = match (rendering.text.is_empty(), doc.supplied_content.as_ref()) {
        (false, _) => (rendering.text, Some(rendering.spans)),
        (true, Some(supplied)) => (supplied.clone(), None),
        (true, None) => (rendering.text, None),
    };

    let mime_type: Cow<'static, str> = if doc.mime_type != "application/octet-stream" {
        Cow::Owned(std::mem::take(&mut doc.mime_type))
    } else {
        Cow::Borrowed(source_format_to_mime_type(&doc.source_format))
    };

    if doc.source_format == "pdf"
        && matches!(output_format, crate::core::config::OutputFormat::Markdown)
        && !(doc.supplied_content.is_some() && doc.metadata.output_format.as_deref() == Some("markdown"))
    {
        observer.formatted_plain_annotation_separator(annotation_separator);
    }
    (content, mime_type, spans)
}

fn is_picture_record(record: &crate::types::TableCellAnnotation) -> bool {
    crate::types::internal::annotated_picture(&record.annotation.kind).is_some()
}

/// Drop the records from which the renderers write a picture in a table cell. Each holds the
/// picture's address and title as one encoded string, which no public output may carry: redaction
/// cannot read a value through that encoding.
fn drop_picture_records(table: &mut Table) {
    table.cell_annotations.retain(|record| !is_picture_record(record));
}

fn render_json_without_picture_records(doc: &mut InternalDocument) -> crate::Result<String> {
    let has_records = doc
        .tables
        .iter()
        .any(|table| table.cell_annotations.iter().any(is_picture_record));
    if !has_records {
        return crate::plugins::registry::RendererRegistry::render_builtin("json", doc);
    }
    // The page renderings that follow still need the records. ~keep
    let tables = doc.tables.clone();
    doc.tables.iter_mut().for_each(drop_picture_records);
    let json = crate::plugins::registry::RendererRegistry::render_builtin("json", doc);
    doc.tables = tables;
    json
}

/// Pre-render or render `doc` in `output_format`, reusing an already-matching
/// `doc.supplied_content` instead of re-rendering. `None` for `Plain`, since plain
/// content is carried separately as `content`.
fn compute_formatted_content_observed(
    plugins: &crate::plugins::set::PluginSet,
    doc: &mut InternalDocument,
    output_format: &crate::core::config::OutputFormat,
    observer: &mut impl surfaces::DerivationObserver,
    plain_from_ir: bool,
    plain: &str,
    page_of_element: Option<&[Option<u32>]>,
) -> (Option<String>, Option<crate::rendering::PageSegments>) {
    // Taken before any renderer runs, so that no output publishes it. ~keep
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    let withheld_picture_text = doc.withheld_picture_text.take();
    // A foreign-language extractor returns an `ExtractedDocument` with no element tree and often
    // no `metadata.output_format`. `From<ExtractedDocument>` stashes its content in
    // `supplied_content`; without an element tree or a requested format to render from, that
    // content is the whole result and must be returned rather than replaced by an empty render.
    if !matches!(output_format, crate::core::config::OutputFormat::Plain)
        && doc.elements.is_empty()
        && doc.metadata.output_format.is_none()
        && doc.supplied_content.is_some()
    {
        return (doc.supplied_content.take(), None);
    }
    let (formatted_content, formatted_pages) = match output_format {
        crate::core::config::OutputFormat::Plain => (None, None),
        // A registered renderer that has taken a built-in name serves that format too.
        // Otherwise use the immutable built-ins so removal or concurrent replacement cannot
        // change the selected rendering path halfway through the call.
        format if format.uses_replaced_renderer(plugins) => (
            compute_registry_formatted_content(plugins, doc, format, observer, plain),
            None,
        ),
        crate::core::config::OutputFormat::Markdown => {
            if doc.supplied_content.is_some() && doc.metadata.output_format.as_deref() == Some("markdown") {
                let Some(text) = doc.supplied_content.take() else {
                    return (None, None);
                };
                if plain_from_ir {
                    observer.formatted_from_source(true, &text, false);
                }
                (Some(text), None)
            } else {
                let (text, pages) = surfaces::derive_markdown(doc, observer, page_of_element);
                (Some(text), pages)
            }
        }
        crate::core::config::OutputFormat::Djot => surfaces::derive_djot(doc, observer, plain_from_ir, page_of_element),
        crate::core::config::OutputFormat::Html => {
            if doc.supplied_content.is_some() && doc.metadata.output_format.as_deref() == Some("html") {
                let Some(text) = doc.supplied_content.take() else {
                    return (None, None);
                };
                observer.formatted_html(&text, false);
                (Some(text), None)
            } else if let Some(page_of_element) = page_of_element {
                let (rendered, pages) = crate::rendering::render_html_paged(doc, page_of_element);
                observer.formatted_html(&rendered, false);
                (Some(rendered), pages)
            } else {
                let (rendered, verified) =
                    crate::rendering::render_html_checked(doc, observer.captures_verified_markup().then_some(plain));
                observer.formatted_html(&rendered, verified);
                (Some(rendered), None)
            }
        }
        crate::core::config::OutputFormat::Json => {
            let content = if doc.supplied_content.is_some() && doc.metadata.output_format.as_deref() == Some("json") {
                doc.supplied_content.take()
            } else {
                let rendered = render_json_without_picture_records(doc);
                rendered_document_or_warn(doc, "json", rendered)
            };
            (content, None)
        }
        crate::core::config::OutputFormat::DocTags => {
            let content = if doc.supplied_content.is_some() && doc.metadata.output_format.as_deref() == Some("doctags")
            {
                doc.supplied_content.take()
            } else {
                let rendered = crate::plugins::registry::RendererRegistry::render_builtin("doctags", doc);
                rendered_document_or_warn(doc, "doctags", rendered)
            };
            (content, None)
        }
        format @ crate::core::config::OutputFormat::Custom(_) => (
            compute_registry_formatted_content(plugins, doc, format, observer, plain),
            None,
        ),
    };
    // No rendering means `content` is plain, which has the text of every picture. ~keep
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    if formatted_content.is_none() {
        for (page_number, text) in withheld_picture_text
            .and_then(|value| serde_json::from_value::<Vec<(u32, String)>>(value).ok())
            .unwrap_or_default()
        {
            append_page_picture_text(&mut doc.prebuilt_pages, &mut doc.ocr_text_pages, page_number, &text);
        }
    }
    (formatted_content, formatted_pages)
}

/// Report a built-in rendering failure using the same warning as a registered renderer.
fn rendered_document_or_warn(
    doc: &mut InternalDocument,
    name: &str,
    rendered: crate::Result<String>,
) -> Option<String> {
    match rendered {
        Ok(text) => Some(text),
        Err(error) => {
            report_renderer_failure(doc, name, error);
            None
        }
    }
}

/// Record a renderer failure for callers that cannot see tracing output.
fn report_renderer_failure(doc: &mut InternalDocument, name: &str, error: crate::XbergError) {
    tracing::warn!(renderer = %name, error = %error, "Renderer failed, falling back to plain");
    // API and binding consumers observe processing warnings rather than tracing output. ~keep
    crate::core::diagnostics::push_warning(
        &mut doc.processing_warnings,
        "output-format",
        format!("requested output format '{name}' was not rendered ({error}); returned plain text instead"),
    );
}

/// Render `doc` with the renderer of `plugins` registered under the name of `output_format`.
fn compute_registry_formatted_content(
    plugins: &crate::plugins::set::PluginSet,
    doc: &mut InternalDocument,
    output_format: &crate::core::config::OutputFormat,
    observer: &mut impl surfaces::DerivationObserver,
    plain: &str,
) -> Option<String> {
    let name = output_format.renderer_name()?;
    // A prior `clear_renderers()` call (e.g. by a sibling test, or any consumer
    // resetting the plugin lifecycle) empties the registry, including the
    // built-ins. Self-heal before dispatch so a built-in reached only through
    // `Custom` (such as "dot") is never permanently lost. ~keep
    crate::plugins::ensure_renderers_initialized(plugins);
    let registry = plugins.renderers();
    let registry = registry.read();
    if observer.captures_verified_markup() && registry.renders_html(name) {
        let (rendered, verified) = crate::rendering::render_html_checked(doc, Some(plain));
        observer.formatted_html(&rendered, verified);
        return Some(rendered);
    }
    // A package is laid out from the default Markdown: the source's markup choices would leave
    // underline and script text unmarked in it and put front matter into its body. ~keep
    if registry.renders_from_markdown(name) {
        doc.render_settings = Default::default();
        // An observed binary intermediate needs the same per-tag proof as Markdown. ~keep
        if observer.captures_verified_markup() {
            let (rendered, _) = surfaces::derive_markdown(doc, observer, None);
            observer.formatted_binary();
            return Some(rendered);
        }
    }
    match registry.render(name, doc) {
        Ok(rendered) => {
            if crate::core::config::OutputFormat::Html.renderer_name() == Some(name) {
                observer.formatted_html(&rendered, false);
            }
            let written = registry.renders_markdown(name);
            observer.formatted_from_source(
                written,
                &rendered,
                crate::rendering::markdown_tag_exemptions_are_owned(doc),
            );
            if written {
                observer.formatted_written();
                if registry.renders_from_markdown(name) {
                    observer.formatted_binary();
                }
            }
            Some(rendered)
        }
        Err(e) => {
            report_renderer_failure(doc, name, e);
            None
        }
    }
}

/// Warn about any URI dropped at `InternalDocument::MAX_URIS`, then deduplicate and
/// return the kept URIs.
fn derive_uris(doc: &mut InternalDocument) -> Vec<crate::types::uri::ExtractedUri> {
    // #76: `push_uri` caps collection at `InternalDocument::MAX_URIS` and silently
    // discarded the rest, so a document with more links than the cap was
    // indistinguishable from one that genuinely has exactly `MAX_URIS`. Name the
    // loss; only when it actually happened, so a normal document stays warning-free. ~keep
    if doc.uris_dropped > 0 {
        let dropped = doc.uris_dropped;
        // Report the cap itself, not `doc.uris.len()`: the derivation runs a second
        // time after the captioning prepass, by which point the list has been
        // de-duplicated and shortened. A length-derived count would produce a second,
        // differently-worded warning that `push_warning`'s dedup could not collapse. ~keep
        let kept = InternalDocument::MAX_URIS;
        let found = kept + dropped;
        crate::core::diagnostics::push_warning(
            &mut doc.processing_warnings,
            "uris",
            format!(
                "Collected the first {kept} of {found} URIs; {dropped} were dropped at the \
                 per-document limit and are missing from the result"
            ),
        );
    }

    let mut seen = ahash::AHashSet::with_capacity(doc.uris.len());
    doc.uris.retain(|uri| seen.insert((uri.url.clone(), uri.kind)));
    std::mem::take(&mut doc.uris)
}

/// `code_intelligence` is documented (types/extraction.rs) as carrying the full
/// `tree_sitter_language_pack::ProcessResult`, which `CodeExtractor` puts in
/// `InternalDocument::code_intelligence` (the typed `CodeMetadata` on `Metadata::format` only
/// carries `chunks`/`data`). Documents of code that reach this point without that payload, such
/// as ones built by other callers, get the serialized `CodeMetadata`. ~keep
fn derive_code_intelligence(doc: &mut InternalDocument) -> Option<serde_json::Value> {
    let Some(crate::types::metadata::FormatMetadata::Code(code_metadata)) = doc.metadata.format.as_ref() else {
        return None;
    };
    doc.code_intelligence
        .take()
        .or_else(|| serde_json::to_value(code_metadata).ok())
}

impl From<InternalDocument> for ExtractedDocument {
    /// Run the canonical derivation pipeline with `OutputFormat::Plain` and no document
    /// structure derivation. Used at FFI/trait-bridge boundaries where the rich
    /// `InternalDocument` must be converted to the public `ExtractedDocument` shape.
    fn from(doc: InternalDocument) -> Self {
        derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain)
    }
}

/// Derive a complete `ExtractedDocument` from an `InternalDocument`.
///
/// This is the main entry point for the derivation pipeline. It:
/// 1. Resolves relationships (needed by renderers for footnotes)
/// 2. Renders plain-text content (for post-processors)
/// 3. Pre-renders formatted content if output_format != Plain
/// 4. Groups elements by page into `PageContent`
/// 5. Extracts OCR elements for backward compatibility
/// 6. Optionally derives `DocumentStructure` (assumes relationships resolved)
/// 7. Assembles the final `ExtractedDocument`
#[cfg_attr(alef, alef(skip))]
pub fn derive_extraction_result(
    doc: InternalDocument,
    include_document_structure: bool,
    output_format: crate::core::config::OutputFormat,
) -> ExtractedDocument {
    derive_extraction_result_in(
        crate::plugins::set::default_plugin_set(),
        doc,
        include_document_structure,
        output_format,
    )
}

/// [`derive_extraction_result`] with the renderers of `plugins`.
pub(crate) fn derive_extraction_result_in(
    plugins: &crate::plugins::set::PluginSet,
    doc: InternalDocument,
    include_document_structure: bool,
    output_format: crate::core::config::OutputFormat,
) -> ExtractedDocument {
    derive(plugins, doc, include_document_structure, output_format, true, &mut ())
}

#[cfg(all(test, feature = "redaction"))]
pub(crate) use surfaces::derive_with_surfaces;

/// Derive the document that the registry hands to a registered public renderer.
///
/// Its `content` is the plain rendering and it has the document structure. The caller gets
/// the renderer's output, not this `content`, so its pages are built as for every output
/// that is not plain: from the text of their elements only. ~keep
pub(crate) fn derive_renderer_input(doc: InternalDocument) -> ExtractedDocument {
    // Plain output looks no renderer up.
    let plugins = crate::plugins::set::default_plugin_set();
    let plain = crate::core::config::OutputFormat::Plain;
    derive(plugins, doc, true, plain, false, &mut ())
}

/// The derivation pipeline. `is_result` says that the caller gets this document: then its
/// `content` is the output when no formatted content is rendered.
fn derive(
    plugins: &crate::plugins::set::PluginSet,
    mut doc: InternalDocument,
    include_document_structure: bool,
    output_format: crate::core::config::OutputFormat,
    is_result: bool,
    observer: &mut impl surfaces::DerivationObserver,
) -> ExtractedDocument {
    tracing::debug!(
        element_count = doc.elements.len(),
        source_format = %doc.source_format,
        include_document_structure,
        "derivation pipeline starting"
    );
    take_out_table_lines(&mut doc);
    #[cfg(all(feature = "pdf", feature = "ocr"))]
    if matches!(
        output_format,
        crate::core::config::OutputFormat::Markdown
            | crate::core::config::OutputFormat::Html
            | crate::core::config::OutputFormat::Djot
            | crate::core::config::OutputFormat::DocTags
    ) && !observer.captures_pages()
    {
        pages::adopt_canonical_ocr_headings(&mut doc);
    }
    resolve_relationships(&mut doc);
    #[cfg(all(feature = "pdf", feature = "ocr", feature = "layout-detection"))]
    for (slot, table) in doc.tables.iter().enumerate() {
        proof_5749_grid("typed_document", slot, table);
    }
    drop_table_reads(&mut doc);
    // Before the pages copy the tables. ~keep
    crate::rendering::table_math::drop_invalid_cell_annotations(&mut doc.tables);
    align_header_flag_with_retained_grids(&mut doc);

    let page_of_element = if matches!(
        output_format,
        crate::core::config::OutputFormat::Markdown
            | crate::core::config::OutputFormat::Html
            | crate::core::config::OutputFormat::Djot
    ) && !observer.captures_pages()
        && !observer.captures_verified_markup()
    {
        pages::page_of_element_map(&doc)
    } else {
        None
    };
    let (content, mime_type, spans) = derive_content_and_mime_type(&mut doc, &output_format, observer);
    let plain_from_ir = spans.is_some();
    // Before any later step can change the elements or `content`. ~keep
    #[cfg(feature = "chunking")]
    let mut plain_source_map = spans.as_ref().map(|spans| build_source_map(&doc, &content, spans));
    let (formatted_content, formatted_pages) = compute_formatted_content_observed(
        plugins,
        &mut doc,
        &output_format,
        observer,
        plain_from_ir,
        &content,
        page_of_element.as_deref(),
    );
    // Kept only when the plain ranges give pages too: an element without a page, or pages out of
    // order, would give text to the wrong page. An adopted OCR document has no element pages. ~keep
    #[cfg(feature = "chunking")]
    if let Some(map) = plain_source_map.as_mut()
        && map.page_boundaries(content.len()).is_some()
        && let Some((formatted, segments)) = formatted_content.as_deref().zip(formatted_pages.as_ref())
        && let Some(boundaries) = segments.page_boundaries(formatted.len())
    {
        map.set_formatted_pages(formatted, boundaries);
    }
    // Node ids are the only reader, so a result without a document structure skips the render. ~keep
    #[cfg(feature = "chunking")]
    if include_document_structure
        && output_format == crate::core::config::OutputFormat::Markdown
        && let Some((map, formatted)) = plain_source_map.as_mut().zip(formatted_content.as_deref())
        && let Some(ranges) = markdown_element_ranges(&doc, formatted)
    {
        map.set_formatted_elements(formatted, &ranges);
    }

    // `content`, the plain rendering, is the output the caller gets exactly when the caller
    // gets this document and `formatted_content` is `None`: plain output, or a custom format
    // name with no renderer. The document for a registered renderer is not the caller's. ~keep
    let content_is_plain = is_result && formatted_content.is_none();
    let pages = derive_pages(
        plugins,
        &mut doc,
        &content,
        &output_format,
        content_is_plain,
        spans.as_ref(),
        formatted_content.as_deref().zip(formatted_pages.as_ref()),
        observer,
    );
    #[cfg(all(feature = "pdf", feature = "ocr"))]
    if let (Some(spans), Some(pages)) = (spans.as_ref(), pages.as_deref())
        && content_is_plain
    {
        pages::trace_final_ocr_occurrences(&doc, (&content, spans), pages);
    }
    let ocr_elements = doc.prebuilt_ocr_elements.take().or_else(|| build_ocr_elements(&doc));
    #[cfg(all(feature = "pdf", feature = "ocr"))]
    let (mut content, mut pages) = (content, pages);
    #[cfg(all(feature = "pdf", feature = "ocr"))]
    if let (Some(spans), Some(pages)) = (spans.as_ref(), pages.as_deref_mut())
        && content_is_plain
        && !include_document_structure
        && !observer.captures_pages()
        && ocr_elements.as_ref().is_none_or(Vec::is_empty)
        && output_format == crate::core::config::OutputFormat::Plain
    {
        let _ = pages::adopt_final_ocr_replacement(&mut doc, &mut content, spans, pages);
    }

    let formulas = derive_formulas(&mut doc);

    let document = if include_document_structure {
        let (structure, element_nodes) = derive_document_structure_with_nodes(&mut doc);
        #[cfg(feature = "chunking")]
        if let Some(map) = plain_source_map.as_mut() {
            map.set_node_indices(&element_nodes);
        }
        #[cfg(not(feature = "chunking"))]
        drop(element_nodes);
        Some(structure)
    } else {
        None
    };

    let uris = derive_uris(&mut doc);
    let code_intelligence = derive_code_intelligence(&mut doc);

    let images = doc.images;

    // Typed per-page coordinate frames: keep a 1.x document readable by folding its
    // `metadata.additional` arrays into the typed fields when the typed carrier is empty,
    // then dual-write both keys so 1.x consumers still see them through 2.0.
    let legacy_frames = crate::types::coordinate_frame::legacy_coordinate_frames(&doc.metadata);
    let mut pdf_page_coordinate_frames = std::mem::take(&mut doc.pdf_page_coordinate_frames);
    if pdf_page_coordinate_frames.is_empty() {
        pdf_page_coordinate_frames = legacy_frames.1;
    }
    let mut ocr_page_coordinate_frames = std::mem::take(&mut doc.ocr_page_coordinate_frames);
    if ocr_page_coordinate_frames.is_empty() {
        ocr_page_coordinate_frames = legacy_frames.0;
    }
    crate::types::coordinate_frame::dual_write_coordinate_frames(
        &mut doc.metadata,
        &ocr_page_coordinate_frames,
        &pdf_page_coordinate_frames,
    );

    let metadata = doc.metadata;

    doc.tables.iter_mut().for_each(drop_picture_records);
    let pages = pages.map(|mut pages| {
        for table in pages.iter_mut().flat_map(|page| page.tables.iter_mut()) {
            if table.cell_annotations.iter().any(is_picture_record) {
                drop_picture_records(std::sync::Arc::make_mut(table));
            }
        }
        pages
    });

    let extraction_method = metadata
        .additional
        .get("extraction_method")
        .and_then(serde_json::Value::as_str)
        .and_then(ExtractionMethod::from_metadata_value);

    tracing::debug!(
        content_length = content.len(),
        has_document_structure = document.is_some(),
        "derivation pipeline complete"
    );
    let tables = share_tables_with_pages(doc.tables, pages.as_deref());
    #[cfg(all(feature = "pdf", feature = "ocr", feature = "layout-detection"))]
    {
        for (slot, table) in tables.iter().enumerate() {
            proof_5749_grid("final_document", slot, table);
        }
        for page in pages.iter().flatten() {
            for (slot, table) in page.tables.iter().enumerate() {
                proof_5749_grid("final_page", slot, table);
            }
        }
    }
    ExtractedDocument {
        content,
        mime_type,
        metadata,
        extraction_method,
        tables,
        images,
        pages: pages.unwrap_or_default(),
        ocr_elements: ocr_elements.unwrap_or_default(),
        pdf_page_coordinate_frames,
        ocr_page_coordinate_frames,
        document,
        processing_warnings: std::mem::take(&mut doc.processing_warnings),
        annotations: doc.annotations.take().unwrap_or_default(),
        children: doc.children.take().unwrap_or_default(),
        uris,
        llm_usage: doc.llm_usage.take().unwrap_or_default(),
        revisions: doc.revisions.take().unwrap_or_default(),
        form_fields: std::mem::take(&mut doc.form_fields),
        ocr_page_failures: std::mem::take(&mut doc.ocr_page_failures),
        formulas,
        code_intelligence,
        formatted_content,
        #[cfg(feature = "chunking")]
        plain_source_map,
        ..Default::default()
    }
}

/// The byte ranges of `spans` in `content`, with each element's page and heading level.
#[cfg(feature = "chunking")]
fn build_source_map(
    doc: &InternalDocument,
    content: &str,
    spans: &crate::rendering::ElementSpans,
) -> crate::types::source_map::SourceMap {
    // An adopted OCR document takes its pages from its OCR page marks, not from its elements. ~keep
    let page_of_element = (!doc.adopted_ocr_document)
        .then(|| pages::page_of_element_map(doc))
        .flatten();
    let source_spans = doc
        .elements
        .iter()
        .zip(&spans.by_element)
        .enumerate()
        .filter_map(|(index, (element, span))| {
            let (start, end) = (*span)?;
            let text = content.get(start..end.min(content.len()))?;
            let start = start + (text.len() - text.trim_start().len());
            let trimmed_len = text.trim().len();
            (trimmed_len > 0).then(|| crate::types::source_map::SourceSpan {
                start,
                end: start + trimmed_len,
                element: index as u32,
                page: page_of_element
                    .as_ref()
                    .and_then(|pages| pages.get(index).copied().flatten()),
                heading_level: match element.kind {
                    ElementKind::Title => Some(1),
                    ElementKind::Heading { level } => Some(level),
                    _ => None,
                },
                node_index: None,
            })
        })
        .collect();
    crate::types::source_map::SourceMap::new(content, spans.body_end, source_spans)
}

/// The byte range of each element in `formatted`, the Markdown rendering of `doc`, as
/// `(element, start, end)` in text order. `None` when the renderer cannot mark every element
/// without changing the text.
#[cfg(feature = "chunking")]
fn markdown_element_ranges(doc: &InternalDocument, formatted: &str) -> Option<Vec<(u32, usize, usize)>> {
    // A page of its own for each element makes the page renderer mark every element. ~keep
    let element_as_page: Vec<Option<u32>> = (0..doc.elements.len()).map(|index| u32::try_from(index).ok()).collect();
    let (rendered, segments) = crate::rendering::render_markdown_paged(doc, &element_as_page);
    if rendered != formatted {
        return None;
    }
    let mut ranges: Vec<(u32, usize, usize)> = segments?
        .ranges
        .into_iter()
        .flat_map(|(element, ranges)| ranges.into_iter().map(move |(start, end)| (element, start, end)))
        .filter_map(|(element, start, end)| {
            let text = formatted.get(start..end)?;
            let start = start + (text.len() - text.trim_start().len());
            let trimmed_len = text.trim().len();
            (trimmed_len > 0).then_some((element, start, start + trimmed_len))
        })
        .collect();
    ranges.sort_unstable_by_key(|&(_, start, _)| start);
    Some(ranges)
}

/// Map source format identifiers to MIME types.
fn source_format_to_mime_type(format: &str) -> &'static str {
    match format {
        "pdf" => "application/pdf",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "doc" => "application/msword",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "ppt" => "application/vnd.ms-powerpoint",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "xls" => "application/vnd.ms-excel",
        "html" => "text/html",
        "markdown" | "md" => "text/markdown",
        "xml" => "application/xml",
        "json" => "application/json",
        "yaml" | "yml" => "application/yaml",
        "toml" => "application/toml",
        "csv" => "text/csv",
        "eml" | "msg" => "message/rfc822",
        "pst" => "application/vnd.ms-outlook-pst",
        "mbox" => "application/mbox",
        "rtf" => "application/rtf",
        "txt" | "text" => "text/plain",
        "djot" => "text/x-djot",
        _ => "application/octet-stream",
    }
}

#[cfg(all(test, feature = "chunking"))]
mod source_map_tests;
#[cfg(test)]
mod table_header_metadata_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_extraction_result;

//! PDF bookmark/outline extraction.
//!
//! Extracts the document outline (bookmarks) from the PDF catalog and returns
//! them as a list of `Uri` values: external URLs as `ExtractedUri::hyperlink()`,
//! page destinations as `ExtractedUri::anchor()`. Objects are read through an
//! [`ObjectGraph`], so extraction reads the document the native engine already opened.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use crate::pdf::object_graph::{self, ObjectGraph};
use crate::types::uri::ExtractedUri;
use lopdf::{Dictionary, Object, ObjectId};

const MAX_OUTLINE_DEPTH: usize = 50;
const MAX_OUTLINE_ITEMS: usize = 500;
const MAX_NAME_TREE_DEPTH: usize = 50;
const MAX_NAME_TREE_NODES: usize = 500;
const MAX_NAMED_DESTINATIONS: usize = 2_000;
const MAX_DESTINATION_HOPS: usize = 50;

type NamedDestinations = HashMap<Vec<u8>, Object>;
type PageNumbers = HashMap<ObjectId, u32>;

enum ResolvedPageDestination {
    Page(u32),
    OutsideLimit,
    Unresolved,
}

/// A resolved PDF outline item retained for structural recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PdfOutlineEntry {
    /// The human-readable outline title.
    pub(crate) title: String,
    /// Zero-based depth relative to the document's root outline items.
    pub(crate) depth: usize,
    /// One-based destination page, when the destination resolves within this PDF.
    pub(crate) page_number: Option<u32>,
    uri: Option<ExtractedUri>,
}

#[cfg(test)]
impl PdfOutlineEntry {
    pub(crate) fn test_entry(title: &str, depth: usize, page_number: u32) -> Self {
        Self {
            title: title.to_string(),
            depth,
            page_number: Some(page_number),
            uri: None,
        }
    }
}

/// Extract rich outline entries from a PDF's object graph.
///
/// Traversal is bounded independently of successfully decoded entries, and
/// indirect object IDs are visited at most once so malformed outline cycles
/// cannot recurse indefinitely.
pub(crate) fn extract_outline_entries<G: ObjectGraph>(document: &G, page_limit: Option<usize>) -> Vec<PdfOutlineEntry> {
    let Some(first_id) = first_outline_item(document) else {
        return Vec::new();
    };

    let named_destinations = collect_named_destinations(document);
    let page_numbers = object_graph::page_ids(document, page_limit)
        .into_iter()
        .enumerate()
        .map(|(index, id)| (id, (index + 1) as u32))
        .collect();
    let mut walker = OutlineWalker::new(document, named_destinations, page_numbers, page_limit);
    walker.walk(first_id, 0);
    walker.entries
}

/// Extract bookmarks (outlines) through the existing URI-facing API.
///
/// Resolved named destinations retain their anchor URL and now also carry page
/// metadata when the destination points into this document.
#[cfg(test)]
pub(crate) fn extract_bookmarks<G: ObjectGraph>(document: &G) -> Vec<ExtractedUri> {
    extract_bookmarks_from_entries(&extract_outline_entries(document, None))
}

pub(crate) fn extract_bookmarks_from_entries(entries: &[PdfOutlineEntry]) -> Vec<ExtractedUri> {
    entries.iter().filter_map(|entry| entry.uri.clone()).collect()
}

fn first_outline_item<G: ObjectGraph>(document: &G) -> Option<ObjectId> {
    let catalog = object_graph::catalog(document)?;
    let outlines = dereferenced_dictionary(document, catalog.get(b"Outlines").ok()?)?;
    outlines.get(b"First").ok()?.as_reference().ok()
}

struct OutlineWalker<'a, G> {
    document: &'a G,
    named_destinations: NamedDestinations,
    page_numbers: PageNumbers,
    page_limit: Option<usize>,
    membership: std::cell::RefCell<object_graph::PageTreeMembership>,
    visited: HashSet<ObjectId>,
    visited_count: usize,
    entries: Vec<PdfOutlineEntry>,
}

impl<'a, G: ObjectGraph> OutlineWalker<'a, G> {
    fn new(
        document: &'a G,
        named_destinations: NamedDestinations,
        page_numbers: PageNumbers,
        page_limit: Option<usize>,
    ) -> Self {
        Self {
            document,
            named_destinations,
            page_numbers,
            page_limit,
            membership: Default::default(),
            visited: HashSet::new(),
            visited_count: 0,
            entries: Vec::new(),
        }
    }

    fn walk(&mut self, item_id: ObjectId, depth: usize) {
        if depth > MAX_OUTLINE_DEPTH || self.visited_count >= MAX_OUTLINE_ITEMS || !self.visited.insert(item_id) {
            return;
        }
        self.visited_count += 1;

        let Some(Object::Dictionary(dict)) = object_graph::get_object(self.document, item_id) else {
            return;
        };
        let entry = self.extract_entry(&dict, depth);
        let child = dict.get(b"First").ok().and_then(|object| object.as_reference().ok());
        let sibling = dict.get(b"Next").ok().and_then(|object| object.as_reference().ok());

        if let Some(entry) = entry {
            self.entries.push(entry);
        }
        if let Some(child) = child {
            self.walk(child, depth + 1);
        }
        if let Some(sibling) = sibling {
            self.walk(sibling, depth);
        }
    }

    fn extract_entry(&self, dict: &Dictionary, depth: usize) -> Option<PdfOutlineEntry> {
        let title = dict
            .get(b"Title")
            .ok()
            .and_then(|object| decode_pdf_text(self.document, object));
        let uri = self
            .extract_destination(dict, title.clone())
            .or_else(|| self.extract_action(dict, title.clone()));
        if title.is_none() && uri.is_none() {
            return None;
        }
        let page_number = uri.as_ref().and_then(|value| value.page);

        Some(PdfOutlineEntry {
            title: title.unwrap_or_default(),
            depth,
            page_number,
            uri,
        })
    }

    fn extract_destination(&self, dict: &Dictionary, label: Option<String>) -> Option<ExtractedUri> {
        self.internal_destination_uri(dict.get(b"Dest").ok()?, label)
    }

    fn extract_action(&self, dict: &Dictionary, label: Option<String>) -> Option<ExtractedUri> {
        let action = dereferenced_dictionary(self.document, dict.get(b"A").ok()?)?;
        match action.get(b"S").ok()?.as_name().ok()? {
            b"URI" => action
                .get(b"URI")
                .ok()
                .and_then(|object| decode_uri(self.document, object))
                .map(|url| ExtractedUri::hyperlink(url, label)),
            b"GoTo" => self.internal_destination_uri(action.get(b"D").ok()?, label),
            _ => None,
        }
    }

    fn internal_destination_uri(&self, destination: &Object, label: Option<String>) -> Option<ExtractedUri> {
        let (_, resolved) = object_graph::dereference(self.document, destination)?;
        if let Some(name) = destination_name(&resolved) {
            let page = match self.resolve_named_page(name) {
                Some(ResolvedPageDestination::Page(page)) => Some(page),
                Some(ResolvedPageDestination::OutsideLimit) => return None,
                Some(ResolvedPageDestination::Unresolved) | None => None,
            };
            return Some(page_anchor(format!("#{}", String::from_utf8_lossy(name)), label, page));
        }

        match self.resolve_page_destination(&resolved, &mut HashSet::new(), 0)? {
            ResolvedPageDestination::Page(page) => Some(page_anchor(format!("#page={page}"), label, Some(page))),
            ResolvedPageDestination::OutsideLimit => None,
            ResolvedPageDestination::Unresolved => Some(page_anchor("#page=1".to_string(), label, None)),
        }
    }

    fn resolve_named_page(&self, name: &[u8]) -> Option<ResolvedPageDestination> {
        let destination = self.named_destinations.get(name)?;
        let mut visited_names = HashSet::new();
        visited_names.insert(name.to_vec());
        self.resolve_page_destination(destination, &mut visited_names, 0)
    }

    fn resolve_page_destination(
        &self,
        destination: &Object,
        visited_names: &mut HashSet<Vec<u8>>,
        hops: usize,
    ) -> Option<ResolvedPageDestination> {
        if hops > MAX_DESTINATION_HOPS {
            return None;
        }
        let (_, resolved) = object_graph::dereference(self.document, destination)?;
        match &*resolved {
            Object::Array(items) => Some(
                items
                    .first()
                    .and_then(|page| page.as_reference().ok())
                    .map_or(ResolvedPageDestination::Unresolved, |id| self.resolve_page_id(id)),
            ),
            Object::Dictionary(dict) => self.resolve_page_destination(dict.get(b"D").ok()?, visited_names, hops + 1),
            Object::String(name, _) | Object::Name(name) if visited_names.insert(name.clone()) => self
                .named_destinations
                .get(name)
                .and_then(|target| self.resolve_page_destination(target, visited_names, hops + 1)),
            _ => None,
        }
    }

    fn resolve_page_id(&self, id: ObjectId) -> ResolvedPageDestination {
        if let Some(&page) = self.page_numbers.get(&id) {
            return ResolvedPageDestination::Page(page);
        }
        if self.page_limit.is_some() && self.membership.borrow_mut().contains(self.document, id) {
            return ResolvedPageDestination::OutsideLimit;
        }
        ResolvedPageDestination::Unresolved
    }
}

fn decode_pdf_text<G: ObjectGraph>(document: &G, object: &Object) -> Option<String> {
    let (_, object) = object_graph::dereference(document, object)?;
    lopdf::decode_text_string(&object).ok().or_else(|| {
        object
            .as_str()
            .ok()
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
    })
}

fn decode_uri<G: ObjectGraph>(document: &G, object: &Object) -> Option<String> {
    let (_, object) = object_graph::dereference(document, object)?;
    object
        .as_str()
        .ok()
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
}

fn destination_name(object: &Object) -> Option<&[u8]> {
    match object {
        Object::String(name, _) | Object::Name(name) => Some(name),
        _ => None,
    }
}

fn page_anchor(url: String, label: Option<String>, page: Option<u32>) -> ExtractedUri {
    let mut uri = ExtractedUri::anchor(url, label);
    uri.page = page;
    uri
}

fn dereferenced_dictionary<G: ObjectGraph>(document: &G, object: &Object) -> Option<Dictionary> {
    match object_graph::dereference(document, object)?.1 {
        Cow::Borrowed(Object::Dictionary(dict)) => Some(dict.clone()),
        Cow::Owned(Object::Dictionary(dict)) => Some(dict),
        _ => None,
    }
}

fn collect_named_destinations<G: ObjectGraph>(document: &G) -> NamedDestinations {
    let mut destinations = HashMap::new();
    let Some(catalog) = object_graph::catalog(document) else {
        return destinations;
    };

    if let Ok(object) = catalog.get(b"Dests") {
        collect_legacy_destinations(document, object, &mut destinations);
    }
    if let Some(dests) = catalog
        .get(b"Names")
        .ok()
        .and_then(|object| dereferenced_dictionary(document, object))
        .and_then(|names| names.get(b"Dests").ok().cloned())
    {
        collect_name_tree(document, &dests, &mut destinations, &mut NameTreeBudget::default(), 0);
    }
    destinations
}

fn collect_legacy_destinations<G: ObjectGraph>(document: &G, object: &Object, destinations: &mut NamedDestinations) {
    let Some(dict) = dereferenced_dictionary(document, object) else {
        return;
    };
    for (name, destination) in dict.iter().take(MAX_NAMED_DESTINATIONS) {
        destinations.insert(name.clone(), destination.clone());
    }
}

#[derive(Default)]
struct NameTreeBudget {
    visited: HashSet<ObjectId>,
    attempted_nodes: usize,
    attempted_pairs: usize,
}

fn collect_name_tree<G: ObjectGraph>(
    document: &G,
    object: &Object,
    destinations: &mut NamedDestinations,
    budget: &mut NameTreeBudget,
    depth: usize,
) {
    if depth > MAX_NAME_TREE_DEPTH || budget.attempted_nodes >= MAX_NAME_TREE_NODES {
        return;
    }
    budget.attempted_nodes += 1;
    if let Ok(id) = object.as_reference()
        && !budget.visited.insert(id)
    {
        return;
    }
    let Some(dict) = dereferenced_dictionary(document, object) else {
        return;
    };

    collect_name_pairs(document, &dict, destinations, budget);
    let Some((_, kids)) = dict
        .get(b"Kids")
        .ok()
        .and_then(|value| object_graph::dereference(document, value))
    else {
        return;
    };
    let Ok(kids) = kids.as_array() else {
        return;
    };
    for kid in kids {
        if budget.attempted_nodes >= MAX_NAME_TREE_NODES {
            break;
        }
        collect_name_tree(document, kid, destinations, budget, depth + 1);
    }
}

fn collect_name_pairs<G: ObjectGraph>(
    document: &G,
    dict: &Dictionary,
    destinations: &mut NamedDestinations,
    budget: &mut NameTreeBudget,
) {
    let Some((_, names)) = dict
        .get(b"Names")
        .ok()
        .and_then(|value| object_graph::dereference(document, value))
    else {
        return;
    };
    let Ok(names) = names.as_array() else {
        return;
    };

    for pair in names.as_chunks::<2>().0 {
        if budget.attempted_pairs >= MAX_NAMED_DESTINATIONS || destinations.len() >= MAX_NAMED_DESTINATIONS {
            return;
        }
        budget.attempted_pairs += 1;
        if let Ok(name) = pair[0].as_str() {
            destinations.insert(name.to_vec(), pair[1].clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::uri::UriKind;
    use lopdf::{Document, StringFormat, dictionary};

    fn document_with_pages(page_count: usize) -> (Document, Vec<ObjectId>) {
        let mut document = Document::with_version("1.7");
        let pages_id = document.new_object_id();
        let page_ids = (0..page_count)
            .map(|_| {
                document.add_object(dictionary! {
                    "Type" => "Page",
                    "Parent" => pages_id,
                })
            })
            .collect::<Vec<_>>();
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => page_ids.iter().copied().map(Object::Reference).collect::<Vec<_>>(),
                "Count" => page_count as i64,
            }),
        );
        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);
        (document, page_ids)
    }

    fn attach_outlines(document: &mut Document, first: ObjectId) {
        let outlines_id = document.add_object(dictionary! {
            "Type" => "Outlines",
            "First" => first,
        });
        document.catalog_mut().unwrap().set("Outlines", outlines_id);
    }

    fn page_destination(page_id: ObjectId) -> Object {
        Object::Array(vec![Object::Reference(page_id), Object::Name(b"Fit".to_vec())])
    }

    #[test]
    fn extracts_direct_and_named_destinations() {
        let (mut document, pages) = document_with_pages(2);
        let direct_id = document.new_object_id();
        let named_destination_id = document.add_object(Object::string_literal("chapter-two"));
        let named_id = document.add_object(dictionary! {
            "Title" => Object::string_literal("Named"),
            "Dest" => named_destination_id,
        });
        document.objects.insert(
            direct_id,
            Object::Dictionary(dictionary! {
                "Title" => Object::string_literal("Direct"),
                "Dest" => page_destination(pages[0]),
                "Next" => named_id,
            }),
        );
        let dests_id = document.add_object(dictionary! {
            "Names" => vec![Object::string_literal("chapter-two"), page_destination(pages[1])],
        });
        let names_id = document.add_object(dictionary! { "Dests" => dests_id });
        document.catalog_mut().unwrap().set("Names", names_id);
        attach_outlines(&mut document, direct_id);

        let entries = extract_outline_entries(&document, None);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].page_number, Some(1));
        assert_eq!(entries[1].page_number, Some(2));
        let uris = extract_bookmarks(&document);
        assert_eq!(uris[0].url, "#page=1");
        assert_eq!(uris[1].url, "#chapter-two");
        assert_eq!(uris[1].page, Some(2));
    }

    #[test]
    fn page_limit_omits_links_to_later_pages_and_keeps_unresolved_fallback() {
        let (mut document, pages) = document_with_pages(2);
        let dests_id = document.add_object(dictionary! { "later" => page_destination(pages[1]) });
        document.catalog_mut().unwrap().set("Dests", dests_id);

        let missing_page = document.new_object_id();
        let unresolved_id = document.add_object(dictionary! {
            "Title" => Object::string_literal("Unresolved"),
            "Dest" => page_destination(missing_page),
        });
        let named_id = document.add_object(dictionary! {
            "Title" => Object::string_literal("Later named"),
            "A" => dictionary! { "S" => "GoTo", "D" => "later" },
            "Next" => unresolved_id,
        });
        let direct_id = document.add_object(dictionary! {
            "Title" => Object::string_literal("Later direct"),
            "Dest" => page_destination(pages[1]),
            "Next" => named_id,
        });
        let first_id = document.add_object(dictionary! {
            "Title" => Object::string_literal("First page"),
            "Dest" => page_destination(pages[0]),
            "Next" => direct_id,
        });
        attach_outlines(&mut document, first_id);

        let full = extract_outline_entries(&document, None);
        assert_eq!(full[1].uri.as_ref().unwrap().url, "#page=2");
        assert_eq!(full[2].uri.as_ref().unwrap().url, "#later");
        assert_eq!(full[2].page_number, Some(2));

        let limited = extract_outline_entries(&document, Some(1));
        assert_eq!(limited.len(), 4);
        assert_eq!(limited[0], full[0]);
        assert_eq!(limited[1].title, "Later direct");
        assert!(limited[1].uri.is_none());
        assert_eq!(limited[2].title, "Later named");
        assert!(limited[2].uri.is_none());
        assert_eq!(limited[3], full[3]);
        assert_eq!(limited[3].uri.as_ref().unwrap().url, "#page=1");
        assert_eq!(limited[3].page_number, None);
    }

    #[test]
    fn page_limit_omits_bookmark_to_page_without_parent() {
        let (mut document, pages) = document_with_pages(2);
        document.get_dictionary_mut(pages[1]).unwrap().remove(b"Parent");
        let detached_page = document.add_object(dictionary! { "Type" => "Page" });
        let unresolved = document.add_object(dictionary! {
            "Title" => Object::string_literal("Detached page"),
            "Dest" => page_destination(detached_page),
        });
        let bookmark = document.add_object(dictionary! {
            "Title" => Object::string_literal("Second page"),
            "Dest" => page_destination(pages[1]),
            "Next" => unresolved,
        });
        attach_outlines(&mut document, bookmark);

        let full = extract_outline_entries(&document, None);
        assert_eq!(full[0].uri.as_ref().unwrap().url, "#page=2");
        let limited = extract_outline_entries(&document, Some(1));
        assert!(limited[0].uri.is_none());
        assert_eq!(limited[1], full[1]);
        assert_eq!(limited[1].uri.as_ref().unwrap().url, "#page=1");

        // The missing backlink can also be below an intermediate /Pages node.
        let root = document
            .catalog()
            .unwrap()
            .get(b"Pages")
            .unwrap()
            .as_reference()
            .unwrap();
        let subtree = document.add_object(dictionary! {
            "Type" => "Pages", "Count" => 1, "Parent" => root, "Kids" => vec![Object::Reference(pages[1])],
        });
        document
            .get_dictionary_mut(root)
            .unwrap()
            .set("Kids", vec![Object::Reference(pages[0]), Object::Reference(subtree)]);
        assert_eq!(extract_outline_entries(&document, None), full);
        assert_eq!(extract_outline_entries(&document, Some(1)), limited);
    }

    struct CountingGraph {
        document: Document,
        page_reads: std::cell::Cell<usize>,
        parent_reads: std::cell::Cell<usize>,
    }

    impl ObjectGraph for CountingGraph {
        fn trailer_entry(&self, key: &[u8]) -> Option<Object> {
            self.document.trailer_entry(key)
        }
        fn stored_object(&self, id: ObjectId) -> Option<Object> {
            let object = self.document.stored_object(id)?;
            if object.as_dict().ok().and_then(|node| node.get_type().ok()) == Some(b"Page") {
                self.page_reads.set(self.page_reads.get() + 1);
            }
            if object.as_dict().ok().and_then(|node| node.get_type().ok()) == Some(b"Pages") {
                self.parent_reads.set(self.parent_reads.get() + 1);
            }
            Some(object)
        }
        fn stored_stream(&self, _id: ObjectId) -> Option<(Dictionary, bytes::Bytes)> {
            None
        }

        fn object_count(&self) -> usize {
            self.document.object_count()
        }
        fn xref_start(&self) -> usize {
            self.document.xref_start
        }
    }

    #[test]
    fn limited_outline_does_not_read_intervening_pages() {
        let (mut document, pages) = document_with_pages(300);
        let last = document.add_object(dictionary! {
            "Title" => Object::string_literal("Last page"),
            "Dest" => page_destination(pages[299]),
        });
        let penultimate = document.add_object(dictionary! {
            "Title" => Object::string_literal("Penultimate page"),
            "Dest" => page_destination(pages[298]),
            "Next" => last,
        });
        attach_outlines(&mut document, penultimate);
        let graph = CountingGraph {
            document,
            page_reads: 0.into(),
            parent_reads: 0.into(),
        };
        let entries = extract_outline_entries(&graph, Some(1));
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|entry| entry.uri.is_none()));
        assert_eq!(graph.page_reads.get(), 3);
        // One read for the visible prefix and one for both destination lookups.
        assert_eq!(graph.parent_reads.get(), 2);
    }

    #[test]
    fn nested_bookmark_lookup_stops_at_the_destination_and_resumes() {
        let (mut document, pages) = document_with_pages(300);
        let root = document
            .catalog()
            .unwrap()
            .get(b"Pages")
            .unwrap()
            .as_reference()
            .unwrap();
        let nested = document.add_object(dictionary! {
            "Type" => "Pages", "Parent" => root, "Count" => 300,
            "Kids" => pages.iter().copied().map(Object::Reference).collect::<Vec<_>>(),
        });
        document
            .get_dictionary_mut(root)
            .unwrap()
            .set("Kids", vec![Object::Reference(nested)]);
        for &page in &pages {
            document.get_dictionary_mut(page).unwrap().remove(b"Parent");
        }

        let graph = CountingGraph {
            document,
            page_reads: 0.into(),
            parent_reads: 0.into(),
        };
        let mut membership = object_graph::PageTreeMembership::default();
        assert!(membership.contains(&graph, pages[1]));
        // One destination lookup and two page dictionaries from the /Kids walk.
        assert_eq!(graph.page_reads.get(), 3);
        assert!(membership.contains(&graph, pages[3]));
        // The second lookup reads only the next two pages.
        assert_eq!(graph.page_reads.get(), 6);
        assert!(membership.contains(&graph, pages[2]));
        assert!(graph.page_reads.get() <= 7);
    }

    #[test]
    fn legacy_destinations_allow_names_and_kids_keys() {
        let (mut document, pages) = document_with_pages(2);
        let legacy_id = document.add_object(dictionary! {
            "Kids" => page_destination(pages[0]),
            "Names" => page_destination(pages[1]),
        });
        document.catalog_mut().unwrap().set("Dests", legacy_id);

        let destinations = collect_named_destinations(&document);
        assert!(destinations.contains_key(b"Kids".as_slice()));
        assert!(destinations.contains_key(b"Names".as_slice()));
    }

    #[test]
    fn repeated_name_pairs_consume_the_attempt_budget() {
        let (mut document, pages) = document_with_pages(1);
        let mut names = Vec::with_capacity((MAX_NAMED_DESTINATIONS + 1) * 2);
        for _ in 0..MAX_NAMED_DESTINATIONS {
            names.push(Object::string_literal("duplicate"));
            names.push(page_destination(pages[0]));
        }
        names.push(Object::string_literal("after-budget"));
        names.push(page_destination(pages[0]));
        let dests_id = document.add_object(dictionary! { "Names" => names });
        let names_id = document.add_object(dictionary! { "Dests" => dests_id });
        document.catalog_mut().unwrap().set("Names", names_id);

        let destinations = collect_named_destinations(&document);
        assert!(destinations.contains_key(b"duplicate".as_slice()));
        assert!(!destinations.contains_key(b"after-budget".as_slice()));
    }

    #[test]
    fn malformed_kids_consume_the_node_budget() {
        let (mut document, pages) = document_with_pages(1);
        let late_leaf = document.add_object(dictionary! {
            "Names" => vec![Object::string_literal("after-budget"), page_destination(pages[0])],
        });
        let mut kids = vec![Object::Null; MAX_NAME_TREE_NODES];
        kids.push(Object::Reference(late_leaf));
        let dests_id = document.add_object(dictionary! { "Kids" => kids });
        let names_id = document.add_object(dictionary! { "Dests" => dests_id });
        document.catalog_mut().unwrap().set("Names", names_id);

        let destinations = collect_named_destinations(&document);
        assert!(!destinations.contains_key(b"after-budget".as_slice()));
    }

    #[test]
    fn retains_relative_nested_depth() {
        let (mut document, pages) = document_with_pages(1);
        let child_id = document.add_object(dictionary! {
            "Title" => Object::string_literal("Child"),
            "Dest" => page_destination(pages[0]),
        });
        let root_id = document.add_object(dictionary! {
            "Title" => Object::string_literal("Root"),
            "Dest" => page_destination(pages[0]),
            "First" => child_id,
        });
        attach_outlines(&mut document, root_id);

        let entries = extract_outline_entries(&document, None);
        assert_eq!(entries.iter().map(|entry| entry.depth).collect::<Vec<_>>(), vec![0, 1]);
    }

    #[test]
    fn stops_at_malformed_sibling_cycle() {
        let (mut document, pages) = document_with_pages(1);
        let first_id = document.new_object_id();
        let second_id = document.new_object_id();
        document.objects.insert(
            first_id,
            Object::Dictionary(dictionary! {
                "Title" => Object::string_literal("First"),
                "Dest" => page_destination(pages[0]),
                "Next" => second_id,
            }),
        );
        document.objects.insert(
            second_id,
            Object::Dictionary(dictionary! {
                "Title" => Object::string_literal("Second"),
                "Dest" => page_destination(pages[0]),
                "Next" => first_id,
            }),
        );
        attach_outlines(&mut document, first_id);

        let entries = extract_outline_entries(&document, None);
        assert_eq!(
            entries.iter().map(|entry| entry.title.as_str()).collect::<Vec<_>>(),
            vec!["First", "Second"]
        );
    }

    #[test]
    fn stops_at_malformed_child_cycle() {
        let (mut document, pages) = document_with_pages(1);
        let root_id = document.new_object_id();
        document.objects.insert(
            root_id,
            Object::Dictionary(dictionary! {
                "Title" => Object::string_literal("Root"),
                "Dest" => page_destination(pages[0]),
                "First" => root_id,
            }),
        );
        attach_outlines(&mut document, root_id);

        let entries = extract_outline_entries(&document, None);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].depth, 0);
    }

    #[test]
    fn preserves_compatibility_uri_output_and_decodes_pdf_text() {
        let (mut document, pages) = document_with_pages(2);
        let title_id = document.add_object(Object::String(b"Rate \x8b".to_vec(), StringFormat::Literal));
        let url_id = document.add_object(Object::string_literal("https://example.com"));
        let uri_id = document.add_object(dictionary! {
            "Title" => title_id,
            "A" => dictionary! {
                "S" => "URI",
                "URI" => url_id,
            },
        });
        let page_id = document.add_object(dictionary! {
            "Title" => Object::string_literal("Page two"),
            "Dest" => page_destination(pages[1]),
            "Next" => uri_id,
        });
        attach_outlines(&mut document, page_id);

        let uris = extract_bookmarks(&document);
        assert_eq!(uris.len(), 2);
        assert_eq!(uris[0].url, "#page=2");
        assert_eq!(uris[0].label.as_deref(), Some("Page two"));
        assert_eq!(uris[0].page, Some(2));
        assert_eq!(uris[0].kind, UriKind::Anchor);
        assert_eq!(uris[1].url, "https://example.com");
        assert_eq!(uris[1].label.as_deref(), Some("Rate ‰"));
        assert_eq!(uris[1].page, None);
        assert_eq!(uris[1].kind, UriKind::Hyperlink);
    }

    #[test]
    fn missing_outlines_returns_no_entries() {
        let (document, _) = document_with_pages(1);
        assert!(extract_outline_entries(&document, None).is_empty());
        assert!(extract_bookmarks(&document).is_empty());
    }
}

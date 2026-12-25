//! Which embedded objects belong to the slides left out of an extraction.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek};

use super::container::PptxContainer;
use super::parser::parse_internal_targets;

const EMBEDDINGS_PREFIX: &str = "ppt/embeddings/";

/// Template parts are shared by slides, so what they embed belongs to no single slide.
const TEMPLATE_PREFIXES: [&str; 3] = ["ppt/slidelayouts/", "ppt/slidemasters/", "ppt/notesmasters/"];

/// The embedding parts that the slides in `skipped_slides` reach through their relationships and
/// no other slide does, lowercased. `None` when a skipped slide's relationships cannot be read.
pub(super) fn skipped_slide_embeddings<R: Read + Seek>(
    container: &mut PptxContainer<R>,
    skipped_slides: &[u32],
) -> Option<HashSet<String>> {
    let entries: HashMap<String, String> = container
        .package
        .archive_mut()
        .file_names()
        .filter_map(std::result::Result::ok)
        .map(|name| (name.to_ascii_lowercase(), name.into_owned()))
        .collect();
    let (mut skipped, mut shown) = (Vec::new(), Vec::new());
    for (number, path) in (1u32..).zip(container.slide_paths()) {
        if skipped_slides.binary_search(&number).is_ok() {
            skipped.push(path.clone());
        } else {
            shown.push(path.clone());
        }
    }
    let slides: HashSet<String> = container
        .slide_paths()
        .iter()
        .map(|path| path.to_ascii_lowercase())
        .collect();

    let (mut reached, complete) = reachable_embeddings(container, &entries, &slides, skipped);
    if !complete {
        return None;
    }
    if !reached.is_empty() {
        let (kept, _) = reachable_embeddings(container, &entries, &slides, shown);
        reached.retain(|name| !kept.contains(name));
    }
    Some(reached)
}

/// The embeddings reachable from `roots` without passing through another slide or a template part,
/// and whether every relationships part on the way could be read.
fn reachable_embeddings<R: Read + Seek>(
    container: &mut PptxContainer<R>,
    entries: &HashMap<String, String>,
    slides: &HashSet<String>,
    roots: Vec<String>,
) -> (HashSet<String>, bool) {
    let mut embeddings = HashSet::new();
    let mut complete = true;
    let mut visited = HashSet::new();
    let mut pending = roots;
    while let Some(part) = pending.pop() {
        let rels_path = container.get_slide_rels_path(&part).to_ascii_lowercase();
        let Some(rels_entry) = entries.get(&rels_path) else {
            continue;
        };
        let Ok(targets) = container
            .read_file(rels_entry)
            .and_then(|data| parse_internal_targets(&data))
        else {
            complete = false;
            continue;
        };
        let base = part.rsplit_once('/').map_or("", |(directory, _)| directory);
        for target in targets {
            // A target that leaves the package names no part. ~keep
            let Ok(resolved) = crate::extractors::security::resolve_container_entry(base, &target) else {
                continue;
            };
            let name = resolved.to_ascii_lowercase();
            if name.starts_with(EMBEDDINGS_PREFIX) {
                embeddings.insert(name);
            } else if !slides.contains(&name)
                && !TEMPLATE_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
                && let Some(entry) = entries.get(&name)
                && visited.insert(name)
            {
                pending.push(entry.clone());
            }
        }
    }
    (embeddings, complete)
}

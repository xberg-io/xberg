//! Which slide parts a presentation shows, and in what order.
//!
//! PowerPoint keeps a slide's part name when the slide is moved, so the order is the one of
//! `<p:sldIdLst>` in `ppt/presentation.xml`, not the one of the file numbers.

use std::collections::{BTreeSet, HashMap, HashSet};

use super::parser::{parse_presentation_slide_rels, parse_slide_id_list};

/// How many part names a warning about unlisted slides spells out.
const MAX_NAMED_PARTS: usize = 5;

/// The slides of one presentation.
pub(super) struct SlideOrder {
    pub(super) paths: Vec<String>,
    /// `p:sldId/@id` to the 1-indexed position of that slide in `paths`.
    pub(super) id_positions: HashMap<u32, u32>,
    /// Messages for the extraction's processing warnings.
    pub(super) warnings: Vec<String>,
}

pub(super) fn is_slide_part(name: &str) -> bool {
    name.starts_with("ppt/slides/slide") && name.ends_with(".xml")
}

/// Order the slides by the presentation's slide list. Without a list that names at least one
/// slide relationship, fall back to the file numbers of the related parts, or of `part_names`
/// when the presentation relationships cannot be read.
pub(super) fn resolve_slide_order(
    presentation: Option<&[u8]>,
    presentation_rels: Option<&[u8]>,
    part_names: Vec<String>,
) -> SlideOrder {
    let mut warnings = Vec::new();
    let related = match presentation_rels.map(parse_presentation_slide_rels) {
        Some(Ok(related)) => Some(related),
        Some(Err(error)) => {
            warnings.push(format!(
                "ppt/_rels/presentation.xml.rels could not be parsed; it was ignored: {error}"
            ));
            None
        }
        None => None,
    };
    let listed = presentation
        .and_then(|data| parse_slide_id_list(data).ok())
        .unwrap_or_default();

    let mut paths = Vec::new();
    let mut id_positions = HashMap::new();
    let mut unresolved = 0usize;

    let by_rel_id: HashMap<&str, &str> = related
        .iter()
        .flatten()
        .map(|(rel_id, path)| (rel_id.as_str(), path.as_str()))
        .collect();
    let mut seen = HashSet::new();
    for slide in &listed {
        let Some(&path) = by_rel_id.get(slide.rel_id.as_str()) else {
            unresolved += 1;
            continue;
        };
        if !seen.insert(path) {
            continue;
        }
        paths.push(path.to_string());
        if let Some(id) = slide.id {
            id_positions.insert(id, paths.len() as u32);
        }
    }

    let by_file_number = paths.is_empty();
    if by_file_number {
        paths = match &related {
            // Several relationships may name one part.
            Some(related) => related
                .iter()
                .map(|(_, path)| path.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            None => part_names.clone(),
        };
        sort_by_file_number(&mut paths);
        if !paths.is_empty() {
            let cause = if listed.is_empty() {
                "ppt/presentation.xml has no readable slide list"
            } else if related.is_none() {
                "The slide list in ppt/presentation.xml cannot be resolved without the presentation relationships"
            } else {
                "No entry of the slide list in ppt/presentation.xml names a slide relationship"
            };
            warnings.push(format!("{cause}; slides were ordered by file number"));
        }
    } else if unresolved > 0 {
        warnings.push(format!(
            "{unresolved} slide list entries in ppt/presentation.xml name no slide relationship and were skipped"
        ));
    }

    let extracted: HashSet<&str> = paths.iter().map(String::as_str).collect();
    let omitted: BTreeSet<&str> = related
        .iter()
        .flatten()
        .map(|(_, path)| path.as_str())
        .chain(part_names.iter().map(String::as_str))
        .filter(|path| !extracted.contains(path))
        .collect();
    if !omitted.is_empty() {
        let mut named: Vec<String> = omitted.iter().map(|path| path.to_string()).collect();
        sort_by_file_number(&mut named);
        named.truncate(MAX_NAMED_PARTS);
        let more = if omitted.len() > named.len() { ", ..." } else { "" };
        let reason = if by_file_number {
            "are not related by the presentation"
        } else {
            "are not in the presentation's slide list"
        };
        warnings.push(format!(
            "{} slide parts {reason} and were not extracted: {}{more}",
            omitted.len(),
            named.join(", ")
        ));
    }

    SlideOrder {
        paths,
        id_positions,
        warnings,
    }
}

fn sort_by_file_number(paths: &mut [String]) {
    paths.sort_by_key(|path| {
        path.rsplit('/')
            .next()
            .and_then(|name| name.strip_prefix("slide"))
            .and_then(|name| name.strip_suffix(".xml"))
            .and_then(|number| number.parse::<u32>().ok())
            .unwrap_or(u32::MAX)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_slide_paths_sorted_numerically() {
        let mut paths = vec![
            "ppt/slides/slide1.xml".to_string(),
            "ppt/slides/slide10.xml".to_string(),
            "ppt/slides/slide2.xml".to_string(),
            "ppt/slides/slide20.xml".to_string(),
            "ppt/slides/slide3.xml".to_string(),
            "ppt/slides/slide11.xml".to_string(),
        ];

        sort_by_file_number(&mut paths);

        assert_eq!(
            paths,
            vec![
                "ppt/slides/slide1.xml",
                "ppt/slides/slide2.xml",
                "ppt/slides/slide3.xml",
                "ppt/slides/slide10.xml",
                "ppt/slides/slide11.xml",
                "ppt/slides/slide20.xml",
            ]
        );
    }

    const RELS: &[u8] = br#"<Relationships><Relationship Id="rId1" Type="t/slide" Target="slides/slide1.xml"/><Relationship Id="rId2" Type="t/slide" Target="slides/slide2.xml"/></Relationships>"#;

    fn presentation(list: &str) -> Vec<u8> {
        format!(
            r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">{list}</p:presentation>"#
        )
        .into_bytes()
    }

    fn part_names() -> Vec<String> {
        vec!["ppt/slides/slide2.xml".to_string(), "ppt/slides/slide1.xml".to_string()]
    }

    #[test]
    fn a_skipped_list_entry_does_not_take_a_position() {
        let xml = presentation(
            r#"<p:sldIdLst><p:sldId id="256" r:id="rId9"/><p:sldId id="257" r:id="rId2"/><p:sldId id="258" r:id="rId1"/></p:sldIdLst>"#,
        );
        let order = resolve_slide_order(Some(&xml), Some(RELS), part_names());

        assert_eq!(order.paths, vec!["ppt/slides/slide2.xml", "ppt/slides/slide1.xml"]);
        assert_eq!(order.id_positions, HashMap::from([(257, 1), (258, 2)]));
        assert_eq!(
            order.warnings,
            vec!["1 slide list entries in ppt/presentation.xml name no slide relationship and were skipped"]
        );
    }

    #[test]
    fn a_strict_presentation_orders_its_slides() {
        let xml = br#"<p:presentation xmlns:p="http://purl.oclc.org/ooxml/presentationml/main" xmlns:r="http://purl.oclc.org/ooxml/officeDocument/relationships"><p:sldIdLst><p:sldId id="256" r:id="rId2"/><p:sldId id="257" r:id="rId1"/></p:sldIdLst></p:presentation>"#;
        let order = resolve_slide_order(Some(xml), Some(RELS), part_names());

        assert_eq!(order.paths, vec!["ppt/slides/slide2.xml", "ppt/slides/slide1.xml"]);
        assert_eq!(order.warnings, Vec::<String>::new());
    }

    #[test]
    fn a_list_naming_no_slide_relationship_falls_back_to_file_numbers() {
        let xml = presentation(r#"<p:sldIdLst><p:sldId id="256" r:id="rId9"/></p:sldIdLst>"#);
        let order = resolve_slide_order(Some(&xml), Some(RELS), part_names());

        assert_eq!(order.paths, vec!["ppt/slides/slide1.xml", "ppt/slides/slide2.xml"]);
        assert_eq!(order.id_positions, HashMap::new());
        assert_eq!(
            order.warnings,
            vec![
                "No entry of the slide list in ppt/presentation.xml names a slide relationship; \
                 slides were ordered by file number"
            ]
        );
    }

    #[test]
    fn missing_relationships_fall_back_to_the_part_names() {
        let order = resolve_slide_order(None, None, part_names());

        assert_eq!(order.paths, vec!["ppt/slides/slide1.xml", "ppt/slides/slide2.xml"]);
        assert_eq!(
            order.warnings,
            vec!["ppt/presentation.xml has no readable slide list; slides were ordered by file number"]
        );
    }

    #[test]
    fn a_part_named_by_two_relationships_is_one_slide() {
        let rels = br#"<Relationships><Relationship Id="rId1" Type="t/slide" Target="slides/slide1.xml"/><Relationship Id="rId2" Type="t/slide" Target="/ppt/slides/slide1.xml"/></Relationships>"#;
        let order = resolve_slide_order(None, Some(rels), vec!["ppt/slides/slide1.xml".to_string()]);

        assert_eq!(order.paths, vec!["ppt/slides/slide1.xml"]);
    }

    #[test]
    fn damaged_relationships_are_reported_by_name() {
        let xml = presentation(r#"<p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst>"#);
        let order = resolve_slide_order(Some(&xml), Some(b"<Relationships>"), part_names());

        assert_eq!(order.paths, vec!["ppt/slides/slide1.xml", "ppt/slides/slide2.xml"]);
        assert_eq!(
            order.warnings,
            vec![
                "ppt/_rels/presentation.xml.rels could not be parsed; it was ignored: \
                 Parsing error: Failed to parse presentation rels: the root node was opened but never closed",
                "The slide list in ppt/presentation.xml cannot be resolved without the presentation \
                 relationships; slides were ordered by file number",
            ]
        );
    }

    #[test]
    fn a_part_left_out_of_the_fallback_is_reported_as_unrelated() {
        let mut names = part_names();
        names.push("ppt/slides/slide3.xml".to_string());
        let order = resolve_slide_order(None, Some(RELS), names);

        assert_eq!(order.paths, vec!["ppt/slides/slide1.xml", "ppt/slides/slide2.xml"]);
        assert_eq!(
            order.warnings,
            vec![
                "ppt/presentation.xml has no readable slide list; slides were ordered by file number",
                "1 slide parts are not related by the presentation and were not extracted: ppt/slides/slide3.xml",
            ]
        );
    }

    #[test]
    fn a_package_without_slides_raises_no_warning() {
        let order = resolve_slide_order(None, None, Vec::new());

        assert!(order.paths.is_empty());
        assert_eq!(order.warnings, Vec::<String>::new());
    }
}

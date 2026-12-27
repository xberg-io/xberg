//! GML (Geography Markup Language) extractor.
//!
//! Reads GML 2, 3.1 and 3.2 documents, including WFS feature collections and application
//! schema files. The summary holds the reference systems (`srsName`), the first envelope,
//! the feature types with their counts, the geometry types and a bounded table of features
//! with their `gml:id`, `gml:name`, `gml:description` and simple property values. The summary
//! lists no geometry coordinates, but the text nodes of the file that follow it, as the XML
//! extractor reads them, include them, so no property value is lost to the listing caps.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::mime::GML_MIME_TYPE;
use crate::extractors::SyncExtractor;
use crate::extractors::gpx::{declare_utf8, decode_gpx_source};
use crate::extractors::security::SecurityBudget;
use crate::extractors::xml::XmlExtractor;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::ProcessingWarning;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata::{FormatMetadata, GmlMetadata, Metadata, finite_numbers};
use async_trait::async_trait;
use roxmltree::Node;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

const FULL_TEXT_HEADING: &str = "Full text";
const WARNING_SOURCE: &str = "gml";
const GML_NAMESPACES: [&str; 2] = ["http://www.opengis.net/gml", "http://www.opengis.net/gml/3.2"];
const MAX_LISTED_FEATURES: usize = 1000;
const MAX_FEATURE_TYPES: usize = 1000;
const MAX_REFERENCE_SYSTEMS: usize = 100;
const MAX_LISTED_PROPERTIES: usize = 20;
const MAX_TEXT_BYTES: usize = 1024;
const OTHER_BUCKET: &str = "(other)";

const MEMBER_ELEMENTS: &[&str] = &["featureMember", "featureMembers", "member"];
const GEOMETRY_ELEMENTS: &[&str] = &[
    "Point",
    "LineString",
    "LinearRing",
    "Polygon",
    "Curve",
    "Surface",
    "MultiPoint",
    "MultiLineString",
    "MultiPolygon",
    "MultiCurve",
    "MultiSurface",
    "MultiGeometry",
    "Box",
];

/// GML extractor.
#[cfg_attr(alef, alef(skip))]
pub struct GmlExtractor;

impl GmlExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for GmlExtractor {
    fn default() -> Self {
        Self::new()
    }
}

fn is_gml(node: Node<'_, '_>) -> bool {
    node.tag_name()
        .namespace()
        .is_some_and(|namespace| GML_NAMESPACES.contains(&namespace))
}

fn clip(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.len() <= MAX_TEXT_BYTES {
        return trimmed.to_string();
    }
    let mut end = MAX_TEXT_BYTES;
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].to_string()
}

fn element_children<'a, 'input>(node: Node<'a, 'input>) -> impl Iterator<Item = Node<'a, 'input>> {
    node.children().filter(Node::is_element)
}

fn gml_child_text(node: Node<'_, '_>, name: &str) -> Option<String> {
    element_children(node)
        .find(|child| is_gml(*child) && child.tag_name().name() == name)
        .and_then(|child| child.text())
        .map(clip)
        .filter(|text| !text.is_empty())
}

fn gml_id(node: Node<'_, '_>) -> Option<String> {
    node.attributes()
        .find(|attribute| {
            attribute.name() == "id" && attribute.namespace().is_none_or(|ns| GML_NAMESPACES.contains(&ns))
        })
        .map(|attribute| clip(attribute.value()))
        .filter(|id| !id.is_empty())
}

fn warn(message: String) -> ProcessingWarning {
    ProcessingWarning {
        source: Cow::Borrowed(WARNING_SOURCE),
        message: Cow::Owned(message),
    }
}

fn parse_corner(text: &str) -> Option<(f64, f64)> {
    let mut numbers = text
        .split(|character: char| character.is_whitespace() || character == ',')
        .filter(|part| !part.is_empty())
        .map(str::parse::<f64>);
    let x = numbers.next()?.ok()?;
    let y = numbers.next()?.ok()?;
    (x.is_finite() && y.is_finite()).then_some((x, y))
}

struct Envelope {
    reference_system: Option<String>,
    lower: Option<String>,
    upper: Option<String>,
    /// `[first axis min, second axis min, first axis max, second axis max]` in the axis order of the CRS.
    bounds: Option<[f64; 4]>,
}

fn read_envelope(root: Node<'_, '_>) -> Option<Envelope> {
    let envelope = root
        .descendants()
        .find(|node| node.is_element() && is_gml(*node) && matches!(node.tag_name().name(), "Envelope" | "Box"))?;
    let reference_system = envelope.attribute("srsName").map(clip);
    let (lower, upper) = match (
        gml_child_text(envelope, "lowerCorner"),
        gml_child_text(envelope, "upperCorner"),
    ) {
        (Some(lower), Some(upper)) => (Some(lower), Some(upper)),
        _ => {
            // GML 2 `Box`: one `coordinates` element holding two tuples.
            let coordinates = gml_child_text(envelope, "coordinates");
            let mut tuples = coordinates
                .as_deref()
                .unwrap_or("")
                .split_whitespace()
                .map(str::to_string);
            (tuples.next(), tuples.next())
        }
    };
    let bounds = match (
        lower.as_deref().and_then(parse_corner),
        upper.as_deref().and_then(parse_corner),
    ) {
        (Some(lower), Some(upper)) => Some([lower.0, lower.1, upper.0, upper.1]),
        _ => None,
    };
    Some(Envelope {
        reference_system,
        lower,
        upper,
        bounds,
    })
}

struct Feature {
    kind: String,
    id: Option<String>,
    name: Option<String>,
    description: Option<String>,
    geometry: Option<String>,
    properties: Vec<(String, String)>,
}

fn is_gml_metadata(node: Node<'_, '_>) -> bool {
    is_gml(node)
        && matches!(
            node.tag_name().name(),
            "boundedBy" | "name" | "description" | "descriptionReference" | "identifier" | "metaDataProperty"
        )
}

/// Feature elements of a collection: the children of its member elements. A root that is not
/// a GML collection and has no members is itself the single feature.
fn feature_nodes<'a, 'input>(root: Node<'a, 'input>) -> Vec<Node<'a, 'input>> {
    let mut features = Vec::new();
    for member in element_children(root).filter(|child| MEMBER_ELEMENTS.contains(&child.tag_name().name())) {
        features.extend(element_children(member).filter(|child| !is_gml_metadata(*child)));
    }
    if features.is_empty() && !is_gml(root) {
        features.push(root);
    }
    features
}

fn read_feature(node: Node<'_, '_>) -> Feature {
    let geometry = node
        .descendants()
        .find(|descendant| {
            descendant.is_element() && is_gml(*descendant) && GEOMETRY_ELEMENTS.contains(&descendant.tag_name().name())
        })
        .map(|geometry| geometry.tag_name().name().to_string());
    let properties = element_children(node)
        .filter(|child| !is_gml(*child))
        .filter(|child| !child.children().any(|inner| inner.is_element()))
        .filter_map(|child| {
            let value = child.text().map(clip).filter(|text| !text.is_empty())?;
            Some((child.tag_name().name().to_string(), value))
        })
        .collect();
    Feature {
        kind: node.tag_name().name().to_string(),
        id: gml_id(node),
        name: gml_child_text(node, "name"),
        description: gml_child_text(node, "description"),
        geometry,
        properties,
    }
}

fn count_rows(header: [&str; 2], counts: &BTreeMap<String, usize>) -> Vec<Vec<String>> {
    let mut rows = vec![header.map(String::from).to_vec()];
    rows.extend(counts.iter().map(|(name, count)| vec![name.clone(), count.to_string()]));
    rows
}

fn bump(counts: &mut BTreeMap<String, usize>, name: &str, limit: usize) {
    if counts.contains_key(name) || counts.len() < limit {
        *counts.entry(name.to_string()).or_default() += 1;
    } else {
        *counts.entry(OTHER_BUCKET.to_string()).or_default() += 1;
    }
}

fn push_features(
    builder: &mut InternalDocumentBuilder,
    budget: &mut SecurityBudget,
    listed: Vec<Feature>,
    total: usize,
) -> Result<()> {
    if listed.is_empty() {
        return Ok(());
    }
    builder.push_heading(2, &format!("Features ({} of {total})", listed.len()), None, None);
    let mut rows = vec![
        ["Type", "Id", "Name", "Description", "Geometry", "Properties"]
            .map(String::from)
            .to_vec(),
    ];
    for feature in listed {
        let properties = feature
            .properties
            .iter()
            .take(MAX_LISTED_PROPERTIES)
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join("; ");
        rows.push(vec![
            feature.kind,
            feature.id.unwrap_or_default(),
            feature.name.unwrap_or_default(),
            feature.description.unwrap_or_default(),
            feature.geometry.unwrap_or_default(),
            properties,
        ]);
    }
    budget.add_cells(rows.len() * rows[0].len())?;
    builder.push_table_from_cells(&rows, None, None);
    Ok(())
}

fn build_document(content: &[u8], config: &ExtractionConfig) -> Result<InternalDocument> {
    let default_limits;
    let limits = match config.security_limits.as_ref() {
        Some(limits) => limits,
        None => {
            default_limits = crate::extractors::security::SecurityLimits::default();
            &default_limits
        }
    };
    let (text, decoded_lossily) = decode_gpx_source(content);
    // The XML extractor's streaming parse enforces depth, entity-length and iteration
    // limits before the whole document is materialised as a tree below.
    let utf8_source = declare_utf8(&text);
    let full_text = XmlExtractor::new().extract_sync(utf8_source.as_bytes(), "application/xml", config)?;
    let tree = roxmltree::Document::parse(&text)
        .map_err(|error| crate::error::XbergError::parsing(format!("Invalid GML document: {error}")))?;
    let root = tree.root_element();
    if !tree.descendants().any(|node| node.is_element() && is_gml(node)) {
        return Err(crate::error::XbergError::parsing(format!(
            "Not a GML document: no element of the GML namespace under root `{}`",
            root.tag_name().name()
        )));
    }

    let mut budget = SecurityBudget::from_limits(limits).with_cancel(config.runtime.cancel_token.as_ref());
    let mut builder = InternalDocumentBuilder::new("gml");
    builder.set_mime_type(GML_MIME_TYPE);
    let mut warnings = Vec::new();

    let mut reference_systems = BTreeSet::new();
    let mut geometry_counts = BTreeMap::new();
    for node in root.descendants().filter(Node::is_element) {
        if let Some(system) = node.attribute("srsName")
            && reference_systems.len() < MAX_REFERENCE_SYSTEMS
        {
            reference_systems.insert(clip(system));
        }
        if is_gml(node) && GEOMETRY_ELEMENTS.contains(&node.tag_name().name()) {
            bump(&mut geometry_counts, node.tag_name().name(), MAX_FEATURE_TYPES);
        }
    }

    let nodes = feature_nodes(root);
    let mut type_counts = BTreeMap::new();
    let mut listed = Vec::new();
    for node in &nodes {
        bump(&mut type_counts, node.tag_name().name(), MAX_FEATURE_TYPES);
        if listed.len() < MAX_LISTED_FEATURES {
            listed.push(read_feature(*node));
        }
    }
    let envelope = read_envelope(root);
    let name = gml_child_text(root, "name");
    let description = gml_child_text(root, "description");

    builder.push_title(name.as_deref().unwrap_or("GML document"), None, None);
    if let Some(description) = &description {
        builder.push_paragraph(description, Vec::new(), None, None);
    }
    let mut entries = vec![("Root element".to_string(), root.tag_name().name().to_string())];
    if let Some(system) = reference_systems.iter().next() {
        entries.push(("Reference system".to_string(), system.clone()));
    }
    if let Some(Envelope {
        lower: Some(lower),
        upper: Some(upper),
        ..
    }) = &envelope
    {
        entries.push(("Envelope".to_string(), format!("{lower} to {upper}")));
    }
    entries.push(("Features".to_string(), nodes.len().to_string()));
    builder.push_metadata_block(&entries, None);

    if !type_counts.is_empty() {
        builder.push_heading(2, "Feature types", None, None);
        builder.push_table_from_cells(&count_rows(["Type", "Count"], &type_counts), None, None);
    }
    if !geometry_counts.is_empty() {
        builder.push_heading(2, "Geometry types", None, None);
        builder.push_table_from_cells(&count_rows(["Type", "Count"], &geometry_counts), None, None);
    }
    push_features(&mut builder, &mut budget, listed, nodes.len())?;
    if nodes.len() > MAX_LISTED_FEATURES {
        warnings.push(warn(format!(
            "Only the first {MAX_LISTED_FEATURES} of {} features are listed",
            nodes.len()
        )));
    }
    if decoded_lossily {
        crate::core::diagnostics::push_lossy_decode_warning(&mut warnings, WARNING_SOURCE, "GML source");
    }

    let counts =
        |counts: BTreeMap<String, usize>| counts.into_iter().map(|(kind, count)| (kind, count as u64)).collect();
    builder.set_metadata(Metadata {
        title: name,
        subject: description,
        format: Some(FormatMetadata::Gml(GmlMetadata {
            root_element: root.tag_name().name().to_string(),
            reference_systems: reference_systems.into_iter().collect(),
            envelope_reference_system: envelope.as_ref().and_then(|envelope| envelope.reference_system.clone()),
            bounds: envelope
                .as_ref()
                .and_then(|envelope| envelope.bounds)
                .and_then(finite_numbers),
            feature_count: nodes.len() as u64,
            feature_types: counts(type_counts),
            geometry_types: counts(geometry_counts),
        })),
        ..Default::default()
    });
    for warning in warnings {
        builder.add_warning(warning);
    }
    if !full_text.elements.is_empty() {
        builder.push_heading(2, FULL_TEXT_HEADING, None, None);
    }
    let mut doc = builder.build();
    for mut element in full_text.elements {
        element = element.with_index(doc.elements.len() as u32);
        doc.push_element(element);
    }
    doc.processing_warnings.extend(full_text.processing_warnings);
    Ok(doc)
}

impl Plugin for GmlExtractor {
    fn name(&self) -> &str {
        "gml-extractor"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for GmlExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let mut doc = build_document(content, config)?;
        doc.mime_type = mime_type.to_string();
        Ok(doc)
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[GML_MIME_TYPE]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
#[path = "gml_tests.rs"]
mod tests;

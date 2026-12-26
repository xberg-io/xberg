//! GPX (GPS Exchange Format) extractor.
//!
//! Reads GPX 1.0 and 1.1 documents: waypoints (`wpt`), routes (`rte`/`rtept`) and
//! tracks (`trk`/`trkseg`/`trkpt`). Waypoints are listed in a table. Routes and
//! tracks are summarised (point count, bounds, length, elevation range, time span)
//! rather than emitting every point, so output stays proportional to the number of
//! features and not to the number of recorded positions. The text nodes of the file follow
//! the summary, as the XML extractor reads them, so no name, comment or time is lost.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::mime::GPX_MIME_TYPE;
use crate::extractors::SyncExtractor;
use crate::extractors::security::SecurityBudget;
use crate::extractors::xml::XmlExtractor;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::ProcessingWarning;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata::{FormatMetadata, GpxMetadata, Metadata, finite_numbers};
use async_trait::async_trait;
use roxmltree::Node;
use std::borrow::Cow;

const FULL_TEXT_HEADING: &str = "Full text";
const GPX_WARNING_SOURCE: &str = "gpx";
const MAX_LISTED_WAYPOINTS: usize = 1000;
const MAX_LISTED_PATHS: usize = 1000;
const MAX_TEXT_BYTES: usize = 1024;
const EARTH_RADIUS_METERS: f64 = 6_371_008.8;
const MAX_LATITUDE: f64 = 90.0;
const MAX_LONGITUDE: f64 = 180.0;

/// GPX extractor.
#[cfg_attr(alef, alef(skip))]
pub struct GpxExtractor;

impl GpxExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for GpxExtractor {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone)]
struct Point {
    latitude: f64,
    longitude: f64,
    elevation: Option<f64>,
    time: Option<String>,
    name: Option<String>,
    description: Option<String>,
    symbol: Option<String>,
}

/// Bounds as `[min_lon, min_lat, max_lon, max_lat]`, the GeoJSON order.
type Bounds = [f64; 4];

fn extend_bounds(bounds: &mut Option<Bounds>, longitude: f64, latitude: f64) {
    match bounds.as_mut() {
        Some(bounds) => {
            bounds[0] = bounds[0].min(longitude);
            bounds[1] = bounds[1].min(latitude);
            bounds[2] = bounds[2].max(longitude);
            bounds[3] = bounds[3].max(latitude);
        }
        None => *bounds = Some([longitude, latitude, longitude, latitude]),
    }
}

fn haversine_meters(from: (f64, f64), to: (f64, f64)) -> f64 {
    let (lat1, lon1) = (from.0.to_radians(), from.1.to_radians());
    let (lat2, lon2) = (to.0.to_radians(), to.1.to_radians());
    let a = ((lat2 - lat1) / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * ((lon2 - lon1) / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_METERS * a.sqrt().min(1.0).asin()
}

#[derive(Debug, Default)]
struct PathStats {
    points: usize,
    bounds: Option<Bounds>,
    length_meters: f64,
    elevation_min: Option<f64>,
    elevation_max: Option<f64>,
    first_time: Option<String>,
    last_time: Option<String>,
    first: Option<(f64, f64)>,
    last: Option<(f64, f64)>,
}

impl PathStats {
    fn add(&mut self, point: &Point) {
        self.points += 1;
        extend_bounds(&mut self.bounds, point.longitude, point.latitude);
        let position = (point.latitude, point.longitude);
        if let Some(previous) = self.last {
            self.length_meters += haversine_meters(previous, position);
        }
        self.first.get_or_insert(position);
        self.last = Some(position);
        if let Some(elevation) = point.elevation {
            self.elevation_min = Some(self.elevation_min.map_or(elevation, |min| min.min(elevation)));
            self.elevation_max = Some(self.elevation_max.map_or(elevation, |max| max.max(elevation)));
        }
        if let Some(time) = &point.time {
            if self.first_time.is_none() {
                self.first_time = Some(time.clone());
            }
            self.last_time = Some(time.clone());
        }
    }

    fn describe(&self) -> String {
        let mut parts = vec![format!("{} points", self.points)];
        if let (Some(first), Some(last)) = (self.first, self.last) {
            parts.push(format!(
                "from {:.6}, {:.6} to {:.6}, {:.6}",
                first.0, first.1, last.0, last.1
            ));
        }
        if self.points > 1 {
            parts.push(format!("length {:.2} km", self.length_meters / 1000.0));
        }
        if let (Some(min), Some(max)) = (self.elevation_min, self.elevation_max) {
            parts.push(format!("elevation {min:.1} to {max:.1} m"));
        }
        if let (Some(start), Some(end)) = (&self.first_time, &self.last_time) {
            parts.push(format!("time {start} to {end}"));
        }
        parts.join("; ")
    }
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

fn named_children<'a, 'input>(node: Node<'a, 'input>, name: &'a str) -> impl Iterator<Item = Node<'a, 'input>> {
    node.children()
        .filter(move |child| child.is_element() && child.tag_name().name() == name)
}

fn child_text(node: Node<'_, '_>, name: &str) -> Option<String> {
    named_children(node, name)
        .find_map(|child| child.text())
        .map(clip)
        .filter(|text| !text.is_empty())
}

fn parse_point(node: Node<'_, '_>) -> Option<Point> {
    let latitude: f64 = node.attribute("lat")?.trim().parse().ok()?;
    let longitude: f64 = node.attribute("lon")?.trim().parse().ok()?;
    if !latitude.is_finite() || !longitude.is_finite() {
        return None;
    }
    if latitude.abs() > MAX_LATITUDE || longitude.abs() > MAX_LONGITUDE {
        return None;
    }
    let elevation = child_text(node, "ele")
        .and_then(|text| text.parse::<f64>().ok())
        .filter(|elevation| elevation.is_finite());
    Some(Point {
        latitude,
        longitude,
        elevation,
        time: child_text(node, "time"),
        name: child_text(node, "name"),
        description: child_text(node, "desc").or_else(|| child_text(node, "cmt")),
        symbol: child_text(node, "sym"),
    })
}

#[derive(Default)]
struct Totals {
    waypoints: usize,
    routes: usize,
    tracks: usize,
    track_segments: usize,
    positions: usize,
    invalid_points: usize,
    bounds: Option<Bounds>,
}

fn feed_points<'a, 'input: 'a>(
    nodes: impl Iterator<Item = Node<'a, 'input>>,
    stats: &mut PathStats,
    totals: &mut Totals,
) {
    for node in nodes {
        match parse_point(node) {
            Some(point) => {
                stats.add(&point);
                totals.positions += 1;
                extend_bounds(&mut totals.bounds, point.longitude, point.latitude);
            }
            None => totals.invalid_points += 1,
        }
    }
}

fn format_optional_number(value: Option<f64>) -> String {
    value.map(|value| format!("{value:.1}")).unwrap_or_default()
}

fn warn(message: String) -> ProcessingWarning {
    ProcessingWarning {
        source: Cow::Borrowed(GPX_WARNING_SOURCE),
        message: Cow::Owned(message),
    }
}

fn truncation_warning(kind: &str, total: usize, limit: usize) -> Option<ProcessingWarning> {
    (total > limit).then(|| warn(format!("Only the first {limit} of {total} {kind} are listed")))
}

struct Properties {
    name: Option<String>,
    description: Option<String>,
    time: Option<String>,
    author: Option<String>,
}

/// GPX 1.1 nests document properties in `<metadata>`; GPX 1.0 puts them on the root.
fn read_properties(root: Node<'_, '_>) -> (Properties, Vec<(String, String)>) {
    let properties = named_children(root, "metadata").next().unwrap_or(root);
    let author = named_children(properties, "author")
        .find_map(|author| child_text(author, "name").or_else(|| author.text().map(clip)))
        .or_else(|| child_text(properties, "author"))
        .filter(|author| !author.is_empty());
    let read = Properties {
        name: child_text(properties, "name"),
        description: child_text(properties, "desc"),
        time: child_text(properties, "time"),
        author,
    };
    let mut entries = Vec::new();
    for (label, value) in [
        ("version", root.attribute("version").map(clip)),
        ("creator", root.attribute("creator").map(clip)),
        ("author", read.author.clone()),
        ("time", read.time.clone()),
        ("keywords", child_text(properties, "keywords")),
    ] {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            entries.push((label.to_string(), value));
        }
    }
    (read, entries)
}

fn push_waypoints(
    root: Node<'_, '_>,
    builder: &mut InternalDocumentBuilder,
    budget: &mut SecurityBudget,
    totals: &mut Totals,
    warnings: &mut Vec<ProcessingWarning>,
) -> Result<()> {
    let mut rows = vec![
        [
            "Name",
            "Latitude",
            "Longitude",
            "Elevation (m)",
            "Time",
            "Description",
            "Symbol",
        ]
        .map(String::from)
        .to_vec(),
    ];
    for node in named_children(root, "wpt") {
        let Some(point) = parse_point(node) else {
            totals.invalid_points += 1;
            continue;
        };
        totals.waypoints += 1;
        totals.positions += 1;
        extend_bounds(&mut totals.bounds, point.longitude, point.latitude);
        if rows.len() <= MAX_LISTED_WAYPOINTS {
            rows.push(vec![
                point.name.unwrap_or_default(),
                format!("{:.6}", point.latitude),
                format!("{:.6}", point.longitude),
                format_optional_number(point.elevation),
                point.time.unwrap_or_default(),
                point.description.unwrap_or_default(),
                point.symbol.unwrap_or_default(),
            ]);
        }
    }
    if totals.waypoints > 0 {
        builder.push_heading(2, &format!("Waypoints ({})", totals.waypoints), None, None);
        budget.add_cells(rows.len() * rows[0].len())?;
        builder.push_table_from_cells(&rows, None, None);
        warnings.extend(truncation_warning("waypoints", totals.waypoints, MAX_LISTED_WAYPOINTS));
    }
    Ok(())
}

fn push_routes(
    root: Node<'_, '_>,
    builder: &mut InternalDocumentBuilder,
    totals: &mut Totals,
    warnings: &mut Vec<ProcessingWarning>,
) {
    let routes: Vec<Node<'_, '_>> = named_children(root, "rte").collect();
    if routes.is_empty() {
        return;
    }
    builder.push_heading(2, &format!("Routes ({})", routes.len()), None, None);
    for (index, route) in routes.iter().enumerate() {
        totals.routes += 1;
        let mut stats = PathStats::default();
        feed_points(named_children(*route, "rtept"), &mut stats, totals);
        if index < MAX_LISTED_PATHS {
            let title = child_text(*route, "name").unwrap_or_else(|| format!("Route {}", index + 1));
            builder.push_heading(3, &title, None, None);
            builder.push_paragraph(&stats.describe(), Vec::new(), None, None);
        }
    }
    warnings.extend(truncation_warning("routes", routes.len(), MAX_LISTED_PATHS));
}

fn push_tracks(
    root: Node<'_, '_>,
    builder: &mut InternalDocumentBuilder,
    totals: &mut Totals,
    warnings: &mut Vec<ProcessingWarning>,
) {
    let tracks: Vec<Node<'_, '_>> = named_children(root, "trk").collect();
    if tracks.is_empty() {
        return;
    }
    builder.push_heading(2, &format!("Tracks ({})", tracks.len()), None, None);
    for (index, track) in tracks.iter().enumerate() {
        totals.tracks += 1;
        let mut stats = PathStats::default();
        let mut segments = 0_usize;
        for segment in named_children(*track, "trkseg") {
            segments += 1;
            // A segment break is a gap in the recording, so its distance is not travelled. ~keep
            stats.last = None;
            feed_points(named_children(segment, "trkpt"), &mut stats, totals);
        }
        totals.track_segments += segments;
        if index < MAX_LISTED_PATHS {
            let title = child_text(*track, "name").unwrap_or_else(|| format!("Track {}", index + 1));
            builder.push_heading(3, &title, None, None);
            builder.push_paragraph(
                &format!("{segments} segments; {}", stats.describe()),
                Vec::new(),
                None,
                None,
            );
        }
    }
    warnings.extend(truncation_warning("tracks", tracks.len(), MAX_LISTED_PATHS));
}

fn build_metadata(root: Node<'_, '_>, properties: Properties, totals: &Totals) -> Metadata {
    let mut metadata = Metadata {
        title: properties.name,
        subject: properties.description,
        authors: properties.author.map(|author| vec![author]),
        format: Some(FormatMetadata::Gpx(GpxMetadata {
            version: root.attribute("version").map(str::to_string),
            creator: root.attribute("creator").map(clip),
            waypoint_count: totals.waypoints as u64,
            route_count: totals.routes as u64,
            track_count: totals.tracks as u64,
            track_segment_count: totals.track_segments as u64,
            position_count: totals.positions as u64,
            invalid_point_count: totals.invalid_points as u64,
            bounds: totals.bounds.and_then(finite_numbers),
        })),
        ..Default::default()
    };
    metadata.record_created_at(properties.time.as_deref());
    metadata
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
    // limits before the whole document is materialised as a tree below, and its text
    // is kept beside the summary so no text node of the file is lost.
    let utf8_source = declare_utf8(&text);
    let full_text = XmlExtractor::new().extract_sync(utf8_source.as_bytes(), "application/xml", config)?;
    let tree = roxmltree::Document::parse(&text)
        .map_err(|error| crate::error::XbergError::parsing(format!("Invalid GPX document: {error}")))?;
    let root = tree.root_element();
    if root.tag_name().name() != "gpx" {
        return Err(crate::error::XbergError::parsing(format!(
            "Not a GPX document: root element is `{}`",
            root.tag_name().name()
        )));
    }

    let mut budget = SecurityBudget::from_limits(limits).with_cancel(config.runtime.cancel_token.as_ref());
    let mut builder = InternalDocumentBuilder::new("gpx");
    builder.set_mime_type(GPX_MIME_TYPE);

    let (properties, entries) = read_properties(root);
    if let Some(name) = &properties.name {
        builder.push_title(name, None, None);
    }
    if let Some(description) = &properties.description {
        builder.push_paragraph(description, Vec::new(), None, None);
    }
    if !entries.is_empty() {
        builder.push_metadata_block(&entries, None);
    }

    let mut totals = Totals::default();
    let mut warnings = Vec::new();
    push_waypoints(root, &mut builder, &mut budget, &mut totals, &mut warnings)?;
    push_routes(root, &mut builder, &mut totals, &mut warnings);
    push_tracks(root, &mut builder, &mut totals, &mut warnings);

    if totals.invalid_points > 0 {
        warnings.push(warn(format!(
            "{} points with a missing, non-numeric or out-of-range `lat`/`lon` were skipped",
            totals.invalid_points
        )));
    }
    if decoded_lossily {
        crate::core::diagnostics::push_lossy_decode_warning(&mut warnings, GPX_WARNING_SOURCE, "GPX source");
    }

    builder.set_metadata(build_metadata(root, properties, &totals));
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

/// Decode a GPX source to UTF-8: UTF-16 by its byte-order mark, anything else by its XML
/// declaration. Returns whether bytes were replaced by U+FFFD.
pub(crate) fn decode_gpx_source(content: &[u8]) -> (String, bool) {
    let utf16 = if content.starts_with(&[0xFF, 0xFE]) {
        Some(encoding_rs::UTF_16LE)
    } else if content.starts_with(&[0xFE, 0xFF]) {
        Some(encoding_rs::UTF_16BE)
    } else {
        None
    };
    match utf16 {
        Some(encoding) => {
            let (decoded, _, had_errors) = encoding.decode(content);
            (decoded.into_owned(), had_errors)
        }
        None => crate::utils::xml_utils::decode_xml_to_utf8(content),
    }
}

/// Rewrite the XML declaration's `encoding` to UTF-8. The text is already decoded, and the
/// XML extractor would otherwise decode it a second time by the original label.
pub(crate) fn declare_utf8(text: &str) -> std::borrow::Cow<'_, str> {
    let Some(prolog_end) = text.strip_prefix('\u{FEFF}').unwrap_or(text).find("?>") else {
        return std::borrow::Cow::Borrowed(text);
    };
    let offset = text.len() - text.strip_prefix('\u{FEFF}').unwrap_or(text).len();
    let prolog = &text[offset..offset + prolog_end];
    if !prolog.starts_with("<?xml") {
        return std::borrow::Cow::Borrowed(text);
    }
    let Some(label) = prolog.find("encoding") else {
        return std::borrow::Cow::Borrowed(text);
    };
    let after = &prolog[label + "encoding".len()..];
    let Some(quote_at) = after.find(['"', '\'']) else {
        return std::borrow::Cow::Borrowed(text);
    };
    let quote = after.as_bytes()[quote_at] as char;
    let value_start = offset + label + "encoding".len() + quote_at + 1;
    let Some(value_len) = text[value_start..].find(quote) else {
        return std::borrow::Cow::Borrowed(text);
    };
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..value_start]);
    out.push_str("UTF-8");
    out.push_str(&text[value_start + value_len..]);
    std::borrow::Cow::Owned(out)
}

impl Plugin for GpxExtractor {
    fn name(&self) -> &str {
        "gpx-extractor"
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
impl InternalDocumentExtractor for GpxExtractor {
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
        &[GPX_MIME_TYPE]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::metadata::format_json;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1">
  <metadata>
    <name>Morning loop</name>
    <desc>A short loop</desc>
    <author><name>Ada</name></author>
    <time>2026-01-02T03:04:05Z</time>
  </metadata>
  <wpt lat="52.5200" lon="13.4050"><ele>34.0</ele><name>Berlin</name><desc>Start</desc><sym>Flag</sym></wpt>
  <wpt lat="48.8566" lon="2.3522"><name>Paris</name></wpt>
  <rte><name>Transfer</name>
    <rtept lat="52.0" lon="13.0"/><rtept lat="52.5" lon="13.5"/>
  </rte>
  <trk><name>Run</name>
    <trkseg>
      <trkpt lat="52.0" lon="13.0"><ele>30</ele><time>2026-01-02T03:00:00Z</time></trkpt>
      <trkpt lat="52.001" lon="13.0"><ele>35</ele><time>2026-01-02T03:01:00Z</time></trkpt>
    </trkseg>
    <trkseg>
      <trkpt lat="53.0" lon="14.0"/>
    </trkseg>
  </trk>
</gpx>"#;

    async fn extract(content: &[u8]) -> Result<InternalDocument> {
        GpxExtractor::new()
            .extract_content(content, GPX_MIME_TYPE, &ExtractionConfig::default())
            .await
    }

    #[tokio::test]
    async fn waypoints_routes_and_tracks_are_reported() {
        let doc = extract(SAMPLE.as_bytes()).await.unwrap();
        let text: Vec<&str> = doc.elements.iter().map(|element| element.text.as_str()).collect();
        for expected in ["Transfer", "Run", "2 segments", "3 points"] {
            assert!(
                text.iter().any(|line| line.contains(expected)),
                "missing {expected:?} in {text:?}"
            );
        }
        let rows = &doc.tables[0].cells;
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1][..3], ["Berlin", "52.520000", "13.405000"]);
        assert_eq!(rows[1][3], "34.0");
        assert_eq!(rows[2][0], "Paris");

        let summary = &format_json(&doc.metadata);
        assert_eq!(summary["format_type"], "gpx");
        assert_eq!(summary["waypoint_count"], 2);
        assert_eq!(summary["route_count"], 1);
        assert_eq!(summary["track_count"], 1);
        assert_eq!(summary["track_segment_count"], 2);
        assert_eq!(summary["position_count"], 7);
        assert_eq!(summary["bounds"], serde_json::json!([2.3522, 48.8566, 14.0, 53.0]));
        assert_eq!(doc.metadata.title.as_deref(), Some("Morning loop"));
        assert_eq!(doc.metadata.authors, Some(vec!["Ada".to_string()]));
        assert_eq!(doc.metadata.created_at.as_deref(), Some("2026-01-02T03:04:05Z"));
        assert_eq!(doc.mime_type, GPX_MIME_TYPE);
    }

    #[tokio::test]
    async fn file_time_is_reported_as_rfc3339_or_kept_as_source_text() {
        let cases = [
            ("2020-01-01T10:00:00+02:00", Some("2020-01-01T10:00:00+02:00"), None),
            ("2020-01-01", Some("2020-01-01T00:00:00Z"), None),
            ("yesterday", None, Some("yesterday")),
        ];
        for (time, created_at, source_date) in cases {
            let gpx = format!(
                r#"<gpx version="1.1" xmlns="http://www.topografix.com/GPX/1/1">
                <metadata><time>{time}</time></metadata><wpt lat="1" lon="2"/></gpx>"#
            );
            let doc = extract(gpx.as_bytes()).await.unwrap();
            assert_eq!(doc.metadata.created_at.as_deref(), created_at, "{time}");
            assert_eq!(
                doc.metadata
                    .additional
                    .get("source_date")
                    .and_then(serde_json::Value::as_str),
                source_date,
                "{time}"
            );
        }
    }

    #[tokio::test]
    async fn segment_gap_is_not_counted_as_distance() {
        let doc = extract(SAMPLE.as_bytes()).await.unwrap();
        let track = doc
            .elements
            .iter()
            .find(|element| element.text.contains("2 segments"))
            .expect("track summary paragraph");
        // 0.001 degrees of latitude is about 0.11 km; the jump to the second segment must not add to it.
        assert!(track.text.contains("length 0.11 km"), "{}", track.text);
    }

    #[tokio::test]
    async fn gpx_1_0_properties_on_the_root_are_read() {
        let gpx = r#"<gpx version="1.0" creator="old" xmlns="http://www.topografix.com/GPX/1/0">
            <name>Legacy</name><time>2020-01-01T00:00:00Z</time>
            <wpt lat="1" lon="2"><name>A</name></wpt></gpx>"#;
        let doc = extract(gpx.as_bytes()).await.unwrap();
        assert_eq!(doc.metadata.title.as_deref(), Some("Legacy"));
        assert_eq!(format_json(&doc.metadata)["waypoint_count"], 1);
    }

    #[tokio::test]
    async fn out_of_range_and_malformed_points_are_skipped_with_a_warning() {
        let gpx = r#"<gpx version="1.1" creator="t">
            <wpt lat="91" lon="0"/><wpt lat="abc" lon="0"/><wpt lon="0"/><wpt lat="10" lon="20"/></gpx>"#;
        let doc = extract(gpx.as_bytes()).await.unwrap();
        let summary = &format_json(&doc.metadata);
        assert_eq!(summary["waypoint_count"], 1);
        assert_eq!(summary["invalid_point_count"], 3);
        assert!(
            doc.processing_warnings
                .iter()
                .any(|warning| warning.source == GPX_WARNING_SOURCE && warning.message.contains("3 points"))
        );
    }

    fn paragraph_texts(doc: &InternalDocument) -> Vec<&str> {
        doc.elements.iter().map(|element| element.text.as_str()).collect()
    }

    fn warning_messages(doc: &InternalDocument) -> Vec<String> {
        doc.processing_warnings
            .iter()
            .filter(|warning| warning.source == GPX_WARNING_SOURCE)
            .map(|warning| warning.message.to_string())
            .collect()
    }

    #[tokio::test]
    async fn route_summary_line_has_exact_endpoints_length_elevation_and_time() {
        let gpx = r#"<gpx version="1.1" creator="t"><rte><name>Transfer</name>
            <rtept lat="52.0" lon="13.0"><ele>100</ele><time>2026-01-02T03:00:00Z</time></rtept>
            <rtept lat="52.5" lon="13.5"><ele>250.54</ele><time>2026-01-02T04:30:00Z</time></rtept>
        </rte></gpx>"#;
        let doc = extract(gpx.as_bytes()).await.unwrap();
        assert!(
            paragraph_texts(&doc).contains(
                &"2 points; from 52.000000, 13.000000 to 52.500000, 13.500000; length 65.19 km; \
                  elevation 100.0 to 250.5 m; time 2026-01-02T03:00:00Z to 2026-01-02T04:30:00Z"
            ),
            "{:?}",
            paragraph_texts(&doc)
        );
    }

    #[tokio::test]
    async fn track_summary_line_has_exact_segments_endpoints_length_elevation_and_time() {
        let doc = extract(SAMPLE.as_bytes()).await.unwrap();
        assert!(
            paragraph_texts(&doc).contains(
                &"2 segments; 3 points; from 52.000000, 13.000000 to 53.000000, 14.000000; length 0.11 km; \
                  elevation 30.0 to 35.0 m; time 2026-01-02T03:00:00Z to 2026-01-02T03:01:00Z"
            ),
            "{:?}",
            paragraph_texts(&doc)
        );
        assert!(
            paragraph_texts(&doc)
                .contains(&"2 points; from 52.000000, 13.000000 to 52.500000, 13.500000; length 65.19 km"),
            "{:?}",
            paragraph_texts(&doc)
        );
    }

    #[tokio::test]
    async fn single_point_path_has_no_length() {
        let gpx = r#"<gpx version="1.1" creator="t"><rte><rtept lat="1" lon="2"/></rte></gpx>"#;
        let doc = extract(gpx.as_bytes()).await.unwrap();
        assert!(paragraph_texts(&doc).contains(&"1 points; from 1.000000, 2.000000 to 1.000000, 2.000000"));
        assert!(paragraph_texts(&doc).contains(&"Route 1"));
    }

    #[tokio::test]
    async fn route_listing_is_capped_but_counted() {
        let mut gpx = String::from(r#"<gpx version="1.1" creator="t">"#);
        for _ in 0..(MAX_LISTED_PATHS + 3) {
            gpx.push_str(r#"<rte><rtept lat="1" lon="2"/></rte>"#);
        }
        gpx.push_str("</gpx>");
        let doc = extract(gpx.as_bytes()).await.unwrap();
        let texts = paragraph_texts(&doc);
        assert_eq!(
            texts.iter().filter(|text| text.starts_with("Route ")).count(),
            MAX_LISTED_PATHS
        );
        assert!(texts.contains(&"Route 1000"));
        assert!(!texts.contains(&"Route 1001"));
        assert!(texts.contains(&"Routes (1003)"));
        assert_eq!(format_json(&doc.metadata)["route_count"], MAX_LISTED_PATHS + 3);
        assert_eq!(
            warning_messages(&doc),
            ["Only the first 1000 of 1003 routes are listed"]
        );
    }

    #[tokio::test]
    async fn track_listing_is_capped_but_counted() {
        let mut gpx = String::from(r#"<gpx version="1.1" creator="t">"#);
        for _ in 0..(MAX_LISTED_PATHS + 2) {
            gpx.push_str(r#"<trk><trkseg><trkpt lat="1" lon="2"/></trkseg></trk>"#);
        }
        gpx.push_str("</gpx>");
        let doc = extract(gpx.as_bytes()).await.unwrap();
        let texts = paragraph_texts(&doc);
        assert_eq!(
            texts.iter().filter(|text| text.starts_with("Track ")).count(),
            MAX_LISTED_PATHS
        );
        assert!(texts.contains(&"Track 1000"));
        assert!(!texts.contains(&"Track 1001"));
        assert!(texts.contains(&"Tracks (1002)"));
        let summary = &format_json(&doc.metadata);
        assert_eq!(summary["track_count"], MAX_LISTED_PATHS + 2);
        assert_eq!(summary["track_segment_count"], MAX_LISTED_PATHS + 2);
        assert_eq!(
            warning_messages(&doc),
            ["Only the first 1000 of 1002 tracks are listed"]
        );
    }

    #[tokio::test]
    async fn invalid_route_and_track_points_are_skipped_and_counted() {
        let gpx = r#"<gpx version="1.1" creator="t">
            <rte><name>R</name>
                <rtept lat="52" lon="13"/><rtept lat="91" lon="13"/><rtept lat="52"/>
            </rte>
            <trk><name>T</name><trkseg>
                <trkpt lat="10" lon="20"/><trkpt lat="abc" lon="20"/><trkpt lat="11" lon="20"/>
            </trkseg></trk></gpx>"#;
        let doc = extract(gpx.as_bytes()).await.unwrap();
        let summary = &format_json(&doc.metadata);
        assert_eq!(summary["invalid_point_count"], 3);
        assert_eq!(summary["position_count"], 3);
        assert_eq!(summary["bounds"], serde_json::json!([13.0, 10.0, 20.0, 52.0]));
        let texts = paragraph_texts(&doc);
        assert!(texts.contains(&"1 points; from 52.000000, 13.000000 to 52.000000, 13.000000"));
        assert!(
            texts
                .contains(&"1 segments; 2 points; from 10.000000, 20.000000 to 11.000000, 20.000000; length 111.20 km")
        );
        assert_eq!(
            warning_messages(&doc),
            ["3 points with a missing, non-numeric or out-of-range `lat`/`lon` were skipped"]
        );
    }

    #[tokio::test]
    async fn non_finite_coordinates_are_rejected() {
        let gpx = r#"<gpx version="1.1" creator="t">
            <wpt lat="NaN" lon="0"/><wpt lat="0" lon="NaN"/><wpt lat="inf" lon="0"/>
            <wpt lat="0" lon="-inf"/><wpt lat="infinity" lon="0"/><wpt lat="1" lon="2"/></gpx>"#;
        let doc = extract(gpx.as_bytes()).await.unwrap();
        let summary = &format_json(&doc.metadata);
        assert_eq!(summary["waypoint_count"], 1);
        assert_eq!(summary["invalid_point_count"], 5);
        assert_eq!(summary["bounds"], serde_json::json!([2.0, 1.0, 2.0, 1.0]));
    }

    #[tokio::test]
    async fn coordinate_range_boundaries_are_inclusive() {
        let gpx = r#"<gpx version="1.1" creator="t">
            <wpt lat="90" lon="180"/><wpt lat="-90" lon="-180"/>
            <wpt lat="90.0001" lon="0"/><wpt lat="-90.0001" lon="0"/>
            <wpt lat="0" lon="180.0001"/><wpt lat="0" lon="-180.0001"/></gpx>"#;
        let doc = extract(gpx.as_bytes()).await.unwrap();
        let summary = &format_json(&doc.metadata);
        assert_eq!(summary["waypoint_count"], 2);
        assert_eq!(summary["invalid_point_count"], 4);
        assert_eq!(summary["bounds"], serde_json::json!([-180.0, -90.0, 180.0, 90.0]));
        let rows = &doc.tables[0].cells;
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1][1..3], ["90.000000", "180.000000"]);
        assert_eq!(rows[2][1..3], ["-90.000000", "-180.000000"]);
    }

    #[tokio::test]
    async fn invalid_utf8_is_decoded_lossily_with_a_warning() {
        let mut gpx =
            br#"<?xml version="1.0" encoding="UTF-8"?><gpx version="1.1" creator="t"><wpt lat="1" lon="2"><name>Caf"#
                .to_vec();
        gpx.push(0xE9);
        gpx.extend_from_slice(b"</name></wpt></gpx>");
        let doc = extract(&gpx).await.unwrap();
        // The `quality` mojibake cleanup strips every U+FFFD from decoded text.
        let expected = if cfg!(feature = "quality") {
            "Caf"
        } else {
            "Caf\u{FFFD}"
        };
        assert_eq!(doc.tables[0].cells[1][0], expected);
        assert_eq!(
            warning_messages(&doc),
            [
                "The GPX source is not valid UTF-8; the undecodable bytes were replaced with the Unicode \
              replacement character, so those characters are missing from the extracted text. \
              Re-encode the input as UTF-8 to recover them"
            ]
        );
    }

    const FULL_TEXT_SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1">
  <metadata><name>Harbor loop</name><link href="https://example.com"><text>Harbor map page</text></link></metadata>
  <wpt lat="47.1" lon="8.5"><name>Pier</name><cmt>Comment text</cmt><desc>Description text</desc><type>Landmark</type><link href="https://example.com/p"><text>Pier link text</text></link></wpt>
  <rte><name>Walk</name><rtept lat="47.1" lon="8.5"><name>Start gate</name></rtept><rtept lat="47.2" lon="8.6"><name>End gate</name></rtept></rte>
  <trk><name>Run</name><cmt>Track comment</cmt><desc>Track description</desc><trkseg>
    <trkpt lat="47.1" lon="8.5"><time>2026-01-01T10:00:00Z</time><extensions><hr>142</hr></extensions></trkpt>
    <trkpt lat="47.2" lon="8.6"><time>2026-01-01T10:05:00Z</time></trkpt>
  </trkseg></trk>
</gpx>"#;

    fn all_text(doc: &InternalDocument) -> String {
        paragraph_texts(doc).join("\n")
    }

    #[tokio::test]
    async fn every_text_node_of_the_file_is_kept_beside_the_summary() {
        let doc = extract(FULL_TEXT_SAMPLE.as_bytes()).await.unwrap();
        let text = all_text(&doc);
        for expected in [
            "Start gate",
            "End gate",
            "Landmark",
            "Pier link text",
            "Harbor map page",
            "Comment text",
            "Track comment",
            "Track description",
            "142",
            "2026-01-01T10:00:00Z",
            "2026-01-01T10:05:00Z",
        ] {
            assert!(
                paragraph_texts(&doc).contains(&expected),
                "missing {expected:?} in {text}"
            );
        }
        assert_eq!(doc.tables[0].cells[1][0], "Pier");
    }

    #[tokio::test]
    async fn waypoints_beyond_the_listing_cap_keep_their_names_in_the_full_text() {
        let mut gpx = String::from(r#"<gpx version="1.1" creator="t">"#);
        for index in 0..(MAX_LISTED_WAYPOINTS + 5) {
            gpx.push_str(&format!(r#"<wpt lat="10" lon="20"><name>point-{index}</name></wpt>"#));
        }
        gpx.push_str("</gpx>");
        let doc = extract(gpx.as_bytes()).await.unwrap();
        assert!(paragraph_texts(&doc).contains(&format!("point-{}", MAX_LISTED_WAYPOINTS + 4).as_str()));
    }

    #[tokio::test]
    async fn iso_8859_1_text_is_decoded_by_its_declaration() {
        let mut gpx = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>\n<gpx version=\"1.1\" creator=\"t\"><wpt lat=\"47.37\" lon=\"8.54\"><name>Z".to_vec();
        gpx.push(0xFC);
        gpx.extend_from_slice(b"rich Gr");
        gpx.push(0xFC);
        gpx.push(0xDF);
        gpx.extend_from_slice(b"e</name></wpt></gpx>");
        let doc = extract(&gpx).await.unwrap();
        assert_eq!(doc.tables[0].cells[1][0], "Z\u{fc}rich Gr\u{fc}\u{df}e");
        assert!(paragraph_texts(&doc).contains(&"Z\u{fc}rich Gr\u{fc}\u{df}e"));
        assert!(doc.processing_warnings.is_empty(), "{:?}", doc.processing_warnings);
    }

    fn utf16(text: &str, big_endian: bool) -> Vec<u8> {
        let mut bytes = if big_endian { vec![0xFE, 0xFF] } else { vec![0xFF, 0xFE] };
        for unit in text.encode_utf16() {
            let pair = if big_endian {
                unit.to_be_bytes()
            } else {
                unit.to_le_bytes()
            };
            bytes.extend_from_slice(&pair);
        }
        bytes
    }

    #[tokio::test]
    async fn utf_16_input_is_decoded_without_nul_characters() {
        let source = "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n<gpx version=\"1.1\" creator=\"t\"><wpt lat=\"47.37\" lon=\"8.54\"><name>Z\u{fc}rich</name></wpt></gpx>";
        for big_endian in [false, true] {
            let doc = extract(&utf16(source, big_endian)).await.unwrap();
            assert_eq!(doc.tables[0].cells[1][0], "Z\u{fc}rich");
            assert!(paragraph_texts(&doc).contains(&"Z\u{fc}rich"));
            assert!(!all_text(&doc).contains('\0'));
        }
    }

    #[tokio::test]
    async fn valid_utf8_produces_no_warnings() {
        let doc = extract(SAMPLE.as_bytes()).await.unwrap();
        assert!(doc.processing_warnings.is_empty(), "{:?}", doc.processing_warnings);
    }

    #[tokio::test]
    async fn waypoint_listing_is_capped_but_counted() {
        let mut gpx = String::from(r#"<gpx version="1.1" creator="t">"#);
        for index in 0..(MAX_LISTED_WAYPOINTS + 5) {
            gpx.push_str(&format!(r#"<wpt lat="10" lon="20"><name>p{index}</name></wpt>"#));
        }
        gpx.push_str("</gpx>");
        let doc = extract(gpx.as_bytes()).await.unwrap();
        assert_eq!(format_json(&doc.metadata)["waypoint_count"], MAX_LISTED_WAYPOINTS + 5);
        let rows = &doc.tables[0].cells;
        assert_eq!(rows.len(), MAX_LISTED_WAYPOINTS + 1);
        assert_eq!(rows[0][0], "Name");
        assert_eq!(rows[MAX_LISTED_WAYPOINTS][0], "p999");
        assert_eq!(
            warning_messages(&doc),
            ["Only the first 1000 of 1005 waypoints are listed"]
        );
    }

    #[tokio::test]
    async fn malformed_xml_is_a_parsing_error() {
        assert!(extract(b"<gpx><wpt lat=\"1\" lon=\"2\"></gpx>").await.is_err());
    }

    #[tokio::test]
    async fn a_non_gpx_root_is_rejected() {
        assert!(extract(b"<kml><Placemark/></kml>").await.is_err());
    }

    #[tokio::test]
    async fn a_doctype_declaration_is_rejected() {
        let gpx =
            r#"<?xml version="1.0"?><!DOCTYPE gpx [<!ENTITY a "b">]><gpx version="1.1"><wpt lat="1" lon="2"/></gpx>"#;
        assert!(extract(gpx.as_bytes()).await.is_err());
    }

    #[tokio::test]
    async fn nesting_beyond_the_configured_depth_is_rejected() {
        let mut gpx = String::from(r#"<gpx version="1.1">"#);
        for _ in 0..64 {
            gpx.push_str("<extensions>");
        }
        for _ in 0..64 {
            gpx.push_str("</extensions>");
        }
        gpx.push_str("</gpx>");
        let config = ExtractionConfig {
            security_limits: Some(crate::extractors::security::SecurityLimits {
                max_xml_depth: 8,
                ..Default::default()
            }),
            ..Default::default()
        };
        let result = GpxExtractor::new()
            .extract_content(gpx.as_bytes(), GPX_MIME_TYPE, &config)
            .await;
        assert!(result.is_err());
    }

    #[test]
    fn plugin_interface_and_mime_types() {
        let extractor = GpxExtractor::new();
        assert_eq!(extractor.name(), "gpx-extractor");
        assert_eq!(extractor.supported_mime_types(), &[GPX_MIME_TYPE]);
    }
}

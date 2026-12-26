//! Zipped shapefile bundles: every root-level `.shp` as a layer with the CRS its `.prj` names,
//! and the other members extracted as the ZIP archive extractor does.

use super::crs::{Crs, parse_prj};
use super::{
    DbfSummary, ShpSummary, dbf_metadata, finish_document, parse_dbf, parse_error, parse_shp, push_dbf_section,
    push_shp_section, shp_metadata, warn,
};
use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::mime::SHAPEFILE_ZIP_MIME_TYPE;
use crate::extractors::security::SecurityBudget;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::ProcessingWarning;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata::{ShapefileLayer, ShapefileMetadata};
use async_trait::async_trait;

/// Spatial and attribute index files: derived from the `.shp` and `.dbf`, with no content of their own.
const INDEX_EXTENSIONS: &[&str] = &[
    "shx", "sbn", "sbx", "qix", "fbn", "fbx", "ain", "aih", "atx", "ixs", "mxs",
];

/// The root members of one layer: the `.shp` and its same-named sidecars.
struct LayerMembers {
    shp: String,
    dbf: Option<String>,
    prj: Option<String>,
}

/// One root `.shp` of a bundle and the same-named `.dbf` and `.prj`, if any.
struct Layer {
    shp_name: String,
    dbf_name: Option<String>,
    shp: ShpSummary,
    dbf: Option<DbfSummary>,
    crs: Option<Crs>,
}

/// Each layer under its `.shp` name, then the text of the bundle's other members.
fn build_bundle_document(
    layers: &[Layer],
    text_members: &[(String, String)],
    mut warnings: Vec<ProcessingWarning>,
) -> InternalDocument {
    let mut builder = InternalDocumentBuilder::new("shapefile");
    builder.push_title("Shapefile", None, None);
    let mut summaries = Vec::with_capacity(layers.len());
    for layer in layers {
        builder.push_heading(2, &layer.shp_name, None, None);
        push_shp_section(&mut builder, &layer.shp, layer.crs.as_ref(), 3, &mut warnings);
        if let Some(dbf) = &layer.dbf {
            push_dbf_section(&mut builder, dbf, 3, &mut warnings);
        }
        summaries.push(ShapefileLayer {
            shp: layer.shp_name.clone(),
            dbf: layer.dbf_name.clone(),
            geometry: shp_metadata(&layer.shp),
            crs: layer.crs.as_ref().map(Crs::metadata),
            attributes: layer.dbf.as_ref().map(dbf_metadata),
        });
    }
    for (name, text) in text_members {
        builder.push_heading(2, name, None, None);
        builder.push_paragraph(text, Vec::new(), None, None);
    }
    let summary = ShapefileMetadata {
        geometry: None,
        layers: summaries,
    };
    finish_document(builder, summary, warnings)
}

/// Zipped shapefile bundle extractor.
#[cfg_attr(alef, alef(skip))]
pub struct ShapefileBundleExtractor;

impl ShapefileBundleExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for ShapefileBundleExtractor {
    fn default() -> Self {
        Self::new()
    }
}

fn is_root_member(name: &str, extension: &str) -> bool {
    !name.contains('/')
        && !name.contains('\\')
        && name
            .rsplit_once('.')
            .is_some_and(|(_, found)| found.eq_ignore_ascii_case(extension))
}

fn is_index_file(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, extension)| {
        INDEX_EXTENSIONS
            .iter()
            .any(|index| extension.eq_ignore_ascii_case(index))
    })
}

fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

/// Each root `.shp` with the root `.dbf` and `.prj` of the same stem, in archive order. A sidecar
/// whose stem matches exactly wins; otherwise the first one matching in ASCII case, unless another
/// layer matches it exactly, so `a.shp` and `A.shp` each keep their own `.prj`.
fn layer_members(names: &[String]) -> Vec<LayerMembers> {
    let shapes: Vec<&String> = names.iter().filter(|name| is_root_member(name, "shp")).collect();
    let sidecar = |shp: &str, extension: &str| {
        let mut candidates = names.iter().filter(|name| is_root_member(name, extension));
        let exact = candidates.clone().find(|name| stem(name) == stem(shp));
        exact
            .or_else(|| {
                candidates.find(|name| {
                    stem(name).eq_ignore_ascii_case(stem(shp)) && !shapes.iter().any(|other| stem(other) == stem(name))
                })
            })
            .cloned()
    };
    shapes
        .iter()
        .map(|shp| LayerMembers {
            shp: (*shp).clone(),
            dbf: sidecar(shp, "dbf"),
            prj: sidecar(shp, "prj"),
        })
        .collect()
}

/// Parse every layer. A layer whose `.shp` cannot be read or parsed, or a `.dbf` or `.prj` that
/// cannot, is named in a warning while the rest is still reported; a security error fails the bundle.
fn parse_layers(
    members: Vec<LayerMembers>,
    mut read: impl FnMut(&str) -> Result<Vec<u8>>,
    budget: &mut SecurityBudget,
    warnings: &mut Vec<ProcessingWarning>,
) -> Result<Vec<Layer>> {
    let mut layers = Vec::with_capacity(members.len());
    let mut first_error = None;
    for LayerMembers {
        shp: shp_name,
        dbf: dbf_name,
        prj: prj_name,
    } in members
    {
        let shp = match read(&shp_name).and_then(|bytes| parse_shp(&bytes, budget)) {
            Ok(shp) => shp,
            Err(error @ crate::error::XbergError::Security { .. }) => return Err(error),
            Err(error) => {
                warnings.push(warn(format!("Skipped shapefile layer `{shp_name}`: {error}")));
                first_error.get_or_insert(error);
                continue;
            }
        };
        let dbf = match &dbf_name {
            None => None,
            Some(name) => match read(name).and_then(|bytes| parse_dbf(&bytes, budget)) {
                Ok(dbf) => Some(dbf),
                Err(error @ crate::error::XbergError::Security { .. }) => return Err(error),
                Err(error) => {
                    warnings.push(warn(format!("Skipped attribute table `{name}`: {error}")));
                    None
                }
            },
        };
        let crs = match &prj_name {
            None => None,
            Some(name) => match read(name).and_then(|bytes| parse_prj(&bytes)) {
                Ok(crs) => Some(crs),
                Err(error @ crate::error::XbergError::Security { .. }) => return Err(error),
                Err(error) => {
                    warnings.push(warn(format!("Skipped projection file `{name}`: {error}")));
                    None
                }
            },
        };
        layers.push(Layer {
            shp_name,
            dbf_name,
            shp,
            dbf,
            crs,
        });
    }
    if layers.is_empty() {
        return Err(first_error.unwrap_or_else(|| parse_error("Shapefile archive contains no root-level `.shp` file")));
    }
    Ok(layers)
}

/// The layers of a bundle and what is left of its ZIP once they are read.
#[cfg(feature = "archives")]
struct BundleParts {
    layers: Vec<Layer>,
    warnings: Vec<ProcessingWarning>,
    contents: crate::extractors::archive::ArchiveContents,
    archive_budget: std::sync::Arc<crate::extractors::security::ArchiveBudget>,
}

#[cfg(feature = "archives")]
fn read_bundle(content: &[u8], config: &ExtractionConfig) -> Result<BundleParts> {
    let (mut contents, archive_budget) = crate::extractors::archive::read_zip_contents(content, config)?;
    let names: Vec<String> = contents
        .extraction_metadata
        .file_list
        .iter()
        .filter(|entry| !entry.is_dir)
        .map(|entry| entry.path.clone())
        .collect();
    let members = layer_members(&names);
    let mut layer_bytes: ahash::AHashMap<String, Option<Vec<u8>>> = ahash::AHashMap::new();
    for name in members
        .iter()
        .flat_map(|layer| std::iter::once(&layer.shp).chain(&layer.dbf))
    {
        let bytes = contents.remove(name);
        layer_bytes.insert(name.clone(), bytes);
    }
    // A `.prj` is read for its layer and stays a member: its text is extracted like any other. ~keep
    for name in members.iter().filter_map(|layer| layer.prj.as_ref()) {
        let bytes = contents
            .file_bytes
            .get(name)
            .cloned()
            .or_else(|| contents.text_contents.get(name).map(|text| text.clone().into_bytes()));
        layer_bytes.insert(name.clone(), bytes);
    }
    for name in names.iter().filter(|name| is_index_file(name)) {
        contents.remove(name);
    }

    let mut warnings = Vec::new();
    let layers = parse_layers(
        members,
        |name| {
            layer_bytes
                .get_mut(name)
                .and_then(Option::take)
                .ok_or_else(|| parse_error(format!("Shapefile member `{name}` could not be read")))
        },
        &mut SecurityBudget::from_config(config),
        &mut warnings,
    )?;
    Ok(BundleParts {
        layers,
        warnings,
        contents,
        archive_budget,
    })
}

/// The layers are parsed from the bundle's ZIP; every other member except the index files
/// goes through the ZIP archive extraction, under the same shared archive budget.
#[cfg(feature = "archives")]
async fn extract_bundle(
    content: &[u8],
    owned: Option<bytes::Bytes>,
    config: &ExtractionConfig,
) -> Result<InternalDocument> {
    use crate::extractors::archive::extract_members;

    let BundleParts {
        layers,
        mut warnings,
        contents,
        archive_budget,
    } = crate::core::runtime::offload_cpu(
        usize::MAX,
        || {
            let content = crate::core::io::owned_or_copy(owned, content);
            let config = config.clone();
            move || read_bundle(&content, &config)
        },
        || read_bundle(content, config),
    )
    .await?;

    let (_, extracted) = extract_members(contents, config, &archive_budget, 0).await;
    warnings.extend(extracted.warnings);
    let mut doc = build_bundle_document(&layers, &extracted.text, warnings);
    if !extracted.children.is_empty() {
        doc.children = Some(extracted.children);
    }
    Ok(doc)
}

/// Without the `archives` feature only the layers are read; the other members are named.
#[cfg(not(feature = "archives"))]
async fn extract_bundle(
    content: &[u8],
    owned: Option<bytes::Bytes>,
    config: &ExtractionConfig,
) -> Result<InternalDocument> {
    crate::core::runtime::offload_cpu(
        usize::MAX,
        || {
            let content = crate::core::io::owned_or_copy(owned, content);
            let config = config.clone();
            move || read_layers(&content, &config)
        },
        || read_layers(content, config),
    )
    .await
}

#[cfg(not(feature = "archives"))]
fn read_layers(content: &[u8], config: &ExtractionConfig) -> Result<InternalDocument> {
    use crate::extractors::security::ZipBombValidator;
    use std::io::{Cursor, Read};

    let limits = config.security_limits.clone().unwrap_or_default();
    let mut archive = zip::ZipArchive::new(Cursor::new(content))
        .map_err(|error| parse_error(format!("Failed to open shapefile archive: {error}")))?;
    ZipBombValidator::new(limits.clone()).validate(&mut archive)?;
    let names: Vec<String> = (0..archive.len())
        .filter_map(|index| {
            let entry = archive.by_index_raw(index).ok()?;
            (!entry.is_dir()).then(|| entry.name().ok().map(|name| name.to_string()))?
        })
        .collect();
    let members = layer_members(&names);
    let consumed: Vec<&String> = members
        .iter()
        .flat_map(|layer| std::iter::once(&layer.shp).chain(&layer.dbf).chain(&layer.prj))
        .collect();
    let others: Vec<String> = names
        .iter()
        .filter(|name| !consumed.contains(name) && !is_index_file(name))
        .cloned()
        .collect();

    let max_bytes = limits.max_content_size as u64;
    let mut warnings = Vec::new();
    let layers = parse_layers(
        members,
        |name| {
            let read_error = |error: &dyn std::fmt::Display| {
                parse_error(format!("Failed to read `{name}` from shapefile archive: {error}"))
            };
            let index = archive
                .index_for_name(name)
                .ok_or_else(|| read_error(&"member not found"))?;
            let entry = archive.by_index(index).map_err(|error| read_error(&error))?;
            let mut bytes = Vec::new();
            entry
                .take(max_bytes.saturating_add(1))
                .read_to_end(&mut bytes)
                .map_err(|error| read_error(&error))?;
            if bytes.len() as u64 > max_bytes {
                return Err(crate::error::XbergError::security(format!(
                    "Shapefile member `{name}` exceeds the {max_bytes} byte content limit"
                )));
            }
            Ok(bytes)
        },
        &mut SecurityBudget::from_config(config),
        &mut warnings,
    )?;
    if !others.is_empty() {
        warnings.push(warn(format!(
            "{} archive member(s) not extracted, built without the `archives` feature: {}",
            others.len(),
            crate::core::diagnostics::format_entry_list(&others)
        )));
    }
    Ok(build_bundle_document(&layers, &[], warnings))
}

impl Plugin for ShapefileBundleExtractor {
    fn name(&self) -> &str {
        "shapefile-bundle-extractor"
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
impl InternalDocumentExtractor for ShapefileBundleExtractor {
    #[cfg_attr(alef, alef(skip))]
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let mut doc = extract_bundle(content, None, config).await?;
        doc.mime_type = mime_type.to_string();
        Ok(doc)
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let mut doc = extract_bundle(&content, Some(content.clone()), config).await?;
        doc.mime_type = mime_type.to_string();
        Ok(doc)
    }

    // The rows are cut at `max_table_cells` with a warning. The table of field definitions is not
    // charged, so checking the finished document would turn that cut into an error.
    fn enforces_table_cell_limit(&self) -> bool {
        false
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[SHAPEFILE_ZIP_MIME_TYPE]
    }

    fn priority(&self) -> i32 {
        50
    }
}

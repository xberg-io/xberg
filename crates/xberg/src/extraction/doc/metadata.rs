//! OLE summary-information (metadata) parsing for legacy `.doc` files.

use std::io::Cursor;

use super::DocMetadata;
use super::read_stream;
use crate::extraction::ole::{PropertyValue, parse_property_set, property_set_count};

/// Extract metadata from OLE summary information streams.
pub(super) fn extract_doc_metadata(comp: &mut cfb::CompoundFile<Cursor<&[u8]>>) -> DocMetadata {
    let mut meta = DocMetadata::default();

    if let Ok(data) = read_stream(comp, "/\x05SummaryInformation")
        && property_set_count(&data).is_some_and(|count| count > 0)
    {
        apply_properties(&data, &mut meta);
    }

    if let Ok(data) = read_stream(comp, "/\x05DocumentSummaryInformation") {
        apply_properties(&data, &mut meta);
    }

    meta
}

/// Copy the string properties of an OLE property-set stream into `meta`.
fn apply_properties(data: &[u8], meta: &mut DocMetadata) {
    let Some(properties) = parse_property_set(data) else {
        return;
    };
    for (id, value) in properties {
        let Some(value) = value.and_then(PropertyValue::string_to_nul) else {
            continue;
        };
        match id {
            2 => meta.title = Some(value),
            3 => meta.subject = Some(value),
            4 => meta.author = Some(value),
            8 => meta.last_author = Some(value),
            9 => meta.revision_number = Some(value),
            _ => {}
        }
    }
}

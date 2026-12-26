use super::*;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug)]
struct Kind {
    big_endian: bool,
    bigtiff: bool,
}

const LITTLE: Kind = Kind {
    big_endian: false,
    bigtiff: false,
};

const KINDS: [Kind; 4] = [
    LITTLE,
    Kind {
        big_endian: true,
        bigtiff: false,
    },
    Kind {
        big_endian: false,
        bigtiff: true,
    },
    Kind {
        big_endian: true,
        bigtiff: true,
    },
];

enum Val {
    Short(Vec<u16>),
    Long(Vec<u32>),
    Double(Vec<f64>),
    Ascii(&'static str),
}

impl Val {
    fn field_type(&self) -> u64 {
        match self {
            Val::Ascii(_) => 2,
            Val::Short(_) => 3,
            Val::Long(_) => 4,
            Val::Double(_) => 12,
        }
    }

    fn count(&self) -> u64 {
        match self {
            Val::Short(values) => values.len() as u64,
            Val::Long(values) => values.len() as u64,
            Val::Double(values) => values.len() as u64,
            Val::Ascii(text) => text.len() as u64,
        }
    }

    fn encode(&self, kind: Kind) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Val::Short(values) => values.iter().for_each(|v| put(&mut out, kind, u64::from(*v), 2)),
            Val::Long(values) => values.iter().for_each(|v| put(&mut out, kind, u64::from(*v), 4)),
            Val::Double(values) => values.iter().for_each(|v| put(&mut out, kind, v.to_bits(), 8)),
            Val::Ascii(text) => out.extend(text.as_bytes()),
        }
        out
    }
}

fn put(out: &mut Vec<u8>, kind: Kind, value: u64, len: usize) {
    out.extend((0..len).map(|index| {
        let shift = if kind.big_endian { len - 1 - index } else { index } * 8;
        (value >> shift) as u8
    }));
}

fn widths(kind: Kind) -> (usize, usize, usize) {
    if kind.bigtiff { (8, 8, 20) } else { (4, 2, 12) }
}

fn header_len(kind: Kind) -> usize {
    if kind.bigtiff { 16 } else { 8 }
}

/// A one-directory TIFF holding `entries` (sorted by tag), with out-of-line values after the IFD.
fn tiff(kind: Kind, entries: &[(u16, Val)]) -> Vec<u8> {
    let (pointer, count_width, entry_size) = widths(kind);
    let mut sorted: Vec<&(u16, Val)> = entries.iter().collect();
    sorted.sort_by_key(|(tag, _)| *tag);
    let ifd = header_len(kind);
    let mut out = Vec::new();
    out.extend(if kind.big_endian { b"MM" } else { b"II" });
    if kind.bigtiff {
        put(&mut out, kind, 43, 2);
        put(&mut out, kind, 8, 2);
        put(&mut out, kind, 0, 2);
        put(&mut out, kind, ifd as u64, 8);
    } else {
        put(&mut out, kind, 42, 2);
        put(&mut out, kind, ifd as u64, 4);
    }
    let mut data = Vec::new();
    let data_start = ifd + count_width + sorted.len() * entry_size + pointer;
    put(&mut out, kind, sorted.len() as u64, count_width);
    for (tag, value) in sorted {
        put(&mut out, kind, u64::from(*tag), 2);
        put(&mut out, kind, value.field_type(), 2);
        put(&mut out, kind, value.count(), pointer);
        let encoded = value.encode(kind);
        if encoded.len() <= pointer {
            out.extend(&encoded);
            out.extend(vec![0u8; pointer - encoded.len()]);
        } else {
            put(&mut out, kind, (data_start + data.len()) as u64, pointer);
            data.extend(encoded);
        }
    }
    put(&mut out, kind, 0, pointer);
    out.extend(data);
    out
}

/// Byte offset of the `index`th entry (in tag order) of a file built by [`tiff`].
fn entry_at(kind: Kind, index: usize) -> usize {
    let (_, count_width, entry_size) = widths(kind);
    header_len(kind) + count_width + index * entry_size
}

fn overwrite(bytes: &mut [u8], kind: Kind, at: usize, value: u64, len: usize) {
    let mut encoded = Vec::new();
    put(&mut encoded, kind, value, len);
    bytes[at..at + len].copy_from_slice(&encoded);
}

fn utm_entries() -> Vec<(u16, Val)> {
    vec![
        (256, Val::Short(vec![100])),
        (257, Val::Long(vec![50])),
        (33550, Val::Double(vec![10.0, 20.0, 0.0])),
        (33922, Val::Double(vec![0.0, 0.0, 0.0, 500_000.0, 4_000_000.0, 0.0])),
        (
            34735,
            Val::Short(vec![
                1, 1, 0, 4, //
                1024, 0, 1, 1, //
                1025, 0, 1, 1, //
                1026, 34737, 22, 0, //
                3072, 0, 1, 32633,
            ]),
        ),
        (34737, Val::Ascii("WGS 84 / UTM zone 33N|\0")),
    ]
}

fn georeferencing_json(bytes: &[u8]) -> Option<Value> {
    georeferencing(bytes).map(|summary| serde_json::to_value(summary).expect("georeferencing serializes"))
}

fn utm_summary() -> Value {
    json!({
        "model_type": "projected",
        "raster_type": "pixel_is_area",
        "crs_epsg": 32633,
        "projected_crs_epsg": 32633,
        "citation": "WGS 84 / UTM zone 33N",
        "pixel_scale": [10.0, 20.0, 0.0],
        "tiepoint_count": 1,
        "tiepoints": [[0.0, 0.0, 0.0, 500_000.0, 4_000_000.0, 0.0]],
        "bounds": {
            "min_x": 500_000.0,
            "min_y": 3_999_000.0,
            "max_x": 501_000.0,
            "max_y": 4_000_000.0,
        },
    })
}

#[test]
fn projected_geotiff_is_read_in_every_byte_order_and_layout() {
    for kind in KINDS {
        let bytes = tiff(kind, &utm_entries());
        assert_eq!(georeferencing_json(&bytes), Some(utm_summary()), "{kind:?}");
    }
}

#[test]
fn geographic_pixel_is_point_bounds_reach_the_outer_pixel_edges() {
    let entries = vec![
        (256, Val::Short(vec![4])),
        (257, Val::Short(vec![2])),
        (33550, Val::Double(vec![0.5, 0.5, 0.0])),
        (33922, Val::Double(vec![0.0, 0.0, 0.0, 10.0, 50.0, 0.0])),
        (
            34735,
            Val::Short(vec![1, 1, 1, 3, 1024, 0, 1, 2, 1025, 0, 1, 2, 2048, 0, 1, 4326]),
        ),
    ];
    for kind in KINDS {
        let summary = georeferencing_json(&tiff(kind, &entries)).expect("geotiff");
        assert_eq!(summary["model_type"], "geographic");
        assert_eq!(summary["raster_type"], "pixel_is_point");
        assert_eq!(summary["crs_epsg"], 4326);
        assert_eq!(summary["geographic_crs_epsg"], 4326);
        assert!(summary.get("projected_crs_epsg").is_none());
        assert_eq!(
            summary["bounds"],
            json!({ "min_x": 9.75, "min_y": 49.25, "max_x": 11.75, "max_y": 50.25 })
        );
    }
}

#[test]
fn transformation_matrix_alone_yields_bounds() {
    let matrix = vec![
        2.0, 0.0, 0.0, 100.0, //
        0.0, -3.0, 0.0, 200.0, //
        0.0, 0.0, 0.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    let entries = vec![
        (256, Val::Long(vec![10])),
        (257, Val::Long(vec![10])),
        (34264, Val::Double(matrix.clone())),
    ];
    let summary = georeferencing_json(&tiff(LITTLE, &entries)).expect("geotiff");
    assert_eq!(
        summary,
        json!({
            "transformation": matrix,
            "bounds": { "min_x": 100.0, "min_y": 170.0, "max_x": 120.0, "max_y": 200.0 },
        })
    );
}

#[test]
fn tiff_without_geo_tags_or_non_tiff_bytes_yield_nothing() {
    let plain = vec![
        (256, Val::Short(vec![8])),
        (257, Val::Short(vec![8])),
        (259, Val::Short(vec![1])),
    ];
    for kind in KINDS {
        assert_eq!(georeferencing_json(&tiff(kind, &plain)), None, "{kind:?}");
    }
    assert_eq!(georeferencing_json(b"\x89PNG\r\n\x1a\n"), None);
    assert_eq!(georeferencing_json(b""), None);
    assert_eq!(georeferencing_json(b"II*\0"), None);
}

#[test]
fn user_defined_and_undefined_crs_codes_are_not_reported_as_epsg() {
    let entries = vec![
        (33550, Val::Double(vec![1.0, 1.0, 0.0])),
        (34735, Val::Short(vec![1, 1, 0, 2, 2048, 0, 1, 0, 3072, 0, 1, 32767])),
    ];
    let summary = georeferencing_json(&tiff(LITTLE, &entries)).expect("geotiff");
    assert_eq!(summary, json!({ "pixel_scale": [1.0, 1.0, 0.0] }));
}

#[test]
fn key_directory_claiming_more_keys_than_it_holds_is_ignored() {
    let only_keys = vec![(34735, Val::Short(vec![1, 1, 0, 1000, 3072, 0, 1, 32633]))];
    assert_eq!(georeferencing_json(&tiff(LITTLE, &only_keys)), None);

    let with_scale = vec![
        (33550, Val::Double(vec![1.0, 1.0, 0.0])),
        (34735, Val::Short(vec![1, 1, 0, 1000, 3072, 0, 1, 32633])),
    ];
    let summary = georeferencing_json(&tiff(LITTLE, &with_scale)).expect("pixel scale survives");
    assert!(summary.get("crs_epsg").is_none());
    assert_eq!(summary["pixel_scale"], json!([1.0, 1.0, 0.0]));
}

#[test]
fn citation_offset_past_the_ascii_params_is_dropped() {
    let entries = vec![
        (
            34735,
            Val::Short(vec![1, 1, 0, 2, 1026, 34737, 10, 40, 3072, 0, 1, 32633]),
        ),
        (34737, Val::Ascii("short|\0")),
    ];
    let summary = georeferencing_json(&tiff(LITTLE, &entries)).expect("geotiff");
    assert_eq!(summary, json!({ "crs_epsg": 32633, "projected_crs_epsg": 32633 }));
}

#[test]
fn oversized_tag_counts_and_offsets_drop_only_that_tag() {
    for kind in KINDS {
        let (pointer, _, _) = widths(kind);
        let clean = tiff(kind, &utm_entries());

        let mut huge_tiepoints = clean.clone();
        overwrite(
            &mut huge_tiepoints,
            kind,
            entry_at(kind, 3) + 4,
            6 * 0x0FFF_FFFF,
            pointer,
        );
        let summary = georeferencing_json(&huge_tiepoints).expect("other tags survive");
        assert!(summary.get("tiepoints").is_none(), "{kind:?}");
        assert!(summary.get("bounds").is_none(), "{kind:?}");
        assert_eq!(summary["crs_epsg"], 32633, "{kind:?}");

        let mut max_count = clean.clone();
        overwrite(
            &mut max_count,
            kind,
            entry_at(kind, 2) + 4,
            u64::MAX >> (64 - 8 * pointer),
            pointer,
        );
        let summary = georeferencing_json(&max_count).expect("other tags survive");
        assert!(summary.get("pixel_scale").is_none(), "{kind:?}");

        let mut far_offset = clean.clone();
        overwrite(
            &mut far_offset,
            kind,
            entry_at(kind, 2) + 4 + pointer,
            0xFFFF_FFF0,
            pointer,
        );
        let summary = georeferencing_json(&far_offset).expect("other tags survive");
        assert!(summary.get("pixel_scale").is_none(), "{kind:?}");
        assert_eq!(summary["tiepoint_count"], 1, "{kind:?}");

        let mut huge_directory = clean.clone();
        overwrite(&mut huge_directory, kind, header_len(kind), 0xFFFF, widths(kind).1);
        assert_eq!(georeferencing_json(&huge_directory), None, "{kind:?}");
    }
}

#[test]
fn wrong_field_types_are_skipped() {
    let entries = vec![
        (33550, Val::Long(vec![1, 1, 0])),
        (34735, Val::Long(vec![1, 1, 0, 1, 3072, 0, 1, 32633])),
    ];
    assert_eq!(georeferencing_json(&tiff(LITTLE, &entries)), None);
}

#[test]
fn tiepoint_listing_is_capped_and_many_tiepoints_give_no_bounds() {
    let points: Vec<f64> = (0..20).flat_map(|n| [f64::from(n), 0.0, 0.0, 1.0, 2.0, 0.0]).collect();
    let entries = vec![
        (256, Val::Short(vec![20])),
        (257, Val::Short(vec![20])),
        (33550, Val::Double(vec![1.0, 1.0, 0.0])),
        (33922, Val::Double(points)),
    ];
    let summary = georeferencing_json(&tiff(LITTLE, &entries)).expect("geotiff");
    assert_eq!(summary["tiepoint_count"], 20);
    assert_eq!(
        summary["tiepoints"].as_array().map(Vec::len),
        Some(MAX_LISTED_TIEPOINTS)
    );
    assert!(summary.get("bounds").is_none());
}

#[test]
fn every_truncation_and_byte_corruption_fails_soft() {
    for kind in KINDS {
        let bytes = tiff(kind, &utm_entries());
        for len in 0..bytes.len() {
            let _ = georeferencing_json(&bytes[..len]);
        }
        for at in 0..bytes.len() {
            let mut corrupt = bytes.clone();
            corrupt[at] ^= 0xFF;
            let _ = georeferencing_json(&corrupt);
        }
    }
}

/// A decodable 1x1 8-bit grey TIFF carrying the UTM georeferencing of [`utm_entries`].
fn decodable_geotiff() -> Vec<u8> {
    let entries = |strip: u32| {
        let mut entries: Vec<(u16, Val)> = utm_entries()
            .into_iter()
            .filter(|(tag, _)| !matches!(tag, 256 | 257))
            .collect();
        entries.extend([
            (256, Val::Short(vec![1])),
            (257, Val::Short(vec![1])),
            (258, Val::Short(vec![8])),
            (259, Val::Short(vec![1])),
            (262, Val::Short(vec![1])),
            (273, Val::Long(vec![strip])),
            (277, Val::Short(vec![1])),
            (278, Val::Short(vec![1])),
            (279, Val::Long(vec![1])),
        ]);
        entries
    };
    let strip = tiff(LITTLE, &entries(0)).len();
    let mut bytes = tiff(LITTLE, &entries(u32::try_from(strip).expect("small file")));
    bytes.push(0x80);
    bytes
}

#[tokio::test]
async fn image_extractor_records_geotiff_summary() {
    use crate::plugins::InternalDocumentExtractor;
    let config = crate::core::config::ExtractionConfig {
        ocr_mode: crate::OcrMode::Disabled,
        ..Default::default()
    };
    let doc = crate::extractors::image::ImageExtractor::new()
        .extract_content(&decodable_geotiff(), "image/tiff", &config)
        .await
        .expect("decodable geotiff");
    let format = crate::types::metadata::format_json(&doc.metadata);
    let summary = &format["georeferencing"];
    assert_eq!(summary["crs_epsg"], 32633);
    assert_eq!(
        summary["bounds"],
        json!({ "min_x": 500_000.0, "min_y": 3_999_980.0, "max_x": 500_010.0, "max_y": 4_000_000.0 })
    );
}

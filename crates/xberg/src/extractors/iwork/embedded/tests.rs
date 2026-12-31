use super::*;
use std::io::{Cursor, Write};

fn varint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    while value > 0x7f {
        out.push((value & 0x7f) as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
    out
}

fn number(field: u32, value: u64) -> Vec<u8> {
    [varint(u64::from(field) << 3), varint(value)].concat()
}

fn bytes(field: u32, value: &[u8]) -> Vec<u8> {
    [
        varint((u64::from(field) << 3) | 2),
        varint(value.len() as u64),
        value.to_vec(),
    ]
    .concat()
}

fn data_ref(field: u32, identifier: u64) -> Vec<u8> {
    bytes(field, &number(1, identifier))
}

/// An IWA stream of `(type, payload)` objects in one uncompressed block.
fn iwa(objects: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut stream = Vec::new();
    for (object_type, payload) in objects {
        let info = [number(1, u64::from(*object_type)), number(3, payload.len() as u64)].concat();
        let header = [number(1, 9), bytes(2, &info)].concat();
        stream.extend([varint(header.len() as u64), header, payload.clone()].concat());
    }
    let length = (stream.len() as u32).to_le_bytes();
    [&[1, length[0], length[1], length[2]], stream.as_slice()].concat()
}

/// Package metadata that gives each file the identifier of its place in the list, from 1.
fn metadata(files: &[&str]) -> Vec<u8> {
    let entries = files
        .iter()
        .zip(1..)
        .flat_map(|(name, identifier)| bytes(4, &[number(1, identifier), bytes(4, name.as_bytes())].concat()))
        .collect();
    iwa(&[(PACKAGE_METADATA_TYPE, entries)])
}

fn package(members: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, data) in members {
        zip.start_file(*name, stored).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

async fn attach(content: &[u8], app: IworkApp, config: &ExtractionConfig) -> Result<InternalDocument> {
    let mut doc = InternalDocument::new("iwork");
    attach_children(&mut doc, content, app, config).await?;
    Ok(doc)
}

fn paths(doc: &InternalDocument) -> Vec<&str> {
    doc.children.iter().flatten().map(|child| child.path.as_str()).collect()
}

fn warnings(doc: &InternalDocument) -> Vec<&str> {
    doc.processing_warnings
        .iter()
        .map(|warning| warning.message.as_ref())
        .collect()
}

/// Two text files, both placed, in a Pages document.
fn two_files() -> Vec<u8> {
    package(&[
        (
            "Index/Document.iwa",
            &iwa(&[(3005, data_ref(11, 1)), (3005, data_ref(11, 2))]),
        ),
        ("Index/Metadata.iwa", &metadata(&["one.txt", "two.txt"])),
        ("Data/one.txt", b"First placed file"),
        ("Data/two.txt", b"Second placed file"),
    ])
}

#[tokio::test]
async fn each_media_object_names_the_file_a_user_placed() {
    let files = [
        "original.txt",
        "shown.txt",
        "thumbnail.txt",
        "movie.txt",
        "poster.txt",
        "gallery.txt",
        "track-1.txt",
        "track-2.txt",
    ];
    let content: Vec<(String, &[u8])> = files
        .iter()
        .map(|name| (format!("Data/{name}"), b"Some text".as_slice()))
        .collect();
    let document = iwa(&[
        (3005, [data_ref(11, 2), data_ref(12, 3), data_ref(13, 1)].concat()),
        (3007, [data_ref(14, 4), data_ref(15, 5)].concat()),
        (623, data_ref(3, 6)),
        (21, [data_ref(3, 7), data_ref(3, 8)].concat()),
    ]);
    let metadata = metadata(&files);
    let mut members = vec![
        ("Index/Document.iwa", document.as_slice()),
        ("Index/Metadata.iwa", metadata.as_slice()),
    ];
    members.extend(content.iter().map(|(name, data)| (name.as_str(), *data)));
    let content = package(&members);

    let placed = ["Data/original.txt", "Data/movie.txt", "Data/gallery.txt"];
    for app in [IworkApp::Pages, IworkApp::Numbers] {
        let doc = attach(&content, app, &ExtractionConfig::default()).await.unwrap();
        assert_eq!(paths(&doc), placed, "{app:?}");
    }
    let doc = attach(&content, IworkApp::Keynote, &ExtractionConfig::default())
        .await
        .unwrap();
    assert_eq!(
        paths(&doc),
        [&placed[..], &["Data/track-1.txt", "Data/track-2.txt"]].concat()
    );
}

#[tokio::test]
async fn the_shown_copy_stands_in_for_an_original_the_package_lacks() {
    let content = package(&[
        (
            "Index/Document.iwa",
            &iwa(&[(3005, [data_ref(11, 2), data_ref(13, 1)].concat())]),
        ),
        ("Index/Metadata.iwa", &metadata(&["original.txt", "shown.txt"])),
        ("Data/shown.txt", b"The shown copy"),
    ]);

    let doc = attach(&content, IworkApp::Pages, &ExtractionConfig::default())
        .await
        .unwrap();

    assert_eq!(paths(&doc), ["Data/shown.txt"]);
    assert!(warnings(&doc).is_empty(), "{:?}", warnings(&doc));
}

#[tokio::test]
async fn a_reference_that_leads_out_of_the_data_folder_or_nowhere_is_reported() {
    let content = package(&[
        (
            "Index/Document.iwa",
            &iwa(&[
                (3005, data_ref(11, 1)),
                (3005, data_ref(11, 2)),
                (3005, data_ref(11, 77)),
                (3005, data_ref(11, 3)),
            ]),
        ),
        (
            "Index/Metadata.iwa",
            &metadata(&["../secret.txt", "gone.txt", "kept.txt"]),
        ),
        ("Data/../secret.txt", b"Outside the data folder"),
        ("Data/kept.txt", b"A placed file"),
    ]);

    let doc = attach(&content, IworkApp::Pages, &ExtractionConfig::default())
        .await
        .unwrap();

    assert_eq!(paths(&doc), ["Data/kept.txt"]);
    assert_eq!(
        warnings(&doc),
        ["Skipped 3 embedded file reference(s): the package does not hold the file"]
    );
}

#[tokio::test]
async fn malformed_members_leave_a_warning_and_the_other_children() {
    let truncated = iwa(&[(3005, data_ref(11, 1))]);
    let truncated = [&[1, 6, 0, 0], &truncated[4..10]].concat();
    let content = package(&[
        ("Index/Document.iwa", &truncated),
        ("Index/Section-1.iwa", &iwa(&[(3005, data_ref(11, 1))])),
        ("Index/Metadata.iwa", &metadata(&["one.txt"])),
        ("Data/one.txt", b"First placed file"),
    ]);
    let doc = attach(&content, IworkApp::Pages, &ExtractionConfig::default())
        .await
        .unwrap();
    assert_eq!(paths(&doc), ["Data/one.txt"]);
    assert!(
        matches!(warnings(&doc)[..], [message] if message.contains("Index/Document.iwa")),
        "{:?}",
        warnings(&doc)
    );

    let content = package(&[
        ("Index/Document.iwa", &iwa(&[(3005, data_ref(11, 1))])),
        ("Index/Metadata.iwa", b"\x07not an archive"),
        ("Data/one.txt", b"First placed file"),
    ]);
    let doc = attach(&content, IworkApp::Pages, &ExtractionConfig::default())
        .await
        .unwrap();
    assert!(doc.children.is_none());
    assert!(
        matches!(warnings(&doc)[..], [message] if message.starts_with("Could not look for embedded files")),
        "{:?}",
        warnings(&doc)
    );
}

#[tokio::test]
async fn limits_on_depth_count_and_bytes_apply_to_children() {
    let content = two_files();
    let limited = |limits: SecurityLimits| ExtractionConfig {
        security_limits: Some(limits),
        ..Default::default()
    };

    let doc = attach(&content, IworkApp::Pages, &ExtractionConfig::default())
        .await
        .unwrap();
    assert_eq!(paths(&doc), ["Data/one.txt", "Data/two.txt"]);

    let config = ExtractionConfig {
        max_archive_depth: 0,
        ..Default::default()
    };
    assert!(
        attach(&content, IworkApp::Pages, &config)
            .await
            .unwrap()
            .children
            .is_none()
    );

    let config = limited(SecurityLimits {
        max_files_in_archive: 1,
        ..Default::default()
    });
    let doc = attach(&content, IworkApp::Pages, &config).await.unwrap();
    assert_eq!(paths(&doc), ["Data/one.txt"]);
    assert_eq!(
        warnings(&doc),
        ["Skipped 1 embedded file(s): max_files_in_archive (1) reached"]
    );

    let config = ExtractionConfig {
        max_embedded_file_bytes: Some(b"First placed file".len() as u64),
        ..Default::default()
    };
    let doc = attach(&content, IworkApp::Pages, &config).await.unwrap();
    assert_eq!(paths(&doc), ["Data/one.txt"]);
    assert!(warnings(&doc)[0].starts_with("Skipped embedded 'Data/two.txt'"));

    // A container this document sits in has already spent all but the first file's bytes. ~keep
    let mut config = ExtractionConfig::default();
    let shared = ArchiveBudget::new(&SecurityLimits {
        max_archive_size: b"First placed file".len(),
        ..Default::default()
    });
    config.runtime.archive_budget = Some(std::sync::Arc::new(shared));
    let doc = attach(&content, IworkApp::Pages, &config).await.unwrap();
    assert_eq!(paths(&doc), ["Data/one.txt"]);
    assert!(warnings(&doc)[0].starts_with("Skipped embedded 'Data/two.txt'"));
}

#[tokio::test]
async fn a_cancelled_extraction_stops() {
    let token = crate::cancellation::CancellationToken::new();
    token.cancel();
    let mut config = ExtractionConfig::default();
    config.runtime.cancel_token = Some(token);

    let result = attach(&two_files(), IworkApp::Pages, &config).await;

    assert!(matches!(result, Err(XbergError::Cancelled)));
}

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

/// An object: its identifier, its type, the objects its header lists as held, and its payload.
type Object = (u64, u32, Vec<u64>, Vec<u8>);

/// The archive of one object, with a merge patch when `patch` gives its references and payload.
fn archive((identifier, object_type, held, payload): &Object, patch: Option<(&[u64], &[u8])>) -> Vec<u8> {
    let info = |object_type: u32, held: &[u64], payload: &[u8]| {
        let held: Vec<u8> = held.iter().copied().flat_map(varint).collect();
        let fields = [
            number(1, u64::from(object_type)),
            number(3, payload.len() as u64),
            bytes(5, &held),
        ];
        bytes(2, &fields.concat())
    };
    let mut header = [number(1, *identifier), info(*object_type, held, payload)].concat();
    let mut payload = payload.clone();
    if let Some((held, patch)) = patch {
        header.extend([info(0, held, patch), number(3, 1)].concat());
        payload.extend(patch);
    }
    [varint(header.len() as u64), header, payload].concat()
}

/// An IWA stream of objects in one uncompressed block.
fn iwa(objects: &[Object]) -> Vec<u8> {
    let archives: Vec<_> = objects.iter().map(|object| archive(object, None)).collect();
    block(&archives.concat())
}

fn block(stream: &[u8]) -> Vec<u8> {
    let length = (stream.len() as u32).to_le_bytes();
    [&[1, length[0], length[1], length[2]], stream].concat()
}

/// A document member that places every `(type, payload)` object. The objects take the
/// identifiers from 100.
fn document(objects: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let placed: Vec<u64> = (100..).take(objects.len()).collect();
    let mut all = vec![(1, 1, placed, Vec::new())];
    all.extend(
        objects
            .iter()
            .zip(100..)
            .map(|((object_type, payload), identifier)| (identifier, *object_type, Vec::new(), payload.clone())),
    );
    iwa(&all)
}

/// Package metadata that gives each file the identifier of its place in the list, from 1.
fn metadata(files: &[&str]) -> Vec<u8> {
    let entries = files
        .iter()
        .zip(1..)
        .flat_map(|(name, identifier)| bytes(4, &[number(1, identifier), bytes(4, name.as_bytes())].concat()))
        .collect();
    iwa(&[(9, PACKAGE_METADATA_TYPE, Vec::new(), entries)])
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
            &document(&[(3005, data_ref(11, 1)), (3005, data_ref(11, 2))]),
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
    let document = document(&[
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
async fn only_objects_the_document_holds_are_placed() {
    let picture = |identifier, data| (identifier, 3005, Vec::new(), data_ref(11, data));
    let content = package(&[
        (
            "Index/Document.iwa",
            &iwa(&[
                (1, 1, vec![10], Vec::new()),
                // A group that holds an image and refers back to the document. ~keep
                (10, 3008, vec![11, 1], Vec::new()),
                picture(11, 1),
                picture(12, 2),
                // A deleted group still holds its image, but nothing holds the group. ~keep
                (20, 3008, vec![21], Vec::new()),
                picture(21, 3),
            ]),
        ),
        (
            "Index/Metadata.iwa",
            &metadata(&["placed.txt", "unlinked.txt", "deleted.txt"]),
        ),
        ("Data/placed.txt", b"A placed file"),
        ("Data/unlinked.txt", b"A file of an unlinked image"),
        ("Data/deleted.txt", b"A file in a deleted group"),
    ]);

    let doc = attach(&content, IworkApp::Pages, &ExtractionConfig::default())
        .await
        .unwrap();

    assert_eq!(paths(&doc), ["Data/placed.txt"]);
    assert!(warnings(&doc).is_empty(), "{:?}", warnings(&doc));
}

/// Extract a deck with the images 11 to 13, one for each file, followed by `archives`.
async fn edited(archives: &[Vec<u8>]) -> InternalDocument {
    let images: Vec<_> = (1..=3)
        .map(|data| archive(&(10 + data, 3005, Vec::new(), data_ref(11, data)), None))
        .collect();
    let content = package(&[
        (
            "Index/Document.iwa",
            &block(&[images.concat(), archives.concat()].concat()),
        ),
        ("Index/Metadata.iwa", &metadata(&["one.txt", "two.txt", "three.txt"])),
        ("Data/one.txt", b"First file"),
        ("Data/two.txt", b"Second file"),
        ("Data/three.txt", b"Third file"),
    ]);
    attach(&content, IworkApp::Keynote, &ExtractionConfig::default())
        .await
        .unwrap()
}

#[tokio::test]
async fn only_the_last_record_of_an_edited_object_counts() {
    let root = archive(&(1, 1, vec![10], Vec::new()), None);
    let group = |held: Vec<u64>| archive(&(10, 3008, held, Vec::new()), None);

    // The group once held the first image, and then the second. ~keep
    let doc = edited(&[root.clone(), group(vec![11]), group(vec![12])]).await;
    assert_eq!(paths(&doc), ["Data/two.txt"]);
    assert!(warnings(&doc).is_empty(), "{:?}", warnings(&doc));

    // The placed image was given another file. ~keep
    let replaced = archive(&(11, 3005, Vec::new(), data_ref(11, 3)), None);
    let doc = edited(&[root.clone(), group(vec![11]), replaced]).await;
    assert_eq!(paths(&doc), ["Data/three.txt"]);
    assert!(warnings(&doc).is_empty(), "{:?}", warnings(&doc));

    // A complete record settles what an earlier patch left open. ~keep
    let patched = archive(&(10, 3008, vec![11], Vec::new()), Some((&[13], b"")));
    let doc = edited(&[root, patched, group(vec![12])]).await;
    assert_eq!(paths(&doc), ["Data/two.txt"]);
    assert!(warnings(&doc).is_empty(), "{:?}", warnings(&doc));
}

#[tokio::test]
async fn a_later_record_of_another_type_leaves_a_placement_open() {
    let root = archive(&(1, 1, vec![11, 10], Vec::new()), None);
    let group = |object_type, held| archive(&(10, object_type, held, Vec::new()), None);

    // Nothing tells whether the group still holds the second image. ~keep
    let doc = edited(&[root.clone(), group(3008, vec![12]), group(3009, vec![13])]).await;
    assert_eq!(paths(&doc), ["Data/one.txt"]);
    assert_eq!(
        warnings(&doc),
        ["Skipped 2 media object(s): the document holds edits to their placement that Xberg cannot apply"]
    );

    // A patch to the type that stays open may still place the second image. ~keep
    let patched = archive(&(10, 3008, Vec::new(), Vec::new()), Some((&[12], b"")));
    let doc = edited(&[root.clone(), patched, group(3009, Vec::new())]).await;
    assert_eq!(paths(&doc), ["Data/one.txt"]);
    assert_eq!(
        warnings(&doc),
        ["Skipped 1 media object(s): the document holds edits to their placement that Xberg cannot apply"]
    );

    // Only the first type names the third image as its template, so the second may place it. ~keep
    let slide = archive(&(10, 5, vec![13], data_ref(17, 13)), None);
    let doc = edited(&[root.clone(), slide.clone(), group(3008, vec![13])]).await;
    assert_eq!(paths(&doc), ["Data/one.txt"]);
    assert_eq!(
        warnings(&doc),
        ["Skipped 1 media object(s): the document holds edits to their placement that Xberg cannot apply"]
    );
    let doc = edited(&[root.clone(), slide, group(3008, Vec::new())]).await;
    assert_eq!(paths(&doc), ["Data/one.txt"]);
    assert!(warnings(&doc).is_empty(), "{:?}", warnings(&doc));

    // One record may hold an object as several types, and each of them counts. ~keep
    let as_both = |held: [u64; 2]| {
        let message =
            |object_type: u64, held: u64| bytes(2, &[number(1, object_type), number(3, 0), number(5, held)].concat());
        let header = [number(1, 10), message(3008, held[0]), message(3009, held[1])].concat();
        [varint(header.len() as u64), header].concat()
    };
    let doc = edited(&[root, group(3008, vec![11]), as_both([12, 13])]).await;
    assert_eq!(paths(&doc), ["Data/one.txt", "Data/two.txt", "Data/three.txt"]);
    assert!(warnings(&doc).is_empty(), "{:?}", warnings(&doc));
}

#[tokio::test]
async fn a_theme_or_template_slide_in_an_ordinary_member_places_nothing() {
    let reference = |field, identifier| data_ref(field, identifier);
    let doc = edited(&[
        archive(&(1, 1, vec![2], reference(2, 2)), None),
        archive(&(2, 2, vec![3, 5], reference(2, 3)), None),
        // The theme holds an image, and so does the template of the slide. ~keep
        archive(&(3, 10, vec![12], Vec::new()), None),
        archive(&(5, 5, vec![11, 6], reference(17, 6)), None),
        archive(&(6, 5, vec![13], Vec::new()), None),
    ])
    .await;
    assert_eq!(paths(&doc), ["Data/one.txt"]);
    assert!(warnings(&doc).is_empty(), "{:?}", warnings(&doc));

    // A slide that is placed counts, although a slide placed nowhere names it as its template. ~keep
    let doc = edited(&[
        archive(&(1, 1, vec![5], Vec::new()), None),
        archive(&(5, 5, vec![11], Vec::new()), None),
        archive(&(7, 5, vec![12, 5], reference(17, 5)), None),
    ])
    .await;
    assert_eq!(paths(&doc), ["Data/one.txt"]);
    assert!(warnings(&doc).is_empty(), "{:?}", warnings(&doc));

    for app in [IworkApp::Pages, IworkApp::Numbers] {
        let content = package(&[
            (
                "Index/Document.iwa",
                &iwa(&[
                    (1, 1, vec![3, 11], reference(6, 3)),
                    (3, 7, vec![12], Vec::new()),
                    (11, 3005, Vec::new(), data_ref(11, 1)),
                    (12, 3005, Vec::new(), data_ref(11, 2)),
                ]),
            ),
            ("Index/Metadata.iwa", &metadata(&["placed.txt", "theme.txt"])),
            ("Data/placed.txt", b"A placed file"),
            ("Data/theme.txt", b"A file of the theme"),
        ]);
        let doc = attach(&content, app, &ExtractionConfig::default()).await.unwrap();
        assert_eq!(paths(&doc), ["Data/placed.txt"]);
        assert!(warnings(&doc).is_empty(), "{:?}", warnings(&doc));
    }
}

#[tokio::test]
async fn the_last_list_of_files_replaces_earlier_ones() {
    let list = |files: &[(u64, &str)]| -> Object {
        let entries = files
            .iter()
            .flat_map(|(identifier, name)| bytes(4, &[number(1, *identifier), bytes(4, name.as_bytes())].concat()))
            .collect();
        (9, PACKAGE_METADATA_TYPE, Vec::new(), entries)
    };
    let first = list(&[(1, "old.txt"), (2, "gone.txt")]);
    let content = |lists: &[u8]| {
        package(&[
            (
                "Index/Document.iwa",
                &document(&[(3005, data_ref(11, 1)), (3005, data_ref(11, 2))]),
            ),
            ("Index/Metadata.iwa", &block(lists)),
            ("Data/old.txt", b"Replaced"),
            ("Data/new.txt", b"Current"),
            ("Data/gone.txt", b"No longer listed"),
        ])
    };

    let replaced = [archive(&first, None), archive(&list(&[(1, "new.txt")]), None)].concat();
    let doc = attach(&content(&replaced), IworkApp::Pages, &ExtractionConfig::default())
        .await
        .unwrap();
    assert_eq!(paths(&doc), ["Data/new.txt"]);
    assert_eq!(
        warnings(&doc),
        ["Skipped 1 embedded file reference(s): the package does not hold the file"]
    );

    let patched = archive(&first, Some((&[], &list(&[(1, "new.txt")]).3)));
    let doc = attach(&content(&patched), IworkApp::Pages, &ExtractionConfig::default())
        .await
        .unwrap();
    assert!(doc.children.is_none());
    assert!(
        matches!(warnings(&doc)[..], [message] if message.starts_with("Skipped all embedded files: ")),
        "{:?}",
        warnings(&doc)
    );
}

#[tokio::test]
async fn a_malformed_reference_does_not_change_the_parent_text() {
    // A reference that breaks off, in the header of the body text. ~keep
    let text = bytes(3, b"The body text");
    let info = [number(1, 2001), number(3, text.len() as u64), bytes(5, &[0x80])].concat();
    let header = [number(1, 1), bytes(2, &info)].concat();
    let broken = package(&[
        (
            "Index/Document.iwa",
            &block(&[varint(header.len() as u64), header, text].concat()),
        ),
        ("Index/Metadata.iwa", &metadata(&["one.txt"])),
        ("Data/one.txt", b"A file"),
    ]);
    let mut results = Vec::new();
    for max_archive_depth in [ExtractionConfig::default().max_archive_depth, 0] {
        let config = ExtractionConfig {
            max_archive_depth,
            use_cache: false,
            ..Default::default()
        };
        let mime_type = "application/x-iwork-pages-sffpages";
        let document = crate::core::extractor::extract_bytes(&broken, mime_type, &config)
            .await
            .unwrap();
        let warnings = document
            .processing_warnings
            .iter()
            .map(|warning| warning.message.to_string());
        results.push((document.content, warnings.collect::<Vec<_>>()));
    }
    let [(with, warned), (without, silent)] = results.try_into().unwrap();
    assert!(without.contains("The body text"), "{without}");
    assert_eq!(with, without);
    assert!(silent.is_empty(), "{silent:?}");
    assert!(
        warned
            .iter()
            .any(|message| message.starts_with("Skipped all embedded files: ")),
        "{warned:?}"
    );
}

#[tokio::test]
async fn a_placement_that_depends_on_a_merge_patch_is_skipped_with_a_warning() {
    let skipped = |count| {
        format!("Skipped {count} media object(s): the document holds edits to their placement that Xberg cannot apply")
    };

    // The patch may have put the third image in place of the second. ~keep
    let root = archive(&(1, 1, vec![11, 10], Vec::new()), None);
    let patched = archive(&(10, 3008, vec![12], Vec::new()), Some((&[13], b"")));
    let doc = edited(&[root.clone(), patched]).await;
    assert_eq!(paths(&doc), ["Data/one.txt"]);
    assert_eq!(warnings(&doc), [skipped(2)]);

    // The patch gives a placed image another file. ~keep
    let image = archive(&(11, 3005, Vec::new(), data_ref(11, 1)), Some((&[], &data_ref(11, 3))));
    let doc = edited(&[root, image]).await;
    assert!(doc.children.is_none());
    assert_eq!(warnings(&doc), [skipped(1)]);

    // A patched object that leads to no media changes nothing. ~keep
    let root = archive(&(1, 1, vec![11, 10], Vec::new()), None);
    let patched = archive(&(10, 12026, Vec::new(), Vec::new()), Some((&[], b"")));
    let doc = edited(&[root, patched]).await;
    assert_eq!(paths(&doc), ["Data/one.txt"]);
    assert!(warnings(&doc).is_empty(), "{:?}", warnings(&doc));
}

#[tokio::test]
async fn a_missing_track_and_an_empty_file_are_reported() {
    let content = package(&[
        (
            "Index/Document.iwa",
            &document(&[(21, [data_ref(3, 1), data_ref(3, 2)].concat()), (3007, data_ref(14, 3))]),
        ),
        ("Index/Metadata.iwa", &metadata(&["track.txt", "gone.txt", "empty.txt"])),
        ("Data/track.txt", b"A track"),
        ("Data/empty.txt", b""),
    ]);

    let doc = attach(&content, IworkApp::Keynote, &ExtractionConfig::default())
        .await
        .unwrap();

    assert_eq!(paths(&doc), ["Data/track.txt"]);
    assert_eq!(
        warnings(&doc),
        [
            "Skipped 1 embedded file reference(s): the package does not hold the file",
            "Skipped embedded 'Data/empty.txt': the file is empty"
        ]
    );
}

#[tokio::test]
async fn a_picture_spends_the_shared_budget() {
    let picture = b"\x89PNG\r\n\x1a\n and then some pixels";
    let text = b"A placed file";
    let content = package(&[
        (
            "Index/Document.iwa",
            &document(&[(3005, data_ref(11, 1)), (3005, data_ref(11, 2))]),
        ),
        ("Index/Metadata.iwa", &metadata(&["picture.png", "placed.txt"])),
        ("Data/picture.png", picture),
        ("Data/placed.txt", text),
    ]);

    for (spare, children) in [(0, vec!["Data/placed.txt"]), (1, vec![])] {
        let mut config = ExtractionConfig::default();
        let budget = std::sync::Arc::new(ArchiveBudget::new(&SecurityLimits {
            max_archive_size: picture.len() + text.len() - spare,
            ..Default::default()
        }));
        config.runtime.archive_budget = Some(std::sync::Arc::clone(&budget));

        let doc = attach(&content, IworkApp::Pages, &config).await.unwrap();

        assert_eq!(paths(&doc), children);
        // The read of a text file that does not fit spends what is left as well. ~keep
        assert_eq!(budget.remaining_decompressed(), 0);
    }
}

#[tokio::test]
async fn a_file_over_its_limit_spends_the_shared_budget() {
    let large = b"This file is over the limit";
    let small = b"Small";
    let content = package(&[
        (
            "Index/Document.iwa",
            &document(&[(3005, data_ref(11, 1)), (3005, data_ref(11, 2))]),
        ),
        ("Index/Metadata.iwa", &metadata(&["large.txt", "small.txt"])),
        ("Data/large.txt", large),
        ("Data/small.txt", small),
    ]);
    // The read of the large file stops one byte past the limit. ~keep
    let limit = 10;
    let spent = limit + 1;

    for (spare, children) in [(0, vec!["Data/small.txt"]), (1, vec![])] {
        let mut config = ExtractionConfig {
            max_embedded_file_bytes: Some(limit as u64),
            ..Default::default()
        };
        let budget = std::sync::Arc::new(ArchiveBudget::new(&SecurityLimits {
            max_archive_size: spent + small.len() - spare,
            ..Default::default()
        }));
        config.runtime.archive_budget = Some(std::sync::Arc::clone(&budget));

        let doc = attach(&content, IworkApp::Pages, &config).await.unwrap();

        assert_eq!(paths(&doc), children);
        assert_eq!(budget.remaining_decompressed(), 0);
    }
}

#[tokio::test]
async fn a_missing_file_is_reported_when_the_package_holds_no_files() {
    let content = package(&[
        ("Index/Document.iwa", &document(&[(3005, data_ref(11, 1))])),
        ("Index/Metadata.iwa", &metadata(&["gone.txt"])),
    ]);

    let doc = attach(&content, IworkApp::Pages, &ExtractionConfig::default())
        .await
        .unwrap();

    assert!(doc.children.is_none());
    assert_eq!(
        warnings(&doc),
        ["Skipped 1 embedded file reference(s): the package does not hold the file"]
    );
}

#[tokio::test]
async fn a_package_without_a_list_of_files_leaves_a_warning_when_it_places_one() {
    let placed = document(&[(3005, data_ref(11, 1))]);
    let empty = document(&[]);
    for (document, max_archive_depth, is_reported) in [(&placed, 1, true), (&placed, 0, false), (&empty, 1, false)] {
        let content = package(&[("Index/Document.iwa", document), ("Data/one.txt", b"A placed file")]);
        let config = ExtractionConfig {
            max_archive_depth,
            ..Default::default()
        };
        let doc = attach(&content, IworkApp::Pages, &config).await.unwrap();
        assert!(doc.children.is_none());
        let warnings = warnings(&doc);
        assert_eq!(warnings.len(), usize::from(is_reported), "{warnings:?}");
        assert!(
            warnings
                .iter()
                .all(|message| message.starts_with("Skipped all embedded files: ")
                    && message.ends_with("the package holds no list of its files")),
            "{warnings:?}"
        );
    }
}

#[tokio::test]
async fn a_malformed_media_or_template_reference_leaves_no_children() {
    let image = archive(&(11, 3005, Vec::new(), data_ref(11, 1)), None);
    let root = archive(&(1, 1, vec![11, 5], Vec::new()), None);
    for broken in [bytes(17, &[0x80]), bytes(17, &[]), number(17, 6)] {
        // The slide holds its template, which holds the second image. ~keep
        let slide = archive(&(5, 5, vec![6], broken), None);
        let template = archive(&(6, 5, vec![12], Vec::new()), None);
        let doc = edited(&[root.clone(), image.clone(), slide, template]).await;
        assert!(doc.children.is_none());
        assert!(
            matches!(warnings(&doc)[..], [_, all] if all.starts_with("Skipped all embedded files: ")),
            "{:?}",
            warnings(&doc)
        );
    }

    let broken = archive(&(12, 3005, Vec::new(), bytes(11, &[0x80])), None);
    let doc = edited(&[root, broken]).await;
    assert!(doc.children.is_none());
    assert!(
        matches!(warnings(&doc)[..], [_, all] if all.starts_with("Skipped all embedded files: ")),
        "{:?}",
        warnings(&doc)
    );
}

#[tokio::test]
async fn the_shown_copy_stands_in_for_an_original_the_package_lacks() {
    let content = package(&[
        (
            "Index/Document.iwa",
            &document(&[(3005, [data_ref(11, 2), data_ref(13, 1)].concat())]),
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
            &document(&[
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
async fn malformed_members_leave_a_warning_and_no_children() {
    let image = (5, 3005, Vec::new(), data_ref(11, 1));
    let root = |held| (1, 1, held, Vec::new());
    // A media object whose payload cannot be read. ~keep
    let broken = (6, 3005, Vec::new(), vec![0x0f]);
    for (damaged, document, section) in [
        (
            "Index/Section-1.iwa",
            iwa(&[root(vec![5]), image.clone()]),
            vec![1, 3, 0, 0, 20, 8, 1],
        ),
        ("Index/Document.iwa", iwa(&[root(vec![5]), image, broken]), iwa(&[])),
    ] {
        let content = package(&[
            ("Index/Document.iwa", &document),
            ("Index/Section-1.iwa", &section),
            ("Index/Metadata.iwa", &metadata(&["one.txt"])),
            ("Data/one.txt", b"First placed file"),
        ]);
        let doc = attach(&content, IworkApp::Pages, &ExtractionConfig::default())
            .await
            .unwrap();
        assert!(doc.children.is_none());
        assert!(
            matches!(warnings(&doc)[..], [member, all]
                if member.contains(damaged) && all.starts_with("Skipped all embedded files: ")),
            "{:?}",
            warnings(&doc)
        );
    }

    let content = package(&[
        ("Index/Document.iwa", &document(&[(3005, data_ref(11, 1))])),
        ("Index/Metadata.iwa", b"\x07not an archive"),
        ("Data/one.txt", b"First placed file"),
    ]);
    let doc = attach(&content, IworkApp::Pages, &ExtractionConfig::default())
        .await
        .unwrap();
    assert!(doc.children.is_none());
    assert!(
        matches!(warnings(&doc)[..], [message] if message.starts_with("Skipped all embedded files: ")),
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
async fn no_file_is_returned_when_a_limit_hides_later_records() {
    // The last record takes the image out of the document. ~keep
    let mut later: Vec<Object> = (1000..1500)
        .map(|identifier| (identifier, 7, Vec::new(), Vec::new()))
        .collect();
    later.push((1, 1, Vec::new(), Vec::new()));
    let content = package(&[
        ("Index/Document.iwa", &document(&[(3005, data_ref(11, 1))])),
        ("Index/Section.iwa", &iwa(&later)),
        ("Index/Metadata.iwa", &metadata(&["removed.txt"])),
        ("Data/removed.txt", b"A file that is no longer placed"),
    ]);
    let mut config = ExtractionConfig::default();
    let doc = attach(&content, IworkApp::Pages, &config).await.unwrap();
    assert!(doc.children.is_none());
    assert!(warnings(&doc).is_empty(), "{:?}", warnings(&doc));

    config.security_limits = Some(SecurityLimits {
        max_iterations: 200,
        ..Default::default()
    });
    let doc = attach(&content, IworkApp::Pages, &config).await.unwrap();
    assert!(doc.children.is_none());
    assert!(
        matches!(warnings(&doc)[..], [message] if message.starts_with("Skipped all embedded files: ")),
        "{:?}",
        warnings(&doc)
    );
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

/// How often `attach` gives the runtime a turn before it is done.
async fn turns_given(content: &[u8], config: &ExtractionConfig) -> usize {
    let mut attached = Box::pin(attach(content, IworkApp::Pages, config));
    let mut turns = 0;
    std::future::poll_fn(|context| {
        let poll = attached.as_mut().poll(context);
        turns += usize::from(poll.is_pending());
        poll
    })
    .await
    .unwrap();
    turns
}

#[cfg(async_native)]
#[test]
fn the_scan_leaves_the_calling_thread_and_returns_the_charged_package() {
    let content = two_files();
    crate::core::runtime::block_on_shared_runtime(async {
        let scan = scan(&content, IworkApp::Pages, &SecurityLimits::default(), None)
            .await
            .unwrap();
        assert_ne!(scan.thread, std::thread::current().id());
        let (mut archive, paths) = scan.found.unwrap();
        assert_eq!(paths, ["Data/one.txt", "Data/two.txt"]);
        let scanned = archive.decompressed();
        assert!(scanned > 0);
        let file = archive.read_member(&paths[0]).unwrap().unwrap();
        assert_eq!(file, b"First placed file");
        assert_eq!(archive.decompressed(), scanned + file.len() as u64);
    })
    .unwrap();
}

#[cfg(async_native)]
#[test]
fn the_scan_stays_on_a_worker_the_registry_already_uses() {
    use crate::core::runtime::{block_on_shared_runtime, current_global_runtime, run_blocking};

    let content = two_files();
    block_on_shared_runtime(async {
        let runtime = current_global_runtime().unwrap();
        let handle = runtime.clone();
        run_blocking(&runtime, None, move |cancel| {
            let scan = handle.block_on(scan(&content, IworkApp::Pages, &SecurityLimits::default(), cancel))?;
            assert_eq!(scan.thread, std::thread::current().id());
            assert_eq!(scan.found?.1, ["Data/one.txt", "Data/two.txt"]);
            Ok(())
        })
        .await
        .unwrap();
    })
    .unwrap();
}

#[cfg(async_native)]
#[test]
fn a_package_over_the_content_limit_is_not_copied_for_the_scan() {
    let content = two_files();
    crate::core::runtime::block_on_shared_runtime(async {
        for (max_content_size, stays) in [(content.len(), false), (content.len() - 1, true)] {
            let limits = SecurityLimits {
                max_content_size,
                ..Default::default()
            };
            let scan = scan(&content, IworkApp::Pages, &limits, None).await.unwrap();
            assert_eq!(scan.thread == std::thread::current().id(), stays);
            assert!(scan.found.is_ok());
        }
    })
    .unwrap();
}

#[tokio::test]
async fn reading_files_that_are_no_children_gives_the_runtime_turns() {
    let content = package(&[
        (
            "Index/Document.iwa",
            &document(&[(3005, data_ref(11, 1)), (3005, data_ref(11, 2))]),
        ),
        ("Index/Metadata.iwa", &metadata(&["one.txt", "two.txt"])),
        ("Data/one.txt", b""),
        ("Data/two.txt", b""),
    ]);
    assert_eq!(turns_given(&content, &ExtractionConfig::default()).await, 2);
}

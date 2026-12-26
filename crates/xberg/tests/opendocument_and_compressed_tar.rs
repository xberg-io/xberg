//! OpenDocument drawings, templates and flat files, and compressed TAR archives, read by file name.

#![cfg(all(
    feature = "office",
    feature = "archives",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

use std::io::Write;

use xberg::{ExtractInput, ExtractionConfig, extract};

/// A USTAR archive holding `note.txt`, compressed with `bzip2`, `xz` and `zstd`.
const TAR_BZ2: &[u8] = &[
    66, 90, 104, 57, 49, 65, 89, 38, 83, 89, 6, 49, 168, 194, 0, 0, 119, 95, 128, 203, 144, 64, 1, 79, 128, 8, 0, 0,
    64, 118, 3, 222, 64, 8, 8, 32, 0, 116, 26, 77, 35, 65, 181, 12, 128, 99, 73, 160, 197, 38, 143, 81, 234, 52, 0, 0,
    62, 237, 196, 8, 32, 83, 18, 8, 34, 110, 164, 193, 60, 103, 32, 16, 138, 86, 66, 141, 83, 237, 107, 94, 136, 102,
    2, 28, 153, 3, 217, 35, 191, 13, 115, 172, 97, 4, 180, 58, 182, 112, 186, 248, 47, 178, 92, 148, 97, 84, 63, 172,
    26, 247, 178, 118, 215, 24, 145, 16, 31, 139, 185, 34, 156, 40, 72, 3, 24, 212, 97, 0,
];
const TAR_XZ: &[u8] = &[
    253, 55, 122, 88, 90, 0, 0, 4, 230, 214, 180, 70, 2, 0, 33, 1, 22, 0, 0, 0, 116, 47, 229, 163, 224, 39, 255, 0,
    117, 93, 0, 55, 27, 202, 238, 227, 72, 177, 176, 151, 116, 113, 147, 161, 244, 179, 172, 107, 247, 49, 95, 124,
    100, 77, 148, 62, 214, 52, 219, 48, 109, 75, 57, 168, 12, 124, 55, 205, 179, 168, 1, 158, 169, 75, 59, 185, 250,
    137, 35, 6, 94, 103, 224, 243, 92, 208, 23, 112, 186, 54, 16, 120, 62, 60, 131, 128, 95, 169, 201, 142, 234, 87,
    170, 209, 175, 45, 46, 142, 196, 239, 30, 109, 180, 5, 192, 45, 135, 225, 243, 243, 136, 192, 42, 55, 209, 147, 65,
    158, 115, 10, 230, 248, 242, 254, 153, 120, 29, 164, 76, 96, 101, 21, 173, 212, 229, 41, 32, 0, 0, 0, 0, 0, 145,
    28, 152, 213, 217, 224, 159, 128, 0, 1, 145, 1, 128, 80, 0, 0, 0, 160, 234, 169, 177, 196, 103, 251, 2, 0, 0, 0, 0,
    4, 89, 90,
];
const TAR_ZST: &[u8] = &[
    40, 181, 47, 253, 4, 104, 157, 2, 0, 50, 4, 14, 18, 160, 237, 128, 73, 101, 185, 59, 246, 227, 254, 154, 129, 10,
    70, 69, 12, 78, 1, 7, 161, 35, 119, 58, 70, 138, 85, 186, 211, 153, 248, 61, 118, 77, 49, 115, 213, 187, 211, 15,
    254, 154, 215, 177, 229, 43, 84, 245, 187, 68, 223, 177, 3, 55, 91, 1, 9, 32, 80, 183, 14, 129, 23, 222, 205, 161,
    206, 247, 188, 181, 96, 75, 65, 97, 80, 0, 195, 73, 201, 1, 196, 131, 148, 107,
];

const NAMESPACES: &str = concat!(
    r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" "#,
    r#"xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" "#,
    r#"xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" "#,
    r#"xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0""#,
);

fn package(mimetype: &str, body: &str) -> Vec<u8> {
    let content = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><office:document-content {NAMESPACES}><office:body>{body}</office:body></office:document-content>"#
    );
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, data) in [("mimetype", mimetype), ("content.xml", content.as_str())] {
        writer.start_file(name, options).expect("start member");
        writer.write_all(data.as_bytes()).expect("write member");
    }
    writer.finish().expect("finish archive").into_inner()
}

fn flat(mimetype: &str, body: &str) -> Vec<u8> {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><office:document {NAMESPACES} office:mimetype="{mimetype}"><office:body>{body}</office:body></office:document>"#
    )
    .into_bytes()
}

#[tokio::test]
async fn should_extract_each_format_detected_from_its_file_name() {
    let text = "<office:text><text:p>Template paragraph.</text:p></office:text>";
    let flat_text = "<office:text><text:p>Flat paragraph.</text:p></office:text>";
    let sheet = "<office:spreadsheet><table:table table:name=\"Stock\"><table:table-row>\
                 <table:table-cell><text:p>Bolt</text:p></table:table-cell></table:table-row></table:table>\
                 </office:spreadsheet>";
    let drawing = "<office:drawing><draw:page><draw:frame><draw:text-box><text:p>Shape label.</text:p>\
                   </draw:text-box></draw:frame></draw:page></office:drawing>";
    let samples: [(&str, Vec<u8>, &str); 7] = [
        (
            "sample.odg",
            package("application/vnd.oasis.opendocument.graphics", drawing),
            "Shape label.",
        ),
        (
            "sample.ott",
            package("application/vnd.oasis.opendocument.text-template", text),
            "Template paragraph.",
        ),
        (
            "sample.fodt",
            flat("application/vnd.oasis.opendocument.text", flat_text),
            "Flat paragraph.",
        ),
        (
            "sample.fods",
            flat("application/vnd.oasis.opendocument.spreadsheet", sheet),
            "Bolt",
        ),
        ("sample.tar.bz2", TAR_BZ2.to_vec(), "Compressed tar member text."),
        ("sample.tar.xz", TAR_XZ.to_vec(), "Compressed tar member text."),
        ("sample.tar.zst", TAR_ZST.to_vec(), "Compressed tar member text."),
    ];
    let directory = tempfile::tempdir().expect("temporary directory");
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };

    for (name, bytes, expected) in samples {
        let path = directory.path().join(name);
        std::fs::write(&path, bytes).expect("write sample");

        let output = extract(ExtractInput::from_uri(path.to_string_lossy().into_owned()), &config)
            .await
            .unwrap_or_else(|error| panic!("{name}: {error}"));

        assert!(output.errors.is_empty(), "{name}: {:?}", output.errors);
        let content = &output.results[0].content;
        assert!(content.contains(expected), "{name}: {content:?}");
    }
}

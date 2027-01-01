//! Public bytes and file dispatch for the creator-submitted Works 2000 fixture.

#![cfg(all(feature = "office", feature = "tokio-runtime", not(target_arch = "wasm32")))]

use sha2::{Digest, Sha256};
use xberg::core::config::MimeDetectionPolicy;
use xberg::{ExtractInput, ExtractionConfig, OutputFormat};

const FIXTURE: &[u8] = include_bytes!("fixtures/works2000/testWORKS2000.wps");
const WORKS_MIME: &str = "application/vnd.ms-works";

#[tokio::test]
async fn works_reads_the_apache_fixture_like_libwps_from_bytes_and_path() {
    assert_eq!(
        hex::encode(Sha256::digest(FIXTURE)),
        "d38c05306c6e1765d354a5ab005ffb11066af67abb6b80f72dca946cf2c309ae"
    );
    let temp = tempfile::tempdir().expect("create a directory for Works path extraction");
    let path = temp.path().join("publication.bin");
    std::fs::write(&path, FIXTURE).expect("write the original fixture bytes");

    let config = ExtractionConfig {
        mime_detection_policy: MimeDetectionPolicy::ContentOnly,
        output_format: OutputFormat::Plain,
        use_cache: false,
        ..Default::default()
    };
    for input in [
        ExtractInput::from_bytes(FIXTURE.to_vec(), "application/octet-stream", None),
        ExtractInput::from_uri(path.to_string_lossy()),
    ] {
        let response = xberg::extract(input, &config)
            .await
            .expect("Works extraction succeeded");
        assert!(response.errors.is_empty(), "Works extraction returned an item error");
        let [document] = <[_; 1]>::try_from(response.results).expect("one Works document");
        assert_eq!(document.mime_type, WORKS_MIME);
        assert!(document.tables.is_empty() && document.images.is_empty());

        let lines = document
            .content
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].split_whitespace().count(), 12);
        assert_eq!(
            hex::encode(Sha256::digest(lines[0].as_bytes())),
            "039b1c08373925b4d6dd8f34cd8695b72f92ac2faf33a9460cb42612cc2af1a7"
        );
    }
}

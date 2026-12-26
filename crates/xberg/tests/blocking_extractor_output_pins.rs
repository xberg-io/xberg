//! Output pins for the extractors that run on the blocking pool above a size threshold (#3862).
//!
//! Each fixture is extracted twice, once on the shared runtime (large inputs leave the async worker)
//! and once on a foreign runtime (always inline); both must reproduce the pinned content, tables,
//! pages and metadata digests.

#![allow(clippy::print_stdout, clippy::print_stderr)] // ~keep: PIN_PRINT=1 prints digests to regenerate the table
#![cfg(all(feature = "office", feature = "email", feature = "hwp", feature = "tokio-runtime"))]

use xberg::core::config::ExtractionConfig;
use xberg::core::runtime::block_on_shared_runtime;

mod helpers;
use helpers::extract_bytes_document;

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[derive(Debug, PartialEq, Eq)]
struct Pin {
    content_len: usize,
    content: u64,
    tables: usize,
    tables_digest: u64,
    pages: usize,
    pages_digest: u64,
    metadata: u64,
}

fn pin_of(doc: &xberg::ExtractedDocument) -> Pin {
    let json = |value: &dyn erased_json::Json| fnv1a(value.to_json().as_bytes());
    // `Arc<T>` is `Serialize` only with serde's `rc` feature, which not every build enables. ~keep
    let tables: Vec<_> = doc.tables.iter().map(std::sync::Arc::as_ref).collect();
    Pin {
        content_len: doc.content.len(),
        content: fnv1a(doc.content.as_bytes()),
        tables: doc.tables.len(),
        tables_digest: json(&tables),
        pages: doc.pages.as_ref().map_or(0, Vec::len),
        pages_digest: json(&doc.pages),
        metadata: json(&doc.metadata),
    }
}

mod erased_json {
    pub trait Json {
        fn to_json(&self) -> String;
    }
    impl<T: serde::Serialize> Json for T {
        fn to_json(&self) -> String {
            serde_json::to_string(self).expect("serialize")
        }
    }
}

fn config() -> ExtractionConfig {
    let mut config = ExtractionConfig {
        output_format: xberg::core::config::OutputFormat::Plain,
        ..Default::default()
    };
    config.pages.get_or_insert_with(Default::default).extract_pages = true;
    // The pins compare runtimes, not OCR: an attached image is OCR'd only in builds with OCR and a
    // Tesseract install, which made the MSG pins depend on the build and the host. ~keep
    config.ocr_mode = xberg::OcrMode::Disabled;
    config
}

fn fixture(relative: &str) -> Option<Vec<u8>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../test_documents")
        .join(relative);
    std::fs::read(path).ok()
}

fn on_shared_runtime(bytes: Vec<u8>, mime: &str) -> Pin {
    let mime = mime.to_owned();
    let doc = block_on_shared_runtime(
        async move { extract_bytes_document(&bytes, &mime, &config()).await },
        None,
    )
    .expect("runtime")
    .expect("extract");
    pin_of(&doc)
}

fn on_foreign_runtime(bytes: Vec<u8>, mime: &str) -> Pin {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let doc = runtime
        .block_on(extract_bytes_document(&bytes, mime, &config()))
        .expect("extract");
    pin_of(&doc)
}

fn check(label: &str, bytes: Vec<u8>, mime: &str, expected: Pin) {
    let shared = on_shared_runtime(bytes.clone(), mime);
    let foreign = on_foreign_runtime(bytes, mime);
    if std::env::var_os("PIN_PRINT").is_some() {
        println!("PIN {label} => {shared:?}");
    }
    assert_eq!(shared, foreign, "shared and foreign runtimes diverge for {label}");
    assert_eq!(shared, expected, "pinned output changed for {label}");
}

macro_rules! pins {
    ($( $name:ident: $path:literal, $mime:literal => $expected:expr; )*) => {
        $(
            #[test]
            fn $name() {
                let Some(bytes) = fixture($path) else {
                    panic!("fixture {} missing; the pin would pass vacuously", $path);
                };
                check($path, bytes, $mime, $expected);
            }
        )*
    };
}

const P: fn(usize, u64, usize, u64, usize, u64, u64) -> Pin =
    |content_len, content, tables, tables_digest, pages, pages_digest, metadata| Pin {
        content_len,
        content,
        tables,
        tables_digest,
        pages,
        pages_digest,
        metadata,
    };

pins! {
    markdown_hip_13044_b: "markdown/hip_13044_b.md", "text/markdown" => P(13059, 4075147024764618892, 2, 1170377394819487150, 0, 6601085983368743140, 10996918966896076055);
    markdown_writer_pandoc: "markdown/writer.pandoc.md", "text/markdown" => P(8711, 9947696803215921873, 0, 675868731199239589, 0, 6601085983368743140, 13761436827734436135);
    markdown_comprehensive: "markdown/comprehensive.md", "text/markdown" => P(5427, 17007762050456112348, 0, 675868731199239589, 0, 6601085983368743140, 14503895533411746968);
    rtf_word_sample: "rtf/word_sample.rtf", "application/rtf" => P(773, 7578633807012823784, 1, 1212579382632544990, 0, 6601085983368743140, 7470862116963434926);
    rtf_table_simple: "rtf/table_simple.rtf", "application/rtf" => P(15, 16186967241885867461, 1, 9855514866443201301, 0, 6601085983368743140, 9349673896929305100);
    epub_winter_sports: "epub/winter_sports.epub", "application/epub+zip" => P(341458, 3805310615132147183, 22, 11152569860668608807, 0, 6601085983368743140, 2338848590398041975);
    epub_wasteland: "epub/wasteland.epub", "application/epub+zip" => P(10332, 14914325727631891251, 0, 675868731199239589, 0, 6601085983368743140, 4565553931922135385);
    html_international_emergency_medicine: "html/international_emergency_medicine.html", "text/html" => P(40120, 7926603854127695057, 1, 6636606205259894102, 0, 6601085983368743140, 11718555341028845729);
    html_hip_13044_b: "html/hip_13044_b.html", "text/html" => P(8366, 14858621705395396867, 2, 13842995539772128688, 0, 6601085983368743140, 11246372334677701773);
    html_sinthgunt: "html/sinthgunt.html", "text/html" => P(6381, 14231958586564337160, 0, 675868731199239589, 0, 6601085983368743140, 17189259119941733300);
    odt_table: "odt/table.odt", "application/vnd.oasis.opendocument.text" => P(48, 17106203080616648209, 1, 2376117441552651379, 0, 6601085983368743140, 808703580283278988);
    odt_image_with_caption: "odt/imageWithCaption.odt", "application/vnd.oasis.opendocument.text" => P(53, 830186172853869509, 0, 675868731199239589, 0, 6601085983368743140, 2162576236357520966);
    hwp_styled_document: "hwp/styled_document.hwp", "application/x-hwp" => P(505, 14343262517920193392, 0, 675868731199239589, 0, 6601085983368743140, 9933389383569354936);
    msg_with_attachments_alt: "email/msg_with_attachments_alt.msg", "application/vnd.ms-outlook" => P(142, 11921084507648010264, 0, 675868731199239589, 0, 6601085983368743140, 4530412652119358236);
    msg_test_email: "email/test_email.msg", "application/vnd.ms-outlook" => P(8961, 16293478517559153335, 0, 675868731199239589, 0, 6601085983368743140, 1006445809371695599);
    eml_multipart: "email/multipart_email.eml", "message/rfc822" => P(223, 7994154008643561251, 0, 675868731199239589, 0, 6601085983368743140, 6218095294580020270);
    eml_html_only: "email/html_only.eml", "message/rfc822" => P(395, 15826029014431613621, 0, 675868731199239589, 0, 6601085983368743140, 4723967416493056353);
    pst_empty: "email/empty.pst", "application/vnd.ms-outlook-pst" => P(0, 14695981039346656037, 0, 675868731199239589, 0, 6601085983368743140, 3519356179848524066);
}

/// 54 KB fixture repeated to cross the offload threshold.
#[test]
fn markdown_hip_13044_b_repeated_above_the_offload_threshold() {
    let bytes = fixture("markdown/hip_13044_b.md").expect("fixture markdown/hip_13044_b.md missing");
    let repeated = bytes.repeat(2);
    assert!(repeated.len() >= 64 * 1024);
    check(
        "markdown/hip_13044_b.md x2",
        repeated,
        "text/markdown",
        P(
            26120,
            14230514214644461987,
            4,
            11321507976085792383,
            0,
            6601085983368743140,
            10996918966896076055,
        ),
    );
}

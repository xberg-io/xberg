#![cfg(all(
    feature = "notebook",
    feature = "ocr",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

mod helpers;

use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};
use xberg::core::config::{ExtractionConfig, ImageExtractionConfig, OcrConfig, OcrMode, OutputFormat};
use xberg::types::{
    ExtractedDocument, ExtractedImage, ExtractionMethod, FormatMetadata, ImagePreprocessingConfig, OcrBoundingGeometry,
    OcrElementConfig, OcrElementLevel,
};

const NOTEBOOK: &str = "jupyter/math/chapter02_definitions_586622.ipynb";
const NOTEBOOK_MIME: &str = "application/x-ipynb+json";
const NOTEBOOK_SHA: &str = "f78f9798e72f262b5c917e90ca21a3fc565f295e29ad7230ff4524c6f8a6501b";
const ENGLISH_SHA: &str = "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2";

struct Plot {
    cell: usize,
    output: usize,
    sha: &'static str,
    width: u32,
    regions: [[u32; 4]; 4],
}

const HEIGHT: u32 = 418;
const SHARED_REGIONS: [[u32; 4]; 4] = [
    [270, 390, 304, 415],
    [394, 390, 430, 415],
    [5, 128, 34, 150],
    [5, 6, 34, 28],
];

// The issue does not identify which plot lost its labels. These three pinned
// plots each visibly contain all four ticks. Cell 24's surface plot does not.
const PLOTS: [Plot; 3] = [
    Plot {
        cell: 17,
        output: 0,
        sha: "85ee3e0423d5465df2bb795726c63f6ab4094ff4bb1622a95315e489ea9fe852",
        width: 432,
        regions: SHARED_REGIONS,
    },
    Plot {
        cell: 20,
        output: 1,
        sha: "4830f77c7db1ae2369b56a806bb607be5e96f4f755327b3b9acb6e6760c50af7",
        width: 432,
        regions: SHARED_REGIONS,
    },
    Plot {
        cell: 28,
        output: 0,
        sha: "5da8e888ccd88bea77dde65e7e9180209c9aef95f9bc71742c30c5bccd6ff808",
        width: 443,
        regions: [
            [313, 390, 346, 415],
            [405, 390, 442, 415],
            [15, 96, 46, 120],
            [15, 6, 46, 28],
        ],
    },
];

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn processed_size(doc: &ExtractedDocument) -> Option<(u64, u64)> {
    let size = |key| doc.metadata.additional.get(key)?.as_u64();
    Some((size("ocr_processed_image_width")?, size("ocr_processed_image_height")?))
}

impl Plot {
    fn source_png(&self, notebook: &serde_json::Value) -> Vec<u8> {
        let encoded = notebook["cells"][self.cell]["outputs"][self.output]["data"]["image/png"]
            .as_str()
            .expect("the pinned cell and output contain a PNG");
        let png = STANDARD
            .decode(encoded.replace(['\n', '\r'], ""))
            .expect("the pinned PNG is base64");
        assert_eq!(sha256(&png), self.sha, "the selected PNG bytes match the source plot");
        assert_eq!(png[16..20], self.width.to_be_bytes());
        assert_eq!(png[20..24], HEIGHT.to_be_bytes());
        png
    }

    fn attachment<'a>(&self, doc: &'a ExtractedDocument) -> &'a ExtractedImage {
        let page = u32::try_from(self.cell + 1).expect("pinned cell fits a page number");
        let mut matches = doc.images.iter().filter(|image| {
            image.page_number == Some(page) && image.format == "png" && sha256(&image.data) == self.sha
        });
        let image = matches.next().expect("the notebook must retain this exact page image");
        assert!(matches.next().is_none(), "each selected page image must have one owner");
        let description = format!("Notebook cell {} output", self.cell);
        assert!(image.description.as_deref() == Some(description.as_str()));
        image
    }

    fn checked_regions(&self, route: &str, doc: &ExtractedDocument) -> Result<(usize, [[usize; 4]; 4]), &'static str> {
        if processed_size(doc) != Some((u64::from(self.width), u64::from(HEIGHT)))
            || doc
                .metadata
                .additional
                .get("auto_rotated")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
            || doc
                .metadata
                .additional
                .get("orientation_degrees")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0)
                != 0
        {
            return Err("unproven_source_frame");
        }
        if let Some(resize) = doc.metadata.image_preprocessing.as_ref() {
            let source = (self.width as usize, HEIGHT as usize);
            let original = resize.original_dimensions;
            if (original.width, original.height) != source
                || resize
                    .new_dimensions
                    .is_some_and(|size| (size.width, size.height) != source)
            {
                return Err("preprocessing_dimensions_differ");
            }
        }
        match (route, doc.metadata.format.as_ref()) {
            ("embedded", Some(FormatMetadata::Ocr(metadata))) if metadata.language == "eng" => {}
            ("standalone", Some(FormatMetadata::Image(metadata)))
                if (metadata.width, metadata.height) == (self.width, HEIGHT)
                    && doc.extraction_method == Some(ExtractionMethod::Ocr) => {}
            _ => return Err("unexpected_route_metadata"),
        }

        let mut checked = 0;
        // Exact decimal, integer only, fused digits, and other local words.
        let mut counts = [[0; 4]; 4];
        for word in doc
            .ocr_elements
            .iter()
            .filter(|word| word.level == OcrElementLevel::Word)
        {
            let OcrBoundingGeometry::Rectangle {
                left,
                top,
                width,
                height,
            } = word.geometry
            else {
                return Err("non_rectangular_word");
            };
            let right = left.checked_add(width).ok_or("word_rectangle_overflow")?;
            let bottom = top.checked_add(height).ok_or("word_rectangle_overflow")?;
            if word.page_number != 1 || width == 0 || height == 0 || right > self.width || bottom > HEIGHT {
                return Err("word_rectangle_outside_source");
            }
            if !matches!(
                word.backend_metadata.get("backend").and_then(serde_json::Value::as_str),
                Some("tesseract" | "tesseract-iterator")
            ) {
                return Err("unexpected_word_backend");
            }
            checked += 1;
            let (x, y) = (left + width / 2, top + height / 2);
            for (index, [x0, y0, x1, y1]) in self.regions.into_iter().enumerate() {
                if (x0..x1).contains(&x) && (y0..y1).contains(&y) {
                    let category = match (index % 2, word.text.trim()) {
                        (0, "2.0") | (1, "3.0") => 0,
                        (0, "2") | (1, "3") => 1,
                        (0, "20") | (1, "30") => 2,
                        _ => 3,
                    };
                    counts[index][category] += 1;
                }
            }
        }
        if checked == 0 {
            return Err("no_positioned_tesseract_words");
        }
        Ok((checked, counts))
    }
}

fn controlled_config(tessdata: PathBuf) -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Plain,
        ocr_embedded_images: Some(true),
        ocr: Some(OcrConfig {
            backend: "tesseract".into(),
            language: vec!["eng".into()],
            tessdata_path: Some(tessdata),
            backend_options: Some(serde_json::json!({"use_cache": false})),
            auto_rotate: Some(false),
            preprocessing: Some(ImagePreprocessingConfig {
                target_dpi: 300,
                binarization_method: "otsu".into(),
                deskew: false,
                skip_upscale: true,
                ..Default::default()
            }),
            element_config: Some(OcrElementConfig {
                include_elements: true,
                min_level: OcrElementLevel::Word,
                ..Default::default()
            }),
            ..Default::default()
        }),
        images: Some(ImageExtractionConfig {
            extract_images: true,
            run_ocr_on_images: true,
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
#[ignore = "requires the pinned public notebook and pinned native English tessdata"]
fn notebook_images_should_preserve_all_four_chapter02_plot_ticks() {
    let path = std::env::var_os("XBERG_PROOF_CHAPTER02_NOTEBOOK")
        .map_or_else(|| helpers::get_test_file_path(NOTEBOOK), PathBuf::from);
    let bytes = std::fs::read(path).expect("the pinned public notebook must be present");
    assert_eq!(sha256(&bytes), NOTEBOOK_SHA);
    let source = serde_json::from_slice(&bytes).expect("the pinned notebook is JSON");
    let tessdata =
        PathBuf::from(std::env::var_os("XBERG_PROOF_TESSDATA").expect("supply the pinned tessdata directory"));
    let english = std::fs::read(tessdata.join("eng.traineddata")).expect("the pinned English model must be present");
    assert_eq!(sha256(&english), ENGLISH_SHA);

    let config = controlled_config(tessdata);
    let mut explicit_auto = config.clone();
    explicit_auto
        .ocr
        .as_mut()
        .expect("pinned Tesseract config")
        .tesseract_config
        .get_or_insert_default()
        .psm = Some(3);
    let disabled = ExtractionConfig {
        ocr_mode: OcrMode::Disabled,
        ..config.clone()
    };
    let direct = ExtractionConfig {
        ocr_embedded_images: Some(false),
        images: None,
        ..config.clone()
    };
    let control = helpers::extract_bytes_document_blocking(&bytes, NOTEBOOK_MIME, &disabled)
        .unwrap_or_else(|_| panic!("the OCR-disabled notebook must extract"));
    let enabled = helpers::extract_bytes_document_blocking(&bytes, NOTEBOOK_MIME, &config)
        .unwrap_or_else(|_| panic!("the OCR-enabled notebook must extract"));

    let explicitly_segmented = helpers::extract_bytes_document_blocking(&bytes, NOTEBOOK_MIME, &explicit_auto)
        .unwrap_or_else(|_| panic!("the explicit PSM control must extract"));
    let embedded_psm = |doc: &ExtractedDocument| match doc.metadata.format.as_ref() {
        Some(FormatMetadata::Ocr(metadata)) => metadata.psm,
        _ => panic!("the notebook attachment must expose its Tesseract segmentation mode"),
    };
    let expected_ticks = [[1, 0, 0, 0]; 4];
    let mut default_reads = Vec::new();
    for (plot, expected_auto_tick) in PLOTS.iter().zip([[1, 0, 0, 0], [0, 0, 0, 0], [0, 0, 1, 0]]) {
        let png = plot.source_png(&source);
        assert!(plot.attachment(&control).ocr_result.is_none());
        let attached = plot.attachment(&enabled).ocr_result.as_deref().expect("embedded OCR");
        let explicit = plot
            .attachment(&explicitly_segmented)
            .ocr_result
            .as_deref()
            .expect("explicit embedded OCR");
        let standalone = helpers::extract_bytes_document_blocking(&png, "image/png", &direct)
            .unwrap_or_else(|_| panic!("the standalone plot must extract"));

        assert_eq!(embedded_psm(explicit), 3);
        let (_, auto_ticks) = plot
            .checked_regions("embedded", explicit)
            .expect("explicit OCR coordinates");
        let mut expected_auto_ticks = expected_ticks;
        expected_auto_ticks[1] = expected_auto_tick;
        assert_eq!(
            auto_ticks, expected_auto_ticks,
            "explicit PSM3 control on cell {}",
            plot.cell
        );

        let (_, standalone_ticks) = plot
            .checked_regions("standalone", &standalone)
            .expect("standalone OCR coordinates");
        assert_eq!(
            standalone_ticks, expected_ticks,
            "standalone control on cell {}",
            plot.cell
        );

        let (words, ticks) = plot
            .checked_regions("embedded", attached)
            .expect("embedded OCR coordinates");
        default_reads.push((embedded_psm(attached), ticks));
        if plot.cell == 17 {
            assert_eq!(words, 14);
            assert_eq!(
                sha256(attached.content.as_bytes()),
                "1f9dd8580795eb427af780644bc45fbfeeceadb911979319c0db18a1ea32216d"
            );
        }
    }
    assert_eq!(
        default_reads,
        [(11, expected_ticks); PLOTS.len()],
        "every notebook plot must recover its four exact ticks in source coordinates"
    );
}

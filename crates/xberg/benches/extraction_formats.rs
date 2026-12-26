//! Extraction of one office, XML, JSON and archive document, all generated in memory.

use std::hint::black_box;
use std::io::{Cursor, Write};

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use xberg::{ExtractInput, ExtractionConfig, ExtractionResult, OcrMode, engine::Engine};
use zip::write::SimpleFileOptions;

const RECORDS: usize = 200;
const MARKER: &str = "benchmarkmarker";
const DOCX_MIME: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

/// Members are stored, so the repeated text cannot trip the compression-ratio limit.
fn package(members: &[(&str, String)]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, content) in members {
        writer.start_file(*name, options).expect("zip member");
        writer.write_all(content.as_bytes()).expect("zip member content");
    }
    writer.finish().expect("zip archive").into_inner()
}

fn docx() -> Vec<u8> {
    let body: String = (0..RECORDS)
        .map(|index| format!("<w:p><w:r><w:t>{MARKER} paragraph {index}</w:t></w:r></w:p>"))
        .collect();
    package(&[
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#
                .to_string(),
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#
                .to_string(),
        ),
        (
            "word/document.xml",
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}</w:body></w:document>"#
            ),
        ),
    ])
}

fn xml() -> Vec<u8> {
    let records: String = (0..RECORDS)
        .map(|index| format!("<record id=\"{index}\"><name>{MARKER} {index}</name></record>"))
        .collect();
    format!("<?xml version=\"1.0\"?><records>{records}</records>").into_bytes()
}

fn json() -> Vec<u8> {
    let records: Vec<String> = (0..RECORDS)
        .map(|index| format!(r#"{{"id":{index},"name":"{MARKER} {index}"}}"#))
        .collect();
    format!("[{}]", records.join(",")).into_bytes()
}

fn archive() -> Vec<u8> {
    let text: String = (0..RECORDS).map(|index| format!("{MARKER} line {index}\n")).collect();
    package(&[("first.txt", text.clone()), ("second.txt", text)])
}

fn bench_extraction_formats(criterion: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("benchmark runtime");
    let engine = Engine::new_default();
    let config = ExtractionConfig {
        use_cache: false,
        enable_quality_processing: false,
        ocr_mode: OcrMode::Disabled,
        extraction_timeout_secs: 0,
        ..Default::default()
    };
    let extract = |input: ExtractInput| -> ExtractionResult {
        runtime
            .block_on(engine.extract(input, &config, &Default::default()))
            .expect("benchmark extraction")
    };
    let mut group = criterion.benchmark_group("extraction_formats");

    for (name, mime_type, bytes) in [
        ("docx", DOCX_MIME, docx()),
        ("xml", "application/xml", xml()),
        ("json", "application/json", json()),
        ("zip", "application/zip", archive()),
    ] {
        let size = bytes.len() as u64;
        let input = ExtractInput::from_bytes(bytes, mime_type, None);
        let probe = extract(input.clone());
        assert!(probe.results[0].content.contains(MARKER), "{name} extracted no text");

        group.throughput(Throughput::Bytes(size));
        group.bench_function(BenchmarkId::from_parameter(name), |bencher| {
            bencher.iter(|| black_box(extract(input.clone())));
        });
    }
    group.finish();
}

criterion_group!(benches, bench_extraction_formats);
criterion_main!(benches);

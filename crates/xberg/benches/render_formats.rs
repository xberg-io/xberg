//! Extraction of one in-memory Markdown input, rendered to each built-in output format.

use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use xberg::core::config::OutputFormat;
use xberg::{ExtractInput, ExtractionConfig, ExtractionResult, OcrMode, engine::Engine};

const SECTIONS: usize = 64;

fn markdown() -> Vec<u8> {
    (0..SECTIONS)
        .map(|index| {
            format!(
                "## Section {index}\n\nA paragraph with *emphasis*, `code` and a [link](https://example.com).\n\n\
                 - first item\n- second item\n\n| key | value |\n|-----|-------|\n| row | {index} |\n\n"
            )
        })
        .collect::<String>()
        .into_bytes()
}

fn config(output_format: OutputFormat) -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        enable_quality_processing: false,
        ocr_mode: OcrMode::Disabled,
        extraction_timeout_secs: 0,
        output_format,
        ..Default::default()
    }
}

fn bench_render_formats(criterion: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("benchmark runtime");
    let engine = Engine::new_default();
    let input = ExtractInput::from_bytes(markdown(), "text/markdown", Some("bench.md".to_string()));
    let extract = |config: &ExtractionConfig| -> ExtractionResult {
        runtime
            .block_on(engine.extract(input.clone(), config, &Default::default()))
            .expect("markdown extraction")
    };
    let mut group = criterion.benchmark_group("render_formats");

    for format in [
        OutputFormat::Plain,
        OutputFormat::Markdown,
        OutputFormat::Djot,
        OutputFormat::Html,
        OutputFormat::Json,
        OutputFormat::DocTags,
    ] {
        let name = format.to_string();
        let config = config(format);
        let probe = extract(&config);
        assert_eq!(probe.results[0].metadata.output_format.as_deref(), Some(name.as_str()));
        assert!(
            probe.results[0].content.contains("Section"),
            "{name} dropped the headings"
        );

        group.bench_function(BenchmarkId::from_parameter(&name), |bencher| {
            bencher.iter(|| black_box(extract(&config)));
        });
    }
    group.finish();
}

criterion_group!(benches, bench_render_formats);
criterion_main!(benches);

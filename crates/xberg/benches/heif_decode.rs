//! Decode time of HEIC, HEIF and AVIF files to RGBA with heifer, on all threads and on one.
//! Runs on the HEIF fixtures, plus every `.heic`/`.heif`/`.avif` file of `XBERG_HEIF_BENCH_DIR`
//! when it is set. ~keep

use std::hint::black_box;
use std::path::PathBuf;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};

/// `(benchmark id, path)`: fixtures and `XBERG_HEIF_BENCH_DIR` files get distinct prefixes, so a
/// file name present in both cannot register the same Criterion id twice.
fn files() -> Vec<(String, PathBuf)> {
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/images");
    let mut paths: Vec<_> = ["test.heic", "test.heif", "alpha.heif", "test.avif"]
        .iter()
        .map(|name| (format!("fixtures/{name}"), fixtures.join(name)))
        .filter(|(_, path)| path.exists())
        .collect();
    if let Some(dir) = std::env::var_os("XBERG_HEIF_BENCH_DIR") {
        let mut extra: Vec<_> = std::fs::read_dir(dir)
            .expect("read XBERG_HEIF_BENCH_DIR")
            .map(|entry| entry.expect("directory entry").path())
            .filter(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "heic" | "heif" | "avif"))
            })
            .collect();
        extra.sort();
        paths.extend(extra.into_iter().map(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            (format!("extra/{name}"), path)
        }));
    }
    paths
}

fn bench_heif_decode(criterion: &mut Criterion) {
    let all_threads = heifer::Options::new();
    let one_thread = heifer::Options::new().with_max_threads(1);
    let mut group = criterion.benchmark_group("heif_decode");
    group.sample_size(10);

    for (name, path) in files() {
        let bytes = std::fs::read(&path).expect("read the file");
        let decode_srgb = |input: &[u8], opts: &heifer::Options| match heifer::decode_srgb_rgba8(black_box(input), opts)
        {
            Ok(img) => img.width,
            Err(heifer::Error::Unsupported(msg)) if msg.contains("HDR") => {
                heifer::decode_hdr_with_options(black_box(input), opts, 4.0)
                    .expect("heifer decodes HDR file")
                    .width
            }
            Err(err) => panic!("heifer decodes the file: {err}"),
        };
        group.bench_with_input(BenchmarkId::new("heifer", &name), &bytes, |bencher, input| {
            bencher.iter(|| decode_srgb(input, &all_threads));
        });
        group.bench_with_input(BenchmarkId::new("heifer_1_thread", &name), &bytes, |bencher, input| {
            bencher.iter(|| decode_srgb(input, &one_thread));
        });
    }

    group.finish();
}

criterion_group!(benches, bench_heif_decode);
criterion_main!(benches);

use xberg_native_pdf::layout::TextSpan;

const TARGETS: [&str; 9] = ["313", "323", "343", "463", "573", "583", "823", "853", "863"];
const MAX_ORDINALS: usize = 100_000;
const MAX_EXAMPLES: usize = 64;
const MAX_SPLIT_SPANS: usize = 4;

pub(super) fn trace_spans(stage: &str, page_index: usize, spans: &[TextSpan]) {
    if !enabled() {
        return;
    }

    let mut counts = [0usize; TARGETS.len()];
    let mut digest = blake3::Hasher::new();
    let mut fused_digest = blake3::Hasher::new();
    let mut fused = Vec::new();
    let mut fused_count = 0usize;
    let fused_scan = spans.len().min(MAX_ORDINALS);
    for (ordinal, span) in spans.iter().take(fused_scan).enumerate() {
        digest.update(&(span.text.len() as u64).to_le_bytes());
        digest.update(span.text.as_bytes());
        for token in word_tokens(&span.text) {
            if let Some(target) = target_index(&token) {
                counts[target] += 1;
            }
            record_fused(&token, ordinal, &mut fused_count, &mut fused, &mut fused_digest);
        }
    }

    let (split_count, split_digest, split_examples, scanned_ordinals, split_windows) = split_candidates(spans);
    eprintln!(
        "XBERG6187_TRACE page={} stage={stage} spans={} span_scan_ordinals={fused_scan} span_scan_truncated={} span_blake3={} target_counts={counts:?} fused_count={fused_count} fused_blake3={} fused_ids={} fused_scan_ordinals={fused_scan} fused_scan_truncated={} split_count={split_count} split_blake3={split_digest} split_ids={} split_scan_ordinals={scanned_ordinals} split_scan_windows={split_windows} split_scan_truncated={}",
        page_index + 1,
        spans.len(),
        spans.len() > MAX_ORDINALS,
        digest.finalize().to_hex(),
        fused_digest.finalize().to_hex(),
        fused.join(","),
        spans.len() > MAX_ORDINALS,
        split_examples.join(","),
        spans.len() > scanned_ordinals,
    );
}

pub(super) fn trace_interpreter_comparison(
    doc: &xberg_native_pdf::PdfDocument,
    page_index: usize,
    excluded_layers: &xberg_native_pdf::optional_content::ExcludedLayers,
) {
    if !enabled() {
        return;
    }
    match doc.raw_page_spans_with_layers(page_index, excluded_layers.clone(), Default::default()) {
        Ok(raw) => trace_spans("interpreter_comparison", page_index, raw.spans()),
        Err(_) => trace_status("interpreter_comparison", page_index, "unavailable"),
    }
}

pub(super) fn trace_text(stage: &str, page_index: usize, text: &str) {
    if !enabled() {
        return;
    }
    let counts = counts_in_text(text);
    eprintln!(
        "XBERG6187_TRACE page={} stage={stage} bytes={} blake3={} target_counts={counts:?}",
        page_index + 1,
        text.len(),
        blake3::hash(text.as_bytes()).to_hex(),
    );
}

pub(super) fn trace_status(stage: &str, page_index: usize, status: &str) {
    if enabled() {
        eprintln!("XBERG6187_TRACE page={} stage={stage} status={status}", page_index + 1);
    }
}

pub(super) fn enabled() -> bool {
    std::env::var_os("XBERG_PROOF_6187_TRACE").as_deref() == Some(std::ffi::OsStr::new("1"))
}

fn counts_in_text(text: &str) -> [usize; TARGETS.len()] {
    let mut counts = [0usize; TARGETS.len()];
    for token in word_tokens(text) {
        if let Some(target) = target_index(&token) {
            counts[target] += 1;
        }
    }
    counts
}

fn word_tokens(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut token = String::new();
    for character in text.chars() {
        if character.is_alphanumeric() || character == '_' {
            token.push(character);
        } else if !token.is_empty() {
            tokens.push(std::mem::take(&mut token));
        }
    }
    if !token.is_empty() {
        tokens.push(token);
    }
    tokens
}

fn target_index(token: &str) -> Option<usize> {
    TARGETS.iter().position(|target| *target == token)
}

fn record_fused(
    token: &str,
    ordinal: usize,
    count: &mut usize,
    examples: &mut Vec<String>,
    digest: &mut blake3::Hasher,
) {
    for (target, needle) in TARGETS.iter().enumerate() {
        if token.len() > needle.len() && token.contains(needle) {
            *count += 1;
            let id = format!("t{target}@{ordinal}");
            digest.update(id.as_bytes());
            digest.update(&[0]);
            if examples.len() < MAX_EXAMPLES {
                examples.push(id);
            }
        }
    }
}

fn split_candidates(spans: &[TextSpan]) -> (usize, String, Vec<String>, usize, usize) {
    let limit = spans.len().min(MAX_ORDINALS);
    let mut count = 0usize;
    let mut digest = blake3::Hasher::new();
    let mut examples = Vec::new();
    let mut windows = 0usize;
    for start in 0..limit {
        let mut joined = String::new();
        let last = (start + MAX_SPLIT_SPANS).min(limit);
        for end in start..last {
            windows += 1;
            let Some(digits) = digits_only(&spans[end].text) else {
                break;
            };
            joined.push_str(digits);
            if end == start || joined.is_empty() {
                continue;
            }
            if end > start
                && let Some(target) = target_index(&joined)
            {
                let id = format!("t{target}@{start}-{end}");
                digest.update(id.as_bytes());
                digest.update(&[0]);
                count += 1;
                if examples.len() < MAX_EXAMPLES {
                    examples.push(id);
                }
            }
        }
    }
    (count, digest.finalize().to_hex().to_string(), examples, limit, windows)
}

fn digits_only(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    (!trimmed.is_empty() && trimmed.bytes().all(|byte| byte.is_ascii_digit())).then_some(trimmed)
}

// Scratch-only overlay appended to the email extractor by the proof workflow.
#[doc(hidden)]
pub async fn audit_5203_stages(data: &[u8], config: &ExtractionConfig) -> [u64; 22] {
    use std::collections::HashMap;

    fn tokens(text: &str) -> HashMap<String, u64> {
        let mut counts = HashMap::new();
        for word in text.split(|c: char| !c.is_alphanumeric()).filter(|s| !s.is_empty()) {
            *counts.entry(word.to_lowercase()).or_default() += 1;
        }
        counts
    }
    fn merge(into: &mut HashMap<String, u64>, from: HashMap<String, u64>) {
        for (word, count) in from {
            *into.entry(word).or_default() += count;
        }
    }
    fn difference(a: &HashMap<String, u64>, b: &HashMap<String, u64>) -> HashMap<String, u64> {
        a.iter()
            .filter_map(|(word, n)| {
                let left = n.saturating_sub(b.get(word).copied().unwrap_or(0));
                (left > 0).then(|| (word.clone(), left))
            })
            .collect()
    }
    fn overlap(a: &HashMap<String, u64>, b: &HashMap<String, u64>) -> (u64, u64) {
        let mut words = 0;
        let mut numbers = 0;
        for (word, n) in a {
            let count = (*n).min(b.get(word).copied().unwrap_or(0));
            if word.chars().any(|c| c.is_alphabetic()) {
                words += count;
            } else if word.chars().all(|c| c.is_numeric()) {
                numbers += count;
            }
        }
        (words, numbers)
    }

    let mut m = [0; 22];
    let Ok(parsed) = parse_email(data, "application/vnd.ms-outlook", config) else {
        m[0] = 1;
        return m;
    };
    m[1] = 1;
    m[2] = parsed.result.attachments.len() as u64;
    let child_config = config.child_for_container();
    let mut direct = HashMap::new();
    for (idx, att) in parsed.result.attachments.iter().enumerate() {
        let Some(bytes) = att.data.as_ref().filter(|b| !b.is_empty()) else {
            continue;
        };
        m[3] += 1;
        let name = att.filename.clone().or_else(|| att.name.clone()).unwrap_or_else(|| format!("attachment_{idx}"));
        let Some(mime) = detect_attachment_mime(att, &name, bytes, &child_config) else {
            continue;
        };
        if !mime.starts_with("image/") {
            continue;
        }
        m[4] += 1;
        if child_config.max_embedded_file_bytes.is_some_and(|cap| bytes.len() as u64 > cap) {
            continue;
        }
        m[5] += 1;
        match crate::core::extractor::extract_bytes_with_source(bytes, &mime, &child_config).await {
            Ok((result, _)) => {
                m[6] += 1;
                if !result.content.trim().is_empty() {
                    m[7] += 1;
                }
                merge(&mut direct, tokens(&result.content));
            }
            Err(_) => m[8] += 1,
        }
    }
    let parent_child_config = config.child_for_container();
    let (children, warnings) =
        extract_inlinable_attachments(&parsed.result.attachments, &parent_child_config).await;
    m[9] = warnings.len() as u64;
    let mut child_tokens = HashMap::new();
    for child in &children {
        if child.entry.mime_type.starts_with("image/") {
            m[10] += 1;
            if !child.entry.result.content.trim().is_empty() {
                m[11] += 1;
            }
            merge(&mut child_tokens, tokens(&child.entry.result.content));
        }
    }
    (m[12], m[13]) = overlap(&direct, &child_tokens);
    let baseline = EmailExtractor::build_extracted_document(&parsed.result, "application/vnd.ms-outlook", config, &[]);
    let assembled = EmailExtractor::build_extracted_document(&parsed.result, "application/vnd.ms-outlook", config, &children);
    match (baseline, assembled) {
        (Ok(baseline), Ok(assembled)) => {
            m[14] = 1;
            let base = tokens(&crate::rendering::render_plain(&baseline));
            let parent = tokens(&crate::rendering::render_plain(&assembled));
            let added = difference(&parent, &base);
            (m[15], m[16]) = overlap(&child_tokens, &added);
            (m[17], m[18]) = overlap(&direct, &added);
        }
        _ => m[19] = 1,
    }
    m[20] = direct.values().sum();
    m[21] = child_tokens.values().sum();
    m
}

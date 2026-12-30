// Scratch-only overlay appended to the email extractor by the proof workflow.
#[doc(hidden)]
pub async fn audit_5203_images(data: &[u8], config: &ExtractionConfig) -> Option<serde_json::Value> {
    const MAX_TEXT: usize = 16 * 1024 * 1024;
    let parsed = parse_email(data, "application/vnd.ms-outlook", config).ok()?;
    let child_config = config.child_for_container();
    let mut images = Vec::new();
    let mut bytes_retained = 0usize;
    for (idx, att) in parsed.result.attachments.iter().enumerate() {
        let Some(bytes) = att.data.as_ref().filter(|b| !b.is_empty()) else {
            continue;
        };
        let name = att.filename.clone().or_else(|| att.name.clone()).unwrap_or_else(|| format!("attachment_{idx}"));
        let Some(mime) = detect_attachment_mime(att, &name, bytes, &child_config) else {
            continue;
        };
        if !mime.starts_with("image/") || child_config.max_embedded_file_bytes.is_some_and(|cap| bytes.len() as u64 > cap) {
            continue;
        }
        let direct = crate::core::extractor::extract_bytes_with_source(bytes, &mime, &child_config)
            .await.ok().map(|(result, _)| result.content).unwrap_or_default();
        bytes_retained = bytes_retained.checked_add(direct.len())?;
        if bytes_retained > MAX_TEXT {
            return None;
        }
        images.push((name, direct));
    }
    let (children, _) = extract_inlinable_attachments(&parsed.result.attachments, &child_config).await;
    let assembled = EmailExtractor::build_extracted_document(
        &parsed.result, "application/vnd.ms-outlook", config, &children,
    ).ok()?;
    let parent = crate::rendering::render_plain(&assembled);
    bytes_retained = bytes_retained.checked_add(parent.len())?;
    if bytes_retained > MAX_TEXT {
        return None;
    }
    let mut paired = Vec::new();
    for (name, direct) in &images {
        let unique_name = images.iter().filter(|(other, _)| other == name).count() == 1;
        let mut matches = children.iter().filter(|child| child.entry.mime_type.starts_with("image/") && child.entry.path == *name);
        let first = matches.next();
        let unique_child = unique_name && first.is_some() && matches.next().is_none();
        let child = if unique_child { first.map(|a| a.entry.result.content.as_str()).unwrap_or_default() } else { "" };
        bytes_retained = bytes_retained.checked_add(child.len())?;
        if bytes_retained > MAX_TEXT {
            return None;
        }
        paired.push(serde_json::json!({"direct": direct, "child": child, "ambiguous": !unique_child}));
    }
    Some(serde_json::json!({"parent": parent, "images": paired}))
}

// Scratch-only overlay appended to the email extractor by the proof workflow.
#[doc(hidden)]
pub async fn audit_5203_body(data: &[u8], config: &ExtractionConfig) -> Option<serde_json::Value> {
    const MIME: &str = "application/vnd.ms-outlook";
    const MAX_TEXT: usize = 16 * 1024 * 1024;
    const MAX_CHILDREN: usize = 128;

    if config.max_archive_depth == 0 {
        return None;
    }
    let parsed = parse_email(data, MIME, config).ok()?;
    // parse_email is synchronous, so capture and retrieval happen on the same thread.
    let rtf = crate::extraction::email::audit_5203_take_root_rtf()?;
    if parsed
        .result
        .attachments
        .len()
        .checked_add(parsed.nested_embedded_messages.len())?
        > MAX_CHILDREN
    {
        return None;
    }

    let plain = parsed.result.plain_text.as_deref();
    let raw_html = parsed.result.html_content.as_deref();
    if plain.is_some_and(|text| text.len() > MAX_TEXT) || raw_html.is_some_and(|text| text.len() > MAX_TEXT) {
        return None;
    }
    let limits = config.security_limits.clone().unwrap_or_default();
    let html = raw_html.map(|html| {
        crate::extraction::email::clean_html_content_within(html, limits.max_html_elements, &mut Vec::new())
    });

    let html_selected =
        raw_html.is_some_and(|html| crate::extraction::html::enforce_html_element_cap(html, &limits).is_ok());
    let body_route = if html_selected {
        "html"
    } else if plain.is_some() {
        "plain"
    } else if html.is_some() {
        "html_fallback"
    } else if rtf.is_some() {
        "rtf"
    } else {
        "empty"
    };
    let body_only = crate::types::EmailExtractionResult {
        subject: None,
        from_email: None,
        to_emails: Vec::new(),
        cc_emails: Vec::new(),
        bcc_emails: Vec::new(),
        date: None,
        message_id: None,
        plain_text: None,
        html_content: parsed.result.html_content.clone(),
        content: parsed.result.content.clone(),
        attachments: Vec::new(),
        metadata: Default::default(),
    };
    let structured = EmailExtractor::build_internal_document(&body_only, &limits, config.runtime.cancel_token.as_ref())
        .ok()
        .map(|document| crate::rendering::render_plain(&document))?;

    let child_config = config.child_for_container();
    let (mut children, warnings) = extract_inlinable_attachments(&parsed.result.attachments, &child_config).await;
    // Keep the exact ordinary-child assembly used by the earlier image proof.
    let render = |children: &[Attachment]| {
        EmailExtractor::build_extracted_document(&parsed.result, MIME, config, children)
            .ok()
            .map(|document| crate::rendering::render_plain(&document))
    };
    let parent = render(&children)?;
    let mut retained = parent
        .len()
        .checked_add(structured.len())?
        .checked_add(plain.map_or(0, str::len))?
        .checked_add(html.as_deref().map_or(0, str::len))?
        .checked_add(rtf.as_deref().map_or(0, str::len))?;
    if retained > MAX_TEXT {
        return None;
    }
    let mut non_image_children = Vec::new();
    for child in &children {
        if child.entry.mime_type.starts_with("image/") {
            continue;
        }
        let text = &child.entry.result.content;
        retained = retained.checked_add(text.len())?;
        if retained > MAX_TEXT {
            return None;
        }
        non_image_children.push(text.clone());
    }

    let (embedded, embedded_warnings) = if config.max_archive_depth > 0 && !parsed.nested_embedded_messages.is_empty() {
        extract_nested_embedded_message_children(&parsed.nested_embedded_messages, &child_config).await
    } else {
        (Vec::new(), Vec::new())
    };
    let mut embedded_children = Vec::new();
    for child in &embedded {
        let text = &child.entry.result.content;
        retained = retained.checked_add(text.len())?;
        if retained > MAX_TEXT {
            return None;
        }
        embedded_children.push(text.clone());
    }
    let ordinary_children = children.len();
    let image_children = children
        .iter()
        .filter(|child| child.entry.mime_type.starts_with("image/"))
        .count();
    let full_assembled = if embedded.is_empty() {
        None
    } else {
        children.extend(embedded);
        let full = render(&children)?;
        retained = retained.checked_add(full.len())?;
        if retained > MAX_TEXT {
            return None;
        }
        Some(full)
    };
    let ordinary_parent_matches_all_children = full_assembled.as_ref().is_none_or(|full| full == &parent);
    let image_only_parent = if non_image_children.is_empty() {
        None
    } else {
        children.truncate(ordinary_children);
        children.retain(|child| child.entry.mime_type.starts_with("image/"));
        let image_only_parent = render(&children)?;
        retained = retained.checked_add(image_only_parent.len())?;
        if retained > MAX_TEXT {
            return None;
        }
        Some(image_only_parent)
    };

    Some(serde_json::json!({
        "body_route": body_route,
        "structured": structured,
        "assembled": parent,
        "image_only_parent": image_only_parent,
        "plain": plain,
        "html": html,
        "rtf": rtf,
        "non_image_children": non_image_children,
        "embedded_children": embedded_children,
        "ordinary_parent_matches_all_children": ordinary_parent_matches_all_children,
        "full_assembled": full_assembled,
        "ordinary_warnings": warnings.len(),
        "embedded_warnings": embedded_warnings.len(),
        "parsed_attachments": parsed.result.attachments.len(),
        "image_children": image_children,
        "parsed_embedded": parsed.nested_embedded_messages.len(),
    }))
}

use super::*;

pub(crate) struct ParsedEmailContent {
    pub(crate) result: EmailExtractionResult,
    pub(crate) nested_messages: Vec<NestedMessagePayload>,
    /// Embedded `message/rfc822`-equivalent MSG attachments (`attach_method ==
    /// afEmbeddedMessage`), fully parsed. Flat list across all nesting depths.
    pub(crate) nested_embedded_messages: Vec<EmailExtractionResult>,
    /// Non-fatal warnings raised while parsing (e.g. a `.msg`-in-`.msg` chain
    /// that hit the configured nesting-depth cap and was left unextracted).
    pub(crate) warnings: Vec<ProcessingWarning>,
}

pub(crate) struct NestedMessagePayload {
    part_id: usize,
    pub(crate) data: Option<Bytes>,
    pub(crate) size: usize,
}

/// Parse .eml file content (RFC822 format)
#[cfg(test)]
pub(crate) fn parse_eml_content(data: &[u8]) -> Result<EmailExtractionResult> {
    Ok(parse_eml_content_internal(data, false, None, SecurityLimits::default().max_html_elements)?.result)
}

/// Address- and header-derived fields read from a parsed `mail_parser::Message`, before
/// any body text is looked at. Bundled purely to keep [`parse_eml_content_internal`]'s
/// body shorter -- [`build_metadata`] and the final [`EmailExtractionResult`] each take
/// only the fields they need back out.
pub(super) struct EmailAddressFields {
    subject: Option<String>,
    from_email: Option<String>,
    from_name: Option<String>,
    to_emails: Vec<String>,
    cc_emails: Vec<String>,
    bcc_emails: Vec<String>,
    date: Option<String>,
    message_id: Option<String>,
    reply_to: Vec<String>,
    in_reply_to: Vec<String>,
    references: Vec<String>,
}

/// The header section of `data` with each line that is not UTF-8 decoded from the charset the message declares,
/// when such a line exists.
///
/// RFC 2047 asks for encoded-words in headers, but legacy mail clients (Korean `ks_c_5601-1987` and `euc-kr` mail
/// in particular) write the subject and display names as raw bytes in the charset of the body. A parser that reads
/// such bytes as UTF-8 turns them into U+FFFD and mojibake; mail clients read them in the message's charset.
///
/// The charset is one the message's parts declare, see [`header_charset`]. Each header line is converted on its own
/// and only when it is not UTF-8 and the charset decodes it without a replacement, so UTF-8 lines (RFC 6532) next to
/// legacy ones are kept as written. The header section is the whole run of lines before the first empty line (CRLF
/// or LF), so every header the message has is in the re-parsed section.
fn headers_in_message_charset(message: &mail_parser::MessageRef<'_>, data: &[u8]) -> Option<Vec<u8>> {
    let headers = header_section(data);
    let legacy_lines: Vec<&[u8]> = headers
        .split_inclusive(|&byte| byte == b'\n')
        .filter(|line| std::str::from_utf8(line).is_err())
        .collect();
    let charset = header_charset(message, &legacy_lines)?;
    let mut transcoded = Vec::with_capacity(headers.len());
    let mut changed = false;
    for line in headers.split_inclusive(|&byte| byte == b'\n') {
        match std::str::from_utf8(line) {
            Ok(_) => transcoded.extend_from_slice(line),
            Err(_) => match charset.decode_without_bom_handling_and_without_replacement(line) {
                Some(text) => {
                    transcoded.extend_from_slice(text.as_bytes());
                    changed = true;
                }
                None => transcoded.extend_from_slice(line),
            },
        }
    }
    // A message without a legacy header line keeps its first parse.
    changed.then_some(transcoded)
}

/// The charset for the raw 8-bit header lines `legacy_lines`: of the ASCII-compatible charsets the message's parts
/// declare, the first that decodes every such line, trying windows-1252 last.
///
/// `us-ascii` and `iso-8859-1` labels map to windows-1252, which decodes any byte, and an ASCII part that declares
/// them says nothing about the legacy text elsewhere in the message; a `utf-8` part decodes none of these lines.
/// When no declared charset decodes them all, the first declared one is used line by line.
///
/// Double-byte charsets decode each other's bytes into valid but wrong text, so the order of the declared charsets
/// decides between them: the parts that make up the message body come first (the charset the sender wrote the
/// message in), then every other part, such as an attachment.
fn header_charset(
    message: &mail_parser::MessageRef<'_>,
    legacy_lines: &[&[u8]],
) -> Option<&'static encoding_rs::Encoding> {
    let mut declared: Vec<&'static encoding_rs::Encoding> = Vec::new();
    for part in message.text_body().chain(message.html_body()).chain(message.parts()) {
        let Some(charset) = part
            .content_type()
            .and_then(|content_type| content_type.attribute("charset"))
            .and_then(|label| encoding_rs::Encoding::for_label(label.as_bytes()))
        else {
            continue;
        };
        if charset.is_ascii_compatible() {
            declared.push(charset);
        }
    }
    let decodes_all = |charset: &'static encoding_rs::Encoding| {
        legacy_lines.iter().all(|line| {
            charset
                .decode_without_bom_handling_and_without_replacement(line)
                .is_some()
        })
    };
    declared
        .iter()
        .filter(|charset| **charset != encoding_rs::WINDOWS_1252)
        .chain(declared.iter().filter(|charset| **charset == encoding_rs::WINDOWS_1252))
        .copied()
        .find(|charset| decodes_all(charset))
        .or_else(|| declared.first().copied())
}

/// The header lines of `data`, up to the first empty line (CRLF or LF), or all of `data` when it has none.
fn header_section(data: &[u8]) -> &[u8] {
    let mut start = 0;
    for line in data.split_inclusive(|&byte| byte == b'\n') {
        if line == b"\n" || line == b"\r\n" {
            return &data[..start];
        }
        start += line.len();
    }
    data
}

/// Read the sender's address and display name from the first `From:` mailbox.
pub(super) fn extract_sender_fields(message: &mail_parser::MessageRef<'_>) -> (Option<String>, Option<String>) {
    let sender = message.from().and_then(|from| from.first());
    let from_email = sender.and_then(|address| address.address().map(str::to_string));
    let from_name = sender
        .and_then(|address| address.name().map(str::trim))
        .filter(|name| !name.is_empty())
        .map(str::to_string);
    (from_email, from_name)
}

/// Read the message date, preferring the literal `Date:` header text (see
/// `extract_raw_date_header`) over `mail_parser`'s own parsed value, and discarding a
/// parsed value that round-trips to an obviously-invalid placeholder year.
pub(super) fn extract_email_date_field(message: &mail_parser::MessageRef<'_>, data: &[u8]) -> Option<String> {
    extract_raw_date_header(data).or_else(|| {
        message.date().and_then(|d| {
            let rfc3339 = d.to_rfc3339();
            if rfc3339.starts_with("2000-00") || rfc3339.starts_with("0000-") {
                None
            } else {
                Some(rfc3339)
            }
        })
    })
}

/// Read subject/sender/recipient/date/threading fields from a parsed message and its raw
/// bytes (`data`, needed because `extract_raw_date_header` reads the literal `Date:`
/// header text rather than `mail_parser`'s own parsed value -- see that function).
pub(super) fn extract_email_address_fields(message: &mail_parser::MessageRef<'_>, data: &[u8]) -> EmailAddressFields {
    // ~keep Raw 8-bit header text is read in the message's charset, see `headers_in_message_charset`.
    let transcoded = headers_in_message_charset(message, data);
    let reparsed = transcoded
        .as_deref()
        .and_then(|headers| mail_parser::MessageParser::default().parse(headers));
    let header_message = reparsed.as_ref().map(|parsed| parsed.root());
    let message = header_message.as_ref().unwrap_or(message);

    let subject = message.subject().map(|s| s.to_string());
    let (from_email, from_name) = extract_sender_fields(message);

    let to_emails: Vec<String> = message
        .to()
        .map(|to| {
            to.mailboxes()
                .filter_map(|addr| addr.address().map(|email| email.to_string()))
                .collect()
        })
        .unwrap_or_default();

    let cc_emails: Vec<String> = message
        .cc()
        .map(|cc| {
            cc.mailboxes()
                .filter_map(|addr| addr.address().map(|email| email.to_string()))
                .collect()
        })
        .unwrap_or_default();

    let bcc_emails: Vec<String> = message
        .bcc()
        .map(|bcc| {
            bcc.mailboxes()
                .filter_map(|addr| addr.address().map(|email| email.to_string()))
                .collect()
        })
        .unwrap_or_default();

    let date = extract_email_date_field(message, data);

    let message_id = message.message_id().map(|id| id.to_string());

    let reply_to: Vec<String> = message
        .reply_to()
        .map(|addrs| {
            addrs
                .mailboxes()
                .filter_map(|addr| addr.address().map(|email| email.to_string()))
                .collect()
        })
        .unwrap_or_default();

    let in_reply_to: Vec<String> = message
        .in_reply_to()
        .map(|list| list.iter().map(|s| s.to_string()).collect())
        .unwrap_or_default();

    let references: Vec<String> = message
        .references()
        .map(|list| list.iter().map(|s| s.to_string()).collect())
        .unwrap_or_default();

    EmailAddressFields {
        subject,
        from_email,
        from_name,
        to_emails,
        cc_emails,
        bcc_emails,
        date,
        message_id,
        reply_to,
        in_reply_to,
        references,
    }
}

/// Build the attachment list, resolving each `message/rfc822` nested-message attachment's
/// bytes from `nested_messages` (already capped/collected by
/// [`collect_nested_message_payloads`]) when nesting was requested, or from the part's own
/// raw bytes otherwise.
pub(super) fn build_email_attachments(
    message: &mail_parser::MessageRef<'_>,
    nested_messages: &[NestedMessagePayload],
    include_nested_messages: bool,
) -> Vec<EmailAttachment> {
    let mut attachments = Vec::with_capacity(message.attachments().count().min(20));
    for attachment in message.attachments() {
        let part_id = attachment.id() as usize;
        let filename = attachment.attachment_name().map(|s| s.to_string());

        let mime_type = if matches!(attachment.kind(), mail_parser::PartKind::Message(_)) {
            "message/rfc822".to_string()
        } else {
            attachment
                .content_type()
                .map(|ct| {
                    let content_type_str = format!("{}/{}", ct.ctype(), ct.subtype().unwrap_or("octet-stream"));
                    parse_content_type(&content_type_str)
                })
                .unwrap_or_else(|| "application/octet-stream".to_string())
        };

        let (data, size) = match attachment.kind() {
            mail_parser::PartKind::Message(nested) => {
                let raw_message = nested.raw();
                let data = if include_nested_messages {
                    nested_messages
                        .iter()
                        .find(|payload| payload.part_id == part_id)
                        .and_then(|payload| payload.data.clone())
                } else {
                    Some(Bytes::copy_from_slice(raw_message))
                };
                (data, raw_message.len())
            }
            _ => {
                let contents = decode_attachment_contents(&attachment);
                let size = contents.len();
                (Some(Bytes::from(contents.into_owned())), size)
            }
        };

        let is_image = is_image_mime_type(&mime_type);

        attachments.push(EmailAttachment {
            name: filename.clone(),
            filename,
            mime_type: Some(mime_type),
            size: Some(size),
            is_image,
            data,
        });
    }
    attachments
}

/// Base64 without padding, keeping the bits of a last, incomplete group.
const LENIENT_BASE64: base64::engine::GeneralPurpose = base64::engine::GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    base64::engine::GeneralPurposeConfig::new()
        .with_decode_padding_mode(base64::engine::DecodePaddingMode::RequireNone)
        .with_decode_allow_trailing_bits(true),
);

/// Recover malformed base64 from the source body while retaining mislabeled plain sentences.
///
/// The checked decoder distinguishes a malformed transfer from a valid decoded attachment at
/// the nested-message limit. Recovery reads the owning part's source buffer, before charset
/// conversion, and stops at the first padding character as RFC 2045 requires. ~keep
pub(super) fn recover_base64_contents(part: &mail_parser::MessagePart<'_>) -> Option<Vec<u8>> {
    if !declares_base64(part) || part.decoded_checked().1.is_empty() {
        return None;
    }
    recover_base64_from_source(part)
}

fn declares_base64(part: &mail_parser::MessagePart<'_>) -> bool {
    part.content_transfer_encoding()
        .is_some_and(|encoding| encoding.trim().eq_ignore_ascii_case("base64"))
}

/// The attachment bytes: recovered from the source when the declared base64 is malformed,
/// else the transfer-decoded body. Decodes a base64 body once, where calling
/// [`recover_base64_contents`] and then `decoded()` decodes it twice.
fn decode_attachment_contents<'m>(part: &mail_parser::MessagePart<'m>) -> Cow<'m, [u8]> {
    if !declares_base64(part) {
        return part.decoded();
    }
    let (decoded, problems) = part.decoded_checked();
    if problems.is_empty() {
        return decoded;
    }
    recover_base64_from_source(part).map(Cow::Owned).unwrap_or(decoded)
}

fn recover_base64_from_source(part: &mail_parser::MessagePart<'_>) -> Option<Vec<u8>> {
    use base64::Engine as _;

    let encoded = part.raw_body();
    if encoded.split(|&byte| byte == b'\n').any(has_space_between_symbols) {
        return Some(encoded.to_vec());
    }
    let mut symbols: Vec<u8> = encoded
        .iter()
        .copied()
        .take_while(|&byte| byte != b'=')
        .filter(|&byte| is_base64_symbol(byte))
        .collect();
    if symbols.len() % 4 == 1 {
        symbols.pop();
    }
    LENIENT_BASE64.decode(symbols).ok()
}

fn is_base64_symbol(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/')
}

/// Whether `line` has a space or a tab between two base64 symbols, as words do.
fn has_space_between_symbols(line: &[u8]) -> bool {
    let mut previous = None;
    let mut after_blank = false;
    for &byte in line {
        if matches!(byte, b' ' | b'\t') {
            after_blank = true;
            continue;
        }
        if after_blank && previous.is_some_and(is_base64_symbol) && is_base64_symbol(byte) {
            return true;
        }
        previous = Some(byte);
        after_blank = false;
    }
    false
}

/// The text of a body part, decoded from base64 by [`recover_base64_contents`] where
/// `mail-parser` could not, in the charset the part declares.
fn recover_base64_text(part: &mail_parser::MessagePart<'_>) -> Option<String> {
    let bytes = recover_base64_contents(part)?;
    let decoder = part
        .content_type()
        .and_then(|content_type| content_type.attribute("charset"))
        .and_then(|charset| mail_parser::Charset::from_label(charset.as_bytes()));
    Some(match decoder {
        Some(charset) => charset.decode(&bytes).into_owned(),
        None => String::from_utf8_lossy(&bytes).into_owned(),
    })
}

/// Fold the threading headers, sender display name, raw headers, and a compact
/// pipe-delimited attachment summary into `metadata`, after [`build_metadata`] has
/// already populated its core fields.
pub(super) fn augment_email_metadata(
    metadata: &mut HashMap<String, String>,
    addresses: &EmailAddressFields,
    raw_headers: &HashMap<String, String>,
    attachments: &[EmailAttachment],
) {
    if let Some(from_name) = &addresses.from_name {
        metadata.insert("from_name".to_string(), from_name.clone());
    }

    if !addresses.reply_to.is_empty() {
        metadata.insert("reply_to".to_string(), addresses.reply_to.join(", "));
    }
    if !addresses.in_reply_to.is_empty() {
        metadata.insert("in_reply_to".to_string(), addresses.in_reply_to.join(", "));
    }
    if !addresses.references.is_empty() {
        metadata.insert("references".to_string(), addresses.references.join(", "));
    }

    for (key, value) in raw_headers {
        metadata.insert(key.clone(), value.clone());
    }

    if !attachments.is_empty() {
        let attachment_details: Vec<String> = attachments
            .iter()
            .map(|att| {
                let name = att.filename.as_deref().or(att.name.as_deref()).unwrap_or("unnamed");
                let mime = att.mime_type.as_deref().unwrap_or("application/octet-stream");
                let size = att.size.unwrap_or(0);
                format!("{}|{}|{}", name, mime, size)
            })
            .collect();
        metadata.insert("attachment_details".to_string(), attachment_details.join("; "));
    }
}

fn has_body_separator(message: &mail_parser::MessageRef<'_>) -> bool {
    !message
        .root_part()
        .flags()
        .contains(mail_parser::PartFlags::NO_BLANK_LINE)
}

fn body_part_text(part: mail_parser::MessagePart<'_>) -> Option<Cow<'_, str>> {
    match part.kind() {
        mail_parser::PartKind::Text => part.text(),
        mail_parser::PartKind::Html => part.text().map(|html| Cow::Owned(mail_parser::html_to_text(&html))),
        _ => None,
    }
}

/// Gather the message's plain-text and HTML bodies (each joined from every genuine body
/// part plus any nested message's own bodies), or `None` for a body kind the message
/// carries no genuine part of -- unless `should_treat_as_html`, which forces both to be
/// gathered so [`parse_eml_content_internal`] can decide there whether one substitutes
/// for the other.
pub(super) fn extract_email_bodies(
    message: &mail_parser::MessageRef<'_>,
    should_treat_as_html: bool,
) -> (Option<String>, Option<String>) {
    if !has_body_separator(message) {
        return (None, None);
    }
    let has_genuine_text_part = has_genuine_text_body(message);
    let has_genuine_html_part = has_genuine_html_body(message);
    // A message that only forwards others has no body part of its own: theirs are its body.
    let only_forwards = !(has_genuine_text_part || has_genuine_html_part || should_treat_as_html);
    let forwards_html = only_forwards && forwards_genuine_html(message);
    let plain_text = if has_genuine_text_part || should_treat_as_html || (only_forwards && !forwards_html) {
        let mut all_text = Vec::new();
        for part in message.text_body() {
            if let Some(text) = recover_base64_text(&part).or_else(|| body_part_text(part).map(Cow::into_owned)) {
                all_text.push(text);
            }
        }
        collect_nested_message_text(message, &mut all_text);
        if all_text.is_empty() {
            None
        } else {
            Some(all_text.join("\n\n"))
        }
    } else {
        None
    };

    let html_content = if has_genuine_html_part || should_treat_as_html || forwards_html {
        let mut all_html = Vec::new();
        all_html.extend(message.html_bodies().map(Cow::into_owned));
        collect_nested_message_html(message, &mut all_html);
        if all_html.is_empty() {
            None
        } else {
            Some(all_html.join("\n\n"))
        }
    } else {
        None
    };

    (plain_text, html_content)
}

/// Resolve the final `html_content` (an HTML-typed message with no genuine HTML part
/// falls back to its plain-text body, since that is the only body it has) and the
/// plain-text `content` field derived from whichever body is present, preferring HTML, with the
/// warnings raised while cleaning the HTML body.
pub(super) fn resolve_email_content(
    plain_text: &Option<String>,
    html_content: Option<String>,
    should_treat_as_html: bool,
    max_html_elements: usize,
) -> (Option<String>, String, Vec<ProcessingWarning>) {
    let mut warnings = Vec::new();
    let html_content = if should_treat_as_html && html_content.is_none() && plain_text.is_some() {
        plain_text.clone()
    } else {
        html_content
    };

    let content = if let Some(html) = &html_content {
        clean_html_content_within(html, max_html_elements, &mut warnings)
    } else if let Some(plain) = plain_text {
        plain.clone()
    } else {
        String::new()
    };

    (html_content, content, warnings)
}

// mail-parser 0.11 accepted a final header-name token without a colon, but exposed no body.
// Retain that acceptance without synthesizing a header or treating the input as body text. ~keep
fn parse_legacy_unterminated_headerless(data: &[u8]) -> Result<ParsedEmailContent> {
    let last_line = data.rsplit(|&byte| byte == b'\n').next().unwrap_or_default();
    if u32::try_from(data.len()).is_err()
        || !last_line
            .iter()
            .any(|byte| !byte.is_ascii_whitespace() && *byte != b':')
    {
        return Err(XbergError::parsing(
            "Failed to parse EML file: invalid email format".to_string(),
        ));
    }
    Ok(ParsedEmailContent {
        result: EmailExtractionResult {
            subject: None,
            from_email: None,
            to_emails: Vec::new(),
            cc_emails: Vec::new(),
            bcc_emails: Vec::new(),
            date: None,
            message_id: None,
            plain_text: None,
            html_content: None,
            content: String::new(),
            attachments: Vec::new(),
            metadata: extract_raw_headers(data),
        },
        nested_messages: Vec::new(),
        nested_embedded_messages: Vec::new(),
        warnings: Vec::new(),
    })
}

pub(super) fn parse_eml_content_internal(
    data: &[u8],
    include_nested_messages: bool,
    max_nested_message_bytes: Option<u64>,
    max_html_elements: usize,
) -> Result<ParsedEmailContent> {
    let data = maybe_transcode_utf16(data).map_or(std::borrow::Cow::Borrowed(data), std::borrow::Cow::Owned);

    let Some(parsed) = mail_parser::MessageParser::default().parse(&data) else {
        return parse_legacy_unterminated_headerless(&data);
    };
    let message = parsed.root();

    let addresses = extract_email_address_fields(&message, &data);
    let raw_headers = extract_raw_headers(&data);

    let should_treat_as_html = message
        .content_type()
        .and_then(|ct| ct.subtype())
        .map(|subtype| subtype.eq_ignore_ascii_case("html"))
        .unwrap_or(false);

    let (plain_text, html_content) = extract_email_bodies(&message, should_treat_as_html);
    let (html_content, content, warnings) =
        resolve_email_content(&plain_text, html_content, should_treat_as_html, max_html_elements);

    let nested_messages = if include_nested_messages {
        collect_nested_message_payloads(&message, max_nested_message_bytes)
    } else {
        Vec::new()
    };

    let attachments = build_email_attachments(&message, &nested_messages, include_nested_messages);

    let mut metadata = build_metadata(EmailMetadataFields {
        subject: &addresses.subject,
        from_email: &addresses.from_email,
        to_emails: &addresses.to_emails,
        cc_emails: &addresses.cc_emails,
        bcc_emails: &addresses.bcc_emails,
        date: &addresses.date,
        message_id: &addresses.message_id,
        attachments: &attachments,
    });
    augment_email_metadata(&mut metadata, &addresses, &raw_headers, &attachments);

    let EmailAddressFields {
        subject,
        from_email,
        to_emails,
        cc_emails,
        bcc_emails,
        date,
        message_id,
        ..
    } = addresses;

    Ok(ParsedEmailContent {
        result: EmailExtractionResult {
            subject,
            from_email,
            to_emails,
            cc_emails,
            bcc_emails,
            date,
            message_id,
            plain_text,
            html_content,
            content,
            attachments,
            metadata,
        },
        nested_messages,
        nested_embedded_messages: Vec::new(),
        warnings,
    })
}

pub(super) fn collect_nested_message_payloads(
    message: &mail_parser::MessageRef<'_>,
    max_nested_message_bytes: Option<u64>,
) -> Vec<NestedMessagePayload> {
    use mail_parser::PartKind;

    message
        .parts()
        .filter_map(|part| match part.kind() {
            PartKind::Message(nested) if !nested.raw().is_empty() => {
                let raw_message = nested.raw();
                let data = max_nested_message_bytes
                    .is_none_or(|cap| raw_message.len() as u64 <= cap)
                    .then(|| Bytes::copy_from_slice(raw_message));
                Some(NestedMessagePayload {
                    part_id: part.id() as usize,
                    data,
                    size: raw_message.len(),
                })
            }
            _ => None,
        })
        .collect()
}

/// Check whether a message has at least one genuine `text/plain` body part.
///
/// `mail-parser`'s `body_text()` auto-converts HTML to plain text using a naive
/// tag-stripper that doesn't remove `<script>` or `<style>` content. This helper
/// inspects the actual `PartKind` of each `text_body` entry to determine if a
/// real `text/plain` part exists. For HTML-only messages (all text_body entries
/// are `PartKind::Html`), callers should use `clean_html_content()` instead.
pub(super) fn has_genuine_text_body(message: &mail_parser::MessageRef<'_>) -> bool {
    message
        .text_body()
        .any(|part| matches!(part.kind(), mail_parser::PartKind::Text))
}

/// Check whether a message has at least one genuine `text/html` body part.
///
/// `mail-parser`'s `body_html()` auto-converts text/plain bodies into HTML when
/// no real HTML part exists. This helper inspects each `html_body` entry's
/// `PartKind` so callers can avoid treating plain-text emails as HTML.
pub(super) fn has_genuine_html_body(message: &mail_parser::MessageRef<'_>) -> bool {
    message
        .html_body()
        .any(|part| matches!(part.kind(), mail_parser::PartKind::Html))
}

/// Whether any nested `message/rfc822` sub-message has a genuine `text/html` body part.
fn forwards_genuine_html(message: &mail_parser::MessageRef<'_>) -> bool {
    message.parts().any(|part| match part.kind() {
        mail_parser::PartKind::Message(sub_msg) => has_genuine_html_body(&sub_msg) || forwards_genuine_html(&sub_msg),
        _ => false,
    })
}

/// Recursively collect plain text from nested `message/rfc822` sub-messages.
///
/// In `multipart/digest` emails, each part is itself an RFC822 message stored as
/// `PartKind::Message`. The top-level `body_text()` won't return these; we must
/// recurse into the nested `Message` to extract their text bodies.
pub(super) fn collect_nested_message_text(message: &mail_parser::MessageRef<'_>, out: &mut Vec<String>) {
    for part in message.parts() {
        if let mail_parser::PartKind::Message(sub_msg) = part.kind() {
            if has_body_separator(&sub_msg) {
                out.extend(sub_msg.text_bodies().map(Cow::into_owned));
            }
            collect_nested_message_text(&sub_msg, out);
        }
    }
}

/// Recursively collect HTML from nested `message/rfc822` sub-messages.
pub(super) fn collect_nested_message_html(message: &mail_parser::MessageRef<'_>, out: &mut Vec<String>) {
    for part in message.parts() {
        if let mail_parser::PartKind::Message(sub_msg) = part.kind() {
            if has_body_separator(&sub_msg) {
                out.extend(sub_msg.html_bodies().map(Cow::into_owned));
            }
            collect_nested_message_html(&sub_msg, out);
        }
    }
}

/// Maximum number of bytes scanned for the Date header when no header/body
/// separator is found in the message.
const DATE_HEADER_SCAN_CAP: usize = 8192;

/// Maximum number of bytes scanned for additional raw headers when no
/// header/body separator is found in the message.
const RAW_HEADER_SCAN_CAP: usize = 16384;

/// Find the byte offset of the end of the header section (the blank line
/// separating headers from body), falling back to `cap` bytes if no
/// separator is found.
///
/// Operates purely on bytes so the returned offset is always safe to use as
/// a slice bound on `data` (byte-slice indexing never panics on non-UTF-8
/// boundaries, unlike `&str` indexing).
pub(super) fn find_header_section_end(data: &[u8], cap: usize) -> usize {
    if let Some(pos) = memchr::memmem::find(data, b"\r\n\r\n") {
        return pos;
    }
    if let Some(pos) = memchr::memmem::find(data, b"\n\n") {
        return pos;
    }
    data.len().min(cap)
}

/// Extract the raw Date header value from email bytes.
///
/// Scans for `Date:` in the header section (before the blank line that separates
/// headers from body) and returns the raw value, handling continuation lines.
///
/// The header section is decoded with `String::from_utf8_lossy` scoped to just
/// the header bytes, so a non-UTF-8 body (or a non-UTF-8 byte sequence split by
/// the scan cap) never causes header parsing to be skipped or to panic.
pub(super) fn extract_raw_date_header(data: &[u8]) -> Option<String> {
    let header_end = find_header_section_end(data, DATE_HEADER_SCAN_CAP);
    let headers = String::from_utf8_lossy(&data[..header_end]);
    let headers = headers.as_ref();

    let mut date_value = None;
    for line in headers.lines() {
        if let Some(val) = line.strip_prefix("Date:").or_else(|| line.strip_prefix("date:")) {
            date_value = Some(val.trim().to_string());
        } else if date_value.is_some() && (line.starts_with(' ') || line.starts_with('\t')) {
            if let Some(ref mut dv) = date_value {
                dv.push(' ');
                dv.push_str(line.trim());
            }
        } else if date_value.is_some() {
            break;
        }
    }

    date_value.filter(|s| !s.is_empty())
}

/// Extract additional raw headers from email bytes.
///
/// Scans for Content-Type, MIME-Version, X-Mailer, User-Agent, List-Id,
/// and List-Unsubscribe headers in the header section.
///
/// The header section is decoded with `String::from_utf8_lossy` scoped to just
/// the header bytes, so a non-UTF-8 body (or a non-UTF-8 byte sequence split by
/// the scan cap) never causes header parsing to be skipped or to panic.
pub(super) fn extract_raw_headers(data: &[u8]) -> HashMap<String, String> {
    let mut headers = HashMap::new();

    let header_end = find_header_section_end(data, RAW_HEADER_SCAN_CAP);
    let header_section = String::from_utf8_lossy(&data[..header_end]);
    let header_section = header_section.as_ref();

    let target_headers: &[(&str, &str)] = &[
        ("content-type:", "content_type"),
        ("mime-version:", "mime_version"),
        ("x-mailer:", "x_mailer"),
        ("user-agent:", "user_agent"),
        ("list-id:", "list_id"),
        ("list-unsubscribe:", "list_unsubscribe"),
    ];

    let mut current_key: Option<&str> = None;
    let mut current_value = String::new();

    for line in header_section.lines() {
        if line.starts_with(' ') || line.starts_with('\t') {
            if current_key.is_some() {
                current_value.push(' ');
                current_value.push_str(line.trim());
            }
            continue;
        }

        if let Some(key) = current_key {
            if !current_value.is_empty() {
                headers.insert(key.to_string(), current_value.clone());
            }
            current_key = None;
            current_value.clear();
        }

        let line_lower = line.to_lowercase();
        for &(prefix, meta_key) in target_headers {
            if line_lower.starts_with(prefix) {
                current_key = Some(meta_key);
                current_value = line[prefix.len()..].trim().to_string();
                break;
            }
        }
    }

    if let Some(key) = current_key
        && !current_value.is_empty()
    {
        headers.insert(key.to_string(), current_value);
    }

    headers
}

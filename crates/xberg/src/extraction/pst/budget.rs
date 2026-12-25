//! The bounds on what one PST walk collects: items and bytes across the file, and the
//! recipient rows of one message.

use super::MAX_TABLE_ROWS;
use crate::extractors::security::SecurityLimits;
use crate::types::{EmailAttachment, EmailExtractionResult, ProcessingWarning};
use outlook_pst::messaging::attachment::{Attachment as PstAttachment, AttachmentData};
use std::borrow::Cow;
use std::cell::Cell;
use std::rc::Rc;

/// What the whole walk may still collect. The per-table row cap does not bound a file whose
/// folders and rows point at the same data, so messages and attachments are also counted across
/// the walk: at most `max_iterations` of them, holding at most `max_archive_size` bytes. A
/// message or folder that fails to open is charged the same way, by the length of its warning.
/// Attachment data may take at most half of the bytes, so that it cannot use up what the
/// messages themselves need.
pub(super) struct PstBudget {
    items: usize,
    pub(super) bytes: usize,
    pub(super) exhausted: bool,
    data_bytes: usize,
    /// Set once attachment data did not fit; no more of it is read after that.
    pub(super) data_refused: Rc<Cell<bool>>,
}

impl PstBudget {
    pub(super) fn new(limits: &SecurityLimits) -> Self {
        Self {
            items: limits.max_iterations,
            bytes: limits.max_archive_size,
            exhausted: false,
            data_bytes: limits.max_archive_size / 2,
            data_refused: Rc::default(),
        }
    }

    /// Take one message or attachment of `bytes`. Once one is refused, all later ones are.
    pub(super) fn admit(&mut self, bytes: usize) -> bool {
        match (self.items.checked_sub(1), self.bytes.checked_sub(bytes)) {
            (Some(items), Some(rest)) if !self.exhausted => {
                self.items = items;
                self.bytes = rest;
                true
            }
            _ => {
                self.exhausted = true;
                false
            }
        }
    }
}

/// The memory a message holds apart from its attachments.
fn message_bytes(message: &EmailExtractionResult) -> usize {
    let optional = [
        &message.subject,
        &message.from_email,
        &message.date,
        &message.plain_text,
        &message.html_content,
    ];
    let strings = optional
        .into_iter()
        .flatten()
        .chain(&message.to_emails)
        .chain(&message.cc_emails)
        .chain(&message.bcc_emails)
        .chain(message.metadata.values())
        .map(String::len)
        .sum::<usize>();
    std::mem::size_of::<EmailExtractionResult>()
        .saturating_add(strings)
        .saturating_add(message.content.len())
}

/// The recipient type, display name and SMTP address of one recipient row.
pub(super) type PstRecipientRow = (i32, Option<String>, Option<String>);

/// Sort recipient rows into the To, Cc and Bcc lists, in that order. A row that could not be
/// read (`None`) or has neither an SMTP address nor a display name is skipped.
///
/// At most [`MAX_TABLE_ROWS`] rows are read, and reading ends once the addresses exceed
/// `max_bytes`: the budget then refuses the message that holds them.
pub(super) fn collect_recipients(
    rows: impl IntoIterator<Item = Option<PstRecipientRow>>,
    max_bytes: usize,
    folder_path: &str,
    warnings: &mut Vec<ProcessingWarning>,
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut to_emails: Vec<String> = Vec::new();
    let mut cc_emails: Vec<String> = Vec::new();
    let mut bcc_emails: Vec<String> = Vec::new();
    let mut bytes = 0usize;

    for (index, row) in rows.into_iter().enumerate() {
        if index >= MAX_TABLE_ROWS {
            warnings.push(ProcessingWarning {
                source: Cow::Borrowed("pst_extraction"),
                message: Cow::Owned(format!(
                    "Folder '{folder_path}' has a message whose recipient table exceeds the maximum row limit ({MAX_TABLE_ROWS}); remaining recipients skipped"
                )),
            });
            break;
        }
        let Some((recipient_type, display_name, smtp_email)) = row else {
            continue;
        };
        let recipient = smtp_email.or(display_name).unwrap_or_default();
        if recipient.is_empty() {
            continue;
        }
        let list = match recipient_type {
            1 => &mut to_emails,
            2 => &mut cc_emails,
            3 => &mut bcc_emails,
            _ => {
                tracing::warn!(recipient_type, "Unknown MAPI recipient type; skipping recipient");
                continue;
            }
        };
        bytes = bytes.saturating_add(recipient.len());
        list.push(recipient);
        if bytes > max_bytes {
            break;
        }
    }

    (to_emails, cc_emails, bcc_emails)
}

/// Attachment data that has not been charged to the budget yet, so has not been copied.
pub(super) enum PstAttachmentData {
    Bytes(Vec<u8>),
    /// An attachment object holding binary data.
    Object(Rc<dyn PstAttachment>),
}

impl PstAttachmentData {
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Bytes(bytes) => bytes,
            Self::Object(object) => match object.data() {
                Some(AttachmentData::Binary(value)) => value.buffer(),
                _ => &[],
            },
        }
    }

    fn into_bytes(self) -> bytes::Bytes {
        match self {
            Self::Bytes(bytes) => bytes.into(),
            object @ Self::Object(_) => bytes::Bytes::copy_from_slice(object.as_slice()),
        }
    }
}

/// The file name and data of one attachment row.
pub(super) type PstAttachmentRow = (Option<String>, Option<PstAttachmentData>);

/// Charge a message and then each of its attachments to the walk's budget. Returns `None` when
/// the message itself does not fit; otherwise the message with the attachments that fit, reading
/// no rows after the first that does not.
pub(super) fn admit_message(
    budget: &mut PstBudget,
    mut message: EmailExtractionResult,
    rows: impl IntoIterator<Item = PstAttachmentRow>,
) -> Option<EmailExtractionResult> {
    if !budget.admit(message_bytes(&message)) {
        return None;
    }

    for (filename, mut attach_data) in rows {
        let size = attach_data.as_ref().map(|data| data.as_slice().len());
        if size.is_some_and(|size| budget.data_refused.get() || size > budget.data_bytes) {
            budget.data_refused.set(true);
            attach_data = None;
        }
        let data_len = attach_data.as_ref().map_or(0, |data| data.as_slice().len());
        let held = std::mem::size_of::<EmailAttachment>() + filename.as_ref().map_or(0, String::len) + data_len;
        if !budget.admit(held) {
            break;
        }
        budget.data_bytes -= data_len;
        let mime_type = filename
            .as_deref()
            .and_then(|f| mime_guess::from_path(f).first())
            .map(|m| m.to_string());
        let is_image = mime_type.as_deref().is_some_and(|m| m.starts_with("image/"));

        message.attachments.push(EmailAttachment {
            name: filename.clone(),
            filename,
            mime_type,
            size,
            is_image,
            data: attach_data.map(PstAttachmentData::into_bytes),
        });
    }

    Some(message)
}

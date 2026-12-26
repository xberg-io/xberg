//! Attachment objects of PST messages.

use super::budget::{PstAttachmentData, PstAttachmentRow};
use super::{prop_value_to_string, read_message};
use crate::types::ProcessingWarning;
use outlook_pst::{
    AnsiPstFile, UnicodePstFile,
    ltp::table_context::TableContext,
    messaging::{
        attachment::{AnsiAttachment, Attachment as PstAttachment, AttachmentData, UnicodeAttachment},
        message::{AnsiMessage, Message as PstMessage, UnicodeMessage},
        store::{AnsiStore, EntryId, Store, UnicodeStore},
    },
    ndb::node_id::NodeId,
};
use std::borrow::Cow;
use std::cell::Cell;
use std::rc::Rc;

/// A PST file opened by its concrete type: `outlook-pst` reads an attachment object only through
/// the message type of its own store.
pub(super) enum PstFileStore {
    Unicode(Rc<UnicodeStore>),
    Ansi(Rc<AnsiStore>),
}

impl PstFileStore {
    /// The same Unicode-then-ANSI probe as `outlook_pst::open_store`.
    pub(super) fn open(path: &std::path::Path) -> std::io::Result<Self> {
        Ok(if let Ok(file) = UnicodePstFile::open(path) {
            Self::Unicode(UnicodeStore::read(Rc::new(file))?)
        } else {
            Self::Ansi(AnsiStore::read(Rc::new(AnsiPstFile::open(path)?))?)
        })
    }

    pub(super) fn store(&self) -> &dyn Store {
        match self {
            Self::Unicode(store) => store.as_ref(),
            Self::Ansi(store) => store.as_ref(),
        }
    }

    pub(super) fn open_message(&self, entry_id: &EntryId) -> std::io::Result<PstOpenMessage> {
        Ok(match self {
            Self::Unicode(store) => PstOpenMessage::Unicode(UnicodeMessage::read(store.clone(), entry_id, None)?),
            Self::Ansi(store) => PstOpenMessage::Ansi(AnsiMessage::read(store.clone(), entry_id, None)?),
        })
    }
}

/// An opened message. `Other` comes from a [`Store`] that is not a PST file, whose attachment
/// objects cannot be read.
pub(super) enum PstOpenMessage {
    Unicode(Rc<UnicodeMessage>),
    Ansi(Rc<AnsiMessage>),
    Other(Rc<dyn PstMessage>),
}

impl PstOpenMessage {
    pub(super) fn message(&self) -> &dyn PstMessage {
        match self {
            Self::Unicode(message) => message.as_ref(),
            Self::Ansi(message) => message.as_ref(),
            Self::Other(message) => message.as_ref(),
        }
    }

    /// The attachment object at `node`, a sub-node of this message.
    fn attachment(&self, node: NodeId) -> Option<std::io::Result<Rc<dyn PstAttachment>>> {
        match self {
            Self::Unicode(message) => {
                Some(UnicodeAttachment::read(message.clone(), node, None).map(|object| object as Rc<dyn PstAttachment>))
            }
            Self::Ansi(message) => {
                Some(AnsiAttachment::read(message.clone(), node, None).map(|object| object as Rc<dyn PstAttachment>))
            }
            Self::Other(_) => None,
        }
    }
}

/// Read one attachment table row's long and short filename (`0x3707`/`0x3704`). The table has
/// no data column: the data is a property of the attachment object.
fn scan_attachment_row(
    table: &dyn TableContext,
    col_defs: &[(u16, outlook_pst::ltp::prop_type::PropertyType)],
    col_values: &[Option<outlook_pst::ltp::table_context::TableRowColumnValue>],
) -> Option<String> {
    let mut long_filename: Option<String> = None;
    let mut short_filename: Option<String> = None;

    for ((prop_id, prop_type), value_opt) in col_defs.iter().zip(col_values.iter()) {
        let Some(value_record) = value_opt else {
            continue;
        };
        let Ok(value) = table.read_column(value_record, *prop_type) else {
            continue;
        };

        match prop_id {
            0x3707 => long_filename = prop_value_to_string(&value),
            0x3704 => short_filename = prop_value_to_string(&value),
            _ => {}
        }
    }

    long_filename.or(short_filename)
}

/// The attachments of a message, each attachment object read only when its row is asked for,
/// and not at all once `data_refused` is set.
pub(super) fn attachment_rows<'a>(
    opened: &'a PstOpenMessage,
    max_bytes: usize,
    data_refused: Rc<Cell<bool>>,
    folder_path: &'a str,
    warnings: &'a mut Vec<ProcessingWarning>,
) -> impl Iterator<Item = PstAttachmentRow> + 'a {
    opened
        .message()
        .attachment_table()
        .into_iter()
        .flat_map(|table| table.rows_matrix().map(move |row| (table, row)))
        .filter_map(move |(table, row)| {
            let context = table.context();
            let col_defs: Vec<(u16, _)> = context.columns().iter().map(|c| (c.prop_id(), c.prop_type())).collect();
            let col_values = row.columns(context).ok()?;
            let table_name = scan_attachment_row(table.as_ref(), &col_defs, &col_values);
            // The row id of an attachment table is the node id of the attachment object.
            if data_refused.get() {
                return Some((table_name, None));
            }
            Some(match opened.attachment(NodeId::from(u32::from(row.id()))) {
                Some(Ok(object)) => attachment_row(object, table_name, max_bytes, folder_path, warnings),
                Some(Err(error)) => {
                    warnings.push(ProcessingWarning {
                        source: Cow::Borrowed("pst_extraction"),
                        message: Cow::Owned(format!(
                            "Folder '{folder_path}' has a message with an attachment that could not be read: {error}"
                        )),
                    });
                    (table_name, None)
                }
                None => (table_name, None),
            })
        })
}

/// The file name and data of one attachment object. An embedded message becomes a text
/// attachment holding its headers and body.
pub(super) fn attachment_row(
    object: Rc<dyn PstAttachment>,
    table_name: Option<String>,
    max_bytes: usize,
    folder_path: &str,
    warnings: &mut Vec<ProcessingWarning>,
) -> PstAttachmentRow {
    let property = |id: u16| {
        object
            .properties()
            .get(id)
            .and_then(prop_value_to_string)
            .filter(|name| !name.is_empty())
    };
    let name = property(0x3707).or(table_name).or_else(|| property(0x3704));

    if let Some(AttachmentData::Message(embedded)) = object.data() {
        let email = read_message(embedded.as_ref(), max_bytes, folder_path, warnings);
        if embedded
            .attachment_table()
            .is_some_and(|table| table.rows_matrix().next().is_some())
        {
            warnings.push(ProcessingWarning {
                source: Cow::Borrowed("pst_extraction"),
                message: Cow::Owned(format!(
                    "Folder '{folder_path}' has an embedded message whose own attachments were not read"
                )),
            });
        }
        let stem = name
            .or_else(|| email.subject.clone())
            .unwrap_or_else(|| "embedded_message".to_string());
        let text = crate::extraction::email::build_email_text_output(&email);
        return (
            Some(format!("{stem}.txt")),
            Some(PstAttachmentData::Bytes(text.into_bytes())),
        );
    }

    let holds_data = matches!(object.data(), Some(AttachmentData::Binary(_)));
    (name, holds_data.then(|| PstAttachmentData::Object(object)))
}

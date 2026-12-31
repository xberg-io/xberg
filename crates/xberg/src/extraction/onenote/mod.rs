//! OneNote section (`.one`) reader: the text of the current revision of each page.
//!
//! A section is a revision store. Two encodings of it are in use, and both are read here:
//! the file OneNote for Windows writes ([MS-ONESTORE], `desktop`) and the package OneDrive and
//! OneNote for the web deliver ([MS-ONESTORE] 2.7 over [MS-FSSHTTPB], `package`). Each resolves an
//! object space to the objects of its current revision; `page` walks those objects as [MS-ONE]
//! defines them.
//!
//! A store keeps superseded revisions, version history and conflict pages next to the current
//! text. Only the revision that holds the default content role in the default context, and the
//! revisions it depends on, are read. Nothing is scanned for text outside that chain.
//!
//! The reader is bounded: every file node, stream object, property and object reference charges the
//! iteration limit, property sets and page objects charge the nesting limit, and text and
//! table cells charge their own limits. Counts from the file never size an allocation.

mod cursor;
mod desktop;
mod package;
mod page;
mod property;
mod store;
mod text;

use crate::security::{SecurityBudget, SecurityError};
use store::Store;

/// The page text of a section, in page order.
#[derive(Debug, Default)]
pub(crate) struct Section {
    pub(crate) pages: Vec<Page>,
    pub(crate) warnings: Vec<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Page {
    pub(crate) title: Option<String>,
    pub(crate) blocks: Vec<Block>,
    /// Hyperlink targets, in text order.
    pub(crate) links: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Block {
    Paragraph(String),
    List { ordered: bool, items: Vec<ListItem> },
    Table(Vec<Vec<String>>),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ListItem {
    pub(crate) text: String,
    pub(crate) children: Vec<Block>,
}

#[derive(Debug)]
pub(crate) enum OneNoteError {
    /// The bytes break the format. A page that fails this way is skipped with a warning.
    Malformed(&'static str),
    /// The content is protected by a section password.
    Encrypted,
    /// A configured limit, or cancellation. Always ends the extraction.
    Limit(SecurityError),
}

type Result<T> = std::result::Result<T, OneNoteError>;

impl From<SecurityError> for OneNoteError {
    fn from(error: SecurityError) -> Self {
        Self::Limit(error)
    }
}

impl std::fmt::Display for OneNoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed(reason) => f.write_str(reason),
            Self::Encrypted => f.write_str("the section is password protected"),
            Self::Limit(error) => error.fmt(f),
        }
    }
}

impl From<OneNoteError> for crate::XbergError {
    fn from(error: OneNoteError) -> Self {
        match error {
            OneNoteError::Limit(error) => error.into(),
            OneNoteError::Encrypted => Self::encrypted("onenote", error.to_string()),
            other => Self::parsing(format!("Cannot read OneNote section: {other}")),
        }
    }
}

/// Run `visit` one nesting level deeper. The depth is restored on failure, because a malformed page
/// does not end the extraction.
fn nested<T>(budget: &mut SecurityBudget, visit: impl FnOnce(&mut SecurityBudget) -> Result<T>) -> Result<T> {
    budget.enter()?;
    let result = visit(budget);
    budget.leave();
    result
}

/// Read the current page text of a section.
pub(crate) fn read_section(content: &[u8], max_pages: Option<usize>, budget: &mut SecurityBudget) -> Result<Section> {
    let store = Store::open(content, budget)?;
    page::read_pages(&store, max_pages, budget)
}

#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;

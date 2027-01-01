//! What the two encodings of a revision store have in common.

use super::cursor::{Cursor, ObjectId};
use super::desktop::DesktopStore;
use super::package::{PackageStore, split_object};
use super::property::{PropertySet, parse_property_set};
use super::{OneNoteError, Result};
use crate::core::mime::ONENOTE_SECTION_MAGIC;
use crate::security::SecurityBudget;
use ahash::AHashMap;
use std::rc::Rc;

const DESKTOP_FORMAT: [u8; 16] = [
    0x3F, 0xDD, 0x9A, 0x10, 0x1B, 0x91, 0xF5, 0x49, 0xA5, 0xD0, 0x17, 0x91, 0xED, 0xC8, 0xAE, 0xD8,
];
const PACKAGE_FORMAT: [u8; 16] = [
    0x2F, 0xE9, 0x8D, 0x63, 0xD4, 0xA6, 0xC1, 0x4B, 0x9A, 0x36, 0xB3, 0xFC, 0x25, 0x11, 0xA5, 0xB7,
];

const INCOMPLETE: OneNoteError = OneNoteError::Malformed("an object has no data or no type");

/// An object space in one context. The desktop encoding only refers to the default context.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(super) struct SpaceId {
    pub(super) context: ObjectId,
    pub(super) space: ObjectId,
}

/// Maps the CompactIDs of one object's property set to full identifiers.
#[derive(Debug)]
pub(super) enum References<'r> {
    /// Desktop: the global identification table of the object group that declared the object.
    Table(&'r AHashMap<u32, [u8; 16]>),
    /// Package: the references listed beside the object data, in stream order.
    Listed {
        objects: &'r [ObjectId],
        spaces: &'r [SpaceId],
    },
}

/// Where the property set of an object is. It is decoded when the object is visited.
#[derive(Debug)]
pub(super) enum ObjectSource<'a> {
    Desktop {
        data: &'a [u8],
        table: Rc<AHashMap<u32, [u8; 16]>>,
    },
    Package {
        body: &'a [u8],
        space: ObjectId,
    },
    /// The current revision declares the object, but the file lacks its data.
    Missing,
}

/// An object of the current revision.
#[derive(Debug)]
pub(super) struct Object<'a> {
    /// The JCID that names the object type, or 0 when the file does not say.
    pub(super) kind: u32,
    pub(super) source: ObjectSource<'a>,
}

impl<'a> Object<'a> {
    pub(super) fn properties(&self, budget: &mut SecurityBudget) -> Result<PropertySet<'a>> {
        match &self.source {
            ObjectSource::Desktop { data, table } => parse_property_set(data, &References::Table(table), budget),
            ObjectSource::Package { body, space } => {
                let parts = split_object(body, *space, budget)?;
                let references = References::Listed {
                    objects: &parts.objects,
                    spaces: &parts.spaces,
                };
                parse_property_set(parts.data, &references, budget)
            }
            ObjectSource::Missing => Err(INCOMPLETE),
        }
    }
}

/// An object space at its current revision.
#[derive(Debug, Default)]
pub(super) struct Space<'a> {
    content_root: Option<ObjectId>,
    pub(super) metadata_root: Option<ObjectId>,
    /// Read through [`Space::object`], which reports references that lead nowhere.
    pub(super) objects: AHashMap<ObjectId, Object<'a>>,
}

impl<'a> Space<'a> {
    pub(super) fn object(&self, id: ObjectId) -> Result<&Object<'a>> {
        match self.objects.get(&id).filter(|_| id != ObjectId::UNRESOLVED) {
            Some(object) if object.kind == 0 => Err(INCOMPLETE),
            Some(object) => Ok(object),
            None => Err(OneNoteError::Malformed("a referenced object is missing")),
        }
    }

    pub(super) fn content_root(&self) -> Result<&Object<'a>> {
        let root = self
            .content_root
            .ok_or(OneNoteError::Malformed("an object space has no content root"))?;
        self.object(root)
    }

    /// Record a root unless a later revision already set it.
    pub(super) fn set_root(&mut self, role: u32, id: ObjectId) {
        let root = match role {
            1 => &mut self.content_root,
            2 => &mut self.metadata_root,
            _ => return,
        };
        root.get_or_insert(id);
    }
}

pub(super) enum Store<'a> {
    Desktop(DesktopStore<'a>),
    Package(PackageStore<'a>),
}

impl<'a> Store<'a> {
    pub(super) fn open(content: &'a [u8], budget: &mut SecurityBudget) -> Result<Self> {
        let mut header = Cursor::new(content);
        if header.guid()? != ONENOTE_SECTION_MAGIC {
            return Err(OneNoteError::Malformed("the file is not a OneNote section"));
        }
        header.take(32)?;
        match header.guid()? {
            DESKTOP_FORMAT => Ok(Self::Desktop(DesktopStore::open(content, budget)?)),
            PACKAGE_FORMAT => Ok(Self::Package(PackageStore::open(header, budget)?)),
            _ => Err(OneNoteError::Malformed("the revision store format is not supported")),
        }
    }

    /// The object space that holds the section node.
    pub(super) fn root(&self) -> SpaceId {
        match self {
            Self::Desktop(store) => store.root(),
            Self::Package(store) => store.root(),
        }
    }

    pub(super) fn space(&self, id: SpaceId, budget: &mut SecurityBudget) -> Result<Space<'a>> {
        if id.space == ObjectId::UNRESOLVED {
            return Err(OneNoteError::Malformed("a referenced object space is missing"));
        }
        match self {
            Self::Desktop(store) => store.space(id, budget),
            Self::Package(store) => store.space(id, budget),
        }
    }
}

//! The package OneDrive and OneNote for the web deliver ([MS-ONESTORE] 2.7 over [MS-FSSHTTPB]).
//!
//! The package is a flat run of stream objects. A storage index maps each cell (an object space in
//! one context) to its current revision, a revision manifest names its base revision and its object
//! groups, and a group pairs object declarations with object data.

use super::cursor::{Cursor, ObjectId, to_usize};
use super::store::{Object, ObjectSource, Space, SpaceId};
use super::{OneNoteError, Result};
use crate::security::SecurityBudget;
use ahash::{AHashMap, AHashSet};

/// The storage manifest root that names the cell of the section ([MS-ONESTORE] 2.7.1).
const DATA_ROOT: ObjectId = ObjectId {
    guid: [
        0xB9, 0xFA, 0xDE, 0x84, 0xA3, 0xAA, 0x0D, 0x4A, 0xA3, 0xA8, 0x52, 0x0C, 0x77, 0xAC, 0x70, 0x73,
    ],
    value: 2,
};
/// The GUID of revision roots. The value is the root role.
const REVISION_ROOT: [u8; 16] = [
    0xF8, 0x17, 0x37, 0x4A, 0x14, 0x1C, 0xE7, 0x49, 0x95, 0x26, 0x81, 0xD9, 0x42, 0xDE, 0x17, 0x41,
];
const ENCRYPTION_KEY_ROLE: u32 = 3;
const PARTITION_OBJECT_DATA: u64 = 1;
const PARTITION_METADATA: u64 = 4;

/// Stream object types ([MS-FSSHTTPB] 2.2.1.5).
mod stream_type {
    pub(super) const DATA_ELEMENT: u32 = 0x01;
    pub(super) const OBJECT_DATA_EXCLUDED: u32 = 0x03;
    pub(super) const OBJECT_DATA_BLOB_DECLARATION: u32 = 0x05;
    pub(super) const STORAGE_MANIFEST_ROOT: u32 = 0x07;
    pub(super) const REVISION_MANIFEST_ROOT: u32 = 0x0A;
    pub(super) const CELL_MANIFEST: u32 = 0x0B;
    pub(super) const REVISION_MAPPING: u32 = 0x0D;
    pub(super) const CELL_MAPPING: u32 = 0x0E;
    pub(super) const OBJECT_DATA: u32 = 0x16;
    pub(super) const OBJECT_DECLARATION: u32 = 0x18;
    pub(super) const OBJECT_GROUP_REFERENCE: u32 = 0x19;
    pub(super) const REVISION_MANIFEST: u32 = 0x1A;
    pub(super) const OBJECT_DATA_BLOB_REFERENCE: u32 = 0x1C;
}

#[derive(Default)]
struct Revision {
    base: ObjectId,
    roots: Vec<(ObjectId, ObjectId)>,
    groups: Vec<ObjectId>,
}

/// Declarations and data of an object group. The two lists pair up by position.
#[derive(Default)]
struct Group<'a> {
    /// Object and partition. `None` for a declaration whose data is stored elsewhere.
    declarations: Vec<Option<(ObjectId, u64)>>,
    /// `None` for data the package leaves out or stores elsewhere.
    data: Vec<Option<&'a [u8]>>,
}

#[derive(Default)]
pub(super) struct PackageStore<'a> {
    root: Option<SpaceId>,
    /// Cell to the data element of its cell manifest.
    cells: AHashMap<SpaceId, ObjectId>,
    /// Data element of a cell manifest to the current revision of the cell.
    cell_manifests: AHashMap<ObjectId, ObjectId>,
    /// Revision to the data element of its manifest.
    revision_elements: AHashMap<ObjectId, ObjectId>,
    /// Revision manifests by data element.
    revisions: AHashMap<ObjectId, Revision>,
    groups: AHashMap<ObjectId, Group<'a>>,
}

impl<'a> PackageStore<'a> {
    /// `package` starts after the four GUIDs of the file header.
    pub(super) fn open(mut package: Cursor<'a>, budget: &mut SecurityBudget) -> Result<Self> {
        package.take(4)?;
        let mut store = Self::default();
        let mut element = ObjectId::NIL;
        while package.remaining() > 0 {
            budget.step()?;
            let Some((kind, body)) = read_stream_object(&mut package)? else {
                continue;
            };
            store.read_object(kind, body, &mut element)?;
        }
        if store.root.is_none() {
            return Err(OneNoteError::Malformed("the package has no section root"));
        }
        Ok(store)
    }

    fn read_object(&mut self, kind: u32, body: &'a [u8], element: &mut ObjectId) -> Result<()> {
        let mut body = Cursor::new(body);
        match kind {
            stream_type::DATA_ELEMENT => *element = ex_guid(&mut body)?,
            stream_type::STORAGE_MANIFEST_ROOT => {
                if ex_guid(&mut body)? == DATA_ROOT {
                    self.root = Some(cell_id(&mut body)?);
                }
            }
            stream_type::CELL_MAPPING => {
                let cell = cell_id(&mut body)?;
                self.cells.insert(cell, ex_guid(&mut body)?);
            }
            stream_type::REVISION_MAPPING => {
                let revision = ex_guid(&mut body)?;
                self.revision_elements.insert(revision, ex_guid(&mut body)?);
            }
            stream_type::CELL_MANIFEST => {
                self.cell_manifests.insert(*element, ex_guid(&mut body)?);
            }
            stream_type::REVISION_MANIFEST => {
                let revision = ex_guid(&mut body)?;
                let base = ex_guid(&mut body)?;
                // The storage index can leave out the mapping of a revision.
                self.revision_elements.entry(revision).or_insert(*element);
                self.revisions.insert(
                    *element,
                    Revision {
                        base,
                        ..Revision::default()
                    },
                );
            }
            stream_type::REVISION_MANIFEST_ROOT => {
                let root = (ex_guid(&mut body)?, ex_guid(&mut body)?);
                self.revision(*element)?.roots.push(root);
            }
            stream_type::OBJECT_GROUP_REFERENCE => {
                let group = ex_guid(&mut body)?;
                self.revision(*element)?.groups.push(group);
            }
            stream_type::OBJECT_DECLARATION => {
                let declaration = (ex_guid(&mut body)?, compact_u64(&mut body)?);
                self.group(*element).declarations.push(Some(declaration));
            }
            stream_type::OBJECT_DATA_BLOB_DECLARATION => self.group(*element).declarations.push(None),
            stream_type::OBJECT_DATA => self.group(*element).data.push(Some(body.take(body.remaining())?)),
            stream_type::OBJECT_DATA_EXCLUDED | stream_type::OBJECT_DATA_BLOB_REFERENCE => {
                self.group(*element).data.push(None);
            }
            _ => {}
        }
        Ok(())
    }

    fn revision(&mut self, element: ObjectId) -> Result<&mut Revision> {
        self.revisions.get_mut(&element).ok_or(OneNoteError::Malformed(
            "a revision entry is outside a revision manifest",
        ))
    }

    fn group(&mut self, element: ObjectId) -> &mut Group<'a> {
        self.groups.entry(element).or_default()
    }

    pub(super) fn root(&self) -> SpaceId {
        self.root.unwrap_or_default()
    }

    pub(super) fn space(&self, id: SpaceId, budget: &mut SecurityBudget) -> Result<Space<'a>> {
        let mut next = self
            .cells
            .get(&id)
            .and_then(|manifest| self.cell_manifests.get(manifest))
            .copied()
            .ok_or(OneNoteError::Malformed("a referenced object space is missing"))?;
        let mut space = Space::default();
        let mut groups = AHashSet::new();
        let mut visited = AHashSet::new();
        // From the current revision to the oldest one it depends on, so the first declaration of an
        // object or a root is the current one.
        while !next.is_nil() {
            budget.step()?;
            if !visited.insert(next) {
                return Err(OneNoteError::Malformed("the revisions depend on each other"));
            }
            let revision = self
                .revision_elements
                .get(&next)
                .and_then(|element| self.revisions.get(element))
                .ok_or(OneNoteError::Malformed("a revision depends on a missing one"))?;
            for (role, object) in &revision.roots {
                if role.guid != REVISION_ROOT {
                    continue;
                }
                if role.value == ENCRYPTION_KEY_ROLE {
                    return Err(OneNoteError::Encrypted);
                }
                space.set_root(role.value, *object);
            }
            // Within a revision the last declaration wins.
            for group in revision.groups.iter().rev() {
                budget.step()?;
                if groups.insert(*group) {
                    let group = self
                        .groups
                        .get(group)
                        .ok_or(OneNoteError::Malformed("a revision refers to a missing object group"))?;
                    read_group(group, id.space, &mut space, budget)?;
                }
            }
            next = revision.base;
        }
        Ok(space)
    }
}

/// Add the objects of a group, unless a later revision already declared them.
fn read_group<'a>(
    group: &Group<'a>,
    space_id: ObjectId,
    space: &mut Space<'a>,
    budget: &mut SecurityBudget,
) -> Result<()> {
    if group.declarations.len() != group.data.len() {
        return Err(OneNoteError::Malformed(
            "an object group does not match its declarations",
        ));
    }
    let mut kinds = AHashMap::new();
    let mut declared = Vec::new();
    for (declaration, data) in group.declarations.iter().zip(&group.data) {
        budget.step()?;
        let Some((id, partition)) = declaration else {
            continue;
        };
        match (*partition, data) {
            // The metadata of an object is its type.
            (PARTITION_METADATA, Some(data)) => {
                let mut data = Cursor::new(data);
                skip_references(&mut data, budget)?;
                compact_u64(&mut data)?;
                kinds.insert(*id, data.u32()?);
            }
            (PARTITION_METADATA, None) => _ = kinds.entry(*id).or_insert(0),
            (PARTITION_OBJECT_DATA, data) => declared.push((*id, *data)),
            _ => {}
        }
    }
    // An incomplete declaration still hides the object of an earlier revision.
    for (id, body) in declared.into_iter().rev() {
        space.objects.entry(id).or_insert(Object {
            kind: kinds.remove(&id).unwrap_or_default(),
            source: match body {
                Some(body) => ObjectSource::Package { body, space: space_id },
                None => ObjectSource::Missing,
            },
        });
    }
    for (id, kind) in kinds {
        space.objects.entry(id).or_insert(Object {
            kind,
            source: ObjectSource::Missing,
        });
    }
    Ok(())
}

fn skip_references(body: &mut Cursor<'_>, budget: &mut SecurityBudget) -> Result<()> {
    for _ in 0..compact_u64(body)? {
        budget.step()?;
        ex_guid(body)?;
    }
    for _ in 0..compact_u64(body)? {
        budget.step()?;
        cell_id(body)?;
    }
    Ok(())
}

/// The parts of an object's data: the objects and the object spaces it refers to, and its property set.
pub(super) struct ObjectParts<'a> {
    pub(super) objects: Vec<ObjectId>,
    pub(super) spaces: Vec<SpaceId>,
    pub(super) data: &'a [u8],
}

pub(super) fn split_object<'a>(
    body: &'a [u8],
    space: ObjectId,
    budget: &mut SecurityBudget,
) -> Result<ObjectParts<'a>> {
    let mut body = Cursor::new(body);
    let mut objects = Vec::new();
    for _ in 0..compact_u64(&mut body)? {
        budget.step()?;
        objects.push(ex_guid(&mut body)?);
    }
    let mut spaces = Vec::new();
    for _ in 0..compact_u64(&mut body)? {
        budget.step()?;
        let cell = cell_id(&mut body)?;
        // A cell of the same object space is a reference to one of its contexts.
        if cell.space != space {
            spaces.push(cell);
        }
    }
    let len = to_usize(compact_u64(&mut body)?)?;
    Ok(ObjectParts {
        objects,
        spaces,
        data: body.take(len)?,
    })
}

/// Read a stream object start with its fields, or `None` for a stream object end.
fn read_stream_object<'a>(cursor: &mut Cursor<'a>) -> Result<Option<(u32, &'a [u8])>> {
    const LONG_LENGTH: u32 = 0x7FFF;
    let first = cursor
        .peek()
        .ok_or(OneNoteError::Malformed("the package ends inside a stream object"))?;
    let (kind, len) = match first & 0b11 {
        0b00 => {
            let header = cursor.u16()?;
            (u32::from(header >> 3 & 0x3F), usize::from(header >> 9))
        }
        0b10 => {
            let header = cursor.u32()?;
            let len = match header >> 17 {
                LONG_LENGTH => to_usize(compact_u64(cursor)?)?,
                len => len as usize,
            };
            (header >> 3 & 0x3FFF, len)
        }
        0b01 => {
            cursor.u8()?;
            return Ok(None);
        }
        _ => {
            cursor.u16()?;
            return Ok(None);
        }
    };
    Ok(Some((kind, cursor.take(len)?)))
}

/// CompactU64 ([MS-FSSHTTPB] 2.2.1.1): the lowest set bit of the first byte selects the width.
fn compact_u64(cursor: &mut Cursor<'_>) -> Result<u64> {
    let first = cursor
        .peek()
        .ok_or(OneNoteError::Malformed("a structure runs past the end of its data"))?;
    match first.trailing_zeros() {
        8 => {
            cursor.u8()?;
            Ok(0)
        }
        7 => {
            cursor.u8()?;
            cursor.u64()
        }
        zeros => {
            let width = zeros + 1;
            Ok(cursor.uint(width as usize)? >> width)
        }
    }
}

/// ExGuid ([MS-FSSHTTPB] 2.2.1.7): the lowest set bit of the first byte selects the width of the value.
fn ex_guid(cursor: &mut Cursor<'_>) -> Result<ObjectId> {
    let first = cursor
        .peek()
        .ok_or(OneNoteError::Malformed("a structure runs past the end of its data"))?;
    let value = match first.trailing_zeros() {
        8 => {
            cursor.u8()?;
            return Ok(ObjectId::NIL);
        }
        2 => u64::from(cursor.u8()? >> 3),
        5 => cursor.uint(2)? >> 6,
        6 => cursor.uint(3)? >> 7,
        7 => {
            cursor.u8()?;
            u64::from(cursor.u32()?)
        }
        _ => return Err(OneNoteError::Malformed("an identifier has an unknown encoding")),
    };
    Ok(ObjectId {
        guid: cursor.guid()?,
        value: value as u32,
    })
}

fn cell_id(cursor: &mut Cursor<'_>) -> Result<SpaceId> {
    Ok(SpaceId {
        context: ex_guid(cursor)?,
        space: ex_guid(cursor)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_incomplete_declaration_hides_the_object_of_an_earlier_revision() {
        let object = ObjectId {
            guid: [1; 16],
            value: 1,
        };
        // No references, then the object type.
        let metadata: &[u8] = &[0, 0, 0, 0x0E, 0, 6, 0];
        let group = |parts: [(u64, Option<&'static [u8]>); 2]| Group {
            declarations: parts.iter().map(|(partition, _)| Some((object, *partition))).collect(),
            data: parts.iter().map(|(_, data)| *data).collect(),
        };
        let complete = [
            (PARTITION_METADATA, Some(metadata)),
            (PARTITION_OBJECT_DATA, Some(&[][..])),
        ];
        let without_data = [(PARTITION_METADATA, Some(metadata)), (PARTITION_OBJECT_DATA, None)];
        let without_type = [(PARTITION_METADATA, None), (PARTITION_OBJECT_DATA, Some(&[][..]))];
        for current in [without_data, without_type] {
            let mut budget = SecurityBudget::with_defaults();
            let mut space = Space::default();
            for parts in [current, complete] {
                read_group(&group(parts), ObjectId::NIL, &mut space, &mut budget).unwrap();
            }
            let result = space.object(object).and_then(|object| object.properties(&mut budget));
            assert!(matches!(
                result,
                Err(OneNoteError::Malformed("an object has no data or no type"))
            ));
        }
    }
}

//! The revision store file OneNote for Windows writes ([MS-ONESTORE] 2.1 to 2.5).
//!
//! The file is a graph of file node lists: the root list names the object spaces, an object space
//! names its revision manifest list, a revision names its object groups, and a group declares
//! objects. The transaction log holds the committed length of every list; nodes after that length
//! belong to a write that never completed.

use super::cursor::{Cursor, ObjectId, to_usize};
use super::property::compact_id;
use super::store::{Object, ObjectSource, Space, SpaceId};
use super::{OneNoteError, Result};
use crate::security::SecurityBudget;
use ahash::{AHashMap, AHashSet};
use std::rc::Rc;

const TRANSACTION_COUNT_OFFSET: usize = 0x60;
const TRANSACTION_LOG_OFFSET: usize = 0xA0;
const FRAGMENT_MAGIC: u64 = 0xA456_7AB1_F5F7_F4C4;
const FRAGMENT_FOOTER: u64 = 0x8BC2_15C3_8233_BA4B;
/// `nextFragment` and `nFooter`.
const FRAGMENT_TRAILER_LEN: usize = 20;
const CHUNK_REFERENCE_LEN: usize = 12;
const TRANSACTION_SENTINEL: u32 = 1;
const DEFAULT_CONTENT_ROLE: u32 = 1;
/// Node header, the narrowest chunk reference, CompactID, JCID, flags and reference count.
const MIN_DECLARATION_LEN: usize = 4 + 3 + 4 + 4 + 1 + 1;
const ENCRYPTED_CONTENT: u16 = 2;

/// FileNodeID values ([MS-ONESTORE] 2.4.3).
mod node_id {
    pub(super) const ROOT_OBJECT_SPACE: u32 = 0x004;
    pub(super) const OBJECT_SPACE_LIST: u32 = 0x008;
    pub(super) const REVISION_MANIFEST_LIST: u32 = 0x010;
    pub(super) const REVISION_START: u32 = 0x01E;
    pub(super) const REVISION_START_WITH_CONTEXT: u32 = 0x01F;
    pub(super) const GLOBAL_ID_TABLE_START: u32 = 0x022;
    pub(super) const GLOBAL_ID_TABLE_ENTRY: u32 = 0x024;
    pub(super) const ROOT_OBJECT: u32 = 0x05A;
    pub(super) const REVISION_ROLE: u32 = 0x05C;
    pub(super) const REVISION_ROLE_AND_CONTEXT: u32 = 0x05D;
    pub(super) const OBJECT: u32 = 0x0A4;
    pub(super) const OBJECT_LARGE_COUNT: u32 = 0x0A5;
    pub(super) const OBJECT_GROUP_LIST: u32 = 0x0B0;
    pub(super) const READ_ONLY_OBJECT: u32 = 0x0C4;
    pub(super) const READ_ONLY_OBJECT_LARGE_COUNT: u32 = 0x0C5;
    pub(super) const CHUNK_TERMINATOR: u32 = 0x0FF;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Chunk {
    offset: usize,
    len: usize,
}

/// A file node: its ID, the chunk it refers to if any, and the fields after the reference.
struct Node<'a> {
    id: u32,
    chunk: Option<Chunk>,
    fields: Cursor<'a>,
}

impl Node<'_> {
    fn chunk(&self) -> Result<Chunk> {
        self.chunk
            .ok_or(OneNoteError::Malformed("a file node lacks its chunk reference"))
    }
}

#[derive(Default)]
struct Revision {
    base: ObjectId,
    encrypted: bool,
    roots: Vec<(u32, ObjectId)>,
    groups: Vec<Chunk>,
}

pub(super) struct DesktopStore<'a> {
    file: &'a [u8],
    /// Committed node count of each file node list.
    committed: AHashMap<u32, u32>,
    root: SpaceId,
    spaces: AHashMap<ObjectId, Chunk>,
}

impl<'a> DesktopStore<'a> {
    pub(super) fn open(file: &'a [u8], budget: &mut SecurityBudget) -> Result<Self> {
        let mut store = Self {
            file,
            committed: AHashMap::new(),
            root: SpaceId::default(),
            spaces: AHashMap::new(),
        };
        let mut header = Cursor::new(file);
        header.take(TRANSACTION_COUNT_OFFSET)?;
        let transactions = header.u32()?;
        header.take(TRANSACTION_LOG_OFFSET - TRANSACTION_COUNT_OFFSET - 4)?;
        let log = read_file_chunk(&mut header)?;
        let root_list =
            read_file_chunk(&mut header)?.ok_or(OneNoteError::Malformed("the file has no root file node list"))?;
        store.read_transaction_log(log, transactions, budget)?;

        for mut node in store.nodes(root_list, budget)? {
            match node.id {
                node_id::ROOT_OBJECT_SPACE => store.root.space = extended_guid(&mut node.fields)?,
                node_id::OBJECT_SPACE_LIST => {
                    let chunk = node.chunk()?;
                    store.spaces.insert(extended_guid(&mut node.fields)?, chunk);
                }
                _ => {}
            }
        }
        Ok(store)
    }

    pub(super) fn root(&self) -> SpaceId {
        self.root
    }

    pub(super) fn space(&self, id: SpaceId, budget: &mut SecurityBudget) -> Result<Space<'a>> {
        let manifest = *self
            .spaces
            .get(&id.space)
            .ok_or(OneNoteError::Malformed("a referenced object space is missing"))?;
        // Only the last revision manifest list of an object space is in use.
        let revisions = self
            .nodes(manifest, budget)?
            .into_iter()
            .rfind(|node| node.id == node_id::REVISION_MANIFEST_LIST)
            .ok_or(OneNoteError::Malformed("an object space has no revisions"))?
            .chunk()?;
        let (revisions, current) = self.revisions(revisions, id.context, budget)?;

        let mut space = Space::default();
        let mut groups = AHashSet::new();
        let mut visited = AHashSet::new();
        let mut next = current;
        // From the current revision to the oldest one it depends on, so the first declaration of an
        // object or a root is the current one.
        while !next.is_nil() {
            budget.step()?;
            if !visited.insert(next) {
                return Err(OneNoteError::Malformed("the revisions depend on each other"));
            }
            let revision = revisions
                .get(&next)
                .ok_or(OneNoteError::Malformed("a revision depends on a missing one"))?;
            if revision.encrypted {
                return Err(OneNoteError::Encrypted);
            }
            for (role, root) in &revision.roots {
                space.set_root(*role, *root);
            }
            // Within a revision the last declaration wins.
            for group in revision.groups.iter().rev() {
                if groups.insert(group.offset) {
                    self.read_group(*group, &mut space, budget)?;
                }
            }
            next = revision.base;
        }
        Ok(space)
    }

    /// Every revision of a manifest list, and the current one for the default content role in `context`.
    fn revisions(
        &self,
        list: Chunk,
        context: ObjectId,
        budget: &mut SecurityBudget,
    ) -> Result<(AHashMap<ObjectId, Revision>, ObjectId)> {
        let mut revisions: AHashMap<ObjectId, Revision> = AHashMap::new();
        let mut open = ObjectId::NIL;
        let mut current = None;
        for mut node in self.nodes(list, budget)? {
            let fields = &mut node.fields;
            match node.id {
                node_id::REVISION_START | node_id::REVISION_START_WITH_CONTEXT => {
                    open = extended_guid(fields)?;
                    let base = extended_guid(fields)?;
                    let role = fields.u32()?;
                    let encrypted = fields.u16()? == ENCRYPTED_CONTENT;
                    let revision_context = if node.id == node_id::REVISION_START_WITH_CONTEXT {
                        extended_guid(fields)?
                    } else {
                        ObjectId::NIL
                    };
                    let revision = Revision {
                        base,
                        encrypted,
                        ..Revision::default()
                    };
                    revisions.insert(open, revision);
                    if role == DEFAULT_CONTENT_ROLE && revision_context == context {
                        current = Some(open);
                    }
                }
                // A later declaration for the same role and context replaces the earlier one.
                node_id::REVISION_ROLE | node_id::REVISION_ROLE_AND_CONTEXT => {
                    let revision = extended_guid(fields)?;
                    let role = fields.u32()?;
                    let revision_context = if node.id == node_id::REVISION_ROLE_AND_CONTEXT {
                        extended_guid(fields)?
                    } else {
                        ObjectId::NIL
                    };
                    if role == DEFAULT_CONTENT_ROLE && revision_context == context {
                        current = Some(revision);
                    }
                }
                node_id::ROOT_OBJECT => {
                    let root = extended_guid(fields)?;
                    let role = fields.u32()?;
                    if let Some(revision) = revisions.get_mut(&open) {
                        revision.roots.push((role, root));
                    }
                }
                node_id::OBJECT_GROUP_LIST => {
                    let chunk = node.chunk()?;
                    if let Some(revision) = revisions.get_mut(&open) {
                        revision.groups.push(chunk);
                    }
                }
                _ => {}
            }
        }
        let current = current.ok_or(OneNoteError::Malformed("an object space has no current revision"))?;
        Ok((revisions, current))
    }

    /// Add the objects a group declares, unless a later revision already declared them.
    fn read_group(&self, list: Chunk, space: &mut Space<'a>, budget: &mut SecurityBudget) -> Result<()> {
        let nodes = self.nodes(list, budget)?;
        let mut table = AHashMap::new();
        let mut declared = Vec::new();
        for mut node in nodes {
            match node.id {
                node_id::GLOBAL_ID_TABLE_START => table.clear(),
                node_id::GLOBAL_ID_TABLE_ENTRY => {
                    let index = node.fields.u32()?;
                    table.insert(index, node.fields.guid()?);
                }
                node_id::OBJECT
                | node_id::OBJECT_LARGE_COUNT
                | node_id::READ_ONLY_OBJECT
                | node_id::READ_ONLY_OBJECT_LARGE_COUNT => {
                    let compact = node.fields.u32()?;
                    let kind = node.fields.u32()?;
                    let data = node.chunk.map(|chunk| self.bytes(chunk)).transpose()?;
                    declared.push((compact, kind, data));
                }
                _ => {}
            }
        }
        // Lists can share fragments. Declarations that do not fit in the file are repeats of others.
        if space.objects.len().saturating_add(declared.len()) > self.file.len() / MIN_DECLARATION_LEN {
            return Err(OneNoteError::Malformed(
                "object groups declare more objects than the file holds",
            ));
        }
        let table = Rc::new(table);
        for (compact, kind, data) in declared.into_iter().rev() {
            let id =
                compact_id(&table, compact).ok_or(OneNoteError::Malformed("an object has an unknown identifier"))?;
            space.objects.entry(id).or_insert_with(|| Object {
                kind,
                source: match data {
                    Some(data) => ObjectSource::Desktop {
                        data,
                        table: Rc::clone(&table),
                    },
                    None => ObjectSource::Missing,
                },
            });
        }
        Ok(())
    }

    fn bytes(&self, chunk: Chunk) -> Result<&'a [u8]> {
        chunk
            .offset
            .checked_add(chunk.len)
            .and_then(|end| self.file.get(chunk.offset..end))
            .ok_or(OneNoteError::Malformed("a chunk reference points outside the file"))
    }

    /// The committed nodes of a file node list, across its fragments.
    fn nodes(&self, list: Chunk, budget: &mut SecurityBudget) -> Result<Vec<Node<'a>>> {
        let mut nodes = Vec::new();
        let mut next = Some(list);
        let mut sequence = 0;
        let mut identity = None;
        let mut left = 0;
        while let Some(chunk) = next {
            budget.step()?;
            let bytes = self.bytes(chunk)?;
            let (body, trailer) = bytes
                .len()
                .checked_sub(FRAGMENT_TRAILER_LEN)
                .map(|at| bytes.split_at(at))
                .ok_or(OneNoteError::Malformed("a file node list fragment is too short"))?;
            let mut body = Cursor::new(body);
            if body.u64()? != FRAGMENT_MAGIC {
                return Err(OneNoteError::Malformed(
                    "a file node list fragment has a wrong signature",
                ));
            }
            let mut trailer = Cursor::new(trailer);
            let following = read_file_chunk(&mut trailer)?;
            if trailer.u64()? != FRAGMENT_FOOTER {
                return Err(OneNoteError::Malformed("a file node list fragment has a wrong footer"));
            }
            let list_id = body.u32()?;
            // The sequence number rises along the chain, so a chain that loops ends here.
            if *identity.get_or_insert(list_id) != list_id || body.u32()? != sequence {
                return Err(OneNoteError::Malformed(
                    "the fragments of a file node list are out of order",
                ));
            }
            if sequence == 0 {
                left = *self.committed.get(&list_id).ok_or(OneNoteError::Malformed(
                    "the transaction log does not list a file node list",
                ))?;
            }
            while left > 0 && body.remaining() >= 4 {
                budget.step()?;
                let Some(node) = read_node(&mut body)? else { break };
                nodes.push(node);
                left -= 1;
            }
            next = following.filter(|_| left > 0);
            sequence += 1;
        }
        if left > 0 {
            return Err(OneNoteError::Malformed(
                "a file node list holds fewer nodes than were committed",
            ));
        }
        Ok(nodes)
    }

    /// Keep the last committed length of each list. Entries after the last committed transaction are ignored.
    fn read_transaction_log(
        &mut self,
        log: Option<Chunk>,
        transactions: u32,
        budget: &mut SecurityBudget,
    ) -> Result<()> {
        let mut next = log;
        let mut left = transactions;
        let mut pending = Vec::new();
        while let Some(chunk) = next.filter(|_| left > 0) {
            budget.step()?;
            let bytes = self.bytes(chunk)?;
            let (entries, reference) = bytes
                .len()
                .checked_sub(CHUNK_REFERENCE_LEN)
                .map(|at| bytes.split_at(at))
                .ok_or(OneNoteError::Malformed("a transaction log fragment is too short"))?;
            let mut entries = Cursor::new(entries);
            while left > 0 && entries.remaining() >= 8 {
                budget.step()?;
                let list = entries.u32()?;
                let count = entries.u32()?;
                if list == TRANSACTION_SENTINEL {
                    self.committed.extend(pending.drain(..));
                    left -= 1;
                } else {
                    pending.push((list, count));
                }
            }
            next = read_file_chunk(&mut Cursor::new(reference))?;
        }
        if transactions == 0 || left > 0 {
            return Err(OneNoteError::Malformed("the transaction log is incomplete"));
        }
        Ok(())
    }
}

/// Read a file node, or `None` at the end of the fragment's nodes.
fn read_node<'a>(body: &mut Cursor<'a>) -> Result<Option<Node<'a>>> {
    const HEADER_LEN: usize = 4;
    let header = body.u32()?;
    let id = header & 0x3FF;
    if id == 0 || id == node_id::CHUNK_TERMINATOR {
        return Ok(None);
    }
    let size = (header >> 10 & 0x1FFF) as usize;
    let len = size
        .checked_sub(HEADER_LEN)
        .ok_or(OneNoteError::Malformed("a file node is shorter than its header"))?;
    let mut fields = Cursor::new(body.take(len)?);
    let base_type = header >> 27 & 0xF;
    let chunk = if base_type == 0 {
        None
    } else {
        let (offset_width, offset_unit) = [(8, 1), (4, 1), (2, 8), (4, 8)][(header >> 23 & 3) as usize];
        let (len_width, len_unit) = [(4, 1), (8, 1), (1, 8), (2, 8)][(header >> 25 & 3) as usize];
        read_chunk(&mut fields, (offset_width, offset_unit), (len_width, len_unit))?
    };
    Ok(Some(Node { id, chunk, fields }))
}

/// Read a chunk reference. `None` when it is nil (every offset bit set) or empty.
fn read_chunk(cursor: &mut Cursor<'_>, offset: (usize, u64), len: (usize, u64)) -> Result<Option<Chunk>> {
    let raw_offset = cursor.uint(offset.0)?;
    let raw_len = cursor.uint(len.0)?;
    if raw_offset == u64::MAX >> (64 - 8 * offset.0) || raw_len == 0 {
        return Ok(None);
    }
    Ok(Some(Chunk {
        offset: to_usize(raw_offset.saturating_mul(offset.1))?,
        len: to_usize(raw_len.saturating_mul(len.1))?,
    }))
}

/// Read a FileChunkReference64x32, the form used outside file nodes.
fn read_file_chunk(cursor: &mut Cursor<'_>) -> Result<Option<Chunk>> {
    read_chunk(cursor, (8, 1), (4, 1))
}

fn extended_guid(cursor: &mut Cursor<'_>) -> Result<ObjectId> {
    Ok(ObjectId {
        guid: cursor.guid()?,
        value: cursor.u32()?,
    })
}

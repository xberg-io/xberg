//! Property sets of an object ([MS-ONESTORE] 2.6.1, 2.6.6 and 2.6.7).

use super::cursor::{Cursor, ObjectId};
use super::store::{References, SpaceId};
use super::{OneNoteError, Result, nested};
use crate::security::SecurityBudget;

const PROPERTY_ID_MASK: u32 = 0x03FF_FFFF;
const STREAM_COUNT_MASK: u32 = 0x00FF_FFFF;
/// Sections nest property sets a few levels deep. The cap bounds the stack.
const MAX_SET_DEPTH: usize = 32;

#[derive(Debug)]
enum Value<'a> {
    Bool(bool),
    Bytes(&'a [u8]),
    Objects(Vec<ObjectId>),
    Spaces(Vec<SpaceId>),
}

/// The top-level properties the page reader can use. Other types are skipped by size.
#[derive(Debug, Default)]
pub(super) struct PropertySet<'a> {
    values: Vec<(u32, Value<'a>)>,
}

impl<'a> PropertySet<'a> {
    fn get(&self, id: u32) -> Option<&Value<'a>> {
        self.values.iter().find(|(key, _)| *key == id).map(|(_, value)| value)
    }

    pub(super) fn bool(&self, id: u32) -> bool {
        match self.get(id) {
            Some(Value::Bool(value)) => *value,
            // [MS-ONE] 2.1.12 gives some Boolean properties an identifier with a length-prefixed type.
            Some(Value::Bytes(bytes)) => bytes.iter().any(|byte| *byte != 0),
            _ => false,
        }
    }

    pub(super) fn bytes(&self, id: u32) -> Option<&'a [u8]> {
        match self.get(id) {
            Some(Value::Bytes(bytes)) => Some(bytes),
            _ => None,
        }
    }

    pub(super) fn objects(&self, id: u32) -> &[ObjectId] {
        match self.get(id) {
            Some(Value::Objects(ids)) => ids,
            _ => &[],
        }
    }

    pub(super) fn spaces(&self, id: u32) -> &[SpaceId] {
        match self.get(id) {
            Some(Value::Spaces(ids)) => ids,
            _ => &[],
        }
    }
}

/// One of the CompactID arrays before the property set. Properties consume it in order.
struct IdStream<'a> {
    ids: Cursor<'a>,
    next: usize,
}

impl<'a> IdStream<'a> {
    const EMPTY: Self = Self {
        ids: Cursor::EMPTY,
        next: 0,
    };

    /// The stream and its header flags: whether an object-space stream and context streams follow.
    fn read(cursor: &mut Cursor<'a>) -> Result<(Self, u32)> {
        let header = cursor.u32()?;
        let bytes = cursor.take(4 * (header & STREAM_COUNT_MASK) as usize)?;
        let stream = Self {
            ids: Cursor::new(bytes),
            next: 0,
        };
        Ok((stream, header))
    }

    /// The next CompactID and its position in the stream.
    fn take(&mut self, budget: &mut SecurityBudget) -> Result<(usize, u32)> {
        budget.step()?;
        let id = self.ids.u32()?;
        let index = self.next;
        self.next += 1;
        Ok((index, id))
    }
}

struct Parser<'a, 'r> {
    data: Cursor<'a>,
    objects: IdStream<'a>,
    spaces: IdStream<'a>,
    contexts: IdStream<'a>,
    references: &'r References<'r>,
}

pub(super) fn parse_property_set<'a>(
    data: &'a [u8],
    references: &References<'_>,
    budget: &mut SecurityBudget,
) -> Result<PropertySet<'a>> {
    const NO_SPACE_STREAM: u32 = 1 << 31;
    const HAS_CONTEXT_STREAM: u32 = 1 << 30;

    let mut data = Cursor::new(data);
    let (objects, header) = IdStream::read(&mut data)?;
    let mut spaces = IdStream::EMPTY;
    let mut contexts = IdStream::EMPTY;
    if header & NO_SPACE_STREAM == 0 {
        let (stream, header) = IdStream::read(&mut data)?;
        spaces = stream;
        if header & HAS_CONTEXT_STREAM != 0 {
            contexts = IdStream::read(&mut data)?.0;
        }
    }
    let mut parser = Parser {
        data,
        objects,
        spaces,
        contexts,
        references,
    };
    let mut set = PropertySet::default();
    parser.set(Some(&mut set), 0, budget)?;
    Ok(set)
}

impl<'a> Parser<'a, '_> {
    /// Read one property set. Nested sets pass no `output`, but still consume the shared ID streams.
    fn set(
        &mut self,
        mut output: Option<&mut PropertySet<'a>>,
        depth: usize,
        budget: &mut SecurityBudget,
    ) -> Result<()> {
        if depth > MAX_SET_DEPTH {
            return Err(OneNoteError::Malformed("property sets are nested too deeply"));
        }
        let count = usize::from(self.data.u16()?);
        let mut ids = Cursor::new(self.data.take(4 * count)?);
        while ids.remaining() > 0 {
            budget.step()?;
            let property = ids.u32()?;
            let value = nested(budget, |budget| self.value(property, depth, budget))?;
            if let (Some(output), Some(value)) = (output.as_deref_mut(), value) {
                output.values.push((property & PROPERTY_ID_MASK, value));
            }
        }
        Ok(())
    }

    fn value(&mut self, property: u32, depth: usize, budget: &mut SecurityBudget) -> Result<Option<Value<'a>>> {
        match (property >> 26) & 0x1F {
            0x01 => {}
            0x02 => return Ok(Some(Value::Bool(property >> 31 == 1))),
            0x03 => _ = self.data.take(1)?,
            0x04 => _ = self.data.take(2)?,
            0x05 => _ = self.data.take(4)?,
            0x06 => _ = self.data.take(8)?,
            0x07 => {
                let len = self.data.len_u32()?;
                return Ok(Some(Value::Bytes(self.data.take(len)?)));
            }
            0x08 => return Ok(Some(Value::Objects(self.object_ids(1, budget)?))),
            0x09 => {
                let count = self.data.u32()?;
                return Ok(Some(Value::Objects(self.object_ids(count, budget)?)));
            }
            0x0A => return Ok(Some(Value::Spaces(self.space_ids(1, budget)?))),
            0x0B => {
                let count = self.data.u32()?;
                return Ok(Some(Value::Spaces(self.space_ids(count, budget)?)));
            }
            0x0C => _ = self.contexts.take(budget)?,
            0x0D => {
                for _ in 0..self.data.u32()? {
                    self.contexts.take(budget)?;
                }
            }
            0x10 => {
                let count = self.data.u32()?;
                if count > 0 {
                    let element = self.data.u32()?;
                    if (element >> 26) & 0x1F != 0x11 {
                        return Err(OneNoteError::Malformed("a property array holds an unknown type"));
                    }
                }
                for _ in 0..count {
                    budget.step()?;
                    self.set(None, depth + 1, budget)?;
                }
            }
            0x11 => self.set(None, depth + 1, budget)?,
            _ => return Err(OneNoteError::Malformed("a property has an unknown type")),
        }
        Ok(None)
    }

    fn object_ids(&mut self, count: u32, budget: &mut SecurityBudget) -> Result<Vec<ObjectId>> {
        let mut ids = Vec::new();
        for _ in 0..count {
            let (index, compact) = self.objects.take(budget)?;
            let id = match self.references {
                References::Table(table) => compact_id(table, compact),
                References::Listed { objects, .. } => objects.get(index).copied(),
            };
            let id = id.unwrap_or(ObjectId::UNRESOLVED);
            ids.extend(Some(id).filter(|id| !id.is_nil()));
        }
        Ok(ids)
    }

    fn space_ids(&mut self, count: u32, budget: &mut SecurityBudget) -> Result<Vec<SpaceId>> {
        let mut ids = Vec::new();
        for _ in 0..count {
            let (index, compact) = self.spaces.take(budget)?;
            let id = match self.references {
                References::Table(table) => compact_id(table, compact).map(|space| SpaceId {
                    context: ObjectId::NIL,
                    space,
                }),
                References::Listed { spaces, .. } => spaces.get(index).copied(),
            };
            let id = id.unwrap_or(SpaceId {
                context: ObjectId::NIL,
                space: ObjectId::UNRESOLVED,
            });
            ids.extend(Some(id).filter(|id| !id.space.is_nil()));
        }
        Ok(ids)
    }
}

/// Expand a CompactID: an 8-bit value and a 24-bit index into the identification table. `None` when
/// the table has no such entry.
pub(super) fn compact_id(table: &ahash::AHashMap<u32, [u8; 16]>, compact: u32) -> Option<ObjectId> {
    match table.get(&(compact >> 8)) {
        Some(guid) => Some(ObjectId {
            guid: *guid,
            value: compact & 0xFF,
        }),
        None => (compact == 0).then_some(ObjectId::NIL),
    }
}

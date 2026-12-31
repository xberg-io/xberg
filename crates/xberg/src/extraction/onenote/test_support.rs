//! Writes small OneNote sections, in the encoding of OneNote for Windows, for tests.

use crate::core::mime::ONENOTE_SECTION_MAGIC;

const HEADER_LEN: usize = 1024;
const NIL_REFERENCE: [u8; 12] = [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0];
const ROOT_SPACE: u8 = 1;
const FIRST_PAGE_SPACE: u8 = 0x10;
const DEFAULT_CONTENT: u32 = 1;
const METADATA: u32 = 2;

/// Content of a page. Every text is an outline element of its own.
#[derive(Clone)]
pub(crate) enum Item {
    Text(&'static str),
    /// A text the current revision replaced. The file keeps both.
    Edited {
        old: &'static str,
        new: &'static str,
    },
    Bullet(&'static str, Vec<Item>),
    Number(&'static str, Vec<Item>),
    Table(Vec<Vec<&'static str>>),
    /// A reference to an object that is not in the file.
    Missing,
}

#[derive(Clone, Default)]
pub(crate) struct PageSpec {
    pub(crate) title: &'static str,
    pub(crate) items: Vec<Item>,
    /// Text of a version history copy, declared after the current revision in another context.
    pub(crate) history: Option<&'static str>,
    pub(crate) deleted: bool,
    pub(crate) encrypted: bool,
    /// Make the base revision depend on the current one.
    pub(crate) revision_loop: bool,
}

/// Properties by number, with their type bits.
pub(crate) enum Value {
    Objects(Vec<u32>),
    Spaces(Vec<u32>),
    Bytes(Vec<u8>),
    True,
    /// A property set nested this many levels deep.
    Nested(usize),
}

pub(crate) struct ObjectSpec {
    id: u32,
    kind: u32,
    data: Vec<u8>,
}

struct RevisionSpec {
    id: u32,
    base: u32,
    context: u32,
    encrypted: bool,
    objects: Vec<ObjectSpec>,
}

#[derive(Default)]
struct Writer {
    file: Vec<u8>,
    lists: Vec<(u32, u32)>,
}

pub(crate) fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

fn id(guid: u8, value: u32) -> Vec<u8> {
    let mut out = vec![guid; 16];
    out.extend(value.to_le_bytes());
    out
}

fn revision_id(value: u32) -> Vec<u8> {
    if value == 0 { vec![0; 20] } else { id(0xEE, value) }
}

/// A CompactID. Table entry 0 is the object space itself; entry `n` is page space `n`.
fn compact(entry: u32, value: u32) -> u32 {
    entry << 8 | value
}

pub(crate) fn property_set(properties: &[(u32, Value)]) -> Vec<u8> {
    let (mut objects, mut spaces) = (Vec::<u32>::new(), Vec::<u32>::new());
    let (mut ids, mut data) = (Vec::new(), Vec::new());
    for (property, value) in properties {
        let (kind, flag) = match value {
            Value::Objects(_) => (0x09, 0),
            Value::Spaces(_) => (0x0B, 0),
            Value::Bytes(_) => (0x07, 0),
            Value::True => (0x02, 1),
            Value::Nested(_) => (0x11, 0),
        };
        ids.extend((property | kind << 26 | flag << 31).to_le_bytes());
        match value {
            Value::Objects(list) => {
                data.extend((list.len() as u32).to_le_bytes());
                objects.extend(list);
            }
            Value::Spaces(list) => {
                data.extend((list.len() as u32).to_le_bytes());
                spaces.extend(list);
            }
            Value::Bytes(bytes) => {
                data.extend((bytes.len() as u32).to_le_bytes());
                data.extend(bytes);
            }
            Value::True => {}
            Value::Nested(levels) => {
                for _ in 1..*levels {
                    data.extend(1_u16.to_le_bytes());
                    data.extend((0x11_u32 << 26).to_le_bytes());
                }
                data.extend(0_u16.to_le_bytes());
            }
        }
    }
    let no_spaces = u32::from(spaces.is_empty()) << 31;
    let mut out = (objects.len() as u32 | no_spaces).to_le_bytes().to_vec();
    out.extend(objects.iter().flat_map(|id| id.to_le_bytes()));
    if !spaces.is_empty() {
        out.extend((spaces.len() as u32).to_le_bytes());
        out.extend(spaces.iter().flat_map(|id| id.to_le_bytes()));
    }
    out.extend((properties.len() as u16).to_le_bytes());
    out.extend(ids);
    out.extend(data);
    out
}

impl ObjectSpec {
    pub(crate) fn without_data(id: u32, kind: u32) -> Self {
        Self {
            id,
            kind,
            data: Vec::new(),
        }
    }
}

pub(crate) fn object(id: u32, kind: u32, properties: &[(u32, Value)]) -> ObjectSpec {
    ObjectSpec {
        id,
        kind,
        data: property_set(properties),
    }
}

impl Writer {
    fn chunk(&mut self, bytes: &[u8]) -> (u32, u32) {
        self.file.resize(self.file.len().next_multiple_of(8), 0);
        let offset = self.file.len() as u32;
        self.file.extend(bytes);
        (offset, bytes.len() as u32)
    }

    fn list(&mut self, nodes: &[Vec<u8>]) -> (u32, u32) {
        let list_id = 0x10 + self.lists.len() as u32;
        self.lists.push((list_id, nodes.len() as u32));
        let mut bytes = 0xA456_7AB1_F5F7_F4C4_u64.to_le_bytes().to_vec();
        bytes.extend(list_id.to_le_bytes());
        bytes.extend(0_u32.to_le_bytes());
        bytes.extend(nodes.concat());
        bytes.extend(NIL_REFERENCE);
        bytes.extend(0x8BC2_15C3_8233_BA4B_u64.to_le_bytes());
        self.chunk(&bytes)
    }

    fn object_space(&mut self, space: u8, revisions: Vec<RevisionSpec>) -> (u32, u32) {
        let mut nodes = vec![node(0x014, None, &[id(space, 1), vec![0; 4]].concat())];
        for revision in revisions {
            let mut fields = [revision_id(revision.id), revision_id(revision.base)].concat();
            fields.extend(DEFAULT_CONTENT.to_le_bytes());
            fields.extend((if revision.encrypted { 2_u16 } else { 0 }).to_le_bytes());
            if revision.context == 0 {
                nodes.push(node(0x01E, None, &fields));
            } else {
                fields.extend(id(0xCC, revision.context));
                nodes.push(node(0x01F, None, &fields));
            }
            let mut group = vec![node(0x0B4, None, &id(0xAA, revision.id)), node(0x022, None, &[])];
            for entry in 0..8_u8 {
                let guid = if entry == 0 { space } else { FIRST_PAGE_SPACE + entry };
                let mut fields = u32::from(entry).to_le_bytes().to_vec();
                fields.extend([guid; 16]);
                group.push(node(0x024, None, &fields));
            }
            group.push(node(0x028, None, &[]));
            let has_metadata = revision.objects.iter().any(|object| object.id == 2);
            for object in revision.objects {
                let chunk = self.chunk(&object.data);
                let mut fields = object.id.to_le_bytes().to_vec();
                fields.extend(object.kind.to_le_bytes());
                fields.extend([1, 1]);
                group.push(node(0x0A4, Some(chunk), &fields));
            }
            group.push(node(0x0B8, None, &[]));
            let group = self.list(&group);
            nodes.push(node(0x0B0, Some(group), &id(0xAA, revision.id)));
            nodes.push(node(
                0x05A,
                None,
                &[id(space, 1), DEFAULT_CONTENT.to_le_bytes().to_vec()].concat(),
            ));
            if has_metadata {
                nodes.push(node(
                    0x05A,
                    None,
                    &[id(space, 2), METADATA.to_le_bytes().to_vec()].concat(),
                ));
            }
            nodes.push(node(0x01C, None, &[]));
        }
        let manifests = self.list(&nodes);
        self.list(&[node(0x00C, None, &id(space, 1)), node(0x010, Some(manifests), &[])])
    }

    fn finish(mut self, spaces: &[(u8, (u32, u32))]) -> Vec<u8> {
        let mut root = vec![node(0x004, None, &id(ROOT_SPACE, 1))];
        root.extend(
            spaces
                .iter()
                .map(|(space, chunk)| node(0x008, Some(*chunk), &id(*space, 1))),
        );
        let root = self.list(&root);
        let mut log: Vec<u8> = self
            .lists
            .iter()
            .flat_map(|(list, count)| [list.to_le_bytes(), count.to_le_bytes()])
            .flatten()
            .collect();
        log.extend([1, 0, 0, 0, 0, 0, 0, 0]);
        log.extend(NIL_REFERENCE);
        let log = self.chunk(&log);
        let mut write = |at: usize, bytes: &[u8]| self.file[at..at + bytes.len()].copy_from_slice(bytes);
        write(0, &ONENOTE_SECTION_MAGIC);
        write(16, &[0xF1; 16]);
        write(
            48,
            &[
                0x3F, 0xDD, 0x9A, 0x10, 0x1B, 0x91, 0xF5, 0x49, 0xA5, 0xD0, 0x17, 0x91, 0xED, 0xC8, 0xAE, 0xD8,
            ],
        );
        write(0x60, &1_u32.to_le_bytes());
        for (at, (offset, len)) in [(0xA0, log), (0xAC, root)] {
            write(at, &u64::from(offset).to_le_bytes());
            write(at + 8, &len.to_le_bytes());
        }
        let len = self.file.len() as u64;
        self.file[0xC4..0xCC].copy_from_slice(&len.to_le_bytes());
        self.file
    }
}

/// A file node with 4-byte chunk offsets and lengths.
fn node(id: u32, chunk: Option<(u32, u32)>, fields: &[u8]) -> Vec<u8> {
    let reference: Vec<u8> = chunk
        .iter()
        .flat_map(|(offset, len)| [offset.to_le_bytes(), len.to_le_bytes()])
        .flatten()
        .collect();
    let size = (4 + reference.len() + fields.len()) as u32;
    // 1 refers to data, 2 to a file node list.
    let base_type = match id {
        0x008 | 0x010 | 0x0B0 => 2,
        _ => u32::from(chunk.is_some()),
    };
    let header = id | size << 10 | 1 << 23 | base_type << 27 | 1 << 31;
    [header.to_le_bytes().to_vec(), reference, fields.to_vec()].concat()
}

/// The objects of a page: 1 is the manifest, 2 the metadata, 3 the page node.
struct PageObjects {
    base: Vec<ObjectSpec>,
    edits: Vec<ObjectSpec>,
    next: u32,
}

impl PageObjects {
    fn add(&mut self, kind: u32, properties: &[(u32, Value)]) -> u32 {
        let id = self.next;
        self.next += 1;
        self.base.push(object(id, kind, properties));
        id
    }

    fn text(&mut self, text: &str) -> u32 {
        self.add(0x0006_000E, &[(0x1C22, Value::Bytes(utf16(text)))])
    }

    fn element(&mut self, content: u32, children: Vec<u32>, format: Option<&str>) -> u32 {
        let mut properties = vec![(0x1C1F, Value::Objects(vec![content]))];
        if !children.is_empty() {
            properties.push((0x1C20, Value::Objects(children)));
        }
        if let Some(format) = format {
            let list = self.add(0x0006_0012, &[(0x1C1A, Value::Bytes(utf16(format)))]);
            properties.push((0x1C26, Value::Objects(vec![list])));
        }
        self.add(0x0006_000D, &properties)
    }

    fn items(&mut self, items: &[Item]) -> Vec<u32> {
        items.iter().map(|item| self.item(item)).collect()
    }

    fn item(&mut self, item: &Item) -> u32 {
        match item {
            Item::Text(text) => {
                let text = self.text(text);
                self.element(text, Vec::new(), None)
            }
            Item::Edited { old, new } => {
                let text = self.text(old);
                self.edits
                    .push(object(text, 0x0006_000E, &[(0x1C22, Value::Bytes(utf16(new)))]));
                self.element(text, Vec::new(), None)
            }
            Item::Missing => 0xFF,
            Item::Bullet(text, children) => self.list_item(text, children, "\u{1}•"),
            Item::Number(text, children) => self.list_item(text, children, "\u{3}\u{FFFD}\u{0}."),
            Item::Table(rows) => {
                let rows = rows
                    .iter()
                    .map(|row| {
                        let cells = row
                            .iter()
                            .map(|cell| {
                                let content = self.item(&Item::Text(cell));
                                self.add(0x0006_0024, &[(0x1C20, Value::Objects(vec![content]))])
                            })
                            .collect();
                        self.add(0x0006_0023, &[(0x1C20, Value::Objects(cells))])
                    })
                    .collect();
                let table = self.add(0x0006_0022, &[(0x1C20, Value::Objects(rows))]);
                self.element(table, Vec::new(), None)
            }
        }
    }

    fn list_item(&mut self, text: &str, children: &[Item], format: &str) -> u32 {
        let children = self.items(children);
        let text = self.text(text);
        self.element(text, children, Some(format))
    }
}

fn page_revisions(page: &PageSpec) -> Vec<RevisionSpec> {
    let mut objects = PageObjects {
        base: Vec::new(),
        edits: Vec::new(),
        next: 4,
    };
    let title = objects.item(&Item::Text(page.title));
    let title = objects.add(0x0006_000C, &[(0x1C20, Value::Objects(vec![title]))]);
    let title = objects.add(0x0006_002C, &[(0x1C20, Value::Objects(vec![title]))]);
    let items = objects.items(&page.items);
    let outline = objects.add(0x0006_000C, &[(0x1C20, Value::Objects(items))]);
    let mut base = objects.base;
    base.push(object(1, 0x0006_0037, &[(0x1C1F, Value::Objects(vec![3]))]));
    let metadata = if page.deleted {
        vec![(0x1DE9, Value::Bytes(vec![1]))]
    } else {
        Vec::new()
    };
    base.push(object(2, 0x0002_0030, &metadata));
    base.push(object(
        3,
        0x0006_000B,
        &[
            (0x1D5F, Value::Objects(vec![title])),
            (0x1C20, Value::Objects(vec![outline])),
        ],
    ));
    let mut revisions = vec![RevisionSpec {
        id: 1,
        base: if page.revision_loop { 2 } else { 0 },
        context: 0,
        encrypted: page.encrypted,
        objects: base,
    }];
    if !objects.edits.is_empty() || page.revision_loop {
        revisions.push(RevisionSpec {
            id: 2,
            base: 1,
            context: 0,
            encrypted: page.encrypted,
            objects: objects.edits,
        });
    }
    if let Some(text) = page.history {
        let copy = PageSpec {
            title: page.title,
            items: vec![Item::Text(text)],
            ..PageSpec::default()
        };
        revisions.extend(page_revisions(&copy).into_iter().map(|revision| RevisionSpec {
            id: 3,
            context: 1,
            ..revision
        }));
    }
    revisions
}

/// A section of at most seven pages.
pub(crate) fn section(pages: &[PageSpec]) -> Vec<u8> {
    let pages = pages.iter().map(page_revisions).collect();
    write_section(pages)
}

/// A section with one page made of these objects. Object 1 is the page manifest.
pub(crate) fn section_with_objects(objects: Vec<ObjectSpec>) -> Vec<u8> {
    write_section(vec![vec![RevisionSpec {
        id: 1,
        base: 0,
        context: 0,
        encrypted: false,
        objects,
    }]])
}

fn write_section(pages: Vec<Vec<RevisionSpec>>) -> Vec<u8> {
    let mut writer = Writer {
        file: vec![0; HEADER_LEN],
        lists: Vec::new(),
    };
    let references = (1..=pages.len() as u32).map(|entry| compact(entry, 1)).collect();
    let root = RevisionSpec {
        id: 1,
        base: 0,
        context: 0,
        encrypted: false,
        objects: vec![
            object(1, 0x0006_0007, &[(0x1C20, Value::Objects(vec![3]))]),
            object(3, 0x0006_0008, &[(0x1D63, Value::Spaces(references))]),
        ],
    };
    let mut spaces = vec![(ROOT_SPACE, writer.object_space(ROOT_SPACE, vec![root]))];
    for (page, entry) in pages.into_iter().zip(1..) {
        let space = FIRST_PAGE_SPACE + entry;
        spaces.push((space, writer.object_space(space, page)));
    }
    writer.finish(&spaces)
}

"""Generate the Outlook data files with known text (#5763).

Run from any directory: python3 generate_mailbox.py

All names, addresses and text are made up here, so the files can be redistributed. The bytes follow
[MS-PST] in its Unicode variant and are the same on every run. `readpst` from libpst reads both files.
"""

import pathlib
import struct
import uuid
import zlib

BLOCK_ALIGN = 64
PAGE_SIZE = 512
AMAP_OFFSET = 0x4400
FIRST_BLOCK = 0x4800
# One allocation map page covers this many bytes, itself included.
AMAP_SPAN = 496 * 8 * BLOCK_ALIGN
PAGE_BBT, PAGE_NBT, PAGE_PMAP, PAGE_AMAP = 0x80, 0x81, 0x83, 0x84

INT32, BOOL, UNICODE, TIME, BINARY = 0x03, 0x0B, 0x1F, 0x40, 0x102
NID_STORE, NID_NAME_MAP, NID_ROOT = 0x21, 0x61, 0x122
NID_RECIPIENTS = 0x692
FOLDER, MESSAGE, HIERARCHY, CONTENTS, ASSOCIATED = 0x02, 0x04, 0x0D, 0x0E, 0x0F
RECORD_KEY = uuid.uuid5(uuid.NAMESPACE_URL, "https://github.com/xberg-io/xberg/issues/5763").bytes
# 2026-01-01T09:00:00Z in units of 100 ns since 1601.
SENT = (1767258000 + 11644473600) * 10_000_000


def crc(data):
    """CRC-32 with a zero seed and no final inversion, as [MS-PST] 5.3 defines it."""
    return zlib.crc32(data, 0xFFFFFFFF) ^ 0xFFFFFFFF


def signature(offset, bid):
    value = (offset ^ bid) & 0xFFFFFFFF
    return (value >> 16) ^ (value & 0xFFFF)


def heap(client, allocations, user_root):
    """One heap-on-node block. Allocation n has the heap id n << 5."""
    body = b""
    offsets = []
    for data in allocations:
        offsets.append(12 + len(body))
        body += data
    offsets.append(12 + len(body))
    body += bytes(len(body) % 2)
    page_map = struct.pack("<HH", len(allocations), 0) + b"".join(struct.pack("<H", at) for at in offsets)
    return struct.pack("<HBBI4x", 12 + len(body), 0xEC, client, user_root) + body + page_map


def encode(kind, value):
    if kind == UNICODE:
        return value.encode("utf-16-le")
    if kind == TIME:
        return struct.pack("<Q", value)
    return value


def property_context(properties):
    """`properties` maps a property id to (type, value)."""
    allocations = [b"", b""]
    records = b""
    for number, (kind, value) in sorted(properties.items()):
        if kind in (INT32, BOOL):
            slot = int(value)
        elif data := encode(kind, value):
            allocations.append(data)
            slot = len(allocations) << 5
        else:
            slot = 0
        records += struct.pack("<HHI", number, kind, slot)
    allocations[0] = struct.pack("<BBBBI", 0xB5, 2, 6, 0, 2 << 5)
    allocations[1] = records
    return heap(0xBC, allocations, 1 << 5)


def table_context(columns, rows):
    """`columns` holds (property id, type); each row is (row id, {property id: value})."""
    columns = [(0x67F2, INT32), (0x67F3, INT32), *columns]
    offsets, at = {}, 0
    for number, kind in columns:
        if kind != BOOL:
            offsets[number] = at
            at += 4
    end_4b = end_2b = at
    for number, kind in columns:
        if kind == BOOL:
            offsets[number] = at
            at += 1
    end_1b = at
    end_bitmap = end_1b + (len(columns) + 7) // 8

    descriptors = b""
    for bit, (number, kind) in sorted(enumerate(columns), key=lambda column: column[1][0]):
        size = 1 if kind == BOOL else 4
        descriptors += struct.pack("<HHHBB", kind, number, offsets[number], size, bit)

    allocations = [b"", struct.pack("<BBBBI", 0xB5, 4, 4, 0, 3 << 5 if rows else 0)]
    if rows:
        ordered = sorted((row_id, index) for index, (row_id, _) in enumerate(rows))
        allocations += [b"".join(struct.pack("<II", *pair) for pair in ordered), b""]
    matrix = b""
    for index, (row_id, cells) in enumerate(rows):
        values = {0x67F2: row_id, 0x67F3: index + 1, **cells}
        row = bytearray(end_bitmap)
        for bit, (number, kind) in enumerate(columns):
            if number not in values:
                continue
            value = values[number]
            if kind == BOOL:
                row[offsets[number]] = value
            else:
                if kind != INT32:
                    allocations.append(encode(kind, value))
                    value = len(allocations) << 5
                struct.pack_into("<I", row, offsets[number], value)
            row[end_1b + bit // 8] |= 0x80 >> bit % 8
        matrix += row
    if rows:
        allocations[3] = matrix
    info = struct.pack(
        "<BB4HIII", 0x7C, len(columns), end_4b, end_2b, end_1b, end_bitmap, 2 << 5, 4 << 5 if rows else 0, 0
    )
    allocations[0] = info + descriptors
    return heap(0x7C, allocations, 1 << 5)


class Mailbox:
    """The blocks and nodes of one file, laid out after the first allocation map."""

    def __init__(self):
        self.image = bytearray(AMAP_OFFSET + AMAP_SPAN)
        self.end = FIRST_BLOCK
        self.next_bid = 4
        self.next_page = 1
        self.blocks = []
        self.nodes = []

    def block(self, data, internal=False):
        """Write one block with its trailer and return its id."""
        bid = self.next_bid | (2 if internal else 0)
        self.next_bid += 4
        at = self.end
        size = -(-(len(data) + 16) // BLOCK_ALIGN) * BLOCK_ALIGN
        trailer = struct.pack("<HHIQ", len(data), signature(at, bid), crc(data), bid)
        self.image[at : at + size] = data.ljust(size - 16, b"\0") + trailer
        self.end += size
        self.blocks.append((bid, at, len(data)))
        return bid

    def node(self, nid, data, parent=0, subnodes=()):
        """Add a node with its data block and the (id, data) pairs below it."""
        sub = 0
        if subnodes:
            entries = b"".join(struct.pack("<QQQ", number, self.block(content), 0) for number, content in subnodes)
            sub = self.block(struct.pack("<BBH4x", 2, 0, len(subnodes)) + entries, internal=True)
        self.nodes.append((nid, self.block(data), sub, parent))

    def page(self, kind, body, at=None):
        """Write a 512-byte page, at the end of the file or at a fixed offset, and return its reference."""
        if at is None:
            self.end = at = -(-self.end // PAGE_SIZE) * PAGE_SIZE
            self.end += PAGE_SIZE
            bid = self.next_page
            self.next_page += 1
            sig = signature(at, bid)
        else:
            bid, sig = at, 0
        self.image[at : at + PAGE_SIZE] = body + struct.pack("<BBHIQ", kind, kind, sig, crc(body), bid)
        return bid, at

    def tree(self, kind, entries, capacity):
        """Write (key, packed entry) pairs as leaf pages under one parent page when they need it."""
        level = 0
        while True:
            size = len(entries[0][1])
            above = []
            for start in range(0, len(entries), capacity):
                chunk = entries[start : start + capacity]
                body = b"".join(packed for _, packed in chunk).ljust(488, b"\0")
                body += struct.pack("<BBBB4x", len(chunk), capacity, size, level)
                above.append((chunk[0][0], struct.pack("<QQQ", chunk[0][0], *self.page(kind, body))))
            if len(above) == 1:
                return struct.unpack("<QQQ", above[0][1])[1:]
            entries, capacity, level = above, 20, level + 1

    def folder(self, nid, name, parent, children=(), messages=()):
        """Add a folder with its tables of subfolders and messages."""
        index = nid & ~0x1F
        properties = {
            0x3001: (UNICODE, name),
            0x3602: (INT32, len(messages)),
            0x3603: (INT32, 0),
            0x360A: (BOOL, bool(children)),
        }
        self.node(nid, property_context(properties), parent)
        rows = [
            (child, {0x3001: title, 0x3602: count, 0x3603: 0, 0x360A: sub}) for child, title, count, sub in children
        ]
        columns = [(0x3001, UNICODE), (0x3602, INT32), (0x3603, INT32), (0x360A, BOOL)]
        self.node(index | HIERARCHY, table_context(columns, rows))
        rows = [(message, {0x001A: "IPM.Note", 0x0037: subject, 0x0E07: 1}) for message, subject in messages]
        columns = [(0x001A, UNICODE), (0x0037, UNICODE), (0x0E07, INT32)]
        self.node(index | CONTENTS, table_context(columns, rows))
        self.node(index | ASSOCIATED, table_context([(0x001A, UNICODE)], []))

    def message(self, nid, parent, message):
        """Add a message with one recipient."""
        properties = {
            0x001A: (UNICODE, "IPM.Note"),
            0x0037: (UNICODE, message["subject"]),
            0x0C1A: (UNICODE, message["from"][0]),
            0x0C1E: (UNICODE, "SMTP"),
            0x0C1F: (UNICODE, message["from"][1]),
            0x0E04: (UNICODE, message["to"][0]),
            0x0039: (TIME, SENT),
            0x0E06: (TIME, SENT),
            0x0E07: (INT32, 1),
            0x3007: (TIME, SENT),
            0x3008: (TIME, SENT),
        }
        if "text" in message:
            properties[0x1000] = (UNICODE, message["text"])
        if "html" in message:
            properties[0x1013] = (BINARY, message["html"].encode())
            properties[0x3FDE] = (INT32, 65001)
        name, address = message["to"]
        columns = [(0x0C15, INT32), (0x3001, UNICODE), (0x3002, UNICODE), (0x3003, UNICODE)]
        recipients = table_context(columns, [(0, {0x0C15: 1, 0x3001: name, 0x3002: "SMTP", 0x3003: address})])
        self.node(nid, property_context(properties), parent, [(NID_RECIPIENTS, recipients)])

    def finish(self):
        """Write both trees, the allocation map and the header, and return the file."""
        blocks = [(bid, struct.pack("<QQHH4x", bid, at, size, 2)) for bid, at, size in sorted(self.blocks)]
        nodes = [(node[0], struct.pack("<QQQI4x", *node)) for node in sorted(self.nodes)]
        nbt = self.tree(PAGE_NBT, nodes, 15)
        bbt = self.tree(PAGE_BBT, blocks, 20)
        used = (self.end - AMAP_OFFSET) // BLOCK_ALIGN
        allocation = (b"\xff" * (used // 8) + bytes([0xFF00 >> used % 8 & 0xFF])).ljust(496, b"\0")
        self.page(PAGE_AMAP, allocation, AMAP_OFFSET)
        self.page(PAGE_PMAP, b"\xff" * 496, AMAP_OFFSET + PAGE_SIZE)

        eof = len(self.image)
        free = eof - self.end
        root = struct.pack("<IQQQQ4QBBH", 0, eof, AMAP_OFFSET, free, 0, *nbt, *bbt, 2, 0, 0)
        # The next free index of each node type starts above every index used here.
        counters = struct.pack("<32I", *[0x10000] * 32)
        checked = struct.pack("<HHHBBIIQQI", 0x4D53, 23, 19, 1, 1, 0, 0, 0, self.next_page, 1)
        checked += counters + bytes(8) + root + bytes(4) + b"\xff" * 256
        checked += struct.pack("<BBHQ", 0x80, 0, 0, self.next_bid)
        header = b"!BDN" + struct.pack("<I", crc(checked[:471])) + checked + struct.pack("<I", crc(checked))
        self.image[: len(header)] = header
        return bytes(self.image)


def entry_id(nid):
    return bytes(4) + RECORD_KEY + struct.pack("<I", nid)


def mailbox(folders):
    """`folders` is a list of (name, messages); each folder after the first is inside the one before it."""
    file = Mailbox()
    top = 0x400 << 5 | FOLDER
    file.node(
        NID_STORE,
        property_context(
            {
                0x0FF9: (BINARY, RECORD_KEY),
                0x3001: (UNICODE, "Known text"),
                0x35E0: (BINARY, entry_id(top)),
                0x67FF: (INT32, 0),
            }
        ),
    )
    names = {1: (INT32, 251), 2: (BINARY, b""), 3: (BINARY, b""), 4: (BINARY, b"")}
    file.node(NID_NAME_MAP, property_context(names))

    numbered = [(0x401 + at << 5 | FOLDER, name, messages) for at, (name, messages) in enumerate(folders)]
    below = [[(nid, name, len(messages), at + 1 < len(numbered))] for at, (nid, name, messages) in enumerate(numbered)]
    file.folder(NID_ROOT, "", NID_ROOT, [(top, "Top of Personal Folders", 0, True)])
    file.folder(top, "Top of Personal Folders", NID_ROOT, below[0])
    parent, index = top, 0x10000
    for at, (nid, name, messages) in enumerate(numbered):
        ids = [(index + number) << 5 | MESSAGE for number in range(len(messages))]
        index += len(messages)
        children = below[at + 1] if at + 1 < len(numbered) else []
        file.folder(
            nid, name, parent, children, list(zip(ids, (message["subject"] for message in messages), strict=True))
        )
        for number, message in zip(ids, messages, strict=True):
            file.message(number, nid, message)
        parent = nid
    return file.finish()


REPAIR = {
    "subject": "ferry gangway repair",
    "from": ("Harbour Office", "office@ferry.example"),
    "to": ("Deck Crew", "crew@ferry.example"),
    "text": (
        "The alert crew measured 6.8 metres at the ferry before sunrise.\r\n"
        "Check the gangways\r\nLabel the winches\r\nStore the lifebuoys\r\n"
    ),
}
TIMETABLE = {
    "subject": "winter timetable",
    "from": ("Harbour Office", "office@ferry.example"),
    "to": ("Ticket Desk", "tickets@ferry.example"),
    "html": (
        "<html><body><p>Print the <b>winter</b> timetable on Tuesday.</p>"
        "<table><tr><th>Route</th><th>Sailings</th></tr>"
        "<tr><td>island</td><td>14</td></tr><tr><td>lagoon</td><td>23</td></tr></table></body></html>"
    ),
}
ARCHIVED = {
    "subject": "lantern inventory",
    "from": ("Store Keeper", "stores@ferry.example"),
    "to": ("Harbour Office", "office@ferry.example"),
    "text": "Zażółć nine lanterns and a déjà-vu barometer remain in the cupboard.\r\n",
}

FILES = {
    "mailbox.pst": [("Inbox", [REPAIR])],
    "mailbox-folders.pst": [("Inbox", [REPAIR, TIMETABLE]), ("Archive", [ARCHIVED])],
}

if __name__ == "__main__":
    folder = pathlib.Path(__file__).parent
    for file_name, content in FILES.items():
        (folder / file_name).write_bytes(mailbox(content))

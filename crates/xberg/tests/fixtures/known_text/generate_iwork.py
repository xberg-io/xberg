"""Generate the Pages and Keynote packages with known text (#5763).

Run from any directory: python3 generate_iwork.py

All text is made up here, so the packages can be redistributed. They follow the 2013+ layout: a ZIP of
IWA members, each a stream of archive headers and protobuf objects in Snappy blocks. Object types and
field numbers follow the schema that keynote-parser publishes. The packages hold the objects that carry
the text and those that lead to them, not the styles and themes, so the iWork apps do not open them.
The bytes are the same on every run.
"""

import io
import pathlib
import zipfile

DOCUMENT, SHOW, SLIDE_NODE, SLIDE, PLACEHOLDER, NOTE = 1, 2, 4, 5, 7, 15
STORAGE, SHAPE = 2001, 2011
PAGES_DOCUMENT = 10000


def varint(value):
    out = bytearray()
    while value > 0x7F:
        out.append(value & 0x7F | 0x80)
        value >>= 7
    out.append(value)
    return bytes(out)


def field(number, value):
    if isinstance(value, int):
        return varint(number << 3) + varint(value)
    if isinstance(value, str):
        value = value.encode()
    return varint(number << 3 | 2) + varint(len(value)) + value


def refs(number, *identifiers):
    return b"".join(field(number, field(1, identifier)) for identifier in identifiers)


def iwa(*objects):
    """Frame (identifier, type, payload, references) objects as one literal Snappy block."""
    stream = b""
    for identifier, kind, payload, references in objects:
        info = field(1, kind) + field(2, b"\x01\x00\x05") + field(3, len(payload))
        if references:
            info += field(5, b"".join(map(varint, references)))
        header = field(1, identifier) + field(2, info)
        stream += varint(len(header)) + header + payload
    literal = b"\xf4" + (len(stream) - 1).to_bytes(2, "little") + stream
    block = varint(len(stream)) + literal
    return b"\x00" + len(block).to_bytes(3, "little") + block


def storage(identifier, *paragraphs):
    return identifier, STORAGE, field(3, "\n".join(paragraphs)), ()


def package(members):
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_STORED) as archive:
        for name, data in members:
            info = zipfile.ZipInfo(name, (2026, 1, 1, 0, 0, 0))
            info.create_system = 3
            info.external_attr = 0o644 << 16
            archive.writestr(info, data)
    return buffer.getvalue()


def pages(*paragraphs):
    document = (1, PAGES_DOCUMENT, refs(4, 11), (11,))
    return package([("Index/Document.iwa", iwa(document, storage(11, *paragraphs)))])


def slide(first, title, body, note):
    """A slide with a title placeholder, a text box and presenter notes."""
    slide_id, title_id, title_text, body_id, body_text, note_id, note_text = range(first, first + 7)
    drawables = title_id, body_id
    return iwa(
        (slide_id, SLIDE, refs(7, *drawables) + field(19, 1) + refs(27, note_id), (*drawables, note_id)),
        (title_id, PLACEHOLDER, field(1, field(1, b"") + refs(4, title_text)) + field(2, 2), (title_text,)),
        storage(title_text, title),
        (body_id, SHAPE, field(1, b"") + refs(4, body_text) + field(6, 1), (body_text,)),
        storage(body_text, *body),
        (note_id, NOTE, refs(1, note_text), (note_text,)),
        storage(note_text, note),
    )


def keynote(*slides):
    nodes = range(20, 20 + len(slides))
    firsts = range(100, 100 + 10 * len(slides), 10)
    document = iwa(
        (1, DOCUMENT, refs(2, 2), (2,)),
        (2, SHOW, field(3, refs(2, *nodes)), tuple(nodes)),
        *((node, SLIDE_NODE, refs(2, first), (first,)) for node, first in zip(nodes, firsts, strict=True)),
    )
    members = [("Index/Document.iwa", document)]
    members += [(f"Index/Slide-{first}.iwa", slide(first, *text)) for first, text in zip(firsts, slides, strict=True)]
    return package(members)


FILES = {
    "report.pages": pages(
        "cannery labelling report",
        "The cheery crew measured 29.5 tins at the cannery before sunrise.",
        "Check the lids",
        "Label the cartons",
        "Store the pallets",
    ),
    "deck.key": keynote(
        (
            "planetarium projector report",
            ("The curious crew measured 9.3 lumens at the planetarium before sunrise.", "Check the lenses"),
            "Dim the dome before the visitors enter.",
        ),
        (
            "evening programme",
            ("Label the comets", "Store the telescopes"),
            "Thank the volunteers by name.",
        ),
    ),
}

if __name__ == "__main__":
    folder = pathlib.Path(__file__).parent
    for file_name, data in FILES.items():
        (folder / file_name).write_bytes(data)

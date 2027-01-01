"""Generate the synthetic iWork packages that hold embedded files (#5787).

Run from any directory: python3 generate.py

All content is made up here, so the packages can be redistributed. They follow the 2013+ layout
(a ZIP of IWA streams with a `Data/` folder), hold only the objects Xberg reads, and are not
meant to open in the iWork apps. The output is byte-for-byte reproducible.

Each package places one PDF in the document and also holds what must not become a child: a PDF
no object names, a PDF named by an image object that is not placed anywhere, the picture placed
next to the PDF with its thumbnail, a reference to a resource of the app, and the preview. The
Keynote package has one more PDF on a template slide.
"""

import io
import pathlib
import struct
import zipfile
import zlib

PAGES_DOCUMENT, DOCUMENT, SHEET, SHOW, SLIDE_NODE, SLIDE, TEMPLATE_SLIDE, THEME = 10000, 1, 2, 2, 4, 5, 6, 10
STORAGE, ATTACHMENT, IMAGE = 2001, 2003, 3005
CALCULATION_ENGINE = 4000
TABLE_INFO, TABLE_MODEL, TILE, DATA_LIST = 6000, 6001, 6002, 6005
PACKAGE_METADATA = 11006

PLACED, UNREFERENCED, PICTURE, THUMBNAIL, APP_RESOURCE, TEMPLATE, UNPLACED = range(1, 8)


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


def ref(identifier):
    return field(1, identifier)


def iwa(*objects):
    """Frame (identifier, type, payload, *references) objects as one literal Snappy block."""
    stream = b""
    for identifier, kind, payload, *references in objects:
        info = field(1, kind) + field(2, b"\x01\x00\x05") + field(3, len(payload))
        if references:
            info += field(5, b"".join(map(varint, references)))
        header = field(1, identifier) + field(2, info)
        stream += varint(len(header)) + header + payload
    literal = b"\xf4" + struct.pack("<H", len(stream) - 1) + stream
    block = varint(len(stream)) + literal
    return b"\x00" + len(block).to_bytes(3, "little") + block


def pdf(text):
    content = f"BT /F1 18 Tf 20 60 Td ({text}) Tj ET".encode()
    bodies = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        (
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 420 120] /Contents 4 0 R "
            b"/Resources << /Font << /F1 5 0 R >> >> >>"
        ),
        b"<< /Length %d >>\nstream\n%s\nendstream" % (len(content), content),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ]
    out = b"%PDF-1.4\n"
    offsets = []
    for number, body in enumerate(bodies, 1):
        offsets.append(len(out))
        out += b"%d 0 obj\n%s\nendobj\n" % (number, body)
    start = len(out)
    out += b"xref\n0 6\n0000000000 65535 f \n"
    out += b"".join(b"%010d 00000 n \n" % offset for offset in offsets)
    return out + b"trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % start


def png():
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    header = struct.pack(">IIBBBBB", 1, 1, 8, 0, 0, 0, 0)
    # A stored deflate block, so the bytes do not depend on the zlib version.
    pixels = b"\x78\x01\x01\x02\x00\xfd\xff\x00\xff" + struct.pack(">I", zlib.adler32(b"\x00\xff"))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", pixels) + chunk(b"IEND", b"")


def image(data, thumbnail=None):
    super_ = field(1, b"")
    return super_ + field(11, ref(data)) + (field(12, ref(thumbnail)) if thumbnail else b"")


def data_info(identifier, name, file_name, resource=None):
    info = field(1, identifier) + field(2, bytes(20)) + field(3, name) + field(4, file_name)
    return info + (field(5, resource) if resource else b"")


def package(app, members, template=False):
    placed = f"{app} attachment-{PLACED}.pdf"
    entries = [
        data_info(PLACED, f"{app} attachment.pdf", placed),
        data_info(UNREFERENCED, "removed.pdf", f"removed-{UNREFERENCED}.pdf"),
        data_info(PICTURE, "picture.png", f"picture-{PICTURE}.png"),
        data_info(THUMBNAIL, "picture-small.png", f"picture-small-{THUMBNAIL}.png"),
        data_info(APP_RESOURCE, "bullet.pdf", "", "bullet"),
        data_info(UNPLACED, "unplaced.pdf", f"unplaced-{UNPLACED}.pdf"),
    ]
    files = [
        (f"Data/{placed}", pdf(f"Text of the file placed in {app}")),
        (f"Data/removed-{UNREFERENCED}.pdf", pdf("Text of a file no object names")),
        (f"Data/unplaced-{UNPLACED}.pdf", pdf("Text of a file no placed object names")),
        (f"Data/picture-{PICTURE}.png", png()),
        (f"Data/picture-small-{THUMBNAIL}.png", png()),
    ]
    if template:
        entries.append(data_info(TEMPLATE, "template.pdf", f"template-{TEMPLATE}.pdf"))
        files.append((f"Data/template-{TEMPLATE}.pdf", pdf("Text of a file on a template slide")))
    metadata = field(1, 1000) + field(2, b"") + b"".join(field(4, data) for data in entries)
    members = [
        *members,
        ("Index/Metadata.iwa", iwa((2, PACKAGE_METADATA, metadata))),
        *files,
        ("preview.jpg", b"preview"),
    ]
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_STORED) as archive:
        for name, data in members:
            info = zipfile.ZipInfo(name, (2026, 1, 1, 0, 0, 0))
            info.create_system = 3
            info.external_attr = 0o644 << 16
            archive.writestr(info, data)
    return buffer.getvalue()


PLACED_IMAGES = (50, 51, 52, 53)


def images():
    """The placed PDF twice, a picture, a resource of the app, and an image placed nowhere.

    The last one refers to the first sheet or slide as its parent, but nothing refers to it.
    """
    return [
        (50, IMAGE, image(PLACED)),
        (51, IMAGE, image(PICTURE, THUMBNAIL)),
        (52, IMAGE, image(PLACED)),
        (53, IMAGE, image(APP_RESOURCE)),
        (54, IMAGE, field(1, field(2, ref(11))) + field(11, ref(UNPLACED))),
    ]


def refs(number, identifiers):
    return b"".join(field(number, ref(identifier)) for identifier in identifiers)


def storage(identifier, text, *references):
    return (identifier, STORAGE, field(3, text), *references)


def pages():
    # Each image hangs on an attachment of the body text.
    attachments = [(n + 10, ATTACHMENT, field(1, ref(n)), n) for n in PLACED_IMAGES]
    body = storage(11, "Text of the Pages document", *(n + 10 for n in PLACED_IMAGES))
    document = iwa((1, PAGES_DOCUMENT, field(4, ref(11)), 11), body, *attachments, *images())
    return package("Pages", [("Index/Document.iwa", document)])


def numbers():
    # Numbers is told from Pages by the calculation engine member.
    text_cell = bytes([5, 3]) + bytes(6) + struct.pack("<I", 0x8) + struct.pack("<i", 1)
    row = field(1, 0) + field(6, text_cell) + field(7, struct.pack("<H", 0))
    store = field(3, field(1, field(1, 0) + field(2, ref(14))) + field(2, 256)) + field(4, ref(15))
    drawables = (12, *PLACED_IMAGES)
    document = iwa(
        (1, DOCUMENT, field(1, ref(11)), 11),
        (11, SHEET, field(1, "Sheet one") + refs(2, drawables), *drawables),
        (12, TABLE_INFO, field(1, b"") + field(2, ref(13)), 13),
        (13, TABLE_MODEL, field(4, store) + field(6, 1) + field(7, 1) + field(8, "Table one"), 14, 15),
        *images(),
    )
    strings = field(3, field(1, 1) + field(3, "Text of the Numbers cell"))
    return package(
        "Numbers",
        [
            ("Index/Document.iwa", document),
            ("Index/CalculationEngine.iwa", iwa((16, CALCULATION_ENGINE, b""))),
            ("Index/Tables/Tile.iwa", iwa((14, TILE, field(5, row)))),
            ("Index/Tables/DataList.iwa", iwa((15, DATA_LIST, strings))),
        ],
    )


def template_slide(identifier):
    return [(identifier, TEMPLATE_SLIDE, b"", identifier + 1), (identifier + 1, IMAGE, image(TEMPLATE))]


def keynote():
    # The slide text comes first and has two references. The Keynote reader looks for strings
    # without decoding the archive headers, and that is a header it finds its way past.
    # The first slide uses a template slide kept beside it. The theme holds another one.
    show = field(2, ref(3)) + field(3, refs(2, (20, 30)))
    document = iwa(
        (1, DOCUMENT, field(2, ref(2)), 2),
        (2, SHOW, show, 3, 20, 30),
        (3, THEME, field(2, ref(40)), 40),
        (20, SLIDE_NODE, field(2, ref(21)), 21),
        (30, SLIDE_NODE, field(2, ref(11)), 11),
    )
    text = storage(22, "Text of the Keynote slide", 60, 61)
    return package(
        "Keynote",
        [
            ("Index/Document.iwa", document),
            ("Index/Slide-1.iwa", iwa(text, (21, SLIDE, field(17, ref(45)), 22, 45), *template_slide(45))),
            ("Index/Slide-2.iwa", iwa((11, SLIDE, refs(7, PLACED_IMAGES), *PLACED_IMAGES), *images())),
            ("Index/TemplateSlide-3.iwa", iwa(*template_slide(40))),
        ],
        template=True,
    )


if __name__ == "__main__":
    folder = pathlib.Path(__file__).parent
    for name, data in {
        "embedded.pages": pages(),
        "embedded.numbers": numbers(),
        "embedded.key": keynote(),
    }.items():
        (folder / name).write_bytes(data)

"""Build the synthetic polarity fixtures from the checked-in #4790 outline paths."""

import pathlib
import re
import zlib

HERE = pathlib.Path(__file__).parent


def outlined_letters(top, bottom):
    source = (HERE / "../drawn_letters_4790/issue_paths.pdf").read_bytes()
    stream = re.search(rb"4 0 obj\n<< /Filter /FlateDecode /Length (\d+) >>\nstream\n", source)
    assert stream is not None
    contents = zlib.decompress(source[stream.end() : stream.end() + int(stream[1])]).decode("ascii")
    # The source reuses the same outline font on 24-point baselines. Its two native lines follow the paths.
    glyphs = contents.split("BT ", 1)[0].split("f\n")
    return "".join(glyph + "f\n" for glyph in glyphs if glyph and bottom < float(glyph.split()[1]) < top)


def write_page(name, paint):
    # Counterrotate the paint on the rotated page. At 180 degrees the native outline shortcut is ineligible.
    contents = f"q -1 0 0 -1 612 792 cm\n{paint}0 g BT /F1 14 Tf 72 752 Td (Quarterly notice) Tj ET\nQ\n"
    data = zlib.compress(contents.encode("ascii"), 9)
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        (
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Rotate 180 /Contents 4 0 R "
            b"/Resources << /Font << /F1 5 0 R >> >> >>"
        ),
        b"<< /Filter /FlateDecode /Length %d >>\nstream\n%s\nendstream" % (len(data), data),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ]
    out = bytearray(b"%PDF-1.4\n")
    offsets = []
    for index, obj in enumerate(objects, 1):
        offsets.append(len(out))
        out.extend(b"%d 0 obj\n%s\nendobj\n" % (index, obj))
    xref = len(out)
    out.extend(b"xref\n0 6\n0000000000 65535 f \n")
    out.extend(b"".join(b"%010d 00000 n \n" % offset for offset in offsets))
    out.extend(b"trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % xref)
    (HERE / name).write_bytes(out)


def decoration():
    # Short triples contribute weight, but the wider gaps between triples prevent full text rows.
    ops = ["1 g\n"]
    for row in range(11):
        y = 90 + row * 27
        for column in range(7):
            for index in range(3):
                x = 89 + column * 66 + index * 11
                ops.append(f"{x} {y} 8 10 re {x + 1.5} {y + 1.5} 5 7 re f*\n")
    return "".join(ops)


def main():
    upper = "q 1.35 0 0 1.35 -21 -270 cm\n0 g\n"
    upper_two = upper + outlined_letters(710, 655) + "Q\n"
    upper_four = upper + outlined_letters(710, 606) + "Q\n"
    panel = "0 g 72 72 468 324 re f\n"
    lower_two = "q 1.35 0 0 1.35 -3 -573 cm\n1 g\n" + outlined_letters(655, 606) + "Q\n"
    write_page("letters.pdf", upper_four + panel)
    write_page("letters-and-decoration.pdf", upper_four + panel + decoration())
    write_page("decoration.pdf", panel + decoration())
    write_page("split-polarity.pdf", upper_two + panel + lower_two)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Generate the acceptance inputs for the PDF colour and font annotations (#4520, #4521).

Writes hand-built PDFs (standard library only, no partner documents) and manifest.json.
The manifest is the oracle: each run lists its text, its fill colour as the producer wrote it
(colour space and operands) and its font as the producer wrote it. The expected annotation of a
run is computed here, from those operands, and not by the extractor.

Usage: python3 -I gen_pdfs.py <outdir>
"""
import json
import os
import sys

# Expected sRGB of a CMYK fill. These are the process-ink values the native engine pins in its own unit
# test `cmyk_uses_process_inks_not_the_naive_complement` (crates/xberg-native-pdf/src/color/mod.rs): the
# generator cannot recompute them without the engine's ink table, so the test's values are the oracle.
CMYK_PINNED = {
    (0.0, 0.0, 0.0, 1.0): "#231f20",
    (1.0, 0.0, 0.0, 0.0): "#00adef",
    (0.0, 1.0, 0.0, 0.0): "#ec008c",
    (0.0, 0.0, 1.0, 0.0): "#fff200",
    (0.0, 0.0, 0.0, 0.0): "#ffffff",
}
# The value the rule treats as the producer's black: pure device black, and the K ink of CMYK black.
BLACK_VALUES = {"#000000", "#231f20"}


def hex_rgb(h):
    return tuple(int(h[i : i + 2], 16) / 255.0 for i in (1, 3, 5))


def fill_op(space, value):
    """Return (operator text, expected sRGB hex) for a fill colour."""
    if space == "rgb":
        r, g, b = hex_rgb(value)
        return "%.6f %.6f %.6f rg" % (r, g, b), value
    if space == "gray":
        level = round(value * 255)
        return "%.6f g" % value, "#%02x%02x%02x" % (level, level, level)
    if space == "cmyk":
        return "%g %g %g %g k" % value, CMYK_PINNED[tuple(float(v) for v in value)]
    raise ValueError(space)


STD_FONTS = {
    "F1": "Helvetica",
    "F2": "Helvetica-Bold",
    "F3": "Times-Roman",
    "F4": "Courier",
}
SUBSET_BASEFONT = "ABCDEF+LiberationSerif-Bold"


class Pdf:
    def __init__(self):
        self.objs = []

    def add(self, body):
        self.objs.append(body)
        return len(self.objs)

    def set(self, num, body):
        self.objs[num - 1] = body

    def dump(self, root):
        out = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
        offsets = []
        for index, body in enumerate(self.objs, 1):
            offsets.append(len(out))
            if isinstance(body, str):
                body = body.encode("latin-1")
            out += b"%d 0 obj\n" % index + body + b"\nendobj\n"
        xref = len(out)
        out += b"xref\n0 %d\n" % (len(self.objs) + 1)
        out += b"0000000000 65535 f \n"
        for off in offsets:
            out += b"%010d 00000 n \n" % off
        out += b"trailer\n<< /Size %d /Root %d 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(self.objs) + 1, root, xref)
        return bytes(out)


def stream(data):
    if isinstance(data, str):
        data = data.encode("latin-1")
    return b"<< /Length %d >>\nstream\n" % len(data) + data + b"\nendstream"


def build_fonts(pdf):
    refs = {}
    for res, base in STD_FONTS.items():
        refs[res] = pdf.add("<< /Type /Font /Subtype /Type1 /BaseFont /%s /Encoding /WinAnsiEncoding >>" % base)
    desc = pdf.add(
        "<< /Type /FontDescriptor /FontName /%s /Flags 34 /FontBBox [-200 -250 1000 900] /ItalicAngle 0 "
        "/Ascent 900 /Descent -250 /CapHeight 700 /StemV 90 >>" % SUBSET_BASEFONT
    )
    widths = " ".join(["500"] * 95)
    refs["F5"] = pdf.add(
        "<< /Type /Font /Subtype /TrueType /BaseFont /%s /FirstChar 32 /LastChar 126 /Widths [%s] "
        "/Encoding /WinAnsiEncoding /FontDescriptor %d 0 R >>" % (SUBSET_BASEFONT, widths, desc)
    )
    # A Type3 font: glyph procedures paint a box per letter. It has no /BaseFont.
    letters = " abcdeilnorstu"
    procs = {}
    for letter in letters:
        body = "600 0 d0" if letter == " " else "600 0 0 0 500 700 d1\n50 0 450 700 re f"
        procs[letter] = pdf.add(stream(body))
    char_procs = " ".join("/%s %d 0 R" % (name_of(c), procs[c]) for c in letters)
    diffs = " ".join("%d /%s" % (ord(c), name_of(c)) for c in sorted(letters))
    first, last = ord(min(letters)), ord(max(letters))
    widths3 = " ".join("600" for _ in range(first, last + 1))
    refs["F6"] = pdf.add(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 600 700] /FontMatrix [0.001 0 0 0.001 0 0] "
        "/CharProcs << %s >> /Encoding << /Type /Encoding /Differences [%s] >> /FirstChar %d /LastChar %d "
        "/Widths [%s] >>" % (char_procs, diffs, first, last, widths3)
    )
    return refs


def name_of(letter):
    return "space" if letter == " " else letter  # standard Adobe glyph names


class Page:
    """Accumulates one page's content stream and the oracle runs."""

    def __init__(self):
        self.ops = []
        self.runs = []  # dict(text, font, colour, line)

    def raw(self, text):
        self.ops.append(text)

    def line(self, x, y, size, runs, line_id, phys=None):
        """One text line made of runs: (text, font resource, (space, value) or None)."""
        self.ops.append("BT %g %g Td" % (x, y))
        current_font = None
        for text, font, colour in runs:
            if font != current_font:
                self.ops.append("/%s %g Tf" % (font, size))
                current_font = font
            if colour is None:
                colour = ("rgb", "#000000")
            op, hexv = fill_op(*colour)
            self.ops.append(op)
            self.ops.append("(%s) Tj" % text.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)"))
            self.runs.append(
                {
                    "line": line_id,
                    "phys": phys or line_id,
                    "text": text,
                    "font_resource": font,
                    "base_font": SUBSET_BASEFONT if font == "F5" else (STD_FONTS.get(font)),
                    "colour_space": colour[0],
                    "colour_operands": colour[1],
                    "srgb": hexv,
                }
            )
        self.ops.append("ET")

    def content(self):
        return "\n".join(self.ops)


def write_pdf(path, pages):
    pdf = Pdf()
    pdf.add("<< /Type /Catalog /Pages 2 0 R >>")
    pdf.add("")  # pages, set below
    fonts = build_fonts(pdf)
    font_dict = " ".join("/%s %d 0 R" % (k, v) for k, v in fonts.items())
    kids = []
    for page in pages:
        content = pdf.add(stream(page.content()))
        kid = pdf.add(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents %d 0 R "
            "/Resources << /Font << %s >> >> >>" % (content, font_dict)
        )
        kids.append(kid)
    pdf.set(2, "<< /Type /Pages /Kids [%s] /Count %d >>" % (" ".join("%d 0 R" % k for k in kids), len(kids)))
    with open(path, "wb") as handle:
        handle.write(pdf.dump(1))


def expected_annotations(runs):
    """The rule (rulings/4520.md): one annotation per maximal run of equal (font, colour) in a line.

    Returns [(text, kind, value)]: `color` for a run whose sRGB is not a black value, `custom`
    `xberg.font` for a run whose font has a BaseFont (subset tag removed).
    """
    colour_out, font_out = [], []
    by_line = {}
    for run in runs:
        by_line.setdefault(run["line"], []).append(run)
    for line_runs in by_line.values():
        for key, kind in (("srgb", "color"), ("base_font", "xberg.font")):
            merged = []
            for run in line_runs:
                value = run[key]
                if merged and merged[-1][1] == value:
                    # runs on another physical line of the same paragraph join with the line break's space
                    joiner = " " if merged[-1][2] != run["phys"] else ""
                    merged[-1][0] += joiner + run["text"]
                    merged[-1][2] = run["phys"]
                else:
                    merged.append([run["text"], value, run["phys"]])
            for text, value, _phys in merged:
                text = text.strip()
                if not text or value is None:
                    continue
                if kind == "color":
                    if value in BLACK_VALUES:
                        continue
                    colour_out.append((text, "color", value))
                else:
                    name = value.split("+", 1)[1] if len(value) > 7 and value[6] == "+" else value
                    font_out.append((text, "xberg.font", name))
    return colour_out, font_out


def main(outdir):
    os.makedirs(outdir, exist_ok=True)
    manifest = {}
    red, blue, navy = ("rgb", "#b41e1e"), ("rgb", "#1f4e79"), ("rgb", "#1f4e79")
    inputs = {}

    p = Page()
    p.line(72, 700, 12, [
        ("The warning is shown in ", "F1", None),
        ("red", "F1", red),
        (" and the note in ", "F1", None),
        ("blue", "F1", blue),
        (", then ", "F1", None),
        ("plain", "F1", ("rgb", "#000000")),
        (" black.", "F1", None),
    ], "l1")
    inputs["colour_rgb"] = [p]

    p = Page()
    p.raw("0 g 60 600 300 40 re f")
    p.line(72, 700, 12, [
        ("Gray levels ", "F1", None),
        ("dark", "F1", ("gray", 0.2)),
        (" and ", "F1", None),
        ("mid", "F1", ("gray", 0.4)),
        (" and ", "F1", None),
        ("zero", "F1", ("gray", 0.0)),
        (" end.", "F1", None),
    ], "l1")
    p.line(72, 615, 12, [("White on a dark box", "F1", ("gray", 1.0))], "l2")
    inputs["colour_gray"] = [p]

    p = Page()
    p.line(72, 700, 12, [
        ("Process inks ", "F1", None),
        ("cyan", "F1", ("cmyk", (1, 0, 0, 0))),
        (" and ", "F1", None),
        ("magenta", "F1", ("cmyk", (0, 1, 0, 0))),
        (" and ", "F1", None),
        ("yellow", "F1", ("cmyk", (0, 0, 1, 0))),
        (" and ", "F1", None),
        ("black", "F1", ("cmyk", (0, 0, 0, 1))),
        (" end.", "F1", None),
    ], "l1")
    inputs["colour_cmyk"] = [p]

    p = Page()
    p.line(72, 700, 12, [
        ("A word split in two colours: Colo", "F1", None),
        ("ur", "F1", red),
        (" and then more plain text follows.", "F1", None),
    ], "l1")
    p.line(72, 680, 12, [
        ("Split ", "F1", None),
        ("mid", "F1", red),
        ("word", "F1", blue),
        (" again.", "F1", None),
    ], "l1", phys="l2")
    inputs["colour_midword"] = [p]

    p = Page()
    p.line(72, 700, 12, [
        ("A serif phrase ", "F3", None),
        ("then a sans phrase ", "F1", None),
        ("and a bold phrase ", "F2", None),
        ("and mono code ", "F4", None),
        ("end.", "F1", None),
    ], "l1")
    p.line(72, 680, 12, [("Bold", "F2", None), ("ness", "F1", None), (" splits a word between fonts.", "F1", None)], "l2")
    p.line(72, 660, 12, [("Same colour ", "F1", red), ("across fonts", "F3", red), (" stays one colour run.", "F1", None)], "l2", phys="l3")
    inputs["font_change"] = [p]

    p = Page()
    p.line(72, 700, 12, [
        ("Body text in Helvetica then ", "F1", None),
        ("subset serif bold words", "F5", None),
        (" and Helvetica again.", "F1", None),
    ], "l1")
    inputs["font_subset"] = [p]

    p = Page()
    p.line(72, 700, 12, [
        ("Body text in Helvetica then ", "F1", None),
        ("rule not run", "F6", None),
        (" and Helvetica again.", "F1", None),
    ], "l1")
    inputs["font_type3"] = [p]

    # Contexts: each node kind holds one coloured marker. The oracle for the kind comes from the base output.
    pages = []
    for number in range(2):
        p = Page()
        p.line(72, 740, 9, [("Running header text", "F1", red)], "hdr%d" % number)
        p.line(72, 40, 9, [("Running footer text", "F1", red)], "ftr%d" % number)
        p.line(72, 690, 22, [("Heading with ", "F2", None), ("coloured", "F2", red), (" words", "F2", None)], "h%d" % number)
        p.line(72, 650, 11, [("Paragraph body with a ", "F1", None), ("coloured", "F1", red), (" word inside the sentence.", "F1", None)], "p%d" % number)
        p.line(72, 634, 11, [("A second line of the paragraph continues here for the wrap.", "F1", None)], "p%d" % number, phys="p%d_2" % number)
        p.line(72, 600, 11, [("1. First ", "F1", None), ("coloured", "F1", red), (" item", "F1", None)], "li%d_1" % number)
        p.line(72, 584, 11, [("2. Second plain item", "F1", None)], "li%d_2" % number)
        p.line(72, 540, 10, [("int x = 1; // ", "F4", None), ("coloured", "F4", red), (" code", "F4", None)], "c%d_1" % number)
        p.line(72, 528, 10, [("int y = 2;", "F4", None)], "c%d_2" % number)
        p.raw("72 440 200 40 re S 172 440 m 172 480 l S 72 460 m 272 460 l S")
        p.line(80, 466, 10, [("cell ", "F1", None), ("coloured", "F1", red)], "t%d_1" % number)
        p.line(180, 466, 10, [("cell two", "F1", None)], "t%d_2" % number)
        p.line(80, 446, 10, [("cell three", "F1", None)], "t%d_3" % number)
        p.line(180, 446, 10, [("cell four", "F1", None)], "t%d_4" % number)
        pages.append(p)
    inputs["contexts"] = pages

    for name, pages_list in inputs.items():
        write_pdf(os.path.join(outdir, name + ".pdf"), pages_list)
        runs = [run for page in pages_list for run in page.runs]
        colours, fonts = expected_annotations(runs)
        manifest[name] = {"runs": runs, "expected_color": colours, "expected_font": fonts}
    with open(os.path.join(outdir, "manifest.json"), "w") as handle:
        json.dump(manifest, handle, indent=1)
    print("generated %d inputs in %s" % (len(inputs), outdir))


if __name__ == "__main__":
    main(sys.argv[1])

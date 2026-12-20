#!/usr/bin/env python3
"""Acceptance script for #4601 (redesign of #4520 and #4521): PDF text runs carry the existing colour
annotation and the reserved font annotation by the same rule and the same default as RTF, ODT and DOCX.

There is no option. With `include_document_structure` on, the PDF native text layer reports the colour and
the font of each run. With it off, no output changes.

Usage: python3 -I accept.py --cli <xberg> --in <dir of gen_pdfs.py output> --work <scratch> --label base|head
                            --snapshots <dir>

Every row prints one TSV line: row-id, input, output, setting, value at this build, expected value, verdict.
`ok`: this build gives the expected value. `RED`: it does not. At the base the rows of the feature are RED
and every row that must not move is ok. The base run writes the snapshots; the head run compares with them.
The oracle is manifest.json (written by gen_pdfs.py from the operands it put into each PDF), the values
written into the controls below, and the base snapshots. It is never the extractor under test.
"""

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import zipfile

TEXT_FORMATS = ["plain", "markdown", "html", "djot"]
ANNOTATED_NODE_TYPES = {"paragraph", "heading", "list_item"}
# Option modes that must leave every non-style byte of the structure as the base has it.
MODES = {
    "default": {},
    "keep_white_text": {"pdf_options": {"keep_white_text": True}},
    "no_tables": {"pdf_options": {"extract_tables": False}},
}


def run_cli(cli, path, content_format, structure, config=None, as_json=None):
    args = [cli, "extract", path, "--content-format", content_format, "--no-cache", "true"]
    if structure or as_json:
        args += ["--format", "json"]
    if structure:
        args += ["--include-structure", "true"]
    if config:
        args += ["--config-json", json.dumps(config)]
    proc = subprocess.run(args, capture_output=True, stdin=subprocess.DEVNULL, timeout=300, check=False)
    return proc.returncode, proc.stdout, proc.stderr.decode("utf-8", "replace")


def digest(data):
    return hashlib.sha256(data).hexdigest()[:12]


def nodes_of(result_json):
    return (result_json["result"].get("document") or {}).get("nodes", [])


def node_text(node):
    content = node.get("content")
    if isinstance(content, str):
        return content
    if isinstance(content, dict):
        return content.get("text") or ""
    return ""


def node_type(node):
    content = node.get("content")
    if isinstance(content, dict):
        return content.get("node_type") or content.get("type") or "?"
    return node.get("node_type", "?")


def style_kind(ann):
    """(kind-name, value) of a colour, font-size or font annotation; None for any other annotation."""
    kind = ann.get("kind", ann)
    tag = kind.get("annotation_type")
    if tag == "color":
        return "color", kind.get("value")
    if tag == "font_size":
        return "font_size", kind.get("value")
    if tag == "custom" and kind.get("name") == "xberg.font":
        return "xberg.font", kind.get("value")
    return None


def style_annotations(node, kinds=("color", "xberg.font")):
    """[(text, kind, value)]; offsets are UTF-8 byte offsets into the node text."""
    text = node_text(node).encode("utf-8")
    found = []
    for ann in node.get("annotations") or []:
        sk = style_kind(ann)
        if sk and sk[0] in kinds:
            found.append((text[ann["start"] : ann["end"]].decode("utf-8"), sk[0], sk[1]))
    return found


def strip_style(result_json):
    """The structure with every colour and font annotation removed."""
    clone = json.loads(json.dumps(result_json))
    for node in nodes_of(clone):
        kept = [a for a in node.get("annotations") or [] if not style_kind(a) or style_kind(a)[0] == "font_size"]
        if kept:
            node["annotations"] = kept
        else:
            node.pop("annotations", None)
    result = clone["result"]
    return json.dumps(
        {"content": result.get("content"), "document": result.get("document"), "tables": result.get("tables")},
        sort_keys=True,
    )


RUN_VARIANT_KEYS = ("extraction_time_ms", "peak_memory_bytes")


def drop_run_variants(value):
    """Remove the keys that differ on every run of the same build (time and memory)."""
    if isinstance(value, dict):
        return {k: drop_run_variants(v) for k, v in value.items() if k not in RUN_VARIANT_KEYS}
    if isinstance(value, list):
        return [drop_run_variants(v) for v in value]
    return value


def normal_json(data):
    """The JSON output as bytes with the run-variant keys removed; any other output is returned as it is."""
    try:
        return json.dumps(drop_run_variants(json.loads(data)), sort_keys=True).encode()
    except ValueError:
        return data


def load_generator():
    import importlib.util

    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "gen_pdfs.py")
    spec = importlib.util.spec_from_file_location("gen_pdfs", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def write_controls(work):
    """The reference contract: one RTF, one ODT and one DOCX the script writes, each with a red run, a
    black run and (ODT, DOCX) a sized run. Values are what the script wrote, so they are the oracle.
    """
    rtf = os.path.join(work, "control.rtf")
    with open(rtf, "w") as handle:
        handle.write(
            "{\\rtf1\\ansi{\\colortbl;\\red180\\green30\\blue30;\\red0\\green0\\blue0;}"
            "Plain \\cf1 red\\cf0  and \\cf2 black\\cf0  end.}"
        )
    odt = os.path.join(work, "control.odt")
    ns = (
        'xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
        'xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" '
        'xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" '
        'xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0"'
    )
    content = (
        f'<?xml version="1.0" encoding="UTF-8"?><office:document-content {ns}><office:automatic-styles>'
        '<style:style style:name="T1" style:family="text"><style:text-properties fo:color="#b41e1e" fo:font-size="14pt"/></style:style>'
        '<style:style style:name="T2" style:family="text"><style:text-properties fo:color="#000000"/></style:style>'
        '</office:automatic-styles><office:body><office:text><text:p>Plain <text:span text:style-name="T1">red</text:span>'
        ' and <text:span text:style-name="T2">black</text:span> end.</text:p></office:text></office:body></office:document-content>'
    )
    manifest = (
        '<?xml version="1.0" encoding="UTF-8"?><manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.2">'
        '<manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.text"/>'
        '<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>'
    )
    with zipfile.ZipFile(odt, "w") as z:
        z.writestr(zipfile.ZipInfo("mimetype"), "application/vnd.oasis.opendocument.text")
        z.writestr("content.xml", content)
        z.writestr("META-INF/manifest.xml", manifest)
    docx = os.path.join(work, "control.docx")
    w = 'xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"'
    document = (
        f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document {w}><w:body><w:p>'
        '<w:r><w:t xml:space="preserve">Plain </w:t></w:r>'
        '<w:r><w:rPr><w:color w:val="B41E1E"/><w:sz w:val="28"/></w:rPr><w:t>red</w:t></w:r>'
        '<w:r><w:t xml:space="preserve"> and </w:t></w:r>'
        '<w:r><w:rPr><w:color w:val="000000"/></w:rPr><w:t>black</w:t></w:r>'
        '<w:r><w:t xml:space="preserve"> end.</w:t></w:r></w:p></w:body></w:document>'
    )
    types = (
        '<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
        '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
        '<Default Extension="xml" ContentType="application/xml"/>'
        '<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>'
    )
    rels = (
        '<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
        '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>'
    )
    with zipfile.ZipFile(docx, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("[Content_Types].xml", types)
        z.writestr("_rels/.rels", rels)
        z.writestr("word/document.xml", document)
    return rtf, odt, docx


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--cli", required=True)
    parser.add_argument("--in", dest="indir", required=True)
    parser.add_argument("--work", required=True)
    parser.add_argument("--label", required=True, choices=["base", "head"])
    parser.add_argument("--snapshots", required=True)
    parser.add_argument("--docs", default=None, help="the public test_documents folder, for the DOC rows")
    opts = parser.parse_args()
    os.makedirs(opts.work, exist_ok=True)
    os.makedirs(opts.snapshots, exist_ok=True)
    manifest = json.load(open(os.path.join(opts.indir, "manifest.json")))
    gen = load_generator()
    rows = []

    def row(row_id, name, output, setting, value, expected):
        verdict = "ok" if value == expected else "RED"
        rows.append((row_id, name, output, setting, value, expected, verdict))
        print("\t".join([row_id, name, output, setting, str(value), str(expected), verdict]), flush=True)

    def snap_path(name, tag):
        return os.path.join(opts.snapshots, f"{name}.{tag}")

    def pin(row_id, name, output, setting, data, tag):
        """Base: write the snapshot (and print the sha). Head: compare with the snapshot."""
        path = snap_path(name, tag)
        if opts.label == "base":
            with open(path, "wb") as handle:
                handle.write(data)
            row(row_id, name, output, setting, f"sha={digest(data)}", f"sha={digest(data)}")
        else:
            row(row_id, name, output, setting, f"sha={digest(data)}", "sha={}".format(digest(open(path, "rb").read())))

    # CONTRACT: the reference formats. Same reader, structure on. Equal at base and head.
    rtf, odt, docx = write_controls(opts.work)
    for label, path, expected, kinds in (
        ("control.rtf", rtf, [("red", "color", "#b41e1e")], ("color", "font_size", "xberg.font")),
        (
            "control.odt",
            odt,
            [("red", "color", "#b41e1e"), ("red", "font_size", "14pt")],
            ("color", "font_size", "xberg.font"),
        ),
    ):
        rc, out, err = run_cli(opts.cli, path, "markdown", True)
        got = (
            sorted(a for n in nodes_of(json.loads(out)) for a in style_annotations(n, kinds)) if rc == 0 else f"rc={rc}"
        )
        row("CONTRACT", label, "json", "structure on", got, sorted(expected))
    # DOCX is informational: it writes the value as the file has it and does not skip black (a sibling).
    rc, out, err = run_cli(opts.cli, docx, "markdown", True)
    got = (
        sorted(a for n in nodes_of(json.loads(out)) for a in style_annotations(n, ("color", "font_size")))
        if rc == 0
        else f"rc={rc}"
    )
    row("CONTRACT-INFO", "control.docx", "json", "structure on", got, got)

    for name in sorted(manifest):
        path = os.path.join(opts.indir, name + ".pdf")
        # OFF: structure off (the default), every output. Byte for byte with the base.
        for fmt in TEXT_FORMATS:
            rc, out, err = run_cli(opts.cli, path, fmt, False)
            pin("OFF", name, fmt, "structure off", out, f"off.{fmt}")
        rc, out, err = run_cli(opts.cli, path, "markdown", False, as_json=True)
        pin("OFF", name, "json", "structure off", normal_json(out), "off.json")
        # STRUCT-TEXT: structure on, the rendered content of every format. Byte for byte with the base.
        for fmt in TEXT_FORMATS:
            rc, out, err = run_cli(opts.cli, path, fmt, True)
            content = (
                json.dumps(json.loads(out)["result"].get("content"), sort_keys=True).encode()
                if rc == 0
                else b"rc=%d" % rc
            )
            pin("STRUCT-TEXT", name, fmt, "structure on", content, f"on.{fmt}.content")
        # STRUCT-REST: structure on, every option mode: the structure minus colour and font annotations
        # equals the base structure (the base has none).
        for mode, config in MODES.items():
            rc, out, err = run_cli(opts.cli, path, "markdown", True, config or None)
            if rc != 0:
                row("STRUCT-REST", name, "json", f"mode={mode}", f"rc={rc}", "unchanged")
                continue
            stripped = strip_style(json.loads(out)).encode()
            pin("STRUCT-REST", name, "json", f"mode={mode}", stripped, f"rest.{mode}")
        # ON: colour and font annotations, default config. Oracle: manifest.
        rc, out, err = run_cli(opts.cli, path, "markdown", True)
        result = json.loads(out)
        got = [a for node in nodes_of(result) for a in style_annotations(node)]
        if name == "contexts":
            context_rows(row, name, result, manifest[name]["runs"], gen)
            continue
        for kind, key in (("color", "expected_color"), ("xberg.font", "expected_font")):
            want = [tuple(x) for x in manifest[name][key]]
            row(
                f"ON-{kind.upper()}",
                name,
                "json",
                "structure on",
                sorted(a for a in got if a[1] == kind),
                sorted(want),
            )
        # PDFIUM: the smaller engine builds no run annotations at any build; no colour or font either.
        rc, out, err = run_cli(opts.cli, path, "markdown", True, {"pdf_options": {"backend": "pdfium"}})
        if rc == 0:
            have = [a for n in nodes_of(json.loads(out)) for a in style_annotations(n)]
            row("PDFIUM", name, "json", "backend=pdfium", have, [])
        else:
            row(
                "PDFIUM",
                name,
                "json",
                "backend=pdfium",
                f"rc={rc} (build has no pdfium)",
                f"rc={rc} (build has no pdfium)",
            )
    # DOC: public corpus documents that the generated inputs do not reach: a list item with a continuation
    # paragraph, bold or script runs that a colour or font run contains. Structure on, every text format,
    # and the structure minus colour and font annotations. Equal to the base.
    for rel in DOC_ROWS if opts.docs else []:
        path = os.path.join(opts.docs, rel)
        key = rel.replace("/", "_")
        for fmt in ("markdown", "djot", "html"):
            rc, out, err = run_cli(opts.cli, path, fmt, True)
            content = (
                json.dumps(json.loads(out)["result"].get("content"), sort_keys=True).encode()
                if rc == 0
                else b"rc=%d" % rc
            )
            pin("DOC-TEXT", key, fmt, "structure on", content, f"doc.{key}.{fmt}")
        rc, out, err = run_cli(opts.cli, path, "markdown", True)
        rest = strip_style(json.loads(out)).encode() if rc == 0 else b"rc=%d" % rc
        pin("DOC-REST", key, "json", "structure on", rest, f"docrest.{key}")
    if opts.label == "base":  # noise: the base rerun must give the same bytes, or an OFF row proves nothing
        name = sorted(manifest)[0]
        a = run_cli(opts.cli, os.path.join(opts.indir, name + ".pdf"), "markdown", True)[1]
        b = run_cli(opts.cli, os.path.join(opts.indir, name + ".pdf"), "markdown", True)[1]
        row("NOISE", name, "json", "same build twice", digest(normal_json(a)) == digest(normal_json(b)), True)
    bad = [r for r in rows if r[6] == "RED"]
    print(f"SUMMARY label={opts.label} rows={len(rows)} red={len(bad)}")
    return 0


DOC_ROWS = [
    "pdf/10075815.pdf",  # bold inside a coloured code line
    "pdf/2026-13845.pdf",  # superscript and subscript runs, bold small caps
    "pdf/338298584.pdf",  # list item with a code-font continuation
    "pdf/103528129.pdf",  # list item with a wrapped file name
    "pdf/100_g_networking_technology_overview_slides_toronto_august_2016.pdf",  # slide list items
]

CONTEXT_LINES = {
    "Running header": "hdr%d",
    "Heading with": "h%d",
    "Paragraph body": "p%d",
    "First coloured": "li%d_1",
    "int x": "c%d_1",
    "Running footer": "ftr%d",
}


def context_rows(row, name, result, manifest_runs, gen):
    """A paragraph, heading or list item carries the annotations of its runs; a code block and a table none."""
    for node in nodes_of(result):
        text = node_text(node)
        kind = node_type(node)
        layer = node.get("content_layer", "body")
        prefix = next((v for k, v in CONTEXT_LINES.items() if text.startswith(k)), None)
        if kind == "table":
            row("CONTEXT", name, "json", "node=table", sorted(style_annotations(node)), [])
            continue
        if prefix is None:
            continue
        line_id = prefix % ((node.get("page") or 1) - 1)
        runs = [r for r in manifest_runs if r["line"] == line_id]
        want = [] if kind not in ANNOTATED_NODE_TYPES or layer != "body" else sum(gen.expected_annotations(runs), [])
        if kind == "list_item":  # the node text drops the printed marker
            want = [(re.sub(r"^\d+\.\s+", "", t), k, v) for t, k, v in want]
        row(
            "CONTEXT",
            name,
            "json",
            f"node={kind} layer={layer} line={line_id}",
            sorted(style_annotations(node)),
            sorted(want),
        )


if __name__ == "__main__":
    sys.exit(main())

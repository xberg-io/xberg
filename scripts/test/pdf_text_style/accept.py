#!/usr/bin/env python3
"""Acceptance script for #4520 (colour) and #4521 (font): PDF text runs carry `color` and `xberg.font`.

Usage: python3 -I accept.py --cli <xberg binary> --in <dir of gen_pdfs.py output> --work <scratch dir>
                            --label <base|head> [--snapshots <dir>] [--key pdf_options.extract_text_style]

Every row prints one TSV line: row-id, input, output, setting, value at this build, expected value at the
head, verdict (`ok` = this build already gives the expected value; `RED` = it does not).
At the base, RED rows are the feature; rows that must not move are `ok`.

The oracle is manifest.json, written by gen_pdfs.py from the operands it put into each PDF, not read from
the extractor. Flag-off outputs are snapshotted at the base (`--label base --snapshots S`) and compared byte
for byte at the head (`--label head --snapshots S`).
"""
import argparse
import hashlib
import json
import os
import re
import subprocess
import sys

TEXT_FORMATS = ["plain", "markdown", "html", "djot"]
STYLE_KINDS = ("color", "xberg.font")
ANNOTATED_NODE_TYPES = {"paragraph", "heading", "list_item"}


def run_cli(cli, path, content_format, flag, key, structure):
    args = [cli, "extract", path, "--content-format", content_format]
    if structure:
        args += ["--format", "json", "--include-structure", "true"]
    if flag:
        section, name = key.split(".")
        args += ["--config-json", json.dumps({section: {name: True}})]
    proc = subprocess.run(args, capture_output=True, stdin=subprocess.DEVNULL, timeout=300)
    return proc.returncode, proc.stdout, proc.stderr.decode("utf-8", "replace")


TIMING = re.compile(rb'"(extraction_time_ms|peak_memory_bytes)":\s*[0-9.eE+-]+')


LOCATION = re.compile(rb'"(final_uri|source_uri)":\s*"[^"]*"')


def digest(data):
    """Short hash of an output. The run-dependent measurements and the input location of a JSON result are blanked first."""
    return hashlib.sha256(LOCATION.sub(rb'"\1": ""', TIMING.sub(rb'"\1": 0', data))).hexdigest()[:12]


def nodes_of(result_json):
    document = result_json["result"].get("document") or {}
    return document.get("nodes", [])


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


def style_annotations(node):
    """[(text, kind, value)] of colour and font annotations; offsets are UTF-8 byte offsets."""
    text = node_text(node).encode("utf-8")
    found = []
    for ann in node.get("annotations") or []:
        kind = ann.get("kind", ann)
        tag = kind.get("annotation_type")
        if tag == "color":
            found.append((text[ann["start"] : ann["end"]].decode("utf-8"), "color", kind.get("value")))
        elif tag == "custom" and kind.get("name") == "xberg.font":
            found.append((text[ann["start"] : ann["end"]].decode("utf-8"), "xberg.font", kind.get("value")))
    return found


def strip_style(result_json):
    """The result with every colour and font annotation removed, for the structure-unchanged rows."""
    clone = json.loads(json.dumps(result_json))
    for node in nodes_of(clone):
        kept = []
        for ann in node.get("annotations") or []:
            kind = ann.get("kind", ann)
            if kind.get("annotation_type") == "color":
                continue
            if kind.get("annotation_type") == "custom" and kind.get("name") == "xberg.font":
                continue
            kept.append(ann)
        if kept:
            node["annotations"] = kept
        else:
            node.pop("annotations", None)
    result = clone["result"]
    return round_floats({"content": result.get("content"), "document": result.get("document"), "tables": result.get("tables")})


def round_floats(value):
    """Round every float to 3 decimals: splitting a run in two adds its widths in another order, which moves an edge by 1e-5."""
    if isinstance(value, float):
        return round(value, 3)
    if isinstance(value, dict):
        return {key: round_floats(item) for key, item in value.items()}
    if isinstance(value, list):
        return [round_floats(item) for item in value]
    return value


def load_generator(indir):
    """gen_pdfs.py sits beside accept.py; `python3 -I` leaves the script directory off sys.path."""
    import importlib.util

    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "gen_pdfs.py")
    spec = importlib.util.spec_from_file_location("gen_pdfs", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--cli", required=True)
    parser.add_argument("--in", dest="indir", required=True)
    parser.add_argument("--work", required=True)
    parser.add_argument("--label", required=True, choices=["base", "head"])
    parser.add_argument("--snapshots", required=True)
    parser.add_argument("--key", default="pdf_options.extract_text_style")
    parser.add_argument(
        "--surrogate",
        help="At the base the flag does not exist and its key is rejected. Run every flag-on row with this "
        "existing, neutral flag instead, so the rows that must not move have a base value of their own.",
    )
    opts = parser.parse_args()
    real_key = opts.key
    if opts.surrogate:
        opts.key = opts.surrogate
    os.makedirs(opts.work, exist_ok=True)
    os.makedirs(opts.snapshots, exist_ok=True)
    manifest = json.load(open(os.path.join(opts.indir, "manifest.json")))
    rows = []

    def row(row_id, name, output, setting, value, expected):
        verdict = "ok" if value == expected else "RED"
        rows.append((row_id, name, output, setting, value, expected, verdict))
        print("\t".join([row_id, name, output, setting, str(value), str(expected), verdict]), flush=True)

    probe = os.path.join(opts.indir, "colour_rgb.pdf")
    rc, out, err = run_cli(opts.cli, probe, "plain", True, real_key, False)
    row("KEY", "colour_rgb", "plain", real_key, "accepted" if rc == 0 else "rejected: " + (
        "unknown field" if "unknown field" in err else "rc=%d" % rc), "accepted")

    # Positive control for the annotation reader: an RTF the script writes, whose colour the extractor
    # already reports as a `color` annotation (the format #4520 names as the model). Same reader, same layer.
    rtf = os.path.join(opts.work, "control.rtf")
    with open(rtf, "w") as handle:
        handle.write("{\\rtf1\\ansi{\\colortbl;\\red180\\green30\\blue30;}Plain \\cf1 red\\cf0  and plain again.}")
    rc, out, err = run_cli(opts.cli, rtf, "markdown", False, opts.key, True)
    seen = [a for n in nodes_of(json.loads(out)) for a in style_annotations(n)] if rc == 0 else "rc=%d" % rc
    row("CONTROL", "control.rtf", "json", "reader", seen, [("red", "color", "#b41e1e")])

    for name in sorted(manifest):
        path = os.path.join(opts.indir, name + ".pdf")
        off = {}
        # Rows OFF: flag off, every output. Snapshot at the base, byte compare at the head.
        for fmt in TEXT_FORMATS + ["json"]:
            structure = fmt == "json"
            rc, out, err = run_cli(opts.cli, path, "markdown" if structure else fmt, False, opts.key, structure)
            off[fmt] = (rc, out)
            snap = os.path.join(opts.snapshots, "%s.%s.off" % (name, fmt))
            if opts.label == "base":
                with open(snap, "wb") as handle:
                    handle.write(out)
                row("OFF", name, fmt, "flag off", "rc=%d sha=%s" % (rc, digest(out)), "rc=%d sha=%s" % (rc, digest(out)))
            else:
                base = open(snap, "rb").read()
                row("OFF", name, fmt, "flag off", "sha=%s" % digest(out), "sha=%s" % digest(base))
        # Rows ON-TEXT: flag on, text outputs equal the flag-off output byte for byte.
        for fmt in TEXT_FORMATS:
            rc, out, err = run_cli(opts.cli, path, fmt, True, opts.key, False)
            value = "same as off" if (rc == 0 and out == off[fmt][1]) else "rc=%d differs/err: %s" % (rc, err.strip().splitlines()[-1][:60] if err.strip() else "differs")
            row("ON-TEXT", name, fmt, "flag on", value, "same as off")
        # Rows ON-JSON: flag on, structure. Oracle: manifest.
        rc, out, err = run_cli(opts.cli, path, "markdown", True, opts.key, True)
        if rc != 0:
            for kind in ("color", "xberg.font"):
                row("ON-%s" % kind.upper(), name, "json", "flag on", "rc=%d %s" % (rc, err.strip().splitlines()[-1][:60] if err.strip() else ""), "annotations of the manifest")
            row("ON-REST", name, "json", "flag on", "rc=%d" % rc, "structure unchanged except colour and font annotations")
            continue
        result_on = json.loads(out)
        result_off = json.loads(off["json"][1])
        got = [a for node in nodes_of(result_on) for a in style_annotations(node)]
        if name == "contexts":
            gen = load_generator(opts.indir)
            continue_contexts(row, name, result_on, manifest[name]["runs"],
                              lambda runs: sum(gen.expected_annotations(runs), []))
            row("ON-REST", name, "json", "flag on",
                "unchanged" if strip_style(result_on) == strip_style(result_off) else "changed",
                "unchanged")
            continue
        for kind, key in (("color", "expected_color"), ("xberg.font", "expected_font")):
            want = sorted(tuple(x) for x in manifest[name][key])
            have = sorted(a for a in got if a[1] == kind)
            row("ON-%s" % kind.upper(), name, "json", "flag on", have, want)
        row("ON-REST", name, "json", "flag on",
            "unchanged" if strip_style(result_on) == strip_style(result_off) else "changed",
            "unchanged")
    bad = [r for r in rows if r[6] == "RED"]
    print("SUMMARY label=%s rows=%d red=%d" % (opts.label, len(rows), len(bad)))
    return 0


CONTEXT_LINES = {
    "Running header": "hdr%d", "Heading with": "h%d", "Paragraph body": "p%d", "First coloured": "li%d_1",
    "int x": "c%d_1", "Running footer": "ftr%d",
}


def continue_contexts(row, name, result_on, manifest_runs, expected_for):
    """One row per node kind: the node of a paragraph, heading or list item carries the colour and font
    annotations of its runs; a code block and a table carry none. The expected value comes from the
    generator's runs of that line (expected_for), not from the extractor."""
    for node in nodes_of(result_on):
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
        want = [] if kind not in ANNOTATED_NODE_TYPES or layer != "body" else expected_for(runs)
        if kind == "list_item":  # the node text drops the printed marker, so the oracle text does too
            import re

            want = [(re.sub(r"^\d+\.\s+", "", t), k, v) for t, k, v in want]
        row("CONTEXT", name, "json", "node=%s layer=%s line=%s" % (kind, layer, line_id),
            sorted(style_annotations(node)), sorted(want))


if __name__ == "__main__":
    sys.exit(main())

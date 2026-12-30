"""Measure two synthetic outlined-text tables at different separations."""

import argparse
import hashlib
import json
import re
import subprocess
import tempfile
from pathlib import Path

from fontTools.pens.reportLabPen import ReportLabPen
from fontTools.ttLib import TTFont
from reportlab.pdfgen.canvas import Canvas

FONT_SHA256 = "abdc775b21b1bc470d50c97e790d276f2054b7504e56e5bd3e64f48d68582322"
TABLES = (
    (("Grain", "Sacks", "Price"), ("Oats", "3917", "12.50"), ("Rye", "482", "7.25"), ("Barley", "66", "104.00")),
    (("Cart", "Loads", "Toll"), ("Dray", "1208", "4.50"), ("Wain", "73", "19.25"), ("Sledge", "5", "0.75")),
)
PROSE = (
    "Quarter report of the granary",
    "Tally of the east store in May",
    "Counted twice by the steward",
    "Tolls taken at the weir bridge",
    "Signed on the last day of June",
)


class OutlinePen(ReportLabPen):
    def _closePath(self) -> None:
        self.path.close()


def render(font_path: Path, output: Path, gap: int) -> None:
    font = TTFont(font_path)
    glyphs = font.getGlyphSet()
    cmap = font.getBestCmap()
    canvas = Canvas(str(output), pagesize=(612, 792), invariant=1)

    def label(text: str, left: int, top: int, size: int = 12) -> None:
        canvas.saveState()
        canvas.translate(left, 792 - top)
        scale = size / font["head"].unitsPerEm
        canvas.scale(scale, scale)
        for char in text:
            glyph = glyphs[cmap[ord(char)]]
            outline = canvas.beginPath()
            glyph.draw(OutlinePen(glyphs, outline))
            canvas.drawPath(outline, stroke=0, fill=1, fillMode=1)
            canvas.translate(glyph.width, 0)
        canvas.restoreState()

    def table(rows: tuple[tuple[str, ...], ...], top: int) -> int:
        left, column_width, row_height = 72, 118, 24
        bottom = top + row_height * len(rows)
        for col in range(4):
            x = left + col * column_width
            canvas.line(x, 792 - top, x, 792 - bottom)
        for row in range(len(rows) + 1):
            y = 792 - (top + row * row_height)
            canvas.line(left, y, left + 3 * column_width, y)
        for row, columns in enumerate(rows):
            for col, value in enumerate(columns):
                label(value, left + col * column_width + 7, top + row * row_height + 16)
        return bottom

    label(PROSE[0], 72, 82, 16)
    label(PROSE[1], 72, 116)
    label(PROSE[2], 72, 138)
    bottom = table(TABLES[0], 158)
    label(PROSE[3], 72, bottom + 15)
    label(PROSE[4], 72, bottom + 30)
    table(TABLES[1], bottom + gap)
    canvas.showPage()
    canvas.save()
    font.close()


def tokens(text: str) -> str:
    return " ".join(re.findall(r"\w+", text.casefold()))


def probe(cli: Path, pdf: Path, name: str) -> None:
    args = [str(cli), "extract", str(pdf), "--format", "json", "--content-format", "markdown", "--no-cache"]
    result = subprocess.run(args, capture_output=True, timeout=180, check=True)
    patterns = {
        "native": r"raw_strict=[0-9]+ raw_bordered=[0-9]+ admitted_strict=[0-9]+ admitted_bordered=[0-9]+",
        "grids": r"available=[01] grids=[0-9]+ shapes=[0-9]+",
        "frame": (
            r"raw_rgb=[01] preprocessed=[01] rotate=[01] rotate_unavailable=[01] "
            r"rotate_failed=[01] primary_tsv=[01] identity=[01]"
        ),
        "deskew": r"available=[01] rotated=[01]",
        "mixed": r"supplied_layout=[01] rendered_pages=[0-9]+",
        "batch": r"detached=[01] content=[01]",
        "render": r"pdf_rotate=[0-9]+ crop_used=0 zero_origin=[01]",
        "render_scale": (
            r"page=[0-9]+ width=[0-9]+ height=[0-9]+ dpi=[0-9]+ "
            r"media_width_mpt=[0-9]+ media_height_mpt=[0-9]+ budget_clamped=[01]"
        ),
        "prepare": (
            r"raw_width=[0-9]+ raw_height=[0-9]+ prepared_width=[0-9]+ prepared_height=[0-9]+ dpi=[0-9]+ "
            r"apply_pix=[01] resize_meta=[01] resize_skipped=[01] resize_ok=[01] scale_million=[0-9]+"
        ),
        "deskew_route": r"enabled=[01] binary=[01] measured=[01] attempted=[01] success=[01] rotated=[01]",
        "assignment": (
            r"pix=[01] input_width=[0-9]+ input_height=[0-9]+ "
            r"assigned_width=[0-9]+ assigned_height=[0-9]+ depth=[0-9]+"
        ),
        "tsv": r"first_table=[01] script_outcome=[01] script_table=[01] segmentation_merged=[01] vertical=[01] stopped=[01]",
        "cache": r"enabled=[01] reused=[01] stopped=[01]",
        "table_stop": r"skipped=[01] stopped=[01] recognition_turned=[01]",
        "segmentation_retry": r"candidate=1",
        "clusters": r"merged=[01] count=[0-9]+",
        "region": r"merged=[01] index=[0-9]+ words=[0-9]+ a=[0-9]+ b=[0-9]+ prose=[0-9]+",
        "ocr": r"scan=[01] words=[0-9]+ oriented=[01] regions=[0-9]+",
    }
    observed: dict[str, list[dict[str, int]]] = {}
    for line in result.stderr.decode("utf-8", errors="replace").splitlines():
        prefix, _, counts = line.partition(" ")
        stage = prefix.removeprefix("probe5708_")
        if prefix == f"probe5708_{stage}" and stage in patterns and re.fullmatch(patterns[stage], counts):
            metrics = {key: int(value) for key, value in (pair.split("=") for pair in counts.split())}
            observed.setdefault(stage, []).append(metrics)
            print(f"probe5708_{stage} case={name} {counts}")  # noqa: T201
    if not {"native", "ocr", "grids", "frame"} <= observed.keys():
        raise RuntimeError("required stage receipts are missing")
    check_scale(name, observed)
    data = json.loads(result.stdout)["result"]
    if isinstance(data, list):
        [data] = data
    tables = [table["cells"] for table in data["tables"]]
    cells = [tokens(" ".join(cell for row in table for cell in row)) for table in tables]
    outside = tokens(" ".join(line for line in data["content"].splitlines() if not line.lstrip().startswith("|")))
    shaped = sum(len(table) == 4 and all(len(row) == 3 for row in table) for table in tables)
    inside = sum(any(tokens(line) in table for table in cells) for line in PROSE)
    outside_count = sum(tokens(line) in outside for line in PROSE)
    print(f"probe5708 case={name} tables={len(tables)} shapes={shaped} prose_in={inside} prose_out={outside_count}")  # noqa: T201


def check_scale(name: str, observed: dict[str, list[dict[str, int]]]) -> None:
    def one(stage: str) -> dict[str, int]:
        rows = observed.get(stage, [])
        if len(rows) != 1:
            raise RuntimeError(f"expected one {stage} receipt, got {len(rows)}")
        return rows[0]

    render, raster, prep = one("render"), one("render_scale"), one("prepare")
    frame, batch, assigned = one("frame"), one("batch"), one("assignment")
    read, cache, table_stop = one("tsv"), one("cache"), one("table_stop")
    ocr = one("ocr")
    render_map = (
        render == {"pdf_rotate": 0, "crop_used": 0, "zero_origin": 1}
        and batch == {"detached": 0, "content": 1}
        and frame["raw_rgb"] == 1
        and (raster["width"], raster["height"]) == (prep["raw_width"], prep["raw_height"])
        and min(raster[key] for key in ("dpi", "media_width_mpt", "media_height_mpt")) > 0
        and all(
            abs(raster[axis] * 72_000 - raster[f"media_{axis}_mpt"] * raster["dpi"]) <= 72_000
            for axis in ("width", "height")
        )
    )
    if assigned["pix"]:
        deskew = one("deskew_route")
        no_deskew_turn = deskew["rotated"] == 0 and (
            deskew["enabled"] == 0
            or deskew["binary"] == 0
            or (deskew["attempted"] == 0 and deskew["measured"] == 1)
            or (deskew["attempted"] == 1 and deskew["success"] == 1)
        )
    else:
        no_deskew_turn = prep["apply_pix"] == 0 and not observed.get("deskew_route")
    ocr_scale = (
        no_deskew_turn
        and frame["rotate"] == frame["rotate_unavailable"] == frame["rotate_failed"] == 0
        and prep["resize_ok"] == 1
        and all(prep[f"prepared_{axis}"] == assigned[f"input_{axis}"] == assigned[f"assigned_{axis}"]
                for axis in ("width", "height"))
    )
    primary = (
        read["first_table"] == frame["primary_tsv"] == 1
        and read["script_table"] == read["segmentation_merged"] == read["vertical"] == read["stopped"] == 0
        and cache["reused"] == cache["stopped"] == table_stop["stopped"] == table_stop["skipped"] == 0
        and ocr["oriented"] == table_stop["recognition_turned"] == 0
    )
    print(f"probe5708_scale case={name} render_map={int(render_map)} ocr_scale={int(ocr_scale)} primary={int(primary)}")  # noqa: T201


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--font", type=Path, required=True)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--cli", type=Path)
    mode.add_argument("--emit", type=Path)
    args = parser.parse_args()
    if hashlib.sha256(args.font.read_bytes()).hexdigest() != FONT_SHA256:
        raise ValueError("unexpected fixture font")
    with tempfile.TemporaryDirectory(prefix="outline5708-") as tmp:
        folder = args.emit or Path(tmp)
        folder.mkdir(exist_ok=True, parents=True)
        for name, gap in (("wide", 82), ("close", 42)):
            pdf = folder / f"{name}.pdf"
            render(args.font, pdf, gap)
            text = subprocess.run(["pdftotext", str(pdf), "-"], capture_output=True, timeout=20, check=True)
            if text.stdout.strip():
                raise RuntimeError("fixture contains native text")
            if args.cli:
                probe(args.cli.resolve(), pdf, name)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, RuntimeError, TypeError, KeyError, subprocess.SubprocessError):
        print("probe5708 status=invalid_or_incomplete")  # noqa: T201
        raise SystemExit(1) from None

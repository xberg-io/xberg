"""Check mixed native/OCR page numbers using the public synthetic geometry from #6002."""

import argparse
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path

LETTERS = (
    "春の港町で朝の市場が開き多くの人が魚と野菜を買いに来た夏の庭には白い花が咲き子供たちは川の近くで静かに本を読んだ"
)
WORDS = "harbor meadow lantern copper walnut river engine garden pillar basket orchard timber "
WORDS = (WORDS + "candle marble saddle wagon anchor barrel ladder pepper").split()
SCAN = [
    "The council approved the minutes of the previous meeting.",
    "Crews repaired the hydrants and flushed the old pipe.",
    "The treatment plant replaced two pumps in the spring.",
    "Residents asked for a crossing near the primary school.",
    "The harbour office moves to the ground floor in October.",
    "The board postponed the hearing about the old market.",
]
FONTS = [
    b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    b"<< /Type /Font /Subtype /Type0 /BaseFont /HeiseiMin-W3 /Encoding /UniJIS-UCS2-H /DescendantFonts [5 0 R] >>",
    (
        b"<< /Type /Font /Subtype /CIDFontType0 /BaseFont /HeiseiMin-W3 /DW 1000 /FontDescriptor 6 0 R "
        b"/CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) /Supplement 2 >> >>"
    ),
    (
        b"<< /Type /FontDescriptor /FontName /HeiseiMin-W3 /Flags 6 /FontBBox [-123 -257 1001 910] /ItalicAngle 0 "
        b"/Ascent 709 /Descent -241 /CapHeight 709 /StemV 69 >>"
    ),
]


def stream(data, entries=b""):
    return b"<< %s/Length %d >>\nstream\n" % (entries, len(data)) + data + b"\nendstream"


def pdf(path, contents, picture=None):
    size, pixels = picture or (b"1 1", zlib.compress(b"\xff"))
    image = (
        b"/Type /XObject /Subtype /Image /Width %s /Height %s /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode "
        % tuple(size.split())
    )
    bodies, kids = (
        [b"<< /Type /Catalog /Pages 2 0 R >>", b"", *FONTS, stream(pixels, image)],
        [],
    )
    for content in contents:
        bodies.append(stream(content))
        bodies.append(
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents %d 0 R "
            b"/Resources << /Font << /F 3 0 R /J 4 0 R >> /XObject << /S 7 0 R >> >> >>" % len(bodies)
        )
        kids.append(b"%d 0 R" % len(bodies))
    bodies[1] = b"<< /Type /Pages /Count %d /Kids [%s] >>" % (
        len(kids),
        b" ".join(kids),
    )
    out, offsets = b"%PDF-1.4\n", []
    for number, body in enumerate(bodies, 1):
        offsets.append(len(out))
        out += b"%d 0 obj\n" % number + body + b"\nendobj\n"
    start, count = len(out), len(bodies) + 1
    out += b"xref\n0 %d\n%010d 65535 f \n" % (count, 0) + b"".join(b"%010d 00000 n \n" % o for o in offsets)
    with open(path, "wb") as f:
        f.write(out + b"trailer << /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (count, start))


def text(x, y, size, words):
    return b"BT /F %d Tf %d %d Td (%s) Tj ET\n" % (size, x, y, words.encode())


def typed(number):
    """Twelve English words, nine lines of one Japanese paragraph and the page number."""
    words = [WORDS[(number * 3 + k) % 20] for k in range(12)]
    ops = text(72, 730, 11, " ".join(words[:8])) + text(72, 716, 11, " ".join(words[8:]))
    for row in range(9):
        line = "".join(LETTERS[(number * 7 + row * 38 + k) % len(LETTERS)] for k in range(38))
        ops += b"BT /J 12 Tf 72 %d Td <%s> Tj ET\n" % (
            640 - 15 * row,
            line.encode("utf-16-be").hex().encode(),
        )
    return ops + text(300, 30, 10, str(number))


def generate_fixtures(directory):
    base = directory / "scan"
    scan_content = b"".join(text(72, 640 - 18 * row, 10, line) for row, line in enumerate(SCAN))
    pdf(base.with_suffix(".pdf"), [scan_content])
    subprocess.run(
        [
            "pdftoppm",
            "-r",
            "200",
            "-gray",
            "-singlefile",
            base.with_suffix(".pdf"),
            base,
        ],
        check=True,
    )
    magic, size, maximum, pixels = base.with_suffix(".pgm").read_bytes().split(b"\n", 3)
    width, height = map(int, size.split())
    assert magic == b"P5" and maximum == b"255" and len(pixels) == width * height

    pages = [typed(number) for number in range(1, 9)]
    pdf(directory / "typed.pdf", pages)
    scanned_page = b"q 612 0 0 792 0 0 cm /S Do Q\n" + text(300, 30, 10, "9")
    pdf(
        directory / "typed-and-scan.pdf",
        [*pages, scanned_page],
        (size, zlib.compress(pixels, 9)),
    )


def extract(cli: Path, path: Path, output_format: str, extra_args: tuple[str, ...] = ()) -> str:
    return subprocess.run(
        [
            cli,
            "extract",
            path,
            "--no-cache",
            "--no-config-discovery",
            "--content-format",
            output_format,
            "--format",
            "text",
            *extra_args,
        ],
        text=True,
        encoding="utf-8",
        stdout=subprocess.PIPE,
        check=True,
    ).stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("xberg", type=Path, help="Path to a release CLI with PDF and Tesseract OCR")
    args = parser.parse_args()
    expected = [str(number) for number in range(1, 9)]
    failures = []
    with tempfile.TemporaryDirectory(prefix="xberg-6002-") as workdir:
        directory = Path(workdir)
        generate_fixtures(directory)
        for output_format in ("plain", "markdown"):
            for name in ("typed", "typed-and-scan"):
                content = extract(args.xberg.resolve(), directory / f"{name}.pdf", output_format)
                actual = [line.strip() for line in content.splitlines() if line.strip() in expected]
                # The sentence can only come from the raster on the ninth page.
                scan_read = "council approved the minutes" in " ".join(content.casefold().split())
                print(f"{output_format} {name} typed_numbers={len(actual)} ninth_scan_read={int(scan_read)}")
                if scan_read != (name == "typed-and-scan"):
                    failures.append(f"{output_format} {name} did not exercise the expected OCR route")
                if actual != expected:
                    failures.append(f"{output_format} {name} expected page numbers {expected}, got {actual}")
        without_boxes = extract(
            args.xberg.resolve(),
            directory / "typed-and-scan.pdf",
            "markdown",
            ("--config-json", '{"pdf_options":{"hierarchy":{"include_bbox":false}}}'),
        )
        actual = [line.strip() for line in without_boxes.splitlines() if line.strip() in expected]
        scan_read = "council approved the minutes" in " ".join(without_boxes.casefold().split())
        print(f"markdown typed-and-scan no_bbox typed_numbers={len(actual)} ninth_scan_read={int(scan_read)}")
        if actual != expected or not scan_read:
            failures.append("markdown typed-and-scan without bounding boxes did not preserve folios and OCR")
    if failures:
        print("\n".join(failures), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())

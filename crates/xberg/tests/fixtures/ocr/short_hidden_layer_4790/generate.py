"""Write four scans with a short hidden text layer: heading.pdf, junk.pdf, complete.pdf and mixed.pdf.

Run in an empty directory. It needs `pdftoppm` from Poppler.
"""

import pathlib
import shutil
import subprocess


def pdf(path, pages):
    """Writes `pages`, a list of (content, image object or None)."""
    bodies = [b"<< /Type /Catalog /Pages 2 0 R >>", b"", b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"]
    kids = []
    for content, image in pages:
        number = len(bodies) + 1
        kids.append(number)
        xobject = b" /XObject << /S %d 0 R >>" % (number + 2) if image else b""
        bodies.append(
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents %d 0 R /Resources << /Font "
            b"<< /F1 3 0 R >>%s >> >>" % (number + 1, xobject)
        )
        bodies.append(b"<< /Length %d >>\nstream\n%s\nendstream" % (len(content), content))
        if image:
            bodies.append(image)
    bodies[1] = b"<< /Type /Pages /Kids [%s] /Count %d >>" % (b" ".join(b"%d 0 R" % k for k in kids), len(kids))
    out, offsets = bytearray(b"%PDF-1.4\n"), []
    for number, body in enumerate(bodies, 1):
        offsets.append(len(out))
        out += b"%d 0 obj\n%s\nendobj\n" % (number, body)
    xref = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(bodies) + 1)
    out += b"".join(b"%010d 00000 n \n" % offset for offset in offsets)
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(bodies) + 1, xref)
    pathlib.Path(path).write_bytes(out)


def text(lines, mode=b""):
    return b"".join(b"BT %s/F1 %d Tf %d %d Td (%s) Tj ET\n" % (mode, s, x, y, t.encode()) for x, y, s, t in lines)


def picture(lines):
    """The picture of a page of `lines` as a JPEG image object, which the raster proof of the band rule refuses."""
    pdftoppm = shutil.which("pdftoppm")
    if pdftoppm is None:
        raise SystemExit("pdftoppm is not on PATH")
    pdf("source.pdf", [(text(lines), None)])
    subprocess.run([pdftoppm, "-jpeg", "-gray", "-r", "150", "-singlefile", "source.pdf", "page"], check=True)
    data = pathlib.Path("page.jpg").read_bytes()
    return (
        b"<< /Type /XObject /Subtype /Image /ColorSpace /DeviceGray /BitsPerComponent 8 /Width 1275 /Height 1650 "
        b"/Filter /DCTDecode /Length %d >>\nstream\n%s\nendstream" % (len(data), data)
    )


def scan(shown, hidden):
    return b"q 612 0 0 792 0 0 cm /S Do Q\n" + text(hidden, b"3 Tr "), picture(shown)


head = [(72, 720, 24, "Annual Water Report"), (72, 680, 16, "Summary of the year")]
prose = [
    "The city tested the drinking water at twelve stations during the year.",
    "Every station met the legal limit for lead, copper and nitrate.",
    "The treatment plant replaced two pumps and cleaned the main reservoir.",
    "Residents reported fewer complaints about taste than in the year before.",
    "Crews flushed the old mains in spring and again before the first frost.",
    "Two hydrants near the market were repaired after a report in August.",
    "The budget for next year keeps the same rate for every household.",
    "Questions about a bill go to the counter on the ground floor.",
]
lines = head + [(72, 650 - 22 * i, 11, line) for i, line in enumerate(prose)]
junk_layer = [(72, 720, 11, "qzvx plorth wemble dratch"), (72, 700, 11, "snurf kelpo vintag")]

heading = scan(lines, head)
junk = scan(lines, junk_layer)
pdf("heading.pdf", [heading])
pdf("junk.pdf", [junk])
# A layer that holds all the words of its short page.
pdf("complete.pdf", [scan(lines[:3], lines[:3])])
pdf("mixed.pdf", [heading, (text(lines), None), junk])

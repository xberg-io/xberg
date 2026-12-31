import math

NAMES = [
    "Riverside Avenue",
    "Meadow Street",
    "Harbor Road",
    "Chestnut Lane",
    "Orchard Drive",
    "Mill Bridge",
    "Station Plaza",
    "Willow Court",
    "Garden Terrace",
    "Market Square",
    "Riverside Avenue",
    "Meadow Street",
]
SIZE = 5.5
ops = []
for i, name in enumerate(NAMES):  # four rows of three labels
    x, y, angle = 60 + i % 3 * 180, 60 + i // 3 * 52, 20.0
    for ch in name:  # each letter has its own text matrix and turns 4 degrees more than the one before
        c, s = SIZE * math.cos(math.radians(angle)), SIZE * math.sin(math.radians(angle))
        ops.append(f"BT /F1 1 Tf {c:.4f} {s:.4f} {-s:.4f} {c:.4f} {x:.3f} {y:.3f} Tm ({ch}) Tj ET")
        x, y, angle = x + 0.72 * c, y + 0.72 * s, angle - 4
content = "\n".join(ops).encode()
objects = [
    b"<</Type/Catalog/Pages 2 0 R>>",
    b"<</Type/Pages/Kids[3 0 R]/Count 1>>",
    b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>>>>>",
    b"<</Length %d>>\nstream\n" % len(content) + content + b"\nendstream",
    b"<</Type/Font/Subtype/Type1/BaseFont/Courier>>",
]
out, offsets = b"%PDF-1.4\n", []
for number, body in enumerate(objects, 1):
    offsets.append(len(out))
    out += b"%d 0 obj\n" % number + body + b"\nendobj\n"
start = len(out)
out += b"xref\n0 6\n0000000000 65535 f \n" + b"".join(b"%010d 00000 n \n" % o for o in offsets)
out += b"trailer\n<</Size 6/Root 1 0 R>>\nstartxref\n%d\n%%%%EOF\n" % start
open("labels.pdf", "wb").write(out)

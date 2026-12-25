import sys

from PIL import Image, ImageDraw, ImageFont

WORDS = (
    "harbor meadow council library garden bicycle painter orchard window bridge lantern festival "
    "schedule winter market teacher museum river station village"
).split()
page = Image.new("RGB", (3300, 5100), (250, 248, 240))
draw = ImageDraw.Draw(page)
font = ImageFont.load_default(size=52)
for line in range(60):
    text = " ".join(WORDS[(line * 7 + n) % len(WORDS)] for n in range(8))
    draw.text((250, 250 + line * 76), text, fill=(20, 20, 30), font=font)
if "gray" in sys.argv[2:]:
    page = page.convert("L")
page.save(sys.argv[1], "PDF", resolution=300.0, quality=85)

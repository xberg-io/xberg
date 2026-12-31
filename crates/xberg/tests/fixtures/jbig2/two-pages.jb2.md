Two synthetic pages set in DejaVu Sans, encoded as one standalone JBIG2 file with jbig2enc 0.29.
Reproduce from this directory with:

```sh
python3 - <<'PY'
from PIL import Image, ImageDraw, ImageFont

font = ImageFont.truetype("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 40)
for number, text in enumerate(["First harbour page", "Second harbour page"], 1):
    image = Image.new("L", (500, 150), 255)
    ImageDraw.Draw(image).text((40, 50), text, font=font, fill=0)
    image.point(lambda value: 0 if value < 160 else 255).convert("1").save(f"page-{number}.pbm")
PY
jbig2 -s page-1.pbm page-2.pbm > two-pages.jb2
rm page-1.pbm page-2.pbm
```

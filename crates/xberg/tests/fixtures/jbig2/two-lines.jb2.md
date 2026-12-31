Synthetic page with two lines of text set in DejaVu Sans, encoded as a standalone JBIG2 file with
jbig2enc 0.29. Reproduce from this directory with:

```sh
python3 - <<'PY'
from PIL import Image, ImageDraw, ImageFont

image = Image.new("L", (900, 300), 255)
draw = ImageDraw.Draw(image)
font = ImageFont.truetype("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 40)
draw.text((40, 60), "The quiet crew measured 3.75 metres", font=font, fill=0)
draw.text((40, 140), "at the harbour before sunrise.", font=font, fill=0)
image.point(lambda value: 0 if value < 160 else 255).convert("1").save("page.pbm")
PY
jbig2 -s page.pbm > two-lines.jb2
rm page.pbm
```

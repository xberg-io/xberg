# HEIF image sequences

`grayscale.heifs` is a two-frame grey-scale HEVC sequence. Its major brand is `hevx`, because grey-scale HEVC needs
the range extensions profile. It holds a primary image item (`hvc1`) and an image sequence track of the same page.

The page is synthetic: two lines of text set in DejaVu Sans, drawn for this repository. It contains no third-party
content.

Made with Pillow and `heif-enc` of libheif 1.23.7 with x265 (earlier libheif versions, such as 1.17, do not write
sequences):

```python
from PIL import Image, ImageDraw, ImageFont

image = Image.new("L", (900, 300), 255)
draw = ImageDraw.Draw(image)
font = ImageFont.truetype("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 40)
draw.text((40, 60), "The quiet crew measured 3.75 metres", font=font, fill=0)
draw.text((40, 140), "at the harbour before sunrise.", font=font, fill=0)
image.save("page.png")
```

```sh
heif-enc -S -q 70 -o grayscale.heifs page.png page.png
```

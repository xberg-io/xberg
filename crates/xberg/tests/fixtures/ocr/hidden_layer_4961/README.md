`on.pdf` and `beside.pdf` are the one-page repro of #4961. Both embed the same
300 dpi scan of four printed lines under an invisible (render mode 3) layer of
digits, one digit per letter of each printed word. In `on.pdf` the layer sits on
the printed words; in `beside.pdf` the same layer lies 9 points lower, between
the lines. The scan holds no customer data; it was rendered from the prose in
`generate.py`.

Run `python3 generate.py` (Python 3 and Poppler's `pdftoppm`) to rebuild the
files. The checked-in PDFs depend on the Poppler rasterizer and its Courier
font, so another build may produce a different but equivalent raster.

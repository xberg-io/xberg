Synthetic scans whose invisible text layer is short. Each scan is one 150 ppi gray JPEG.

- `heading.pdf`: the layer holds the two headings. It does not hold the eight sentences.
- `junk.pdf`: the layer holds six words that are not on the page.
- `complete.pdf`: the layer holds all 19 words of the page.
- `mixed.pdf`: the page of `heading.pdf`, a page of typed text and the page of `junk.pdf`.

Run `generate.py` in an empty directory to make the files again. It needs Poppler's `pdftoppm`.

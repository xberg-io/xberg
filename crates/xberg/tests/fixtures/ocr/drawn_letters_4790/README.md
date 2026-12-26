Synthetic pages with little typed text. The words are invented.

- `page_number.pdf`: ten sentences whose letters are drawn as filled paths, above a typed line with the page number. The page is turned by 180 degrees.
- `two_lines.pdf`: the same ten sentences under two typed lines. The page also draws a form that holds a thin rule.
- `labels.pdf`: a plan with eight short labels drawn as stroked paths, between a typed title and a typed sheet number.
- `stamp.pdf`: the ten sentences as one 150 ppi JPEG that covers the page, under a typed stamp.
- `figure.pdf`: a bar chart without lettering between two typed lines.
- `small_picture.pdf`: three of the sentences as a small JPEG under one typed line.
- `issue_scan.pdf`, `issue_form.pdf`, `issue_turned.pdf`, `issue_paths.pdf`: the four pages of issue #4790 with eight lines each, between a typed header and a typed footer. The lines are a JPEG that covers the page, filled paths in a form, filled paths on a page turned by 180 degrees, and filled paths.

Run `generate.py` in an empty directory with the path of `crates/xberg-native-pdf/src/fonts/assets/DejaVuSans.ttf` to make the files again. It needs fontTools and Poppler's `pdftoppm`.

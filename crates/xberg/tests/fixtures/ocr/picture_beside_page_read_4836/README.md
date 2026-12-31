Synthetic pages with a small picture of text. The words are invented.

- `scan_and_small_picture.pdf`: ten sentences as one 150 ppi JPEG that covers the page, under three typed lines. A second JPEG holds three lines with four numbers. The page paints it at a quarter of its size, so a read of the whole page cannot read it.
- `scan_and_readable_picture.pdf`: the same page with the second JPEG at its full size, so a read of the whole page reads it too.
- `scan_and_readable_line.pdf`: the page with one line as the second JPEG at its full size. A read of the whole page reads it as a paragraph, not as a table.
- `scan_and_readable_line_on_a_moved_page.pdf`: the page of `scan_and_readable_line.pdf` with its box and its content moved by (1000, 1000).
- `scan_and_readable_table_and_line.pdf`: the page with the three lines and the one line as two JPEGs at their full size. A read of the whole page reads the three lines as a table and the one line as a paragraph.
- `scan_and_small_line_same_number.pdf`: the page with one line as the second JPEG at a quarter of its size. The line holds the number 27,450, which the JPEG that covers the page holds at another place.
- `picture_page_then_scan_and_small_picture.pdf`: a page with one typed line and a small picture, then the page of `scan_and_small_picture.pdf`.
- `small_picture_alone.pdf`: the same page without the JPEG that covers the page.

Run `generate.py` in an empty directory to make the files again. It takes the path of `../drawn_letters_4790/generate.py` and the path of `crates/xberg-native-pdf/src/fonts/assets/DejaVuSans.ttf`.

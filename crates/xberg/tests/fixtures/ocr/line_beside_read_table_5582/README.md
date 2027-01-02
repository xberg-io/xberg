Synthetic pages of one 300 dpi picture with a table, and one or two typed lines. The words are invented.

- `title_above.pdf`: a title and a table in the picture. The typed line stands between them.
- `line_below.pdf`: a table and a note in the picture. The typed line stands between them.
- `text_on_both_sides.pdf`: a title, a table and a note. One typed line stands above the table and one below it.
- `table_alone.pdf`: the same typed lines, and only the table in the picture.
- `two_tables.pdf`: a title, two tables and a note. One typed line stands between the tables and one below them.
- `loose_cells.pdf`: as `two_tables.pdf`, with a second table of words that OCR prints cell by cell.
- `text_column_beside.pdf`: a title, a table and a column of text beside it. One typed line stands above them and one below.
- `turned.pdf`: the page of `text_on_both_sides.pdf` with its content on its side and a `/Rotate` of 90 degrees.
- `turned180.pdf` and `turned270.pdf`: the same page with a `/Rotate` of 180 and of 270 degrees.
- `moved_box.pdf`: the page of `text_on_both_sides.pdf` with a page box that does not start at the origin.
- `line_inside.pdf`: a title, a table and a note. The typed line stands between two rows of the table.
- `stacked_between.pdf`: two tables with one header row. One typed line stands between them.
- `same_head_stacked.pdf`: the same tables, with typed lines above them, between them and below the note.
- `side_same_head.pdf`: two tables with one header row side by side, which OCR reads cell by cell, and typed lines above and below.
- `three_stacked.pdf`: three tables with one header row and a typed line in each gap. OCR reads the middle table cell by cell.
- `same_head3_second_cells.pdf`: two tables with one header row. OCR reads the second one cell by cell. One typed line stands between them and one below.
- `one_head_words_read.pdf`: a painted line with the words of a header row above that table, and typed lines above and below the table.
- `upside_down_two_tables.pdf`: two tables with as many rows each, which OCR reads as rows, and a typed line between them, all upside down and with no `/Rotate`.

Run `generate.py` in an empty directory to make the files again. It needs Pillow and takes the path of `crates/xberg-native-pdf/src/fonts/assets/DejaVuSans.ttf`.

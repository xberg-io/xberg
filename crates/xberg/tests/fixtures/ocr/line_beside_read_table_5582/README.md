Synthetic pages of one 300 dpi picture with a table, and one or two typed lines. The words are invented.

- `title_above.pdf`: a title and a table in the picture. The typed line stands between them.
- `line_below.pdf`: a table and a note in the picture. The typed line stands between them.
- `text_on_both_sides.pdf`: a title, a table and a note. One typed line stands above the table and one below it.
- `table_alone.pdf`: the same typed lines, and only the table in the picture.
- `two_tables.pdf`: a title, two tables and a note. One typed line stands between the tables and one below them.
- `loose_cells.pdf`: as `two_tables.pdf`, with a second table of words that OCR prints cell by cell.
- `text_column_beside.pdf`: a title, a table and a column of text beside it. One typed line stands above them and one below.
- `turned.pdf`: the page of `text_on_both_sides.pdf` with its content on its side and a `/Rotate` of 90 degrees.
- `line_inside.pdf`: a title, a table and a note. The typed line stands between two rows of the table.

Run `generate.py` in an empty directory to make the files again. It needs Pillow and takes the path of `crates/xberg-native-pdf/src/fonts/assets/DejaVuSans.ttf`.

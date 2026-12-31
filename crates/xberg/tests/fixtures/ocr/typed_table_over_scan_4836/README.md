Synthetic pages with typed text over a scan of ten sentences. The words are invented. The scan is one 150 ppi JPEG that covers the page.

- `typed_table.pdf`: a ruled table and a line above it, both typed. The scan holds neither.
- `typed_table_without_rules.pdf`: the same page without the rules of the table.
- `typed_table_also_in_scan.pdf`: a ruled typed table. The scan holds the same words at the same places.
- `typed_table_other_cell_in_scan.pdf`: the same page, but one cell of the scan holds another number.
- `typed_line_also_in_scan.pdf`: a typed line above a table of the scan. The scan holds the same line at the same place.
- `typed_equal_rows_also_in_scan.pdf`: a ruled typed table with two equal rows, which the scan holds too. The same row is typed once more between them, where the scan is empty, so the page shows it three times.
- `typed_contents_list.pdf`: four typed lines of a table of contents, each with a number, a title and a page number. The scan holds none of them.

Run `generate.py` in an empty directory to make the files again. It takes the path of `../drawn_letters_4790/generate.py` and the path of `crates/xberg-native-pdf/src/fonts/assets/DejaVuSans.ttf`.

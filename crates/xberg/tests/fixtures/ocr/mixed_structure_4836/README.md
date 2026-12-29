Synthetic documents of eight typed pages and a ninth page of large drawn letters under two typed lines, and seven documents with a line that repeats. The words are invented. A typed page holds a few English words, nine lines of one Japanese paragraph and its page number. The structure of such a page leaves out the page number, and it joins the Japanese lines to one word.

- `under.pdf`: 22 English words a page. The structure holds a little less than 70 % of the words of the text layer.
- `over.pdf`: 23 English words a page. The structure holds a little more than 70 %.
- `table.pdf`: 12 English words a page, so less than 70 %, and a ruled typed table on page 3.
- `small_letters.pdf`: as `table.pdf`, with drawn letters that the check of the page operators finds without a render.
- `both_checks.pdf`: as `small_letters.pdf`, with the large drawn letters of `table.pdf` on a tenth page.
- `picture_over_text_beside_added.pdf`: a typed page, a picture of prose that covers a typed header and foot, and a page of large drawn letters.
- `covered_table_beside_added.pdf`: the eight typed pages of `table.pdf`, a page of large drawn letters with a typed table under a white box, and a page of large drawn letters.
- `placed_label.pdf`: one page of large drawn letters under two typed lines, and a typed label in content that is marked as placed from another PDF. The text layer leaves the label out.
- `placed_label_over_hidden_line.pdf`: one page of large drawn letters without typed text that shows, a hidden line at the foot, and such a label.
- `repeated_hidden_line_3.pdf`: three pages of large drawn letters without typed text that shows. A small drawn line at the foot is the same on each page, and an invisible text layer holds only that line.
- `repeated_hidden_line_6.pdf`: six such pages.
- `repeated_long_hidden_line.pdf`: three such pages with a line of more than 80 letters and digits.
- `repeated_long_line_under_prose.pdf`: three pages that are a picture of 24 lines of prose over a small line of more than 80 letters and digits. The line is the same on each page, and an invisible text layer holds only that line.
- `numbered_hidden_line.pdf`: six pages of large drawn letters as above, with the number of the page in the line.
- `hidden_line_beside_typed_pages.pdf`: six such pages between sixteen typed pages, all with the same line at the foot.
- `running_line_of_typed_pages.pdf`: one such page after the first of three typed pages, all with the same line. Three is the least number of typed pages on which the line counts as a running footer.

Run `generate.py` in an empty directory to make the files again. It takes the path of `../drawn_letters_4790/generate.py` and the path of `crates/xberg-native-pdf/src/fonts/assets/DejaVuSans.ttf`.

Synthetic documents of eight typed pages and a ninth page of large drawn letters under two typed lines. The words are invented. A typed page holds a few English words, nine lines of one Japanese paragraph and its page number. The structure of such a page leaves out the page number, and it joins the Japanese lines to one word.

- `under.pdf`: 22 English words a page. The structure holds a little less than 70 % of the words of the text layer.
- `over.pdf`: 23 English words a page. The structure holds a little more than 70 %.
- `table.pdf`: 12 English words a page, so less than 70 %, and a ruled typed table on page 3.
- `small_letters.pdf`: as `table.pdf`, with drawn letters that the check of the page operators finds without a render.
- `both_checks.pdf`: as `small_letters.pdf`, with the large drawn letters of `table.pdf` on a tenth page.

Run `generate.py` in an empty directory to make the files again. It takes the path of `../drawn_letters_4790/generate.py` and the path of `crates/xberg-native-pdf/src/fonts/assets/DejaVuSans.ttf`.

# Margin-only pages with a native header in another script (#3665)

The three PDFs are composed from two fixtures already in this repository, with the standard library only:

- `pdf_outlined_table_2973/headless.pdf`: a table drawn as filled glyph outlines, with no native text.
- `pdf/khmer-cluster-2536/khmer-short-fully-mapped.pdf`: a short line of Khmer text in the top margin, with its embedded font subset and a complete `/ToUnicode` map.

Page kinds:

- `english`: four lines of invented English text in Helvetica.
- `khmer`: the Khmer line, moved down into the body of the page.
- `khmer-band`: the outlined table, with the Khmer line in the top margin as its only native text.
- `latin-band`: the outlined table, with an invented English header line in the top margin as its only native text.

`selected-pages.pdf` is `english`, `khmer`, `khmer-band`, `latin-band`. `whole-document.pdf` is `khmer`, `khmer-band`. `whole-document-latin.pdf` is `latin-band` twice.

From this directory, regenerate with:

```sh
python3 -I compose.py ../pdf_outlined_table_2973/headless.pdf ../pdf/khmer-cluster-2536/khmer-short-fully-mapped.pdf .
```

SHA-256 digests:

- `selected-pages.pdf` `1035a1c361dd53c4ee7d420cde326f241b05ea19436d6d8f0a335e6f649e7120`
- `whole-document.pdf` `2c5a1711376459e06354269606e668b409f7e9e207998e7e0650045c7efe75c8`
- `whole-document-latin.pdf` `33f6c62d373ea58e926ee5e0f4f735065fae8101ec411893f8a8ffa4d981ab8b`

The Khmer font subset is Noto Sans Khmer, under the OFL in `pdf/khmer-cluster-2536/OFL.txt`.

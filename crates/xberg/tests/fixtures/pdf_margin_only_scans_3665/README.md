# Synthetic margin-only scans for issue #3665

`scan-only.pdf` has three pages. Each page is one grey picture of invented prose over the whole page. The text layer of
each page holds only a running header framed by asterisks in the top margin, a line of invented words and the page
number in the bottom margin. Every page is a scan, so the whole document goes to OCR in one read.

`marked.pdf` has a first page of native prose and two scans of the same picture after it, so only the scans go to OCR.
The text layer of each scan holds the framed header, the row `Total 500*` with a footnote mark 1 point high, and the
page number.

From this directory, regenerate both with (needs `pdftoppm` from Poppler):

```sh
python3 scan_only.py scan-only.pdf marked.pdf
```

With `pdftoppm` 24.02.0, `scan-only.pdf` has the SHA-256 digest
`bf4f05501feabda493f2fe33eaa5a8d9d817b6a5e3cf8d19bc734c31d1ea199e` and `marked.pdf` has
`b58f720420d181bc771fafd13e70aa5e42f3f8e4a8d3a1894910990d6fa9daf4`. Another Poppler version can render the picture
with other pixels.

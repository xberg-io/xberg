# Synthetic margin-only scans for issue #3665

`scan-only.pdf` has three pages. Each page is one grey picture of invented prose over the whole page. The text layer of
each page holds only a running header framed by asterisks in the top margin, a line of invented words and the page
number in the bottom margin. Every page is a scan, so the whole document goes to OCR in one read.

`marked.pdf` has a first page of native prose and two scans of the same picture after it, so only the scans go to OCR.
The text layer of each scan holds the framed header, the row `Total 500*` with a footnote mark 1 point high, and the
page number.

`repeated.pdf` is `marked.pdf` with the row `Page 7.` in place of `Total 500*`, once in the top margin and once in the
bottom margin, each with a period 1 point high.

`repeated-scans.pdf` has three scans and no native page, so the whole document goes to OCR in one read. The text layer
of each page is that of `repeated.pdf`, and its picture holds a body row `Page 7` below the prose.

From this directory, regenerate all four with (needs `pdftoppm` from Poppler):

```sh
python3 scan_only.py scan-only.pdf marked.pdf repeated.pdf repeated-scans.pdf
```

With `pdftoppm` 24.02.0, `scan-only.pdf` has the SHA-256 digest
`bf4f05501feabda493f2fe33eaa5a8d9d817b6a5e3cf8d19bc734c31d1ea199e`, `marked.pdf` has
`b58f720420d181bc771fafd13e70aa5e42f3f8e4a8d3a1894910990d6fa9daf4`, `repeated.pdf` has
`5241374ac056893db0c6bfa05ae4305d94e4444d041ce4574d43beb007cec76a` and `repeated-scans.pdf` has
`ae74eac2b54f197d6fbaba25d9d35b8a5a6dab01a3941fa459a0b403b4a59315`. Another Poppler version can render the picture with other pixels.

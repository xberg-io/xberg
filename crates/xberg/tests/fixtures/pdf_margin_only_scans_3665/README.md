# Synthetic margin-only scans for issue #3665

`scan-only.pdf` has three pages. Each page is one grey picture of invented prose over the whole page. The text layer of
each page holds only a running header framed by asterisks in the top margin, a line of invented words and the page
number in the bottom margin. Every page is a scan, so the whole document goes to OCR in one read.

From this directory, regenerate with (needs `pdftoppm` from Poppler):

```sh
python3 scan_only.py scan-only.pdf
```

With `pdftoppm` 24.02.0, `scan-only.pdf` has the SHA-256 digest
`bf4f05501feabda493f2fe33eaa5a8d9d817b6a5e3cf8d19bc734c31d1ea199e`. Another Poppler version can render the
picture with other pixels.

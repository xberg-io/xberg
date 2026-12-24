# Large scanned page under the default limits (#4991)

`scan.pdf` and `scan-gray.pdf` are one-page 11 x 17 in image-only PDFs holding a single
3300 x 5100 px 300 dpi JPEG (DeviceRGB and DeviceGray) of 60 lines of eight words. The
compressed file is about 1.6 MB, but the decoded picture and page canvas exceed the
default `security_limits.max_content_size` (100 MiB) in both the page renderer and OCR
preprocessing. The default extraction must read all 480 words from source-image strips
without configuration, and a budget below the source strips must still fail with an error
naming `security_limits.max_content_size`.

Regenerate with Pillow 13.0.0:

```sh
uv run --no-project --with pillow==13.0.0 python make_scan.py scan.pdf
uv run --no-project --with pillow==13.0.0 python make_scan.py scan-gray.pdf gray
```

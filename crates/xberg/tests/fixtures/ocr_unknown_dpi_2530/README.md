# Unknown-DPI raster records

Synthetic input for [Xberg #2530](https://github.com/xberg-io/xberg/issues/2530).
The 4000 × 3000 RGB source draws 30 numbered lines of 48-pixel text on a
solid light green background. The PNG is the original diagnostic file.
The TIFF uses lossless Deflate compression to fit the fixture size limit
and decodes to the same RGB bytes as the original LZW TIFF. Both have
unknown physical resolution. The fixed encoded files have reproducible
workspace charges.

The decoded RGB SHA-256 is
`330d829ccd4aea982adb250e9d3215691b16fc2880617f79829e1c796ed5ff3e`.
The complete OCR oracle uses all 270 ordered lexical words from the source,
including the 30 distinct two-digit record numbers.

`large-scan.pdf` is a synthetic single-page PDF with one 4600 × 7100 grayscale
image on a 46 × 71 inch page. The image contains a large heading and 42 rows
of fine print. The 64 MiB regression asserts that OCR succeeds, recovers
the heading, and keeps the 42 `number` and 42 `reviewer` words of the fine
print at the reduced DPI.

`raw-records.png` keeps the 30 source lines and recolors the background to
RGB (196, 188, 170), below the 80% paper-luminance floor of the automatic
preprocessing gate, so the engine leaves it unpreprocessed. The first version
used RGB (236, 228, 210), which stopped exercising that path once the gate
measured a tinted page's own paper level (#3358). The new image scales every
channel of the original by the background ratio, so the text keeps its shape
and its contrast ratio. It has no PNG physical-density chunk and exercises the
raw downscale path reported in #2618. The decoded RGB SHA-256 is
`54c8201cc2d8bc9a61dd30a160534fc4a32a3a0a7b62e7e55317a41582b981e3` and the
encoded SHA-256 is
`1a1cc7a47a84a6a5d24fbd708abc8f62d3c1cd5680f9c0a17247f20862921058`.

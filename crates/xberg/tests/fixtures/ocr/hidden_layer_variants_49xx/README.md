These one-page scans reproduce the hidden-text-layer variants of issues #4926, #4933 and #4934,
plus the two-page #4935 document. Each was written by the Python repro in its issue, using
`pdftoppm -gray -r 150` for the picture and a render-mode-3 Helvetica text layer.

- `garbled.pdf` (#4926): the first four lines of the page with every letter and digit rotated.
- `partial-long.pdf` (#4933): the first six lines of the page, correct; the invisible layer is
  over 200 non-space characters so the second hidden-layer probe judges it.
- `partial-short.pdf` (#4934): the first three lines of the page, correct.
- `mixed.pdf` (#4935): the same picture with no text layer on page 1, then `partial-long.pdf` as
  page 2 (`pdfunite blank.pdf partial-long.pdf mixed.pdf`).

SHA-256:

```
bab339cc6b3d26702a24637e89ddabd998e40b16e29f3103aae440aa4613d353  garbled.pdf
123870874572419cfc221287147695c962323b8c47bb499ddc7f0f6e11867020  partial-long.pdf
d8f7703b0e9025f0db38eb319d9bd2f996fff3e3117368731e25c8e6da271dec  partial-short.pdf
06507e52edfc5dc963a54bf9551f5f829434a8c48f76a69ab432990697531974  mixed.pdf
```

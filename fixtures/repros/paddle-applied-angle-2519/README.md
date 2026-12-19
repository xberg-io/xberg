# Paddle detected orientation and applied correction (#2519)

Public reference: [issue #2519](https://github.com/xberg-io/xberg/issues/2519),
[paddle-rotate-90.pdf](https://github.com/user-attachments/files/34433941/paddle-rotate-90.pdf).
The attachment is reference-only: it has no explicit redistribution license and its bytes are not committed.

The 72,288-byte PDF has SHA-256
`4cf1882b3fe5af4cf3683f3de3f43bacd183381d586728aa5bcdb7095d4d93d6`.
It has three pages, each with `/Rotate 90`, one 2000 × 1080 RGB image, and no native text.
Independent display rendering shows `ALPHA FIRST`, `BRAVO NEXT`, `OMEGA LAST` in that order:
stacked vertically on page 1, left to right on page 2, and in staggered rows on page 3.

The PDF OCR pipeline pre-rotates `/Rotate`d pages upright before calling `PaddleOcrBackend`
(`PageOrientationHandling::RequiresUpright`). When `auto_rotate: true` is used on raw images,
the backend applies a 90° clockwise pixel correction for a detected orientation of 270°.

For real qualification, verify the original attachment hash, use the issue's PP-OCRv6 small
Chinese configuration with `auto_rotate: true`, disable result caches, and compare both the
whole document and all three requested page outputs with the six ordered source words.
Retain an `auto_rotate: false` control and the actual orientation/model revision diagnostics.

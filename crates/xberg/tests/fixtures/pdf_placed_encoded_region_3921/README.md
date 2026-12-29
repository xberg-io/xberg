Four gzip-compressed one-page PDFs with invented words: 40 lines of ASCII prose in the left column and a
`/PlacedPDF` region of 24 lines in the right column. In `one-byte-codes` the region uses one-byte codes above 127
named by an Encoding Differences array, in `two-byte-codes` two-byte Identity-H codes with a ToUnicode map. In
`encoded-copy` both columns use the two-byte codes and the region copies the first 24 lines of the left column.
The page shows that copy in the right column, so the text holds those lines twice. In `copy-in-place` the same copy
lies on the lines that it copies, so the text holds them once.

`python3 generate.py` rewrites the files byte for byte.

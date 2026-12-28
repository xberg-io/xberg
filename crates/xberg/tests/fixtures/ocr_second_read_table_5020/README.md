# Faint ledger scan (#5020)

`ledger.pdf` is written by the checked-in `gen_reads.py` with arguments
`seed=2002, bold=0, size=6, dpi=90, ink=160, paper=225`
(`python3 -I gen_reads.py ledger.pdf 2002 0 6 90 160 225`) (MD5
`01ab518e6dc38d3152cdb733f7fae55e`, SHA-256
`ff483a0abe4fca076409ac5b6e708e594c93213b0c585b75bf593b1002152df0`).
It is a single invented municipal ledger page rendered as a low-contrast gray scan.
The unbinarized second read misread `Roof inspection` as `Raof inspection` with higher
confidence and replaced the right word in the table cell before #5020 was fixed.

It needs `reportlab` and Poppler's `pdftoppm`.

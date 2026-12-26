Synthetic scans for issue #4994. `gen_scans.py` writes a born-digital page with two ruled tables and a
caption that stands over the columns of the first one. `pdftoppm -gray -r 150` makes the picture, and a
render-mode-3 Helvetica layer holds the first three lines of the page.

- `caption-over-table.pdf`: the one page. The read of the table takes the caption into its header cells
  in another order than the layer has it.
- `second-page-layer.pdf`: the same picture with no text layer on page 1, then `caption-over-table.pdf`
  as page 2 (`pdfunite`).

SHA-256:

```text
cd98225c1c556a8c80c935e828c2a85a2bec0e2ebc0e02ccbf95e24c60b14efa  caption-over-table.pdf
91f1d67ee5d939ebf35877095be604d8cc0928faece516055226417ae41d3bbc  second-page-layer.pdf
```

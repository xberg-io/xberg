Synthetic scans for issue #4994. `gen_scans.py` writes a born-digital page with two ruled tables and a
caption that stands over the columns of the first one. `pdftoppm -gray -r 150` makes the picture, and a
render-mode-3 Helvetica layer holds the first three lines of the page.

- `caption-over-table.pdf`: the one page. The read of the table takes the caption into its header cells
  in another order than the layer has it.
- `second-page-layer.pdf`: the same picture with no text layer on page 1, then `caption-over-table.pdf`
  as page 2 (`pdfunite`).
- `paragraphs-above-table.pdf`: a scan of `regression_pages/irs-p946--2024-p23.pdf` (IRS publication,
  public domain), made the same way. Body paragraphs stand around a table. With layout detection they
  print only from the page document of the read.

SHA-256:

```text
0cda95beaafa7367d75698241b1b903d3ab7d321d8c33ef635344430117be6c3  paragraphs-above-table.pdf
cd98225c1c556a8c80c935e828c2a85a2bec0e2ebc0e02ccbf95e24c60b14efa  caption-over-table.pdf
91f1d67ee5d939ebf35877095be604d8cc0928faece516055226417ae41d3bbc  second-page-layer.pdf
```

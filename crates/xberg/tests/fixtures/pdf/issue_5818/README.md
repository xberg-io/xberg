Synthetic pages made for issue #5818. The text is invented and free to redistribute.

`formula_lines.pdf` holds one column of justified sentences with display formulas between the paragraphs. Inline formulas with lowered marks cut each line into many short pieces, so the page looks like two columns to a reader that only counts pieces. The page has a number and a running head at its top.

`uneven_columns.pdf` holds two columns of 290 and 171 points. The gutter between them is 7 points wide and stands right of the page middle. The left column must be read before the right one.

Run `python3 generate.py .` in this directory to make the files again. The script needs `reportlab`.

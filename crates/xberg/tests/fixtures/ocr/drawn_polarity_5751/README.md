These synthetic pages reuse the filled DejaVu Sans paths from `../drawn_letters_4790/issue_paths.pdf`. Run `python3 generate.py` to regenerate the four PDFs with the Python standard library.

All pages have the same visible native heading and a dark panel. The page rotation and inverse paint transform leave them upright to the reader and bypass the shortcut for unrotated filled outlines. There are no embedded images or typed body lines.

- `letters.pdf` has four rows of dark outlined letters on white paper.
- `letters-and-decoration.pdf` adds 231 light hollow ornaments to the panel, in triples with wide gaps between them.
- `decoration.pdf` has only the decorated panel and the native heading.
- `split-polarity.pdf` has two text rows on white paper and two in reversed colors on the panel.

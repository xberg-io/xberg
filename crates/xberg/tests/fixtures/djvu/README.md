# DjVu text layers

`text-layer.djvu` is a bundled document with three blank 64x80 pages and a shared annotation component. Page 1 has a
compressed text layer with two paragraphs, page 2 has none, and page 3 has one line. The pages and the text are
synthetic, written for this repository. The file contains no third-party content.

Made with DjVuLibre 3.5.28 from `page-1.txt` and `page-3.txt`:

```sh
{ printf 'P4\n64 80\n'; head -c 640 /dev/zero; } > blank.pbm
for page in 1 2 3; do cjb2 -dpi 100 blank.pbm "p$page.djvu"; done
djvused p1.djvu -e 'select 1; set-txt page-1.txt; save'
djvused p3.djvu -e 'select 1; set-txt page-3.txt; save'
djvm -c text-layer.djvu p1.djvu p2.djvu p3.djvu
echo '(background #FFFFFF)' > shared.txt
djvused text-layer.djvu -e 'create-shared-ant; set-ant shared.txt; save'
```

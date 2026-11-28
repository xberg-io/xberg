import importlib.util
import io
import sys
import unittest
from pathlib import Path

# ~keep: This script intentionally uses unittest so it can run without pytest.
# ruff: noqa: D101, D102, PT009

sys.path.insert(0, str(Path(__file__).resolve().parent))
import office_gt_text_common as common
import office_gt_text_rtf as rtf
from office_gt_blocks import render_markdown, render_text


def _has(module: str) -> bool:
    return importlib.util.find_spec(module) is not None


class _RenderCase(unittest.TestCase):
    def assert_renders(self, blocks: list, markdown: str, text: str) -> None:
        self.assertEqual(render_markdown(blocks), markdown)
        self.assertEqual(render_text(blocks), text)


class CommonTests(unittest.TestCase):
    def test_should_fold_item_content_into_text_and_nested_blocks(self):
        blocks = [("para", "intro"), ("para", "more"), ("item", 1, False, "inner"), ("code", "x")]

        common.fold_item(blocks, 0, 0, True, label="a.", number=1)

        self.assertEqual(
            blocks,
            [
                ("item", 0, True, "intro", "a.", 1),
                ("sub", 0, ("para", "more")),
                ("item", 1, False, "inner"),
                ("sub", 0, ("code", "x")),
            ],
        )

    def test_should_parse_fragments_with_html_and_dtd_entities(self):
        root = common.parse_xml(io.BytesIO(b'<!DOCTYPE a [<!ENTITY p "Prod">]><a>&p;&nbsp;&copy;</a><b/>'))

        self.assertEqual([common.local(child.tag) for child in root], ["a", "b"])
        self.assertEqual(root[0].text, "Prod\u00a0\u00a9")

    def test_should_place_spanned_cells_on_a_grid(self):
        grid = common.span_grid([[("a", 2, 1), ("b", 1, 2)], [("c", 1, 1), ("d", 1, 1)]])

        self.assertEqual(grid, [["a", "b", ""], ["", "c", "d"]])


class RtfTests(_RenderCase):
    def test_should_read_headings_lists_tables_fields_images_and_footnotes(self):
        source = (
            rb"{\rtf1\ansi\ansicpg1252{\fonttbl{\f0 Arial;}}{\stylesheet{\s1 heading 1;}}{\info{\title Hidden}}"
            rb"{\header Page header\par}\pard\s1 Title\par\pard Caf\'e9 \u8212? x {\*\bkmkstart b}"
            rb"{\field{\*\fldinst HYPERLINK \"http://a\"}{\fldrslt link}}\chftn{\footnote Note text.}{\v hidden}\par"
            rb"\pard{\listtext 1.\tab}One\par\pard\ilvl1{\listtext\'95\tab}Dot\par"
            rb"\trowd\cellx100\cellx200\pard\intbl A\cell B\cell\row\trowd\pard\intbl C\cell D\cell\row"
            rb"\pard{\pict\pngblip 89504e47}\par}"
        )

        self.assert_renders(
            rtf.rtf_blocks(io.BytesIO(source)),
            "# Title\n\nCaf\u00e9 \u2014 x link\n\n1. One\n   - Dot\n\n| A | B |\n| --- | --- |\n| C | D |\n\n"
            "![](image)\n\nNote text.\n",
            "Title\nCaf\u00e9 \u2014 x link\n1. One\nDot\nA B\nC D\nNote text.\n",
        )

    def test_should_read_outline_levels_hanging_indent_markers_and_unicode_skips(self):
        source = (
            rb"{\rtf1\ansi{\pard\outlinelevel1 Sub\par}{\pard\fi-360\li360 \bullet\tab Point\par}"
            rb"{\pard\fi-360\li720 2.\tab Second\par}{\pard\caps up {\uc2\u228\'e4\'e4x}\par}"
            b"{\\pard line\\\nnext\\par}}"
        )

        self.assert_renders(
            rtf.rtf_blocks(io.BytesIO(source)),
            "## Sub\n\n- Point\n  2. Second\n\nUP \u00c4X\n\nline\n\nnext\n",
            "Sub\nPoint\n2. Second\nUP \u00c4X\nline\nnext\n",
        )


if __name__ == "__main__":
    unittest.main()

"""Word 97-2003 (.doc) reader for office_gt: olefile plus the [MS-DOC] piece table and paragraph properties.

The main-document text comes from the piece table (Clx) in the table stream. Each paragraph mark is
looked up in the PAPX formatted disk pages for its style, outline level, list membership and table
flags: built-in heading styles (sti 1-9) and outline levels become headings, list paragraphs become
items numbered from the list definitions (PlfLst/PlfLfo), and in-table paragraphs build table rows.
Field instructions are dropped and field results kept, inline pictures (U+0001) count as images,
footnote text follows the body, and headers, footers, comments and text boxes are excluded.
"""

from __future__ import annotations

import bisect
import struct
from dataclasses import dataclass, field
from typing import IO, TYPE_CHECKING

from office_gt_blocks import Block, alpha, collapse, roman
from office_gt_text_common import read_bytes

if TYPE_CHECKING:
    from pathlib import Path

_FC_STSHF, _FC_PLCF_BTE_PAPX, _FC_CLX, _FC_PLF_LST, _FC_PLF_LFO = 1, 13, 33, 73, 74
_SPRM_IN_TABLE, _SPRM_TTP, _SPRM_ITAP, _SPRM_INNER_TTP = 0x2416, 0x2417, 0x6649, 0x244C
_SPRM_ILFO, _SPRM_ILVL, _SPRM_OUTLINE = 0x460B, 0x260A, 0x2640
_NFC_BULLET, _NFC_NONE = 23, 255
_SPECIAL_TEXT = {"\x0b": " ", "\x1e": "-", "\x1f": "", "\x02": "", "\x05": "", "\x08": "", "\xa0": " "}


def _u16(data: bytes, offset: int) -> int:
    return struct.unpack_from("<H", data, offset)[0]


def _u32(data: bytes, offset: int) -> int:
    return struct.unpack_from("<I", data, offset)[0]


@dataclass
class _Paragraph:
    text: str
    end: str
    istd: int = 0
    in_table: bool = False
    row_end: bool = False
    depth: int = 1
    ilfo: int = 0
    ilvl: int = 0
    outline: int = 9
    images: int = 0


def _sprms(grpprl: bytes) -> dict[int, bytes]:
    """Sprm opcode to operand for one grpprl (the last occurrence wins)."""
    out: dict[int, bytes] = {}
    pos = 0
    while pos + 2 <= len(grpprl):
        opcode = _u16(grpprl, pos)
        pos += 2
        size = {0: 1, 1: 1, 2: 2, 3: 4, 4: 2, 5: 2, 7: 3}.get(opcode >> 13)
        if size is None:
            if pos >= len(grpprl):
                break
            if opcode == 0xD608 and pos + 2 <= len(grpprl):
                size = 2 + _u16(grpprl, pos) - 1
            else:
                size = 1 + grpprl[pos]
        out[opcode] = grpprl[pos : pos + size]
        pos += size
    return out


class _DocFile:
    def __init__(self, word: bytes, table: bytes) -> None:
        self.word, self.table = word, table
        csw = _u16(word, 0x20)
        lw_offset = 0x22 + csw * 2 + 2
        cslw = _u16(word, lw_offset - 2)
        self.ccp_text, self.ccp_ftn = _u32(word, lw_offset + 12), _u32(word, lw_offset + 16)
        self.fc_lcb_offset = lw_offset + cslw * 4 + 2
        self.pieces = self.piece_table()
        self.papx = self.papx_runs()

    def fc_lcb(self, index: int) -> tuple[int, int]:
        offset = self.fc_lcb_offset + index * 8
        return _u32(self.word, offset), _u32(self.word, offset + 4)

    def piece_table(self) -> list[tuple[int, int, int, bool]]:
        """(cp start, cp end, fc, compressed) per piece."""
        fc, lcb = self.fc_lcb(_FC_CLX)
        clx = self.table[fc : fc + lcb]
        pos = 0
        while pos < len(clx) and clx[pos] == 0x01:
            pos += 3 + _u16(clx, pos + 1)
        if pos >= len(clx) or clx[pos] != 0x02:
            raise ValueError("no piece table in the Clx")
        size = _u32(clx, pos + 1)
        plc = clx[pos + 5 : pos + 5 + size]
        count = (size - 4) // 12
        cps = [_u32(plc, 4 * i) for i in range(count + 1)]
        pieces = []
        for i in range(count):
            raw_fc = _u32(plc, 4 * (count + 1) + 8 * i + 2)
            compressed = bool(raw_fc & 0x40000000)
            fc_value = (raw_fc & 0x3FFFFFFF) // 2 if compressed else raw_fc & 0x3FFFFFFF
            pieces.append((cps[i], cps[i + 1], fc_value, compressed))
        return pieces

    def text(self, start: int, end: int) -> list[tuple[str, int]]:
        """(character, fc) for each cp in [start, end); fc advances by the source code units consumed."""
        out: list[tuple[str, int]] = []
        for cp_start, cp_end, fc, compressed in self.pieces:
            lo, hi = max(start, cp_start), min(end, cp_end)
            if lo >= hi:
                continue
            width = 1 if compressed else 2
            begin = fc + (lo - cp_start) * width
            raw = self.word[begin : begin + (hi - lo) * width]
            if compressed:
                chars = raw.decode("cp1252", errors="replace")
                out += [(char, begin + index) for index, char in enumerate(chars)]
                continue
            # A supplementary character is two UTF-16 code units, so it moves the FC by four bytes. ~keep
            chars = raw.decode("utf-16-le", errors="replace")
            offset = begin
            for char in chars:
                out.append((char, offset))
                offset += len(char.encode("utf-16-le"))
        return out

    def papx_runs(self) -> list[tuple[int, int, int, dict[int, bytes]]]:
        """(fc start, fc end, istd, sprms) per paragraph run in the PAPX formatted disk pages."""
        fc, lcb = self.fc_lcb(_FC_PLCF_BTE_PAPX)
        plc = self.table[fc : fc + lcb]
        count = (lcb - 4) // 8
        runs = []
        for index in range(count):
            page_number = _u32(plc, 4 * (count + 1) + 4 * index) & 0x3FFFFF
            page = self.word[page_number * 512 : page_number * 512 + 512]
            if len(page) < 512:
                continue
            runs += self.fkp_runs(page)
        runs.sort(key=lambda run: run[0])
        return runs

    @staticmethod
    def fkp_runs(page: bytes) -> list[tuple[int, int, int, dict[int, bytes]]]:
        crun = page[511]
        runs = []
        for index in range(crun):
            start, end = _u32(page, 4 * index), _u32(page, 4 * (index + 1))
            offset = page[4 * (crun + 1) + 13 * index] * 2
            if offset == 0:
                runs.append((start, end, 0, {}))
                continue
            size = page[offset]
            data = (
                page[offset + 2 : offset + 2 + 2 * page[offset + 1]]
                if size == 0
                else page[offset + 1 : offset + 2 * size]
            )
            runs.append((start, end, _u16(data, 0) if len(data) >= 2 else 0, _sprms(data[2:])))
        return runs

    def properties(self, fc: int) -> tuple[int, dict[int, bytes]]:
        starts = [run[0] for run in self.papx]
        index = bisect.bisect_right(starts, fc) - 1
        if index >= 0 and self.papx[index][0] <= fc < self.papx[index][1]:
            return self.papx[index][2], self.papx[index][3]
        return 0, {}

    def heading_styles(self) -> dict[int, int]:
        """Map istd to heading level for built-in heading styles (sti 1-9)."""
        fc, lcb = self.fc_lcb(_FC_STSHF)
        stsh = self.table[fc : fc + lcb]
        if len(stsh) < 4:
            return {}
        header = _u16(stsh, 0)
        count = _u16(stsh, 2)
        pos, levels = 2 + header, {}
        for istd in range(count):
            if pos + 2 > len(stsh):
                break
            size = _u16(stsh, pos)
            if size >= 2 and 1 <= (_u16(stsh, pos + 2) & 0x0FFF) <= 9:
                levels[istd] = _u16(stsh, pos + 2) & 0x0FFF
            pos += 2 + size
        return levels

    @staticmethod
    def _lvl(table: bytes, pos: int) -> tuple[int, int, str, int]:
        """(nfc, start, number template, bytes consumed) of the LVL at `pos`."""
        start, nfc = struct.unpack_from("<i", table, pos)[0], table[pos + 4]
        template = pos + 28 + table[pos + 24] + table[pos + 25]
        length = _u16(table, template)
        text = table[template + 2 : template + 2 + 2 * length].decode("utf-16-le", errors="replace")
        return nfc, start, text, template + 2 + 2 * length - pos

    def list_levels(self) -> dict[int, dict[int, tuple[int, int, str]]]:
        """Map ilfo to {ilvl: (nfc, start, number template)} from the list and override tables."""
        fc, lcb = self.fc_lcb(_FC_PLF_LST)
        fc_lfo, lcb_lfo = self.fc_lcb(_FC_PLF_LFO)
        if not lcb or not lcb_lfo:
            return {}
        table = self.table
        lists = [
            (struct.unpack_from("<i", table, fc + 2 + 28 * k)[0], table[fc + 2 + 28 * k + 26] & 1)
            for k in range(_u16(table, fc))
        ]
        pos, by_lsid = fc + lcb, {}
        for lsid, simple in lists:
            levels = {}
            for level in range(1 if simple else 9):
                nfc, start, template, size = self._lvl(table, pos)
                levels[level] = (nfc, start, template)
                pos += size
            by_lsid[lsid] = levels
        count = _u32(table, fc_lfo)
        out, data = {}, fc_lfo + 4 + 16 * count
        for k in range(count):
            lfo = fc_lfo + 4 + 16 * k
            levels = dict(by_lsid.get(struct.unpack_from("<i", table, lfo)[0], {}))
            # PlfLfo.rgLfoData: one LFOData per LFO, in order, each a cp then its cLfolvl LFOLVLs. ~keep
            data += 4
            for _ in range(table[lfo + 12]):
                start, flags = struct.unpack_from("<iI", table, data)
                data += 8
                level = flags & 0xF
                # LFOLVL overrides iStartAt only with fStartAt set and fFormatting clear (MS-DOC 2.9.123). ~keep
                if flags & 0x10 and not flags & 0x20 and level in levels:
                    nfc, _, template = levels[level]
                    levels[level] = (nfc, start, template)
                if flags & 0x20:
                    data += self._lvl(table, data)[3]
            out[k + 1] = levels
        return out

    def paragraphs(self, start: int, end: int) -> list[_Paragraph]:
        out: list[_Paragraph] = []
        chars: list[str] = []
        images = 0
        fields: list[bool] = []
        for char, fc in self.text(start, end):
            if char == "\x13":
                fields.append(False)
            elif char == "\x14" and fields:
                fields[-1] = True
            elif char == "\x15" and fields:
                fields.pop()
            elif fields and not fields[-1]:
                continue
            elif char in "\r\x07\x0c":
                out.append(self.paragraph("".join(chars), char, fc, images))
                chars, images = [], 0
            elif char == "\x01":
                images += 1
            else:
                chars.append(_SPECIAL_TEXT.get(char, char))
        if collapse("".join(chars)) or images:
            out.append(_Paragraph("".join(chars), "\r", images=images))
        return out

    def paragraph(self, text: str, end: str, fc: int, images: int) -> _Paragraph:
        istd, sprms = self.properties(fc)
        depth = struct.unpack_from("<i", sprms[_SPRM_ITAP])[0] if len(sprms.get(_SPRM_ITAP, b"")) == 4 else 1
        in_table = bool(sprms.get(_SPRM_IN_TABLE, b"\0")[0]) or end == "\x07"
        return _Paragraph(
            text=text,
            end=end,
            istd=istd,
            in_table=in_table,
            row_end=bool(sprms.get(_SPRM_TTP, b"\0")[0]) or bool(sprms.get(_SPRM_INNER_TTP, b"\0")[0]),
            depth=max(depth, 1),
            ilfo=_u16(sprms[_SPRM_ILFO], 0) if len(sprms.get(_SPRM_ILFO, b"")) == 2 else 0,
            ilvl=sprms.get(_SPRM_ILVL, b"\0")[0],
            outline=sprms.get(_SPRM_OUTLINE, b"\x09")[0],
            images=images,
        )


def _format_number(nfc: int, number: int) -> str:
    if nfc == 1:
        return roman(number).upper()
    if nfc == 2:
        return roman(number)
    if nfc == 3:
        return alpha(number).upper()
    if nfc == 4:
        return alpha(number)
    return str(number)


@dataclass
class _Builder:
    headings: dict[int, int]
    lists: dict[int, dict[int, tuple[int, int, str]]]
    blocks: list[Block] = field(default_factory=list)
    cell: list[str] = field(default_factory=list)
    row: list[str] = field(default_factory=list)
    table: list[list[str]] = field(default_factory=list)
    counters: dict[int, list[int]] = field(default_factory=dict)

    def flush_table(self) -> None:
        if self.row:
            self.table.append(self.row)
        if self.table:
            self.blocks.append(("table", self.table))
        self.cell, self.row, self.table = [], [], []

    def add(self, paragraph: _Paragraph) -> None:
        text = collapse(paragraph.text)
        if paragraph.in_table:
            self.table_paragraph(paragraph, text)
            return
        self.flush_table()
        level = self.headings.get(paragraph.istd) or (paragraph.outline + 1 if paragraph.outline < 9 else 0)
        if text and self.numbering(paragraph) != _NFC_NONE:
            self.blocks.append(self.item(paragraph, text))
        elif text and level:
            self.blocks.append(("heading", min(level, 6), text))
        elif text:
            self.blocks.append(("para", text))
        self.blocks += [("image",)] * paragraph.images

    def table_paragraph(self, paragraph: _Paragraph, text: str) -> None:
        if paragraph.row_end and paragraph.depth <= 1:
            if self.row:
                self.table.append(self.row)
            self.cell, self.row = [], []
            return
        if text:
            self.cell.append(text)
        if paragraph.end == "\x07" and paragraph.depth <= 1 and not paragraph.row_end:
            self.row.append(" ".join(self.cell))
            self.cell = []

    def numbering(self, paragraph: _Paragraph) -> int:
        """The paragraph's list number format, `_NFC_NONE` when it is not a numbered or bulleted item."""
        if not paragraph.ilfo or paragraph.ilfo not in self.lists:
            return _NFC_NONE
        return self.lists[paragraph.ilfo].get(paragraph.ilvl, (_NFC_BULLET, 1, ""))[0]

    def item(self, paragraph: _Paragraph, text: str) -> Block:
        levels = self.lists[paragraph.ilfo]
        nfc, _start, template = levels.get(paragraph.ilvl, (_NFC_BULLET, 1, ""))
        counts = self.counters.setdefault(paragraph.ilfo, [])
        while len(counts) <= paragraph.ilvl:
            counts.append(levels.get(len(counts), (0, 1, ""))[1] - 1)
        del counts[paragraph.ilvl + 1 :]
        counts[paragraph.ilvl] += 1
        if nfc == _NFC_BULLET:
            return ("item", paragraph.ilvl, False, text)
        label = "".join(
            _format_number(levels.get(ord(char), (0, 1, ""))[0], counts[ord(char)])
            if ord(char) < 9 and ord(char) < len(counts)
            else char
            for char in template
        )
        return ("item", paragraph.ilvl, True, text, collapse(label) or None, counts[paragraph.ilvl])


def doc_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """Blocks of a Word 97-2003 binary document; Word 6/95 and encrypted files raise ValueError."""
    import olefile

    with olefile.OleFileIO(read_bytes(source)) as ole:
        word = ole.openstream("WordDocument").read()
        if _u16(word, 0) != 0xA5EC or _u16(word, 2) < 0xC1:
            raise ValueError("not a Word 97-2003 document")
        flags = _u16(word, 0x0A)
        if flags & 0x0100:
            raise ValueError("encrypted Word document")
        stream = "1Table" if flags & 0x0200 else "0Table"
        table = ole.openstream(stream).read()
    return stream_blocks(word, table)


def stream_blocks(word: bytes, table: bytes) -> list[Block]:
    """Blocks from the WordDocument stream and its table stream."""
    doc = _DocFile(word, table)
    builder = _Builder(doc.heading_styles(), doc.list_levels())
    for paragraph in doc.paragraphs(0, doc.ccp_text):
        builder.add(paragraph)
    builder.flush_table()
    notes = _Builder({}, {})
    for paragraph in doc.paragraphs(doc.ccp_text, doc.ccp_text + doc.ccp_ftn):
        notes.add(paragraph)
    notes.flush_table()
    return builder.blocks + notes.blocks

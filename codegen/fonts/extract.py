#!/usr/bin/env python3
"""Emit the shipped core bitmap font catalog from X11 PCF files.

The catalog is the bounded set of bitmap fonts C-157 serves.  Every entry is
copied from a public-domain X11 misc font so the wire metrics match the
reference server:

* 6x13-ISO8859-1 ("fixed", 6x13): "Public domain font.  Share and enjoy."
* 8x13-ISO8859-1 ("8x13"): same public-domain misc-misc release.
* 7x13B-ISO8859-1 (bold): the face the fixed Xt clients ask for.
* cursor.pcf.gz: "These glyphs are unencumbered" (cursor-misc).
* symb12.bdf (Symbol): Adobe Systems / Digital Equipment Corporation
  notices, shipped as symb12.bdf from X.Org font-adobe-75dpi 1.0.4.

Only codes 0..255 (ISO8859-1) are kept.  Per-character metrics come from the
PCF ink metrics table; font min/max bounds come from the accelerator ink
bounds, matching what Xorg reports through QueryFont.

Usage (Arch packages xorg-fonts-misc and xorg-fonts-alias-misc provide the
input files):

    python3 codegen/fonts/extract.py \
        --fixed /usr/share/fonts/misc/6x13-ISO8859-1.pcf.gz \
        --wide /usr/share/fonts/misc/8x13-ISO8859-1.pcf.gz \
        --bold /usr/share/fonts/misc/7x13B-ISO8859-1.pcf.gz \
        --cursor /usr/share/fonts/misc/cursor.pcf.gz \
        --symbol vendor/font-adobe-75dpi-1.0.4/symb12.bdf \
        --out crates/xserver-core/src/font_data.rs
"""

import argparse
import gzip
import struct


def _u16(raw, offset, msb):
    return struct.unpack_from(">H" if msb else "<H", raw, offset)[0]


def _i16(raw, offset, msb):
    return struct.unpack_from(">h" if msb else "<h", raw, offset)[0]


def _u32(raw, offset, msb):
    return struct.unpack_from(">I" if msb else "<I", raw, offset)[0]


def _i32(raw, offset, msb):
    return struct.unpack_from(">i" if msb else "<i", raw, offset)[0]


def parse_pcf(path):
    raw = gzip.open(path, "rb").read()
    assert raw[:4] == b"\x01fcp", path
    tables = {}
    for index in range(struct.unpack_from("<I", raw, 4)[0]):
        kind, _fmt, size, offset = struct.unpack_from("<IIII", raw, 8 + 16 * index)
        tables[kind] = (size, offset)

    def read_format(offset):
        return struct.unpack_from("<I", raw, offset)[0]

    def metric(offset, fmt):
        if fmt & 0x100:
            values = [struct.unpack_from("B", raw, offset + index)[0] - 0x80 for index in range(5)]
            return values + [0], offset + 5
        values = [_i16(raw, offset + 2 * index, bool(fmt & 4)) for index in range(5)]
        return values + [0], offset + 12

    def metrics_table(kind):
        _size, offset = tables[kind]
        fmt = read_format(offset)
        offset += 4
        compressed = bool(fmt & 0x100)
        count = _u16(raw, offset, bool(fmt & 4)) if compressed else _u32(raw, offset, bool(fmt & 4))
        offset += 2 if compressed else 4
        values = []
        for _index in range(count):
            value, offset = metric(offset, fmt)
            values.append(value)
        return values

    metrics = metrics_table(4)
    ink = metrics_table(16) if 16 in tables else metrics

    offset = tables[32][1]
    fmt = read_format(offset)
    offset += 4
    msb = bool(fmt & 4)
    first_col, last_col, first_row, last_row, default_char = (
        _i16(raw, offset + 2 * index, msb) for index in range(5)
    )
    offset += 10
    columns = last_col - first_col + 1
    codes = {}
    missing = 0
    for index in range(columns * (last_row - first_row + 1)):
        metric_index = _u16(raw, offset + 2 * index, msb)
        if metric_index == 0xFFFF:
            missing += 1
            continue
        row = first_row + index // columns
        column = first_col + index % columns
        if row == 0 and 0 <= column <= 0xFF:
            codes[column] = metric_index

    offset = tables[8][1]
    fmt = read_format(offset)
    offset += 4
    msb = bool(fmt & 4)
    count = _u32(raw, offset, msb)
    offset += 4
    offsets = [_u32(raw, offset + 4 * index, msb) for index in range(count)]
    offset += 4 * count
    sizes = [_u32(raw, offset + 4 * index, msb) for index in range(4)]
    offset += 16
    pad = 1 << (fmt & 3)
    bitmaps = raw[offset : offset + sizes[fmt & 3]]

    offset = tables[2][1]
    accel_fmt = read_format(offset)
    msb = bool(accel_fmt & 4)
    offset += 4 + 8
    ascent = _i32(raw, offset, msb)
    descent = _i32(raw, offset + 4, msb)
    offset += 12
    min_bounds = [_i16(raw, offset + 2 * index, msb) for index in range(6)]
    offset += 12
    max_bounds = [_i16(raw, offset + 2 * index, msb) for index in range(6)]
    offset += 12
    if accel_fmt & 0x100:
        min_bounds = [_i16(raw, offset + 2 * index, msb) for index in range(6)]
        offset += 12
        max_bounds = [_i16(raw, offset + 2 * index, msb) for index in range(6)]

    glyphs = []
    for code in sorted(codes):
        left, right, advance, char_ascent, char_descent, attributes = ink[codes[code]]
        width = max(0, right - left)
        height = max(0, char_ascent + char_descent)
        row_bytes = ((width + 7) // 8 + pad - 1) // pad * pad
        base = offsets[codes[code]]
        rows = []
        for row in range(height):
            bits = 0
            for column in range(width):
                byte = bitmaps[base + row * row_bytes + column // 8]
                mask = (0x80 >> (column % 8)) if msb else (1 << (column % 8))
                if byte & mask:
                    bits |= 1 << column
            rows.append(bits)
        glyphs.append(
            dict(
                code=code,
                left=left,
                right=right,
                advance=advance,
                ascent=char_ascent,
                descent=char_descent,
                attributes=attributes,
                rows=rows,
            )
        )
    return dict(
        ascent=ascent,
        descent=descent,
        min_bounds=min_bounds,
        max_bounds=max_bounds,
        default_char=default_char,
        first_char=first_col,
        last_char=last_col,
        all_chars_exist=missing == 0,
        glyphs=glyphs,
    )


def parse_bdf(path):
    """Read one BDF face into the catalog record (C-196).

    Only codes 0..255 are kept because PolyText8 selects Symbol bytes, not
    Unicode code points.  Ink rows follow the catalog encoding: bit `x` of a
    row is the leftmost `x` pixel of the glyph ink.
    """
    font_name = None
    font_ascent = None
    font_descent = None
    default_char = 0x20
    glyphs = []
    with open(path, "r", encoding="latin-1") as handle:
        lines = [line.rstrip("\r\n") for line in handle]
    index = 0
    while index < len(lines):
        line = lines[index]
        if line.startswith("FONT "):
            font_name = line[5:].strip().lower()
        elif line.startswith("FONT_ASCENT "):
            font_ascent = int(line.split()[1])
        elif line.startswith("FONT_DESCENT "):
            font_descent = int(line.split()[1])
        elif line.startswith("DEFAULT_CHAR "):
            default_char = int(line.split()[1])
        elif line.startswith("STARTCHAR"):
            code = None
            advance = 0
            box = (0, 0, 0, 0)
            rows = []
            index += 1
            while index < len(lines) and not lines[index].startswith("ENDCHAR"):
                item = lines[index]
                if item.startswith("ENCODING "):
                    code = int(item.split()[1])
                elif item.startswith("DWIDTH "):
                    advance = int(item.split()[1])
                elif item.startswith("BBX "):
                    box = tuple(int(value) for value in item.split()[1:5])
                elif item.startswith("BITMAP"):
                    index += 1
                    while index < len(lines) and lines[index] != "ENDCHAR":
                        bits = 0
                        width = box[0]
                        for column, nibble in enumerate(lines[index].strip()):
                            value = int(nibble, 16)
                            for offset in range(4):
                                if value & (0x8 >> offset) and column * 4 + offset < width:
                                    bits |= 1 << (column * 4 + offset)
                        rows.append(bits)
                        index += 1
                    break
                index += 1
            if code is not None and 0 <= code <= 0xFF:
                width, height, xoff, yoff = box
                glyphs.append(
                    dict(
                        code=code,
                        left=xoff,
                        right=xoff + width,
                        advance=advance,
                        ascent=height + yoff,
                        descent=-yoff,
                        attributes=0,
                        rows=rows,
                    )
                )
        index += 1
    if font_name is None or not glyphs:
        raise SystemExit("no usable BDF face in %s" % path)
    glyphs.sort(key=lambda glyph: glyph["code"])
    # Per-field extremes over the ink boxes, like the PCF accelerator table
    # the other faces use; FONT_ASCENT/FONT_DESCENT give the font metrics.
    def extreme(select):
        return [
            select(glyph["left"] for glyph in glyphs),
            select(glyph["right"] for glyph in glyphs),
            select(glyph["advance"] for glyph in glyphs),
            select(glyph["ascent"] for glyph in glyphs),
            select(glyph["descent"] for glyph in glyphs),
            0,
        ]

    first_char = min(glyph["code"] for glyph in glyphs)
    last_char = max(glyph["code"] for glyph in glyphs)
    return dict(
        ascent=font_ascent if font_ascent is not None else max(glyph["ascent"] for glyph in glyphs),
        descent=font_descent if font_descent is not None else max(glyph["descent"] for glyph in glyphs),
        min_bounds=extreme(min),
        max_bounds=extreme(max),
        default_char=default_char,
        first_char=first_char,
        last_char=last_char,
        all_chars_exist=len(glyphs) == last_char - first_char + 1,
        glyphs=glyphs,
        name=font_name,
    )

FONTS = [
    ("fixed", ["fixed", "6x13"]),
    ("wide", ["8x13"]),
    ("bold", ["7x13bold"]),
    ("cursor", ["cursor"]),
    ("symbol", []),
]

NAMES = {
    "fixed": "-misc-fixed-medium-r-semicondensed--13-120-75-75-c-60-iso8859-1",
    "wide": "-misc-fixed-medium-r-normal--13-120-75-75-c-80-iso8859-1",
    "bold": "-misc-fixed-bold-r-normal--13-120-75-75-c-70-iso8859-1",
    "cursor": "cursor",
    "symbol": "-adobe-symbol-medium-r-normal--12-120-75-75-p-74-adobe-fontspecific",
}


def emit(fonts, out):
    lines = [
        "// @generated by codegen/fonts/extract.py from the public-domain X11",
        "// misc fonts; do not edit by hand.  Provenance and the extractor live",
        "// with that script; the shipped set is bounded by C-157.",
        "use crate::font::{Bounds, CatalogFont, CatalogGlyph};",
        "",
        "pub(crate) static CATALOG: &[CatalogFont] = &[",
    ]
    for key, aliases in FONTS:
        font = fonts[key]
        lines.append("    CatalogFont {")
        lines.append('        name: "%s",' % NAMES[key])
        lines.append("        aliases: &[%s]," % ", ".join('"%s"' % alias for alias in aliases))
        lines.append("        ascent: %d," % font["ascent"])
        lines.append("        descent: %d," % font["descent"])
        lines.append(
            "        min_bounds: Bounds { left: %d, right: %d, width: %d, ascent: %d, descent: %d, attributes: %d },"
            % tuple(font["min_bounds"])
        )
        lines.append(
            "        max_bounds: Bounds { left: %d, right: %d, width: %d, ascent: %d, descent: %d, attributes: %d },"
            % tuple(font["max_bounds"])
        )
        lines.append("        default_char: %d," % font["default_char"])
        lines.append("        first_char: %d," % font["first_char"])
        lines.append("        last_char: %d," % font["last_char"])
        lines.append("        all_chars_exist: %s," % ("true" if font["all_chars_exist"] else "false"))
        lines.append("        glyphs: &[")
        for glyph in font["glyphs"]:
            rows = ", ".join("0x%X" % row for row in glyph["rows"])
            lines.append(
                "            CatalogGlyph { code: %d, left: %d, right: %d, advance: %d, ascent: %d, descent: %d, attributes: %d, rows: &[%s] },"
                % (
                    glyph["code"],
                    glyph["left"],
                    glyph["right"],
                    glyph["advance"],
                    glyph["ascent"],
                    glyph["descent"],
                    glyph["attributes"],
                    rows,
                )
            )
        lines.append("        ],")
        lines.append("    },")
    lines.append("];")
    lines.append("")
    with open(out, "w") as handle:
        handle.write("\n".join(lines))


def main():
    parser = argparse.ArgumentParser()
    for name in ("fixed", "wide", "bold", "cursor"):
        parser.add_argument("--" + name, required=True)
    parser.add_argument("--symbol", required=True)
    parser.add_argument("--out", required=True)
    args = parser.parse_args()
    fonts = {name: parse_pcf(getattr(args, name)) for name in ("fixed", "wide", "bold", "cursor")}
    fonts["symbol"] = parse_bdf(args.symbol)
    emit(fonts, args.out)


if __name__ == "__main__":
    main()

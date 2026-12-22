#!/usr/bin/env python3
"""Assert captured transparency frames against the expected view footprint.

The ARGB transparency views have a fixed window-local layout: a clear patch, a
half-alpha red patch and an opaque marker, over an opaque base.  The visible
output is that view composited once over a solid native background.  Comparing
the whole footprint (not a few probe points) catches stale pixels and content
from a retired window.
"""

import argparse
import sys


def read_ppm(path):
    with open(path, "rb") as handle:
        data = handle.read()
    tokens = []
    cursor = 0
    while len(tokens) < 4:
        while cursor < len(data) and data[cursor:cursor + 1].isspace():
            cursor += 1
        if data[cursor:cursor + 1] == b"#":
            while cursor < len(data) and data[cursor:cursor + 1] != b"\n":
                cursor += 1
            continue
        start = cursor
        while cursor < len(data) and not data[cursor:cursor + 1].isspace():
            cursor += 1
        tokens.append(data[start:cursor])
    if tokens[0] != b"P6":
        raise ValueError(f"{path}: not a binary PPM")
    width = int(tokens[1])
    height = int(tokens[2])
    if int(tokens[3]) != 255:
        raise ValueError(f"{path}: unsupported maxval")
    cursor += 1  # the single whitespace byte after maxval
    pixels = data[cursor:]
    if len(pixels) < width * height * 3:
        raise ValueError(f"{path}: truncated pixels")
    return width, height, pixels


def parse_hex(text):
    value = int(text, 16)
    return ((value >> 16) & 0xFF, (value >> 8) & 0xFF, value & 0xFF)


def parse_rect(text):
    fields = [int(part) for part in text.split(",")]
    if len(fields) != 4:
        raise ValueError(f"bad geometry {text}")
    return tuple(fields)


def composite_half_red(background):
    # Premultiplied source B=0, G=0, R=0x80, A=0x80 over an opaque background:
    # out = src + dst * (1 - a).
    src_b, src_g, src_r, alpha = 0, 0, 0x80, 0x80
    dst_r, dst_g, dst_b = background
    return (
        (src_r * 255 + dst_r * (255 - alpha)) // 255,
        (src_g * 255 + dst_g * (255 - alpha)) // 255,
        (src_b * 255 + dst_b * (255 - alpha)) // 255,
    )


def expected_view_pixel(view, x, y, background):
    if 16 <= x < 112 and 16 <= y < 96:
        return background
    if 16 <= x < 112 and 112 <= y < 176:
        return background if view == 2 else composite_half_red(background)
    if 128 <= x < 200 and 16 <= y < 88:
        return (255, 0, 255) if view == 1 else (0, 255, 0)
    return (0x20, 0x24, 0x28)


def check_pixel(pixels, width, x, y, expected, tolerance):
    offset = (y * width + x) * 3
    got = (pixels[offset], pixels[offset + 1], pixels[offset + 2])
    for channel in range(3):
        if abs(got[channel] - expected[channel]) > tolerance:
            return got
    return None


def check_window(path, rect, view, background, tolerance):
    image_width, image_height, pixels = read_ppm(path)
    x0, y0, width, height = rect
    if x0 < 0 or y0 < 0 or x0 + width > image_width or y0 + height > image_height:
        raise ValueError(f"{path}: window {rect} leaves the capture")
    for local_y in range(height):
        for local_x in range(width):
            expected = expected_view_pixel(view, local_x, local_y, background)
            got = check_pixel(pixels, image_width, x0 + local_x, y0 + local_y,
                              expected, tolerance)
            if got is not None:
                sys.exit(
                    f"{path}: view {view} footprint {rect} at "
                    f"root ({x0 + local_x},{y0 + local_y}) local "
                    f"({local_x},{local_y}): got #{got[0]:02x}{got[1]:02x}"
                    f"{got[2]:02x} expected #{expected[0]:02x}{expected[1]:02x}"
                    f"{expected[2]:02x}"
                )
    print(f"{path}: view {view} footprint {rect} matches ({width * height} pixels)")


def check_background(path, rect, color, tolerance):
    image_width, image_height, pixels = read_ppm(path)
    x0, y0, width, height = rect
    if x0 < 0 or y0 < 0 or x0 + width > image_width or y0 + height > image_height:
        raise ValueError(f"{path}: rect {rect} leaves the capture")
    for y in range(y0, y0 + height):
        for x in range(x0, x0 + width):
            got = check_pixel(pixels, image_width, x, y, color, tolerance)
            if got is not None:
                sys.exit(
                    f"{path}: background rect {rect} at ({x},{y}): got "
                    f"#{got[0]:02x}{got[1]:02x}{got[2]:02x} expected "
                    f"#{color[0]:02x}{color[1]:02x}{color[2]:02x}"
                )
    print(f"{path}: background rect {rect} matches ({width * height} pixels)")


def main():
    parser = argparse.ArgumentParser()
    subparsers = parser.add_subparsers(dest="mode", required=True)
    window = subparsers.add_parser("window")
    window.add_argument("--ppm", required=True)
    window.add_argument("--geometry", required=True, help="X,Y,W,H")
    window.add_argument("--view", type=int, choices=(1, 2), required=True)
    window.add_argument("--background", required=True, help="RRGGBB")
    window.add_argument("--tolerance", type=int, default=2)
    background = subparsers.add_parser("background")
    background.add_argument("--ppm", required=True)
    background.add_argument("--rect", required=True, help="X,Y,W,H")
    background.add_argument("--color", required=True, help="RRGGBB")
    background.add_argument("--tolerance", type=int, default=2)
    args = parser.parse_args()
    if args.mode == "window":
        check_window(args.ppm, parse_rect(args.geometry), args.view,
                     parse_hex(args.background), args.tolerance)
    else:
        check_background(args.ppm, parse_rect(args.rect),
                         parse_hex(args.color), args.tolerance)


if __name__ == "__main__":
    main()

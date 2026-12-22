#!/usr/bin/env python3
"""Assert that logical-display host policy stays off without the randr_logical profile.

A v2 instance with core_modern + xwm_icccm_ewmh must resolve an X11 fullscreen
request through the ordinary window-policy path without hiding the host
frame/close chrome, relocating the window, or recording any logical-display policy or
placement events.
"""
import argparse
import json
import sys

FRAME_COLOR = (0x28, 0x2B, 0x33)
CLOSE_COLOR = (0xD1, 0x3D, 0x3D)


def load_jsonl(path):
    records = []
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            line = line.strip()
            if line:
                records.append(json.loads(line))
    return records


def load_ppm(path):
    with open(path, "rb") as handle:
        data = handle.read()
    tokens = []
    cursor = 0
    while len(tokens) < 4:
        while cursor < len(data) and chr(data[cursor]).isspace():
            cursor += 1
        if cursor < len(data) and data[cursor:cursor + 1] == b"#":
            while cursor < len(data) and data[cursor:cursor + 1] != b"\n":
                cursor += 1
            continue
        start = cursor
        while cursor < len(data) and not chr(data[cursor]).isspace():
            cursor += 1
        if start == cursor:
            break
        tokens.append(data[start:cursor])
    if len(tokens) != 4 or tokens[0] != b"P6":
        raise ValueError(f"{path} is not a binary PPM")
    width, height, maxval = (int(tokens[1]), int(tokens[2]), int(tokens[3]))
    cursor += 1  # single whitespace after maxval
    pixels = data[cursor:]
    if width * height * 3 != len(pixels):
        raise ValueError(f"{path} pixel payload size {len(pixels)} does not "
                         f"match {width}x{height}")
    return width, height, pixels


def fail(message):
    print(f"FAIL: {message}", file=sys.stderr)
    raise SystemExit(1)


def require(condition, message):
    if not condition:
        fail(message)


def events(records, name, predicate=lambda record: True):
    return [(index, record) for index, record in enumerate(records)
            if record.get("event") == name and predicate(record)]


def color_positions(width, height, pixels, color):
    positions = set()
    for offset in range(0, width * height * 3, 3):
        if (pixels[offset], pixels[offset + 1], pixels[offset + 2]) == color:
            pixel = offset // 3
            positions.add((pixel % width, pixel // width))
    return positions


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--trace", required=True)
    parser.add_argument("--client-log", required=True)
    parser.add_argument("--before-frame", required=True)
    parser.add_argument("--after-frame", required=True)
    args = parser.parse_args()

    trace = load_jsonl(args.trace)
    client = load_jsonl(args.client_log)

    require(not any(record.get("event") == "xsv_event_error"
                    for record in trace),
            "host recorded an xsv_event_error")
    ready = events(trace, "ready")
    require(len(ready) == 1, f"found {len(ready)} ready events, want 1")
    require(ready[0][1].get("abi") == 2 and
            ready[0][1].get("profiles") == 3,
            f"host ready is abi={ready[0][1].get('abi')} "
            f"profiles={ready[0][1].get('profiles')}, want abi 2 and "
            "xwm_icccm_ewmh (3)")
    xwm = events(trace, "host_xwm",
                 lambda record: record.get("status") == "OK")
    require(len(xwm) == 1 and xwm[0][1].get("role") == "XWM",
            "host XWM role connection was not active")
    print("PASS ready: abi=2 profiles=3 xwm_icccm_ewmh, XWM role")

    require(not events(trace, "topology_changed"),
            "a profile without randr_logical committed a logical topology")
    requests = events(trace, "window_request",
                      lambda record: record.get("request_kind") == 3)
    require(len(requests) == 1,
            f"host delivered {len(requests)} fullscreen window requests, "
            "want 1")
    request_index, request = requests[0]
    decisions = events(
        trace, "window_decision",
        lambda record: record.get("request_id") == request.get("request_id"))
    require(len(decisions) == 1,
            f"fullscreen request has {len(decisions)} decisions, want 1")
    require(decisions[0][1].get("decision") == "ACCEPT"
            and decisions[0][1].get("status") == "OK",
            "fullscreen window request was not accepted through the ordinary "
            "policy path")
    require(not events(trace, "fullscreen_policy"),
            "the logical display fullscreen policy ran without randr_logical")
    require(not events(trace, "fullscreen_place"),
            "the logical display fullscreen placement ran without randr_logical")
    print("PASS isolation: the window request was accepted without any logical display "
          "policy or placement trace")

    upserts = events(trace, "upsert")
    require(upserts, "host recorded no UPSERT for the X11 window")
    for _, record in upserts:
        require((record.get("x"), record.get("y"), record.get("width"),
                 record.get("height")) == (100, 100, 200, 150),
                f"window was moved to {record.get('x')},{record.get('y')} "
                f"{record.get('width')}x{record.get('height')}")
    print("PASS geometry: the window stayed at 100,100 200x150")

    fullscreen = events(client, "fullscreen_request",
                        lambda record: record.get("action") == 1)
    require(len(fullscreen) == 1 and fullscreen[0][1].get("sent") is True,
            "client did not send one fullscreen request")
    require(not any(record.get("event") == "configure_notify"
                    for _, record in
                    [(index, record) for index, record in enumerate(client)
                     if index > fullscreen[0][0]]),
            "a ConfigureNotify arrived after the fullscreen request")
    print("PASS client: fullscreen request sent and no ConfigureNotify "
          "followed")

    width, height, before_pixels = load_ppm(args.before_frame)
    after_width, after_height, after_pixels = load_ppm(args.after_frame)
    require((width, height) == (1024, 600) and
            (after_width, after_height) == (1024, 600),
            f"frames are {width}x{height} and "
            f"{after_width}x{after_height}, want 1024x600")
    before_frame = color_positions(width, height, before_pixels, FRAME_COLOR)
    after_frame = color_positions(after_width, after_height, after_pixels,
                                  FRAME_COLOR)
    before_close = color_positions(width, height, before_pixels, CLOSE_COLOR)
    after_close = color_positions(after_width, after_height, after_pixels,
                                  CLOSE_COLOR)
    require(before_frame and before_close,
            "the host frame or close control was not visible before the "
            "fullscreen request")
    require(after_frame == before_frame,
            f"the host frame changed after the fullscreen request "
            f"({len(before_frame)} -> {len(after_frame)} pixels)")
    require(after_close == before_close,
            f"the host close control changed after the fullscreen request "
            f"({len(before_close)} -> {len(after_close)} pixels)")
    print(f"PASS chrome: the host frame ({len(after_frame)} px) and close "
          f"control ({len(after_close)} px) stayed identical around the "
          "window")

    require(any(record.get("event") == "xsv_destroy"
                and record.get("status") == "OK" for record in trace),
            "host teardown did not reach xsv_destroy OK")
    print("PASS teardown: no outstanding leases")


if __name__ == "__main__":
    main()

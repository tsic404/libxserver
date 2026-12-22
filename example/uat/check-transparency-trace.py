#!/usr/bin/env python3
"""Assert the public v2 Surface/FRAME trace against the client mapping logs.

The trace must tie each visible window to its client XID and generation, keep
SURFACE_UPSERT before that surface's first FRAME, deliver frames at the latest
committed geometry and increasing frame sequence, and order retirement before a
replacement surface.  The UAT scripts run this same assertion on their normal
captures and on deliberately corrupted copies.
"""

import argparse
import json
import sys


def load_json_lines(path):
    records = []
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            line = line.strip()
            if line:
                records.append(json.loads(line))
    return records


def client_windows(path):
    """Window XID, view, initial and latest geometry from an x11-app argb log."""
    windows = []
    events = load_json_lines(path)
    by_window = {}
    for event in events:
        if event.get("event") == "argb_mapped":
            geometry = (event["x"], event["y"], event["width"], event["height"])
            entry = {
                "xid": event["window"],
                "view": event["view"],
                "mapped_geometry": geometry,
                "geometry": geometry,
            }
            windows.append(entry)
            by_window[event["window"]] = entry
        elif event.get("event") == "configure_notify":
            entry = by_window.get(event["window"])
            if entry is not None:
                entry["geometry"] = (event["x"], event["y"], event["width"],
                                     event["height"])
    if not windows:
        sys.exit(f"{path}: no argb_mapped window in the client log")
    return windows


def collect_trace(path):
    v2 = []
    for line_number, event in enumerate(load_json_lines(path), start=1):
        kind = event.get("event")
        if kind == "native_press_release":
            event["_line"] = line_number
            v2.append(event)
        elif kind == "frame_v2" or (event.get("abi") == 2 and
                                    kind in ("upsert", "destroy")):
            event["_line"] = line_number
            v2.append(event)
    return v2


def check_sequence(events):
    """Validate every surface's ordered lifecycle and return the surface map."""
    surfaces = {}
    destroyed = set()
    xid_owners = {}
    for event in events:
        kind = event["event"]
        if kind == "native_press_release":
            continue
        surface = event.get("surface")
        if surface is None:
            sys.exit(f"line {event['_line']}: v2 {kind} has no Surface ID")
        if kind == "upsert":
            if surface in destroyed:
                sys.exit(f"line {event['_line']}: surface {surface} upserted after DESTROY")
            state = surfaces.get(surface)
            if state is None:
                identity = (event["xid"], event["generation"])
                prior = xid_owners.get(identity)
                if prior is not None:
                    sys.exit(
                        f"line {event['_line']}: surface {surface} reuses XID "
                        f"{event['xid']} with generation {event['generation']} "
                        f"already owned by surface {prior}"
                    )
                xid_owners[identity] = surface
                state = {
                    "surface": surface,
                    "generation": event["generation"],
                    "xid": event["xid"],
                    "geometry": (event["x"], event["y"], event["width"],
                                 event["height"]),
                    "first_upsert": event["_line"],
                    "last_sequence": 0,
                    "frame_geometries": set(),
                    "frame_lines": [],
                    "destroy": None,
                }
                surfaces[surface] = state
            else:
                if state["generation"] != event["generation"] or \
                        state["xid"] != event["xid"]:
                    sys.exit(
                        f"line {event['_line']}: surface {surface} UPSERT changed "
                        f"identity ({state['generation']}/{state['xid']} -> "
                        f"{event['generation']}/{event['xid']})"
                    )
                state["geometry"] = (event["x"], event["y"], event["width"],
                                     event["height"])
        elif kind == "frame_v2":
            state = surfaces.get(surface)
            if state is None or state["destroy"] is not None:
                sys.exit(f"line {event['_line']}: FRAME for surface {surface} "
                         "without a live SURFACE_UPSERT")
            if event["generation"] != state["generation"]:
                sys.exit(f"line {event['_line']}: surface {surface} FRAME "
                         f"generation {event['generation']} != {state['generation']}")
            if event["xid"] != state["xid"]:
                sys.exit(f"line {event['_line']}: surface {surface} FRAME XID "
                         f"{event['xid']} != {state['xid']}")
            if event.get("format") != 2:
                sys.exit(f"line {event['_line']}: surface {surface} FRAME is not "
                         f"ARGB format 2: {event.get('format')}")
            width, height = event["width"], event["height"]
            if (width, height) != state["geometry"][2:]:
                sys.exit(f"line {event['_line']}: surface {surface} FRAME size "
                         f"{width}x{height} != latest UPSERT geometry "
                         f"{state['geometry'][2]}x{state['geometry'][3]}")
            if event["stride"] != width * 4:
                sys.exit(f"line {event['_line']}: surface {surface} FRAME stride "
                         f"{event['stride']} != {width * 4}")
            sequence = event["frame_sequence"]
            if sequence == 0 or sequence <= state["last_sequence"]:
                sys.exit(f"line {event['_line']}: surface {surface} frame_sequence "
                         f"{sequence} not increasing after {state['last_sequence']}")
            state["last_sequence"] = sequence
            state["frame_geometries"].add((width, height))
            state["frame_lines"].append(event["_line"])
        elif kind == "destroy":
            state = surfaces.get(surface)
            if state is None:
                sys.exit(f"line {event['_line']}: DESTROY for unknown surface {surface}")
            if state["destroy"] is not None:
                sys.exit(f"line {event['_line']}: duplicate DESTROY for surface {surface}")
            if event["generation"] != state["generation"]:
                sys.exit(f"line {event['_line']}: surface {surface} DESTROY "
                         f"generation {event['generation']} != {state['generation']}")
            if event["xid"] != state["xid"]:
                sys.exit(f"line {event['_line']}: surface {surface} DESTROY XID "
                         f"{event['xid']} != {state['xid']}")
            state["destroy"] = event["_line"]
            destroyed.add(surface)
    return surfaces


def require_geometry(surfaces, surface, geometry, label):
    state = surfaces[surface]
    if state["geometry"] != geometry:
        sys.exit(f"surface {surface} {label} geometry {state['geometry']} != "
                 f"{geometry}")
    if not state["frame_lines"]:
        sys.exit(f"surface {surface} {label} delivered no FRAME")
    if state["first_upsert"] > min(state["frame_lines"]):
        sys.exit(f"surface {surface} {label} FRAME before SURFACE_UPSERT")
    if (geometry[2], geometry[3]) not in state["frame_geometries"]:
        sys.exit(f"surface {surface} {label} delivered no FRAME at "
                 f"{geometry[2]}x{geometry[3]}")


def check_live(events, surfaces, first_log, replacement_log):
    first_windows = client_windows(first_log)
    replacement_windows = client_windows(replacement_log)
    if [window["view"] for window in first_windows] != [1]:
        sys.exit("live composition: first client log must open view 1")
    if [window["view"] for window in replacement_windows] != [2]:
        sys.exit("live composition: replacement client log must open view 2")
    releases = [event for event in events
                if event["event"] == "native_press_release"]
    if len(releases) != 4:
        sys.exit(f"live composition: expected 4 native press releases, got "
                 f"{len(releases)}")
    for event in releases:
        if event.get("seat_buttons") != 0:
            sys.exit(f"line {event['_line']}: native press release left seat "
                     f"pressed buttons = {event.get('seat_buttons')}")
    first = first_windows[0]
    replacement = replacement_windows[0]
    upserts = [event for event in events if event["event"] == "upsert"]
    destroys = [event for event in events if event["event"] == "destroy"]
    if not destroys:
        sys.exit("live composition: the first window was never retired")
    first_destroy = destroys[0]
    first_surface = None
    for event in upserts:
        if event["_line"] < first_destroy["_line"] and event["xid"] == first["xid"]:
            first_surface = event["surface"]
            break
    if first_surface is None:
        sys.exit("live composition: no UPSERT for the first window XID before DESTROY")
    replacement_surface = None
    for event in upserts:
        if event["_line"] > first_destroy["_line"]:
            replacement_surface = event["surface"]
            break
    if replacement_surface is None:
        sys.exit("live composition: no replacement UPSERT after the first DESTROY")
    if replacement_surface == first_surface:
        sys.exit("live composition: replacement reused the retired Surface ID")
    first_state = surfaces[first_surface]
    if first_state["destroy"] is None or first_state["destroy"] > first_destroy["_line"]:
        sys.exit("live composition: first surface DESTROY record is inconsistent")
    if first_state["xid"] != first["xid"]:
        sys.exit("live composition: first window XID does not match UPSERT")
    final_geometry = first_state["geometry"]
    if final_geometry == first["mapped_geometry"]:
        sys.exit("live composition: the first window never changed geometry")
    if final_geometry != first["geometry"]:
        sys.exit(f"live composition: first window final UPSERT geometry "
                 f"{final_geometry} != client configure geometry "
                 f"{first['geometry']}")
    replacement_state = surfaces[replacement_surface]
    if replacement_state["xid"] != replacement["xid"]:
        sys.exit("live composition: replacement XID does not match UPSERT")
    if replacement_state["first_upsert"] <= first_state["destroy"]:
        sys.exit("live composition: replacement UPSERT precedes the first DESTROY")
    if replacement_state["geometry"] != final_geometry:
        sys.exit(f"live composition: replacement geometry "
                 f"{replacement_state['geometry']} != closed window final "
                 f"geometry {final_geometry}")
    if replacement_state["geometry"] != replacement["mapped_geometry"]:
        sys.exit("live composition: replacement geometry does not match its client log")
    require_geometry(surfaces, first_surface, final_geometry, "first window")
    if first["mapped_geometry"][2:] not in first_state["frame_geometries"]:
        sys.exit("live composition: first window delivered no initial-size FRAME")
    require_geometry(surfaces, replacement_surface, final_geometry, "replacement")
    print(
        f"live composition: surface {first_surface} (XID {first_state['xid']}, "
        f"gen {first_state['generation']}) retired before replacement surface "
        f"{replacement_surface} (XID {replacement_state['xid']}, "
        f"gen {replacement_state['generation']}) at final geometry {final_geometry}"
    )


def check_multi(events, surfaces, client_log, replacement_log):
    pair_windows = client_windows(client_log)
    if sorted(window["view"] for window in pair_windows) != [1, 2]:
        sys.exit("multi-window exit: client log must open views 1 and 2")
    replacement_windows = client_windows(replacement_log)
    if [window["view"] for window in replacement_windows] != [2]:
        sys.exit("multi-window exit: replacement client log must open view 2")
    replacement = replacement_windows[0]
    upserts = [event for event in events if event["event"] == "upsert"]
    initial = {}
    for window in pair_windows:
        matches = [event for event in upserts if event["xid"] == window["xid"]]
        if not matches:
            sys.exit(f"multi-window exit: no UPSERT for XID {window['xid']}")
        initial[window["view"]] = matches[0]
    first_surface = initial[1]["surface"]
    second_surface = initial[2]["surface"]
    if first_surface == second_surface:
        sys.exit("multi-window exit: both windows share one Surface ID")
    for window in pair_windows:
        state = surfaces[initial[window["view"]]["surface"]]
        if state["geometry"] != window["mapped_geometry"]:
            sys.exit(f"multi-window exit: surface {state['surface']} geometry "
                     f"{state['geometry']} != client geometry "
                     f"{window['mapped_geometry']}")
        if state["destroy"] is None:
            sys.exit(f"multi-window exit: surface {state['surface']} was not retired")
        require_geometry(surfaces, state["surface"], window["mapped_geometry"],
                         "initial window")
        if max(state["frame_lines"]) > state["destroy"]:
            sys.exit(f"multi-window exit: surface {state['surface']} delivered a "
                     "FRAME after DESTROY")
    last_destroy = max(surfaces[first_surface]["destroy"], surfaces[second_surface]["destroy"])
    replacement_upserts = [event for event in upserts
                           if event["_line"] > last_destroy]
    if not replacement_upserts:
        sys.exit("multi-window exit: no replacement UPSERT after both DESTROY records")
    replacement_event = replacement_upserts[0]
    replacement_surface = replacement_event["surface"]
    if replacement_surface in (first_surface, second_surface):
        sys.exit("multi-window exit: replacement reused a retired Surface ID")
    replacement_state = surfaces[replacement_surface]
    if replacement_state["xid"] != replacement["xid"]:
        sys.exit("multi-window exit: replacement XID does not match UPSERT")
    if replacement_state["first_upsert"] <= last_destroy:
        sys.exit("multi-window exit: replacement UPSERT precedes a retired window DESTROY")
    first_geometry = surfaces[first_surface]["geometry"]
    if replacement_state["geometry"] != first_geometry:
        sys.exit(f"multi-window exit: replacement geometry "
                 f"{replacement_state['geometry']} != first closed window "
                 f"{first_geometry}")
    if replacement_state["geometry"] != replacement["mapped_geometry"]:
        sys.exit("multi-window exit: replacement geometry does not match its client log")
    require_geometry(surfaces, replacement_surface, first_geometry, "replacement")
    print(
        f"multi-window exit: surfaces {first_surface} and {second_surface} retired before "
        f"replacement surface {replacement_surface} at geometry {first_geometry}"
    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("scenario", choices=("live-composition", "multi-window-exit"))
    parser.add_argument("--trace", required=True)
    parser.add_argument("--client-log", required=True)
    parser.add_argument("--replacement-log", required=True)
    args = parser.parse_args()
    events = collect_trace(args.trace)
    if not events:
        sys.exit("no public v2 Surface/FRAME records")
    surfaces = check_sequence(events)
    if args.scenario == "live-composition":
        check_live(events, surfaces, args.client_log, args.replacement_log)
    else:
        check_multi(events, surfaces, args.client_log, args.replacement_log)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Assert the logical-display delayed-presentation transition from A to B.

A fullscreen frame held for output A must not attach to the scene or settle
as PRESENTED once the committed mapping no longer contains A's identity.  Its
token is returned once as DROPPED, and the fresh frame generated for B still
reaches the scene with a new token.
"""
import argparse
import json
import sys


def load_jsonl(path):
    records = []
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            line = line.strip()
            if line:
                records.append(json.loads(line))
    return records


def fail(message):
    print(f"FAIL: {message}", file=sys.stderr)
    raise SystemExit(1)


def require(condition, message):
    if not condition:
        fail(message)


def events(records, name, predicate=lambda record: True):
    return [(index, record) for index, record in enumerate(records)
            if record.get("event") == name and predicate(record)]


def require_ppm(path, label):
    with open(path, "rb") as handle:
        header = handle.read(64)
    tokens = []
    cursor = 0
    while len(tokens) < 4:
        while cursor < len(header) and chr(header[cursor]).isspace():
            cursor += 1
        if cursor < len(header) and header[cursor:cursor + 1] == b"#":
            while cursor < len(header) and header[cursor:cursor + 1] != b"\n":
                cursor += 1
            continue
        start = cursor
        while cursor < len(header) and not chr(header[cursor]).isspace():
            cursor += 1
        if start == cursor:
            break
        tokens.append(header[start:cursor])
    require(len(tokens) == 4 and tokens[0] == b"P6",
            f"{label} frame is not a binary PPM")
    require(int(tokens[1]) == 1024 and int(tokens[2]) == 600,
            f"{label} frame is {tokens[1].decode()}x{tokens[2].decode()}, "
            "want 1024x600")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--trace", required=True)
    parser.add_argument("--client-log", required=True)
    parser.add_argument("--frame", required=True)
    args = parser.parse_args()

    trace = load_jsonl(args.trace)
    client = load_jsonl(args.client_log)

    require(not any(record.get("event") == "xsv_event_error"
                    for record in trace),
            "host recorded an xsv_event_error")
    require(any(record.get("event") == "xsv_destroy"
                and record.get("status") == "OK" for record in trace),
            "host teardown did not reach xsv_destroy OK")
    ready_events = [(index, record) for index, record in enumerate(trace)
                    if record.get("event") == "ready"]
    require(len(ready_events) == 1,
            f"host recorded {len(ready_events)} ready events, want 1")
    _, ready = ready_events[0]
    require(ready.get("abi") == 2 and ready.get("profiles") == 131,
            f"host ready is abi={ready.get('abi')} "
            f"profiles=0x{ready.get('profiles', 0):x}, want abi 2 and 0x83")
    print("PASS ready: abi=2 profiles=0x83 core+xwm+randr_logical")

    topologies = events(trace, "topology_changed")
    generations = [record.get("topology_generation")
                   for _, record in topologies]
    require(generations == [2, 3],
            f"committed generations {generations}, want [2, 3]")
    initial_topology_index = topologies[0][0]
    migrated_topology_index = topologies[1][0]
    initial_topology = topologies[0][1]
    migrated_topology = topologies[1][1]
    require(migrated_topology.get("root") == [424, 600, 0, 0] and
            migrated_topology.get("target_output_id") == 41,
            f"generation 3 is root {migrated_topology.get('root')} target "
            f"{migrated_topology.get('target_output_id')}, want 424x600 and 41")
    require(initial_topology.get("root") == [1024, 600, 0, 0] and
            initial_topology.get("target_output_id") == 40,
            "generation 2 is not the dual-output layout with A primary")
    print("PASS topology: generations 2 (A/B) then 3 (B only) committed")

    request_places = events(
        trace, "fullscreen_place",
        lambda record: record.get("reason") == "fullscreen_request")
    require(len(request_places) == 1,
            f"found {len(request_places)} fullscreen_request placements, "
            "want 1")
    request_place_index, request_place = request_places[0]
    require(request_place.get("output_id") == 40 and
            request_place.get("width") == 600 and
            request_place.get("height") == 600,
            "fullscreen on A was not placed at 600x600 on output 40")
    require(initial_topology_index < request_place_index < migrated_topology_index,
            "fullscreen placement on A is not between generations 2 and 3")
    place_b = events(
        trace, "fullscreen_place",
        lambda record: record.get("reason") == "topology"
        and record.get("output_id") == 41)
    require(len(place_b) == 1,
            f"found {len(place_b)} topology placements on B, want 1")
    place_b_index, place_b_record = place_b[0]
    require(place_b_record.get("width") == 424 and
            place_b_record.get("height") == 600 and
            place_b_record.get("x") == 0 and place_b_record.get("y") == 0,
            "fullscreen migration to B is not 0,0 424x600")
    require(place_b_index > migrated_topology_index,
            "fullscreen placement on B predates generation 3")
    print("PASS placement: fullscreen on A, then on B after A was removed")

    held_a = [(index, record) for index, record in events(
        trace, "frame_held",
        lambda record: record.get("width") == 600
        and record.get("height") == 600)
        if index < migrated_topology_index]
    require(held_a,
            "no 600x600 frame was held for the fullscreen window on A")
    held_tokens = {record.get("token") for _, record in held_a}

    drops = [(index, record) for index, record in events(
        trace, "frame_done",
        lambda record: record.get("outcome") == "DROPPED"
        and record.get("reason") == "mapping_changed"
        and record.get("token") in held_tokens) if index > migrated_topology_index]
    require(len(drops) == 1,
            f"found {len(drops)} held-token drops with reason "
            "mapping_changed after generation 3, want 1")
    drop_index, drop = drops[0]
    stale_token = drop.get("token")
    require(drop.get("status") == "OK",
            f"stale token {stale_token} return status is "
            f"{drop.get('status')}, want OK")
    all_stale_settlements = events(
        trace, "frame_done",
        lambda record: record.get("token") == stale_token)
    require(len(all_stale_settlements) == 1,
            f"stale token {stale_token} settled "
            f"{len(all_stale_settlements)} times, want exactly 1")
    require(not any(record.get("outcome") == "PRESENTED"
                    for _, record in all_stale_settlements),
            f"stale token {stale_token} settled as PRESENTED")
    attachments_stale = events(
        trace, "frame_attach",
        lambda record: record.get("token") == stale_token)
    require(not attachments_stale,
            f"stale token {stale_token} attached to the scene")
    attachments_old_size = [(index, record) for index, record in events(
        trace, "frame_attach",
        lambda record: record.get("width") == 600
        and record.get("height") == 600) if index > migrated_topology_index]
    require(not attachments_old_size,
            "a 600x600 frame attached after generation 3 removed output A")
    print(f"PASS stale frame: held token {stale_token} returned once as "
          "DROPPED mapping_changed and never attached or presented")

    attach_b = [(index, record) for index, record in events(
        trace, "frame_attach",
        lambda record: record.get("width") == 424
        and record.get("height") == 600
        and record.get("output_id") == 41) if index > migrated_topology_index]
    require(attach_b,
            "no fresh 424x600 frame attached for output B after generation 3")
    attach_b_index, attach_b_record = attach_b[0]
    fresh_token = attach_b_record.get("token")
    require(fresh_token is not None and fresh_token != stale_token,
            f"fresh B frame reused stale token {fresh_token}")
    require(place_b_index < attach_b_index,
            "fresh frame on B attached before B was placed")
    held_b = [(index, record) for index, record in events(
        trace, "frame_held",
        lambda record: record.get("token") == fresh_token
        and record.get("width") == 424 and record.get("height") == 600)
        if index > migrated_topology_index]
    require(held_b,
            f"fresh B token {fresh_token} was not delayed through frame_held")
    print(f"PASS fresh frame: B's new frame token {fresh_token} held, then "
          "attached at 424x600 on output 41")

    connected = events(client, "connected")
    require(len(connected) == 1,
            f"client connected {len(connected)} times, want once")
    closed = events(client, "closed")
    require(len(closed) == 1, "client did not close exactly once")
    fullscreen = events(client, "fullscreen_request",
                        lambda record: record.get("action") == 1)
    require(len(fullscreen) == 1 and fullscreen[0][1].get("sent") is True,
            "client did not send one fullscreen request")
    configure_sizes = [(record.get("width"), record.get("height"))
                       for _, record in events(client, "configure_notify")]
    require((600, 600) in configure_sizes and (424, 600) in configure_sizes,
            f"client configure sizes {configure_sizes} lack fullscreen and "
            "migration geometry")
    require(configure_sizes.index((600, 600))
            < configure_sizes.index((424, 600)),
            "B's geometry arrived before fullscreen on A")
    painted_b = events(client, "painted",
                       lambda record: record.get("width") == 424
                       and record.get("height") == 600)
    require(painted_b, "client did not repaint at B's 424x600 size")
    print("PASS client: one connection, fullscreen on A then ConfigureNotify "
          "for B and a fresh repaint")

    require_ppm(args.frame, "frame B")
    print("PASS frame: captured B frame is a 1024x600 P6 PPM")


if __name__ == "__main__":
    main()

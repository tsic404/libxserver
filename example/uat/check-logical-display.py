#!/usr/bin/env python3
"""Assert the logical-display UAT evidence from the host trace, client log and wire log.

One run records three raw artifacts.  The host trace carries the committed
topology generations, host display requests and decisions, fullscreen
placement, frame attach/drop and input routing; the client log carries the
single authenticated connection, paired RANDR/Xinerama queries, configure
events, delivered input and repaints; the wire log records the requests,
replies and errors observed through the authenticated endpoint.

Ordering inside one artifact uses file order.  Where a host fact must bound a
client observation (the no-active query and input), the shared
CLOCK_MONOTONIC millisecond timestamp is used.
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


def load_wire(path):
    with open(path, encoding="utf-8") as handle:
        return [line.strip() for line in handle if line.strip()]


def fail(message):
    print(f"FAIL: {message}", file=sys.stderr)
    raise SystemExit(1)


def require(condition, message):
    if not condition:
        fail(message)


def require_time(record, label):
    require(isinstance(record.get("t_ms"), int),
            f"{label} has no monotonic t_ms timestamp")
    return record["t_ms"]


def events(records, name, predicate=lambda record: True):
    return [(index, record) for index, record in enumerate(records)
            if record.get("event") == name and predicate(record)]


def single_event(records, name, predicate=lambda record: True, label=None):
    matches = events(records, name, predicate)
    require(len(matches) == 1,
            f"{label or name}: found {len(matches)} matching records, want 1")
    return matches[0]


def range_events(records, start, end, name, predicate=lambda record: True):
    return [(index, record) for index, record in enumerate(records)
            if start < index < end and record.get("event") == name
            and predicate(record)]


def topology_outputs(record):
    outputs = record.get("outputs")
    require(isinstance(outputs, list), "topology record has no outputs array")
    return [
        (output.get("id"), output.get("flags"), output.get("generation"),
         output.get("x"), output.get("y"), output.get("width"),
         output.get("height"))
        for output in outputs
    ]


def require_output_tuples(record, expected, label):
    actual = topology_outputs(record)
    require(actual == expected, f"{label} outputs {actual}, want {expected}")


def client_output_tuples(record):
    outputs = record.get("outputs")
    require(isinstance(outputs, list), "client query has no outputs array")
    return [
        (output.get("name"), output.get("primary"), output.get("connected"),
         output.get("active"), output.get("x"), output.get("y"),
         output.get("width"), output.get("height"))
        for output in outputs
    ]


def require_client_outputs(record, expected, label):
    actual = client_output_tuples(record)
    require(actual == expected, f"{label} outputs {actual}, want {expected}")


def expected_xinerama(outputs):
    active = [output for output in outputs if output[3]]

    def layout_key(output):
        name = output[0]
        output_id = int(name.split("-", 1)[1]) if "-" in name else 0
        return (output[5], output[4], output_id)

    active.sort(key=layout_key)
    return [{"x": output[4], "y": output[5], "width": output[6],
             "height": output[7]} for output in active]


def require_window(record, xid, x, y, width, height, label):
    window = record.get("window")
    require(isinstance(window, dict), f"{label} has no window snapshot")
    require(window.get("xid") == xid,
            f"{label} window XID {window.get('xid')}, want {xid}")
    require(window.get("present") is True,
            f"{label} window is not present")
    require(window.get("map_state") == 2,
            f"{label} map_state is {window.get('map_state')}, "
            "want IsViewable")
    geometry = (window.get("x"), window.get("y"), window.get("width"),
                window.get("height"))
    require(geometry == (x, y, width, height),
            f"{label} window geometry {geometry}, want {(x, y, width, height)}")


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
    require(int(tokens[3]) == 255, f"{label} frame maxval is not 255")


def wire_sequence(line):
    fields = line.split()
    require(len(fields) >= 3 and fields[0] == "0" and fields[1] in ("C", "S"),
            f"unrecognised wire record: {line}")
    return fields[2], fields[3]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--trace", required=True)
    parser.add_argument("--client-log", required=True)
    parser.add_argument("--wire-log", required=True)
    parser.add_argument("--frame-a", required=True)
    parser.add_argument("--frame-b", required=True)
    parser.add_argument("--frame-none", required=True)
    parser.add_argument("--frame-restored", required=True)
    args = parser.parse_args()

    trace = load_jsonl(args.trace)
    client = load_jsonl(args.client_log)
    wire = load_wire(args.wire_log)

    require(not any(record.get("event") == "xsv_event_error"
                    for record in trace),
            "host recorded an xsv_event_error")
    require(any(record.get("event") == "xsv_destroy"
                and record.get("status") == "OK" for record in trace),
            "host teardown did not reach xsv_destroy OK")

    _, ready = single_event(trace, "ready")
    require(ready.get("abi") == 2, "host is not an ABI v2 instance")
    require(ready.get("profiles") == 131,
            f"host profiles 0x{ready.get('profiles', 0):x} are not "
            "core+xwm+randr_logical")
    require((ready.get("width"), ready.get("height")) == (1024, 600),
            f"host output is {ready.get('width')}x{ready.get('height')}, "
            "want 1024x600")
    print("PASS ready: abi=2 profiles=0x83 "
          "core+xwm+randr_logical")

    _, xwm = single_event(trace, "host_xwm",
                          lambda record: record.get("status") == "OK")
    require(xwm.get("role") == "XWM",
            f"host_xwm role is {xwm.get('role')}, want XWM")
    print("PASS host_xwm: role=XWM owns the host connection used to place "
          "fullscreen windows")

    initial_primary_a_outputs = [(40, 7, 2, 0, 0, 600, 600), (41, 3, 2, 600, 0, 424, 600)]
    switched_primary_b_outputs = [(40, 3, 2, 0, 0, 600, 600), (41, 7, 2, 600, 0, 424, 600)]
    restored_primary_a_outputs = [(40, 7, 4, 0, 0, 600, 600), (41, 3, 4, 600, 0, 424, 600)]
    primary_b_while_fullscreen_outputs = [(40, 3, 4, 0, 0, 600, 600), (41, 7, 4, 600, 0, 424, 600)]
    output_b_only = [(41, 3, 6, 0, 0, 424, 600)]
    restored_output_a_only = [(40, 7, 8, 0, 0, 600, 600)]

    def require_submit(reason, expected, generation, root, outputs, label):
        submit_index, submit = single_event(
            trace, "host_submit_topology",
            lambda record: record.get("reason") == reason,
            f"host_submit_topology {reason}")
        require(submit.get("expected") == expected,
                f"{label} expected {submit.get('expected')}, want {expected}")
        require(submit.get("topology_generation") == generation,
                f"{label} submits generation {submit.get('topology_generation')}, "
                f"want {generation}")
        require(submit.get("root") == root,
                f"{label} root {submit.get('root')}, want {root}")
        require(submit.get("output_count") == len(outputs),
                f"{label} output_count {submit.get('output_count')}, "
                f"want {len(outputs)}")
        require_output_tuples(submit, outputs, label)
        result_index, result = single_event(
            trace, "host_submit_result",
            lambda record: record.get("reason") == reason,
            f"host_submit_result {reason}")
        require(result.get("status") == "OK",
                f"{label} submit status {result.get('status')}, want OK")
        require(submit_index < result_index,
                f"{label} result predates its submit")
        return submit_index

    require_submit("initial", 1, 2, [1024, 600, 0, 0], initial_primary_a_outputs,
                   "initial topology")

    topologies = events(trace, "topology_changed")
    generations = [record.get("topology_generation")
                   for _, record in topologies]
    require(generations == [2, 3, 4, 5, 6, 7, 8],
            f"committed topology generations {generations}, "
            "want [2, 3, 4, 5, 6, 7, 8]")
    topology_index = {}
    topology = {}
    for index, record in topologies:
        generation = record["topology_generation"]
        topology_index[generation] = index
        topology[generation] = record
        require_time(record, f"topology generation {generation}")

    expected_topology = {
        2: ([1024, 600, 0, 0], initial_primary_a_outputs, True, 40, [0, 0, 600, 600]),
        3: ([1024, 600, 0, 0], switched_primary_b_outputs, True, 41, [600, 0, 424, 600]),
        4: ([1024, 600, 0, 0], restored_primary_a_outputs, True, 40, [0, 0, 600, 600]),
        5: ([1024, 600, 0, 0], primary_b_while_fullscreen_outputs, True, 41, [600, 0, 424, 600]),
        6: ([424, 600, 0, 0], output_b_only, True, 41, [0, 0, 424, 600]),
        7: ([424, 600, 0, 0], [], False, 0, [0, 0, 0, 0]),
        8: ([600, 600, 0, 0], restored_output_a_only, True, 40, [0, 0, 600, 600]),
    }
    for generation, (root, outputs, active, target_id, target) in \
            expected_topology.items():
        record = topology[generation]
        require(record.get("root") == root,
                f"topology {generation} root {record.get('root')}, want {root}")
        require_output_tuples(record, outputs, f"topology {generation}")
        require(record.get("output_count") == len(outputs),
                f"topology {generation} output_count "
                f"{record.get('output_count')}, want {len(outputs)}")
        require(record.get("active") is active,
                f"topology {generation} active {record.get('active')}, "
                f"want {active}")
        require(record.get("target_output_id") == target_id,
                f"topology {generation} target_output_id "
                f"{record.get('target_output_id')}, want {target_id}")
        require(record.get("target") == target,
                f"topology {generation} target {record.get('target')}, "
                f"want {target}")
    print("PASS topology: committed generations 2..8 cover dual A/B, A "
          "restored primary, a primary-only switch while fullscreen, B-only, "
          "no active output and A restored")

    submit_initial = require_submit("initial", 1, 2, [1024, 600, 0, 0],
                                    initial_primary_a_outputs, "initial topology")
    require(submit_initial < topology_index[2],
            "initial submit was traced after TOPOLOGY_CHANGED generation 2")
    require_submit("primary-a", 3, 4, [1024, 600, 0, 0], restored_primary_a_outputs,
                   "host primary-a")
    require_submit("remove-a", 5, 6, [424, 600, 0, 0], output_b_only,
                   "host remove-a")
    require_submit("remove-b", 6, 7, [424, 600, 0, 0], [],
                   "host remove-b")
    require_submit("restore-a", 7, 8, [600, 600, 0, 0], restored_output_a_only,
                   "host restore-a")
    for command in ("status", "reject-next", "primary-a", "remove-a",
                    "remove-b", "restore-a"):
        matches = events(trace, "host_control",
                         lambda record, name=command:
                             record.get("command") == name
                             and record.get("status") == "OK")
        require(len(matches) == 1,
                f"host_control {command}: found {len(matches)} OK records, "
                "want 1")
    print("PASS host_submit: every topology used current+1 and the full "
          "replacement snapshot, with each host control command accepted")

    requests = events(trace, "display_config_request")
    require(len(requests) == 3,
            f"host delivered {len(requests)} DISPLAY_CONFIG_REQUEST events, "
            "want 3")
    decisions = events(trace, "display_config_decision")
    require(len(decisions) == 3,
            f"host recorded {len(decisions)} display config decisions, want 3")
    request_specs = (
        (2, switched_primary_b_outputs, "rejected primary switch"),
        (2, switched_primary_b_outputs, "accepted primary switch"),
        (4, primary_b_while_fullscreen_outputs, "primary-only switch while fullscreen"),
    )
    for index, (_, request) in enumerate(requests):
        expected, candidate, label = request_specs[index]
        require(request.get("request_kind") == 3,
                f"display request {index + 1} ({label}) kind is "
                f"{request.get('request_kind')}, want SetOutputPrimary=3")
        require(request.get("expected_topology_generation") == expected,
                f"display request {index + 1} ({label}) expected generation "
                f"{request.get('expected_topology_generation')}, "
                f"want {expected}")
        require(request.get("root") == [1024, 600, 0, 0],
                f"display request {index + 1} ({label}) root "
                f"{request.get('root')}, "
                "want [1024, 600, 0, 0]")
        require_output_tuples(request, candidate,
                              f"display request {index + 1} ({label}) "
                              "candidate")

    reject_request_index, reject_request = requests[0]
    accept_request_index, accept_request = requests[1]
    fullscreen_primary_request_index, fullscreen_primary_request = requests[2]
    reject_decision_index, reject_decision = single_event(
        trace, "display_config_decision",
        lambda record: record.get("request_id")
        == reject_request.get("request_id"), "rejected display decision")
    accept_decision_index, accept_decision = single_event(
        trace, "display_config_decision",
        lambda record: record.get("request_id")
        == accept_request.get("request_id"), "accepted display decision")
    fullscreen_primary_decision_index, fullscreen_primary_decision = \
        single_event(
            trace, "display_config_decision",
            lambda record: record.get("request_id")
            == fullscreen_primary_request.get("request_id"),
            "fullscreen primary-only display decision")
    require(reject_decision.get("decision") == "REJECT",
            f"first display decision is {reject_decision.get('decision')}, "
            "want REJECT")
    require(reject_decision.get("status") == "OK",
            f"rejected display decision status "
            f"{reject_decision.get('status')}, want OK")
    require(reject_decision.get("new_topology_generation") == 0,
            "rejected display decision did not report new generation 0")
    require(reject_decision.get("output_count") == 0,
            f"rejected display decision output_count "
            f"{reject_decision.get('output_count')}, want 0")
    require(accept_decision.get("decision") == "ACCEPT",
            f"second display decision is {accept_decision.get('decision')}, "
            "want ACCEPT")
    require(accept_decision.get("status") == "OK",
            f"accepted display decision status "
            f"{accept_decision.get('status')}, want OK")
    require(accept_decision.get("new_topology_generation") == 3,
            "accepted display decision did not report new generation 3")
    require(accept_decision.get("output_count") == 2,
            "accepted display decision did not return the two candidates")
    require(fullscreen_primary_decision.get("decision") == "ACCEPT",
            f"fullscreen primary decision is "
            f"{fullscreen_primary_decision.get('decision')}, want ACCEPT")
    require(fullscreen_primary_decision.get("status") == "OK",
            f"fullscreen primary decision status "
            f"{fullscreen_primary_decision.get('status')}, want OK")
    require(fullscreen_primary_decision.get("new_topology_generation") == 5,
            "fullscreen primary decision did not report new generation 5")
    require(fullscreen_primary_decision.get("output_count") == 2,
            "fullscreen primary decision did not return the two candidates")
    require(reject_decision_index > reject_request_index,
            "reject decision predates its request")
    require(accept_request_index > reject_decision_index,
            "second display request arrived before the first decision")
    require(accept_decision_index > accept_request_index,
            "accept decision predates its request")
    require(topology_index[3] > accept_decision_index,
            "accepted topology committed before its decision")
    require(not range_events(trace, reject_request_index, accept_request_index,
                             "topology_changed"),
            "a rejected primary request committed a topology")
    require(fullscreen_primary_request_index > topology_index[4],
            "primary-only request was not issued against generation 4")
    require(fullscreen_primary_decision_index > fullscreen_primary_request_index,
            "fullscreen primary decision predates its request")
    require(topology_index[5] > fullscreen_primary_decision_index,
            "primary-only topology committed before its decision")
    print("PASS decisions: SetOutputPrimary rejected with zero new generation "
          "and accepted as generations 3 and 5 with the full candidate array")

    connected = [record for record in client
                 if record.get("event") == "connected"]
    require(len(connected) == 1,
            f"client connected {len(connected)} times, want one connection")
    client_xid = connected[0].get("xid")
    require(isinstance(client_xid, int) and client_xid != 0,
            "client log has no window XID")
    require(connected[0].get("randr") is True,
            "client did not find the RANDR extension")
    closed = events(client, "closed")
    require(len(closed) == 1, "client did not close exactly once")

    adopts = events(trace, "adopt",
                    lambda record: record.get("status") == "OK")
    require(len(adopts) == 1,
            f"host adopted {len(adopts)} clients, want one connection")
    print(f"PASS connection: one authenticated client XID {client_xid}, one "
          "adopt, no reconnect")

    queries = events(client, "query")
    require(len(queries) == 10,
            f"client issued {len(queries)} paired queries, want 10")
    sequences = [record.get("seq") for _, record in queries]
    require(sequences == list(range(1, 11)),
            f"query sequences {sequences}, want 1..10")
    query_index = {record["seq"]: index for index, record in queries}
    query = {record["seq"]: record for _, record in queries}

    dual_a_client = [
        ("X11-40", True, True, True, 0, 0, 600, 600),
        ("X11-41", False, True, True, 600, 0, 424, 600),
    ]
    dual_b_client = [
        ("X11-40", False, True, True, 0, 0, 600, 600),
        ("X11-41", True, True, True, 600, 0, 424, 600),
    ]
    only_b_client = [("X11-41", False, True, True, 0, 0, 424, 600)]
    only_a_client = [("X11-40", True, True, True, 0, 0, 600, 600)]

    def require_query(sequence, root, outputs, window_geometry):
        record = query[sequence]
        require((record.get("root_width"), record.get("root_height"))
                == tuple(root),
                f"query seq {sequence} root "
                f"{record.get('root_width')}x{record.get('root_height')}, "
                f"want {root[0]}x{root[1]}")
        require_client_outputs(record, outputs, f"query seq {sequence}")
        require(record.get("randr_output_count") == len(outputs),
                f"query seq {sequence} RANDR output count "
                f"{record.get('randr_output_count')}, want {len(outputs)}")
        primary = next((output[0] for output in outputs if output[1]), "")
        require(record.get("primary") == primary,
                f"query seq {sequence} primary {record.get('primary')}, "
                f"want {primary}")
        active = expected_xinerama(outputs)
        require(record.get("xinerama") == active,
                f"query seq {sequence} Xinerama {record.get('xinerama')}, "
                f"want {active}")
        require(record.get("xinerama_count") == len(active),
                f"query seq {sequence} Xinerama count "
                f"{record.get('xinerama_count')}, want {len(active)}")
        require(record.get("xinerama_active") == (1 if active else 0),
                f"query seq {sequence} Xinerama active "
                f"{record.get('xinerama_active')}, want "
                f"{1 if active else 0}")
        require_window(record, client_xid, *window_geometry,
                       f"query seq {sequence}")

    require_query(1, [1024, 600], dual_a_client, (100, 100, 200, 150))
    require_query(2, [1024, 600], dual_a_client, (640, 100, 200, 150))
    require_query(3, [1024, 600], dual_a_client, (100, 100, 200, 150))
    require_query(4, [1024, 600], dual_a_client, (100, 100, 200, 150))
    require_query(5, [1024, 600], dual_b_client, (100, 100, 200, 150))
    require_query(6, [1024, 600], dual_a_client, (100, 100, 200, 150))
    require_query(7, [1024, 600], dual_b_client, (0, 0, 600, 600))
    require_query(8, [424, 600], only_b_client, (0, 0, 424, 600))
    require_query(9, [424, 600], [], (0, 0, 424, 600))
    require_query(10, [600, 600], only_a_client, (0, 0, 600, 600))
    print("PASS queries: RANDR and Xinerama report the same snapshot for both "
          "outputs, the accepted/restored primary, the primary-only change "
          "while fullscreen, B-only and the no-active state")

    primary_requests = events(client, "primary_request")
    require(len(primary_requests) == 3,
            f"client made {len(primary_requests)} primary requests, want 3")
    rejected_primary_index, rejected_primary = primary_requests[0]
    accepted_primary_index, accepted_primary = primary_requests[1]
    accepted_fullscreen_primary_index, accepted_fullscreen_primary = \
        primary_requests[2]
    require(rejected_primary.get("which") == "b"
            and accepted_primary.get("which") == "b"
            and accepted_fullscreen_primary.get("which") == "b",
            "primary requests do not all target output B")
    require(rejected_primary.get("error") == 10,
            f"rejected SetOutputPrimary error {rejected_primary.get('error')}, "
            "want BadAccess=10")
    require(rejected_primary.get("request_code") == 129
            and rejected_primary.get("minor") == 30,
            "rejected SetOutputPrimary was not RANDR minor 30")
    require(accepted_primary.get("error") == 0,
            f"accepted SetOutputPrimary error {accepted_primary.get('error')}, "
            "want success")
    require(accepted_fullscreen_primary.get("error") == 0,
            "fullscreen primary-only SetOutputPrimary error "
            f"{accepted_fullscreen_primary.get('error')}, want success")
    require(query_index[3] < rejected_primary_index < query_index[4],
            "rejected primary request is not between query 3 and query 4")
    require(query_index[4] < accepted_primary_index < query_index[5],
            "accepted primary request is not between query 4 and query 5")
    require(query_index[6] < accepted_fullscreen_primary_index
            < query_index[7],
            "fullscreen primary-only request is not between query 6 and "
            "query 7")
    for _, record in events(client, "randr_screen_change"):
        require_time(record, "client RANDR screen change")
    screen_changes = events(client, "randr_screen_change")
    require(len(screen_changes) == 2,
            f"client saw {len(screen_changes)} RRScreenChangeNotify events, "
            "want 2 (remove A and restore A)")
    remove_a_client_index = screen_changes[0][0]
    restore_a_client_index = screen_changes[1][0]
    require(query_index[7] < remove_a_client_index < query_index[8],
            "remove-A screen change is not between query 7 and query 8")
    require(query_index[9] < restore_a_client_index < query_index[10],
            "restore-A screen change is not between query 9 and query 10")
    require(events(client, "randr_notify",
                   lambda record: record.get("subtype") in ("output", "crtc")),
            "client received no RANDR output/CRTC notification")
    print("PASS primary: first SetOutputPrimary failed with BadAccess=10, "
          "second succeeded and notifications reached the client")

    fullscreen_index, fullscreen = single_event(
        client, "fullscreen_request",
        lambda record: record.get("action") == 1,
        "client fullscreen request")
    require(fullscreen.get("sent") is True,
            "client did not send the fullscreen request")
    require(query_index[6] < fullscreen_index < accepted_fullscreen_primary_index,
            "fullscreen request is not between query 6 and the primary-only "
            "change")

    def require_configure(start, end, width, height, label):
        matches = range_events(
            client, start, end, "configure_notify",
            lambda record: record.get("x") == 0 and record.get("y") == 0
            and record.get("width") == width
            and record.get("height") == height)
        require(matches,
                f"{label}: no ConfigureNotify 0,0 {width}x{height} in range")
        return matches[-1][0]

    def require_painted(start, end, width, height, label, reason=None,
                        first=False):
        matches = range_events(
            client, start, end, "painted",
            lambda record: record.get("width") == width
            and record.get("height") == height
            and (reason is None or record.get("reason") == reason))
        require(matches, f"{label}: no {width}x{height} repaint in range")
        return matches[0][0] if first else matches[-1][0]

    def require_input(start, end, x, y, label):
        matches = range_events(
            client, start, end, "input",
            lambda record: record.get("kind") == "button"
            and record.get("x") == x and record.get("y") == y)
        require(matches, f"{label}: no button input at {x},{y} in range")
        return matches[-1][0]

    fullscreen_configure = require_configure(
        fullscreen_index, remove_a_client_index, 600, 600, "fullscreen on A")
    fullscreen_paint = require_painted(
        fullscreen_configure, remove_a_client_index, 600, 600,
        "fullscreen on A", first=True)
    fullscreen_input = require_input(
        fullscreen_paint, remove_a_client_index, 300, 300, "fullscreen on A")
    require_painted(fullscreen_input, remove_a_client_index, 600, 600,
                    "fullscreen on A after input")
    require(not range_events(client, accepted_fullscreen_primary_index,
                             remove_a_client_index, "configure_notify"),
            "primary-only change delivered a ConfigureNotify to the "
            "fullscreen window")

    migrated_configure = require_configure(
        remove_a_client_index, query_index[8], 424, 600, "migration to B")
    migrated_paint = require_painted(
        migrated_configure, query_index[8], 424, 600, "migration to B",
        first=True)
    migrated_input = require_input(
        migrated_paint, query_index[8], 100, 300, "migration to B")
    require_painted(migrated_input, query_index[8], 424, 600,
                    "migration to B after input")
    print("PASS migrate B: ConfigureNotify 0,0 424x600, a fresh repaint and "
          "new input on B after removing A")

    require(not range_events(client, query_index[9], restore_a_client_index,
                             "input"),
            "client received input between the no-active query and restore A")
    require(not range_events(client, query_index[9], restore_a_client_index,
                             "pointer_motion"),
            "client received pointer motion while the output was inactive")
    require(range_events(client, query_index[9], restore_a_client_index,
                         "painted", lambda record:
                             record.get("reason") == "command"),
            "client did not attempt a redraw while no output was active")
    restored_configure = require_configure(
        restore_a_client_index, query_index[10], 600, 600, "restored A")
    restored_paint = require_painted(
        restored_configure, query_index[10], 600, 600, "restored A", first=True)
    restored_motions = range_events(
        client, restored_paint, query_index[10], "pointer_motion",
        lambda record: record.get("x") == 300 and record.get("y") == 300)
    require(restored_motions,
            "restored A: no fresh pointer motion after ConfigureNotify")
    restored_input = require_input(
        restored_paint, query_index[10], 300, 300, "restored A")
    require_painted(restored_input, query_index[10], 600, 600,
                    "restored A after input")
    stale_restored = []
    for event_name in ("input", "pointer_motion"):
        for _, record in range_events(client, restore_a_client_index,
                                      query_index[10], event_name):
            if record.get("x") != 300 or record.get("y") != 300:
                stale_restored.append(
                    (event_name, record.get("x"), record.get("y")))
    require(not stale_restored,
            "restored A replayed stale input "
            f"{stale_restored}; only the fresh 300,300 probe may arrive")
    print("PASS no-active: query 9 ran between removing B and restoring A with "
          "no delivered input; restored A delivered fresh geometry, input and "
          "paint and replayed no stale input")

    fullscreen_requests = events(
        trace, "window_request",
        lambda record: record.get("request_kind") == 3)
    require(len(fullscreen_requests) == 1,
            f"host delivered {len(fullscreen_requests)} fullscreen requests, "
            "want 1")
    request_index, request = fullscreen_requests[0]
    require(request.get("xid") == client_xid,
            "fullscreen request XID does not match the client window")
    require(request.get("requested_state") == 1
            and request.get("state_mask") == 1,
            "fullscreen request is not _NET_WM_STATE add FULLSCREEN")
    _, decision = single_event(
        trace, "window_decision",
        lambda record: record.get("request_id") == request.get("request_id"),
        "fullscreen decision")
    require(decision.get("decision") == "ACCEPT"
            and decision.get("status") == "OK",
            "fullscreen WINDOW_REQUEST was not accepted")
    require(topology_index[4] < request_index < topology_index[5],
            "fullscreen request is not between generation 4 and the "
            "primary-only change")

    places = events(trace, "fullscreen_place",
                    lambda record: record.get("xid") == client_xid)
    require(places, "host recorded no fullscreen placement")
    require(all(record.get("status") == "OK" for _, record in places),
            "a fullscreen placement did not report status OK")

    def single_place(reason, output_id, width, height, label):
        matches = [
            (index, record) for index, record in places
            if record.get("reason") == reason
            and record.get("output_id") == output_id
            and record.get("x") == 0 and record.get("y") == 0
            and record.get("width") == width
            and record.get("height") == height
        ]
        require(len(matches) == 1,
                f"{label}: found {len(matches)} fullscreen placements, want 1")
        return matches[0]

    request_place_index, _ = single_place(
        "fullscreen_request", 40, 600, 600, "fullscreen on A")
    migrate_place_index, _ = single_place(
        "topology", 41, 424, 600, "migration to B")
    restore_place_index, _ = single_place(
        "topology", 40, 600, 600, "restored A")
    require(request_index < request_place_index < topology_index[5],
            "fullscreen placement on A is not after its request and before "
            "the primary-only change")
    require(not range_events(trace, request_place_index, topology_index[6],
                             "fullscreen_place"),
            "a primary-only change re-placed the fullscreen window; it must "
            "stay on its surviving output A")
    require(topology_index[6] < migrate_place_index < topology_index[7],
            "fullscreen placement on B is not between removing A and B")
    require(restore_place_index > topology_index[8],
            "restored fullscreen placement predates restoring A")
    require(not range_events(trace, topology_index[7], topology_index[8],
                             "fullscreen_place"),
            "host placed a fullscreen window while no output was active")
    policy_index, policy = single_event(
        trace, "fullscreen_policy",
        lambda record: record.get("xid") == client_xid
        and record.get("desired") is True,
        "fullscreen policy")
    require(policy.get("output_id") == 40,
            f"fullscreen policy chose output {policy.get('output_id')}, want 40")
    require(policy_index > request_place_index,
            "fullscreen policy trace predates placement")
    print("PASS fullscreen: A fullscreen placed on output 40, stayed on A "
          "through a primary-only switch to B, migrated to B after A was "
          "removed, and re-placed on A when restored")

    no_output_topology_time = require_time(topology[7], "topology generation 7")
    restored_topology_time = require_time(topology[8], "topology generation 8")
    require(no_output_topology_time <= require_time(query[9], "query seq 9") < restored_topology_time,
            "query seq 9 did not run between removing B and restoring A")
    for _, record in events(client, "input"):
        require(not (no_output_topology_time <= require_time(record, "client input")
                     < restored_topology_time),
                "client received input while no output was active")

    between_remove = trace[topology_index[7] + 1:topology_index[8]]
    frame_dones = [record for record in between_remove
                   if record.get("event") == "frame_done"]
    require(frame_dones,
            "no frame_done recorded while the outputs were inactive")
    require(all(record.get("outcome") == "DROPPED" for record in frame_dones),
            "a frame was reported presented while no output was active")
    require(any(record.get("reason") == "no_active_output"
                for record in frame_dones),
            "no frame was dropped with reason no_active_output")
    require(not any(record.get("event") == "frame_attach"
                    for record in between_remove),
            "host attached a frame while no output was active")
    routes = [record for record in between_remove
              if record.get("event") == "route"]
    require(routes, "no input routing recorded while no output was active")
    require(all(record.get("status") == "BUSY" for record in routes),
            "input routing did not answer BUSY while no output was active")
    require(any(record.get("action") == 3 for record in routes),
            "no button input was refused while no output was active")
    print("PASS no-active: frames dropped, no frame attached, input answered "
          "BUSY, and query 9 and the client's redraw fall inside generations "
          "7..8")

    upserts = events(trace, "upsert")
    require(upserts, "host recorded no UPSERT")
    require(all(record.get("xid") == client_xid
                for _, record in upserts),
            "host UPSERTed a different XID")
    geometry_sequence = [
        (record.get("x"), record.get("y"), record.get("width"),
         record.get("height"))
        for _, record in upserts
    ]

    def first_after(sequence, expected, start):
        for position in range(start, len(sequence)):
            if sequence[position] == expected:
                return position
        return -1

    initial_position = first_after(
        geometry_sequence, (100, 100, 200, 150), 0)
    moved_position = first_after(
        geometry_sequence, (640, 100, 200, 150), initial_position + 1)
    returned_position = first_after(
        geometry_sequence, (100, 100, 200, 150), moved_position + 1)
    require(initial_position >= 0 and moved_position > initial_position
            and returned_position > moved_position,
            f"UPSERT geometry {geometry_sequence} does not show the initial "
            "window, move to B and move back")

    def require_upsert(start, end, width, height, label):
        matches = range_events(
            trace, start, end, "upsert",
            lambda record: record.get("xid") == client_xid
            and record.get("x") == 0 and record.get("y") == 0
            and record.get("width") == width
            and record.get("height") == height)
        require(matches, f"{label}: no UPSERT 0,0 {width}x{height} in range")

    require_upsert(topology_index[4], topology_index[5], 600, 600,
                   "fullscreen on A")
    require(not range_events(trace, topology_index[5], topology_index[6],
                             "upsert"),
            "primary-only change UPSERTed a new fullscreen geometry")
    require_upsert(topology_index[6], topology_index[7], 424, 600,
                   "migration to B")
    require_upsert(topology_index[8], len(trace), 600, 600,
                   "restored A")

    for start, end, label in (
            (topology_index[4], topology_index[5], "fullscreen on A"),
            (topology_index[6], topology_index[7], "migration to B"),
            (topology_index[8], len(trace), "restored A")):
        attachments = range_events(trace, start, end, "frame_attach")
        require(any(record.get("width") == (600 if label != "migration to B"
                                            else 424)
                    and record.get("height") == 600
                    for _, record in attachments),
                f"{label}: no fresh frame attached at the output size")
    require(any(record.get("action") == 3 and record.get("status") == "OK"
                for _, record in range_events(trace, topology_index[4],
                                              topology_index[5], "route")),
            "fullscreen on A: no accepted button input")
    require(any(record.get("action") == 3 and record.get("status") == "OK"
                and record.get("x") == 100 and record.get("y") == 300
                for _, record in range_events(trace, topology_index[6],
                                              topology_index[7], "route")),
            "migration to B: no accepted button input at 100,300")
    require(any(record.get("action") == 3 and record.get("status") == "OK"
                for _, record in range_events(trace, topology_index[8],
                                              len(trace), "route")),
            "restored A: no accepted button input")
    print("PASS host trace: each phase attached a fresh output-sized frame "
          "and routed new input for the same window XID")

    require(wire and wire[0] == "ready", "wire log does not start with ready")
    connect_lines = [line for line in wire if line == "0 connect"]
    require(len(connect_lines) == 1,
            f"wire log has {len(connect_lines)} connections, want 1")
    setups = [
        line for line in wire
        if " setup " in line and " name='MIT-MAGIC-COOKIE-1'" in line
        and " C " in line
    ]
    require(len(setups) == 1,
            f"wire log has {len(setups)} authenticated setups, want 1")
    require(any(" S " in line and "setup vendor='libxserver'" in line
                for line in wire),
            "wire log has no server Setup reply from libxserver")

    def require_extension(name, major):
        discoveries = [
            line for line in wire
            if "op98" in line and f"name='{name}'" in line and " C " in line
        ]
        require(len(discoveries) == 1,
                f"wire log has {len(discoveries)} {name} QueryExtension "
                "requests, want 1")
        sequence, _ = wire_sequence(discoveries[0])
        require(any(line.startswith(f"0 S {sequence} reply present=1 "
                                    f"major={major}")
                    for line in wire),
                f"wire log has no {name} QueryExtension reply with "
                f"major={major}")

    require_extension("RANDR", 129)
    require_extension("XINERAMA", 130)

    primary_setters = [line for line in wire if "RANDR minor=30" in line]
    require(len(primary_setters) == 3,
            f"wire log has {len(primary_setters)} SetOutputPrimary requests, "
            "want 3")
    first_sequence, _ = wire_sequence(primary_setters[0])
    second_sequence, _ = wire_sequence(primary_setters[1])
    third_sequence, _ = wire_sequence(primary_setters[2])
    first_errors = [
        line for line in wire if line.startswith(f"0 S {first_sequence} error")
    ]
    require(len(first_errors) == 1,
            f"rejected SetOutputPrimary has {len(first_errors)} errors, want 1")
    require("code=10" in first_errors[0] and "minor=30" in first_errors[0]
            and "major=129" in first_errors[0],
            f"rejected SetOutputPrimary error record is {first_errors[0]}")
    second_errors = [
        line for line in wire if line.startswith(f"0 S {second_sequence} error")
    ]
    require(len(second_errors) == 0,
            "accepted SetOutputPrimary produced a wire error")
    third_errors = [
        line for line in wire if line.startswith(f"0 S {third_sequence} error")
    ]
    require(len(third_errors) == 0,
            "primary-only SetOutputPrimary produced a wire error")
    print("PASS wire: one authenticated setup, RANDR=129 and XINERAMA=130, "
          "first SetOutputPrimary BadAccess=10 and the following two without "
          "error")

    for path, label in (
            (args.frame_a, "frame A"),
            (args.frame_b, "frame B"),
            (args.frame_none, "frame no-active"),
            (args.frame_restored, "frame restored")):
        require_ppm(path, label)
    print("PASS frames: all four captured frames are 1024x600 P6 PPMs")


if __name__ == "__main__":
    main()

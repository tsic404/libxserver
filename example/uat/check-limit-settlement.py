#!/usr/bin/env python3
"""Assert the window-request limit-settlement UAT evidence.

An oversized ConfigureWindow(A) is answered XSV_V2_LIMIT twice (initial and
drained retry), then rejected with the original request ID; the following
MapWindow(B) is still accepted and UPSERTed.  The client keeps its connection
and queries both windows after observing ConfigureNotify(A) and MapNotify(B).
"""
import argparse
import json
import sys


def load(path):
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


def require_time(record, label):
    require(isinstance(record.get("t_ns"), int),
            f"{label} has no monotonic t_ns timestamp")
    return record["t_ns"]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--trace", required=True)
    parser.add_argument("--client-log", required=True)
    args = parser.parse_args()

    trace = load(args.trace)
    client = load(args.client_log)

    ready = next((r for r in trace if r.get("event") == "ready"), None)
    require(ready is not None, "host trace has no ready record")
    require(ready.get("abi") == 2, "host is not an ABI v2 instance")
    require(ready.get("profiles") == 3,
            f"host profiles 0x{ready.get('profiles', 0):x} are not core_modern+xwm")
    require(ready.get("max_pending_events") == 1,
            f"max_pending_events is {ready.get('max_pending_events')}, want 1")
    require(ready.get("max_windows") == 2,
            f"max_windows is {ready.get('max_windows')}, want 2")
    print("PASS ready: abi=2 profiles=0x3 max_pending_events=1 max_windows=2")

    xwm = next((r for r in trace
                if r.get("event") == "host_xwm" and r.get("status") == "OK"),
               None)
    require(xwm is not None, "host_xwm did not reach status OK")
    require(xwm.get("role") == "XWM", f"host_xwm role is {xwm.get('role')}")
    require(xwm.get("root_properties") == 7,
            f"role XWM owns {xwm.get('root_properties')} root properties, want 7")
    require(xwm.get("substructure_redirect") is True,
            "role XWM did not select root SubstructureRedirect")
    require(xwm.get("wm_s0", 0) != 0 and xwm.get("composite_manager", 0) != 0,
            "role XWM selections are missing")
    require(xwm.get("root", 0) != 0, "role XWM root is missing")
    print(f"PASS host_xwm: role=XWM root={xwm['root']} wm_s0={xwm['wm_s0']} "
          f"composite_manager={xwm['composite_manager']} "
          f"root_properties={xwm['root_properties']} redirect=true")

    require(not [r for r in trace if r.get("event") == "xsv_event_error"],
            "host reported an xsv_event_error")

    created = {}
    for record in client:
        if record.get("event") == "window_created":
            created[record["name"]] = record["xid"]
    require(set(created) == {"A", "B"}, f"created windows are {created}")
    a_xid = created["A"]
    b_xid = created["B"]
    require(a_xid != b_xid, "windows A and B share an XID")

    sent = [r for r in client if r.get("event") == "limit_requests_sent"]
    require(len(sent) == 1, f"expected one limit_requests_sent, got {len(sent)}")
    sent = sent[0]
    require(sent.get("configure_window") == a_xid,
            f"configure_window is {sent.get('configure_window')}, want A {a_xid}")
    require(sent.get("map_window") == b_xid,
            f"map_window is {sent.get('map_window')}, want B {b_xid}")
    require((sent["configure_sequence"] % 65536) + 1 == sent["map_sequence"],
            "configure and map sequences are not consecutive in one write")
    print(f"PASS client sent: ConfigureWindow(A={a_xid}, 65535x65535) "
          f"seq={sent['configure_sequence']}, MapWindow(B={b_xid}) "
          f"seq={sent['map_sequence']}")

    requests = [(index, r) for index, r in enumerate(trace)
                if r.get("event") == "window_request" and r.get("abi") == 2]
    require(len(requests) == 2, f"expected 2 WINDOW_REQUEST records, got {len(requests)}")
    (a_req_index, a_req), (b_req_index, b_req) = requests
    require(a_req.get("xid") == a_xid and a_req.get("request_kind") == 2,
            f"first WINDOW_REQUEST is xid={a_req.get('xid')} "
            f"kind={a_req.get('request_kind')}, want A configure")
    require(a_req.get("width") == 65535 and a_req.get("height") == 65535,
            f"first WINDOW_REQUEST geometry is "
            f"{a_req.get('width')}x{a_req.get('height')}, want 65535x65535")
    require(b_req.get("xid") == b_xid and b_req.get("request_kind") == 1,
            f"second WINDOW_REQUEST is xid={b_req.get('xid')} "
            f"kind={b_req.get('request_kind')}, want B map")
    require(a_req_index < b_req_index,
            "configure A was not delivered before map B")
    require(a_req.get("sequence", 0) < b_req.get("sequence", 0),
            "WINDOW_REQUEST event sequences are not increasing")
    print(f"PASS window_request: configure A id={a_req['request_id']} then "
          f"map B id={b_req['request_id']}")

    decisions = [(index, r) for index, r in enumerate(trace)
                 if r.get("event") == "window_decision" and r.get("abi") == 2]
    identity_fields = ("request_id", "instance_generation", "window_generation",
                       "xid")

    def same_identity(record, request):
        return all(record.get(key) == request.get(key)
                   for key in identity_fields)

    a_decisions = [(index, r) for index, r in decisions
                   if same_identity(r, a_req)]
    require(len(a_decisions) == 3,
            f"A request {a_req['request_id']} has {len(a_decisions)} decisions, "
            "want original LIMIT, drained-retry LIMIT and REJECT/OK")
    (first_a_index, first_a), (retry_a_index, retry_a), \
        (reject_a_index, reject_a) = a_decisions
    for label, record in (("first", first_a), ("drained retry", retry_a),
                          ("rejection", reject_a)):
        require(same_identity(record, a_req),
                f"A {label} decision did not retain the full request identity")
        require(record.get("x") == a_req.get("x") and
                record.get("y") == a_req.get("y") and
                record.get("width") == a_req.get("width") and
                record.get("height") == a_req.get("height"),
                f"A {label} decision did not retain the original geometry")
    require(first_a.get("decision") == "ACCEPT" and
            first_a.get("status") == "LIMIT" and
            first_a.get("retried") is False,
            f"first A decision is {first_a.get('decision')}/"
            f"{first_a.get('status')}/retried={first_a.get('retried')}, "
            "want ACCEPT/LIMIT/retried=false")
    require(retry_a.get("decision") == "ACCEPT" and
            retry_a.get("status") == "LIMIT" and
            retry_a.get("retried") is True,
            f"drained retry A decision is {retry_a.get('decision')}/"
            f"{retry_a.get('status')}/retried={retry_a.get('retried')}, "
            "want ACCEPT/LIMIT/retried=true")
    require(reject_a.get("decision") == "REJECT" and
            reject_a.get("status") == "OK" and
            reject_a.get("retried") is True,
            f"A rejection is {reject_a.get('decision')}/"
            f"{reject_a.get('status')}/retried={reject_a.get('retried')}, "
            "want REJECT/OK/retried=true")
    require(first_a_index < retry_a_index < reject_a_index,
            "A decisions are not ordered LIMIT -> drained retry LIMIT -> REJECT/OK")
    boundaries = [(index, r) for index, r in enumerate(trace)
                  if r.get("event") == "window_drain_boundary" and
                  r.get("abi") == 2]
    drained = [(index, r) for index, r in boundaries
               if first_a_index < index < retry_a_index and
               r.get("pending", 0) >= 1]
    require(drained,
            "the retried LIMIT decision did not occur after a drained queue")
    interleaved = [r for index, r in enumerate(trace)
                   if first_a_index < index < reject_a_index and
                   r.get("event") == "window_decision" and
                   not same_identity(r, a_req)]
    require(not interleaved,
            "another request's decision interleaved before A settled")
    require(not [r for _, r in a_decisions
                 if r.get("decision") == "ACCEPT" and r.get("status") == "OK"],
            "A request was accepted despite the oversized geometry")
    print(f"PASS limit retry: A id={a_req['request_id']} LIMIT -> drained "
          f"retry LIMIT -> REJECT/OK with identical identity")

    b_decisions = [(index, r) for index, r in decisions
                   if same_identity(r, b_req)]
    require(len(b_decisions) == 1,
            f"B request {b_req['request_id']} has {len(b_decisions)} decisions")
    (accept_b_index, accept_b) = b_decisions[0]
    require(same_identity(accept_b, b_req),
            "B decision did not retain the full request identity")
    require(accept_b.get("decision") == "ACCEPT" and
            accept_b.get("status") == "OK",
            f"B decision is {accept_b.get('decision')}/"
            f"{accept_b.get('status')}, want ACCEPT/OK")
    require(accept_b_index > reject_a_index,
            "B was not accepted after A's rejection settled")
    print(f"PASS B accepted: id={b_req['request_id']} ACCEPT/OK after A rejection")

    upserts = [(index, r) for index, r in enumerate(trace)
               if r.get("event") == "upsert" and r.get("abi") == 2]
    a_upserts = [(index, r) for index, r in upserts if r.get("xid") == a_xid]
    b_upserts = [(index, r) for index, r in upserts if r.get("xid") == b_xid]
    require(not a_upserts, "rejected window A was UPSERTed")
    require(b_upserts, "accepted window B has no UPSERT record")
    require(all(index > accept_b_index for index, _ in b_upserts),
            "B UPSERT happened before its acceptance decision")
    print(f"PASS upsert: B {b_xid} UPSERTed after acceptance; A has none")

    map_notifies = [r for r in client if r.get("event") == "map_notify"]
    require(all(r.get("window") != a_xid for r in map_notifies),
            "client received MapNotify for rejected window A")
    b_map = [r for r in map_notifies if r.get("window") == b_xid]
    require(len(b_map) == 1, f"expected one MapNotify for B, got {len(b_map)}")
    require(b_map[0].get("sequence") == sent["map_sequence"],
            "MapNotify(B) sequence does not match MapWindow(B)")
    require_time(b_map[0], "client MapNotify(B)")
    require(b_map[0]["t_ns"] >= require_time(accept_b, "host B decision"),
            "MapNotify(B) predates B's acceptance decision")
    b_map_index = next(index for index, record in enumerate(client)
                       if record is b_map[0])

    configure_notifies = [r for r in client
                          if r.get("event") == "configure_notify"
                          and r.get("window") == a_xid]
    require(configure_notifies,
            "client received no ConfigureNotify for rejected window A")
    configure_notify = configure_notifies[0]
    require(configure_notify.get("x") == 80 and configure_notify.get("y") == 100 and
            configure_notify.get("width") == 220 and
            configure_notify.get("height") == 160,
            f"ConfigureNotify(A) geometry is "
            f"{configure_notify.get('x')},{configure_notify.get('y')} "
            f"{configure_notify.get('width')}x{configure_notify.get('height')}, "
            "want the original 80,100 220x160")
    print("PASS client events: ConfigureNotify(A) old geometry, MapNotify(B)")

    attributes = {r.get("name"): (index, r)
                  for index, r in enumerate(client)
                  if r.get("event") == "attributes"}
    require(set(attributes) == {"A", "B"},
            f"attributes queried for {sorted(attributes)}, want A and B")
    for name, index, map_state in (("A", attributes.get("A", (0, {}))[0], 0),
                                   ("B", attributes.get("B", (0, {}))[0], 2)):
        require(index > b_map_index,
                f"{name} attributes queried before MapNotify(B)")
        record = attributes[name][1]
        require(record.get("xid") == created[name],
                f"attributes {name} came from a different XID")
        require(record.get("map_state") == map_state,
                f"{name} map_state is {record.get('map_state')}, want {map_state}")
    geometry = {r.get("name"): (index, r) for index, r in enumerate(client)
                if r.get("event") == "geometry"}
    require(set(geometry) == {"A", "B"},
            f"geometry queried for {sorted(geometry)}, want A and B")
    expected_geometry = {"A": (80, 100, 220, 160),
                         "B": (360, 140, 240, 180)}
    for name, (index, record) in geometry.items():
        require(index > b_map_index,
                f"{name} geometry queried before MapNotify(B)")
        x, y, width, height = expected_geometry[name]
        require(record.get("x") == x and record.get("y") == y and
                record.get("width") == width and record.get("height") == height,
                f"{name} geometry is {record}, want {expected_geometry[name]}")
    verified = [(index, r) for index, r in enumerate(client)
                if r.get("event") == "verified"]
    require(len(verified) == 1 and
            verified[0][1].get("mode") == "limit_settlement" and
            verified[0][1].get("windows") == 2 and
            verified[0][1].get("a_map_state") == 0 and
            verified[0][1].get("b_map_state") == 2,
            f"verified record is {verified}")
    require(verified[0][0] > max(
        [index for index, _ in attributes.values()] +
        [index for index, _ in geometry.values()]),
        "client logged verified before querying both windows")
    require_time(verified[0][1], "client verified")
    print("PASS client queries: A map_state=0, B map_state=2, geometry preserved")


if __name__ == "__main__":
    main()

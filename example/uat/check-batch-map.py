#!/usr/bin/env python3
"""Assert the batch-map UAT evidence from the host trace and the client log.

The two records are the raw JSON-lines artifacts written during one run:
the host trace carries ready/configuration, XWM ownership, WINDOW_REQUEST,
window_decision and UPSERT records; the client log carries the authenticated
connection, the single MapSubwindows write, MapNotify events and the later
QueryTree/GetGeometry/GetWindowAttributes replies.

Cross-record ordering uses the shared CLOCK_MONOTONIC `t_ns` written by both
processes, so a MapNotify or UPSERT that happened before the accepting
decision cannot be hidden by a later matching record.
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

    ready = next((record for record in trace
                  if record.get("event") == "ready"), None)
    require(ready is not None, "host trace has no ready record")
    require(ready.get("abi") == 2, "host is not an ABI v2 instance")
    require(ready.get("profiles") == 3,
            f"host profiles 0x{ready.get('profiles', 0):x} are not core_modern+xwm")
    require(ready.get("max_pending_events") == 1,
            f"max_pending_events is {ready.get('max_pending_events')}, want 1")
    require(ready.get("max_windows") == 2,
            f"max_windows is {ready.get('max_windows')}, want 2")
    print("PASS ready: abi=2 profiles=0x3 max_pending_events=1 max_windows=2")

    xwm = next((record for record in trace
                if record.get("event") == "host_xwm"
                and record.get("status") == "OK"), None)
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

    xsettings = next((record for record in trace
                      if record.get("event") == "host_xsettings"), None)
    require(xsettings is not None and xsettings.get("status") == "SKIPPED"
            and xsettings.get("reason") == "max_windows",
            "W=2 host did not skip the XSettings window")
    print("PASS quota: host_xsettings skipped for max_windows=2")

    require(not any(record.get("event") == "xsv_event_error" for record in trace),
            "host recorded an xsv_event_error")

    connected = [record for record in client
                 if record.get("event") == "connected"]
    require(len(connected) == 1,
            f"client connected {len(connected)} times, want one connection")
    created = {record["name"]: record for record in client
               if record.get("event") == "window_created"}
    require(set(created) == {"A", "B"},
            f"client created windows {sorted(created)}, want A and B")
    window_a = created["A"]
    window_b = created["B"]
    require(window_a["xid"] != window_b["xid"], "A and B share an XID")
    print(f"PASS client: one connection, A={window_a['xid']} B={window_b['xid']}")

    stack_before = next((record for record in client
                         if record.get("event") == "stack_before"), None)
    stack_after_index, stack_after = next(
        ((index, record) for index, record in enumerate(client)
         if record.get("event") == "stack_after"), (-1, None))
    require(stack_before is not None and stack_after is not None,
            "client log is missing a QueryTree reply")
    require(stack_before.get("order") == "bottom_to_top" and
            stack_after.get("order") == "bottom_to_top",
            "QueryTree order is not bottom_to_top")
    before_children = stack_before.get("children", [])
    after_children = stack_after.get("children", [])
    require(before_children == [window_a["xid"], window_b["xid"]],
            f"stack_before is {before_children}, want [A, B]")
    require(after_children == before_children,
            f"stack_after {after_children} differs from before {before_children}")
    expected_request_order = list(reversed(before_children))
    print(f"PASS stack: bottom_to_top={before_children} "
          f"top_down={expected_request_order}")

    sends = [record for record in client
             if record.get("event") == "map_subwindows_sent"]
    require(len(sends) == 1 and sends[0].get("request_bytes") == 8,
            "client did not send exactly one MapSubwindows request")
    send_index = next(index for index, record in enumerate(client)
                      if record.get("event") == "map_subwindows_sent")
    maps_index = next((index for index, record in enumerate(client)
                       if record.get("event") == "map_notifies_complete"), -1)
    require(maps_index > send_index, "MapNotify completion is missing")
    require(stack_after_index > maps_index,
            "client queried the tree before both MapNotify events arrived")
    for record in client[send_index + 1:maps_index]:
        event = record.get("event")
        require(event in ("map_notify", "map_notifies_complete"),
                f"client issued {event} before both MapNotify events arrived")
    map_notifies = [record for record in client[send_index:maps_index]
                    if record.get("event") == "map_notify"]
    notified = [record["window"] for record in map_notifies]
    require(set(notified) == {window_a["xid"], window_b["xid"]},
            f"MapNotify windows {notified} do not name both A and B")
    map_sequence = sends[0].get("sequence")
    require(isinstance(map_sequence, int),
            "MapSubwindows record has no wire sequence")
    for record in map_notifies:
        require(record.get("sequence") == map_sequence,
                f"MapNotify for XID {record.get('window')} has sequence "
                f"{record.get('sequence')}, want MapSubwindows {map_sequence}")
        require_time(record, "client MapNotify")
    print(f"PASS map_notify: {sorted(set(notified))} after the single write")

    for index, record in enumerate(client):
        if record.get("event") == "geometry":
            require(index > maps_index,
                    "client queried geometry before both MapNotify events arrived")
            expected = window_a if record["name"] == "A" else window_b
            require(
                record["xid"] == expected["xid"] and
                record["x"] == expected["x"] and record["y"] == expected["y"] and
                record["width"] == expected["width"] and
                record["height"] == expected["height"],
                f"geometry for {record['name']} changed: {record}")
    queried = {record["name"]: (index, record) for index, record in enumerate(client)
               if record.get("event") == "attributes"}
    require(set(queried) == {"A", "B"},
            f"attributes queried for {sorted(queried)}, want A and B")
    for name, window in (("A", window_a), ("B", window_b)):
        index, record = queried[name]
        require(index > maps_index,
                "client queried attributes before both MapNotify events arrived")
        require(record["xid"] == window["xid"],
                f"attributes {name} came from a different XID")
        require(record["map_state"] == 2,
                f"attributes {name} map_state is {record['map_state']}, "
                "want IsViewable")
    verified_index, verified = next(
        ((index, record) for index, record in enumerate(client)
         if record.get("event") == "verified"), (-1, None))
    require(verified is not None and verified_index > maps_index,
            "client never logged verified after both MapNotify events")
    print("PASS query: both windows are viewable at their created geometry")

    requests = [(index, record) for index, record in enumerate(trace)
                if record.get("event") == "window_request"]
    require(len(requests) == 2,
            f"host delivered {len(requests)} WINDOW_REQUEST events, want 2")
    request_xids = [record["xid"] for _, record in requests]
    require(request_xids == expected_request_order,
            f"WINDOW_REQUEST XIDs {request_xids} are not top-down "
            f"{expected_request_order}")
    require(all(record["request_kind"] == 1 for _, record in requests),
            "a WINDOW_REQUEST is not a map request")
    require(len({record["request_id"] for _, record in requests}) == 2,
            "the two WINDOW_REQUEST records share a request ID")
    for _, request in requests:
        require_time(request, "host WINDOW_REQUEST")
    print(f"PASS window_request: xids={request_xids} in top-down order")

    decision_records = [(index, record) for index, record in enumerate(trace)
                        if record.get("event") == "window_decision"]
    pre_state_records = [(index, record) for index, record in enumerate(trace)
                         if record.get("event") == "window_pre_state" and
                         record.get("abi") == 2]
    for request_index, request in requests:
        fields = ("request_id", "xid", "instance_generation",
                  "window_generation")
        matching_decisions = [(index, record)
                              for index, record in decision_records
                              if all(record.get(key) == request[key]
                                     for key in fields)]
        require(matching_decisions,
                f"no decision for request {request['request_id']}")
        for _, record in matching_decisions:
            require_time(record, "host window_decision")
        matching_pre = [(index, record) for index, record in pre_state_records
                        if all(record.get(key) == request[key]
                               for key in fields)]
        accepted_decisions = [(index, record) for index, record in matching_decisions
                              if record.get("decision") == "ACCEPT"]
        require(accepted_decisions,
                f"request {request['request_id']} has no ACCEPT decision")
        require(len(matching_pre) == len(accepted_decisions),
                f"request {request['request_id']} has {len(matching_pre)} "
                f"pre-state observations for {len(accepted_decisions)} "
                "ACCEPT decisions")
        previous_index = request_index
        for decision_index, decision in matching_decisions:
            if decision.get("decision") != "ACCEPT":
                previous_index = decision_index
                continue
            candidates = [(index, pre) for index, pre in matching_pre
                          if previous_index < index < decision_index and
                          pre.get("retried") == decision.get("retried")]
            require(len(candidates) == 1,
                    f"ACCEPT {decision['request_id']}/retried="
                    f"{decision.get('retried')} has {len(candidates)} "
                    "pre-state observations before it")
            pre_index, pre = candidates[0]
            require(pre.get("source") == "xwm_role_get_window_attributes",
                    f"pre-state for request {request['request_id']} has source "
                    f"{pre.get('source')}")
            require(pre.get("status") == "OK",
                    f"pre-state query for request {request['request_id']} failed")
            require(pre.get("map_state") == 0,
                    f"XID {request['xid']} was already mapped "
                    f"(map_state={pre.get('map_state')}) before acceptance "
                    f"retried={decision.get('retried')}")
            require_time(pre, "host window_pre_state")
            require(pre["t_ns"] <= decision["t_ns"],
                    f"pre-state for request {request['request_id']} "
                    "timestamp is after its acceptance decision")
            previous_index = decision_index
    print("PASS pre_state: every ACCEPT decision saw map_state=0 before it")
    accepted_order = []
    for request_index, request in requests:
        fields = ("request_id", "xid", "instance_generation",
                  "window_generation")
        matching = [(index, record) for index, record in decision_records
                    if all(record.get(key) == request[key] for key in fields)]
        require(matching, f"no decision for request {request['request_id']}")
        for _, record in matching:
            require_time(record, "host window_decision")
        statuses = [record["status"] for _, record in matching]
        require("OK" in statuses,
                f"request {request['request_id']} has no OK decision: {statuses}")
        ok_index, ok_record = next((index, record) for index, record in matching
                                   if record["status"] == "OK")
        require(ok_index > request_index,
                f"request {request['request_id']} was settled before delivery")
        require(ok_record["t_ns"] >= request["t_ns"],
                f"request {request['request_id']} decision predates its event")
        require(ok_record["decision"] == "ACCEPT",
                f"request {request['request_id']} was not accepted")
        limit_indexes = [index for index, record in matching
                         if record["status"] == "LIMIT"]
        if request is requests[0][1]:
            require(limit_indexes,
                    "the first request never exercised XSV_V2_LIMIT")
            require(all(index > request_index for index in limit_indexes),
                    "a LIMIT decision predates its WINDOW_REQUEST event")
            require(limit_indexes[0] < ok_index,
                    "the first request accepted before its LIMIT retry")
            require(ok_record["retried"] is True,
                    "the first request's OK was not a retry")
            retry_events = [(index, record) for index, record in matching
                            if record["retried"] is True]
            require(retry_events and retry_events[0][1]["status"] == "OK",
                    "the retried decision did not use the original request ID")
        require(ok_record["x"] == request["x"] and
                ok_record["y"] == request["y"] and
                ok_record["width"] == request["width"] and
                ok_record["height"] == request["height"],
                f"request {request['request_id']} was accepted with new geometry")
        accepted_order.append((ok_index, ok_record, request))
    require(accepted_order[0][0] < accepted_order[1][0],
            "requests were not accepted in delivered order")
    print("PASS decisions: LIMIT then retry with the same request ID; "
          "both accepted in order")

    upserts = [(index, record) for index, record in enumerate(trace)
               if record.get("event") == "upsert" and record.get("abi") == 2]
    seen_xids = []
    for decision_index, decision, request in accepted_order:
        xid = request["xid"]
        notifies = [record for record in client
                    if record.get("event") == "map_notify"
                    and record.get("window") == xid]
        require(notifies, f"client never saw MapNotify for XID {xid}")
        for notify in notifies:
            require(notify["t_ns"] >= decision["t_ns"],
                    f"MapNotify for XID {xid} preceded its accepting decision")
        matches = [(index, record) for index, record in upserts
                   if record.get("xid") == xid]
        require(matches, f"no UPSERT for XID {xid}")
        first_index, geometry = matches[0]
        require(first_index > decision_index,
                f"UPSERT for XID {xid} preceded its accepting decision")
        require_time(geometry, "host UPSERT")
        require(geometry["t_ns"] >= decision["t_ns"],
                f"UPSERT for XID {xid} timestamp predates its accepting decision")
        require(geometry.get("generation") == request["window_generation"],
                f"UPSERT generation for XID {xid} does not match its request")
        expected = window_a if xid == window_a["xid"] else window_b
        require(geometry.get("width") == expected["width"] and
                geometry.get("height") == expected["height"] and
                geometry.get("x") == expected["x"] and
                geometry.get("y") == expected["y"],
                f"UPSERT geometry for XID {xid} is {geometry}")
        seen_xids.append(xid)
    require(seen_xids == request_xids,
            f"UPSERT windows {seen_xids} do not match request order "
            f"{request_xids}")
    print(f"PASS upsert: both XIDs {seen_xids} notified only after acceptance")


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Assert that a policy WINDOW_REQUEST arrived during a pending XWM round trip
without corrupting the shared XWM connection.

The host trace records the outer host_pump delay and the subsequent
window_request/window_pre_state/decision/upsert records.  The client logs
provide the two window identities and the time B sent its MapWindow request.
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


def event_of(records, name):
    return next((r for r in records if r.get("event") == name), None)


def main_window_xid(records):
    setup = event_of(records, "setup")
    require(setup is not None and isinstance(setup.get("main"), int),
            "client log has no setup main XID")
    return setup["main"]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--trace", required=True)
    parser.add_argument("--a-log", required=True)
    parser.add_argument("--b-log", required=True)
    args = parser.parse_args()

    trace = load(args.trace)
    a_log = load(args.a_log)
    b_log = load(args.b_log)

    require(event_of(trace, "ready") is not None, "host trace has no ready record")
    require(not [r for r in trace if r.get("event") == "xsv_event_error"],
            "host reported an xsv_event_error")
    require(not [r for r in trace if r.get("event") == "host_xwm" and
                 r.get("status") != "OK"],
            "host_xwm did not stay OK")
    require(not [r for r in trace if r.get("event") == "host_focus" and
                 r.get("status") != "OK"],
            "a host_focus operation failed")
    require(not [r for r in trace if r.get("event") == "host_pump_delay" and
                 r.get("phase") not in ("begin", "end")],
            "malformed host_pump_delay record")

    a_xid = main_window_xid(a_log)
    b_xid = main_window_xid(b_log)
    require(a_xid != b_xid, "the two clients share a main XID")
    require(event_of(a_log, "main_mapped") is not None,
            "client A did not map its main window")
    b_mapped = event_of(b_log, "main_mapped")
    require(b_mapped is not None and isinstance(b_mapped.get("t_ms"), int),
            "client B did not log main_mapped with t_ms")

    pairs = []
    pending = None
    for index, record in enumerate(trace):
        if record.get("event") != "host_pump_delay":
            continue
        if record.get("phase") == "begin":
            require(pending is None, "nested host_pump_delay begin record")
            pending = (index, record)
        else:
            require(pending is not None, "host_pump_delay end without begin")
            begin_index, begin = pending
            pairs.append((begin_index, index, begin["t_ms"], record["t_ms"]))
            pending = None
    require(pending is None, "host_pump_delay begin has no end")
    require(pairs, "host trace has no host_pump_delay window")
    containing = [pair for pair in pairs
                  if pair[2] <= b_mapped["t_ms"] <= pair[3]]
    require(containing,
            "client B's MapWindow request did not arrive during a pending "
            "host XWM round trip")
    matched_begin, matched_end, _, _ = containing[0]
    print("PASS overlap: B MapWindow arrived during host_pump_delay "
          f"records {matched_begin}..{matched_end}")

    a_focus = [(index, r) for index, r in enumerate(trace)
               if r.get("event") == "host_focus" and
               r.get("status") == "OK" and r.get("window") == a_xid]
    require(len(a_focus) == 1,
            f"expected one successful host_focus for A {a_xid}, got {len(a_focus)}")
    a_focus_index, a_focus_record = a_focus[0]
    require(a_focus_index > matched_end,
            "A focus completed before the overlapped host round trip ended")
    print(f"PASS outer roundtrip: host_focus A {a_xid} succeeded")

    b_requests = [(index, r) for index, r in enumerate(trace)
                  if r.get("event") == "window_request" and
                  r.get("xid") == b_xid]
    require(len(b_requests) == 1,
            f"expected one WINDOW_REQUEST for B {b_xid}, got {len(b_requests)}")
    b_request_index, b_request = b_requests[0]
    require(b_request_index > a_focus_index,
            "B WINDOW_REQUEST was drained before the outer host round trip ended")
    require(b_request_index > matched_end,
            "B WINDOW_REQUEST predates the host round trip reply")

    b_pre_states = [(index, r) for index, r in enumerate(trace)
                    if r.get("event") == "window_pre_state" and
                    r.get("source") == "xwm_role_get_window_attributes" and
                    r.get("xid") == b_xid]
    require(b_pre_states, "B has no XWM role map-state observation")
    require(all(r.get("status") == "OK" and r.get("map_state") == 0
                for _, r in b_pre_states),
            "B pre-state query failed or B was already mapped")
    require(all(index > b_request_index for index, _ in b_pre_states),
            "B pre-state query occurred before its WINDOW_REQUEST")
    print("PASS policy query: B pre-state reply consumed with map_state=0")

    b_decisions = [(index, r) for index, r in enumerate(trace)
                   if r.get("event") == "window_decision" and
                   r.get("xid") == b_xid and r.get("status") == "OK"]
    require(b_decisions and b_decisions[0][1].get("decision") == "ACCEPT",
            "B was not accepted")
    accept_b_index = b_decisions[0][0]
    b_upserts = [(index, r) for index, r in enumerate(trace)
                 if r.get("event") == "upsert" and r.get("xid") == b_xid]
    require(b_upserts, "B has no UPSERT record")
    require(b_upserts[0][0] > accept_b_index,
            "B UPSERT predates its acceptance")
    print(f"PASS policy result: B {b_xid} accepted and UPSERTed after overlap")

    b_focus = [(index, r) for index, r in enumerate(trace)
               if r.get("event") == "host_focus" and
               r.get("status") == "OK" and r.get("window") == b_xid]
    require(len(b_focus) == 1,
            f"expected one successful host_focus for B {b_xid}, got {len(b_focus)}")
    require(b_focus[0][0] > b_upserts[0][0],
            "B focus was not a later operation on the same connection")
    require(event_of(trace, "xsv_destroy") is not None,
            "host trace has no xsv_destroy record")
    print(f"PASS connection reuse: host_focus B {b_xid} succeeded after B mapped")


if __name__ == "__main__":
    main()

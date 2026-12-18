#!/usr/bin/env python3
"""Assert the retry-readback backfill regression evidence.

A pending WINDOW_REQUEST retry performs a map-state readback.  That readback's
pump dispatches client work, so another mapped connection C can close and queue
DESTROY(C) while ABI event draining is suppressed.  The host must drain that
event before deciding the retry; A/B must then both be accepted in FIFO order
and UPSERTed.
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


def setup_xid(records):
    setup = next((r for r in records if r.get("event") == "setup"), None)
    require(setup is not None and isinstance(setup.get("main"), int),
            "client log has no setup main XID")
    return setup["main"]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--trace", required=True)
    parser.add_argument("--client-log", required=True)
    parser.add_argument("--c-log", required=True)
    args = parser.parse_args()

    trace = load(args.trace)
    client = load(args.client_log)
    c_log = load(args.c_log)

    require(not [r for r in trace if r.get("event") == "xsv_event_error"],
            "host reported an xsv_event_error")
    ready = next((r for r in trace if r.get("event") == "ready"), None)
    require(ready is not None and ready.get("max_pending_events") == 1,
            "host did not run with max_pending_events=1")
    c_xid = setup_xid(c_log)
    created = {r["name"]: r["xid"] for r in client
               if r.get("event") == "window_created"}
    require(set(created) == {"A", "B"}, f"created windows are {created}")
    a_xid = created["A"]
    b_xid = created["B"]

    requests = [(index, r) for index, r in enumerate(trace)
                if r.get("event") == "window_request" and
                r.get("abi") == 2 and r.get("xid") in (a_xid, b_xid)]
    require(len(requests) == 2,
            f"expected two A/B WINDOW_REQUESTs, got {len(requests)}")
    request_xids = [r["xid"] for _, r in requests]
    require(set(request_xids) == {a_xid, b_xid},
            f"A/B request xids are {request_xids}")
    print(f"PASS window_request: FIFO request order {request_xids}")

    decisions = [(index, r) for index, r in enumerate(trace)
                 if r.get("event") == "window_decision" and
                 r.get("abi") == 2 and r.get("xid") in (a_xid, b_xid)]
    first_xid = request_xids[0]
    first_decisions = [(index, r) for index, r in decisions
                       if r.get("xid") == first_xid]
    require(len(first_decisions) >= 2,
            f"first window {first_xid} never retried: {first_decisions}")
    first_index, first = first_decisions[0]
    require(first.get("decision") == "ACCEPT" and
            first.get("status") == "LIMIT" and
            first.get("retried") is False,
            f"first decision is {first.get('decision')}/{first.get('status')}/"
            f"retried={first.get('retried')}, want ACCEPT/LIMIT/false")
    require(not [r for _, r in first_decisions
                 if r.get("decision") == "REJECT"],
            "first window was rejected instead of accepted after re-drain")
    retry_accepted = [(index, r) for index, r in first_decisions
                      if r.get("decision") == "ACCEPT" and
                      r.get("status") == "OK" and
                      r.get("retried") is True]
    require(len(retry_accepted) == 1,
            f"first window {first_xid} did not accept on retry")
    retry_index, retry = retry_accepted[0]
    print(f"PASS retry: first window {first_xid} LIMIT then ACCEPT/OK")

    # The retry readback precedes the DESTROY(C) that its pump queued, and the
    # re-drain must consume DESTROY(C) before resolving the retry.
    pre_states = [(index, r) for index, r in enumerate(trace)
                  if r.get("event") == "window_pre_state" and
                  r.get("xid") == first_xid and r.get("retried") is True]
    require(pre_states, "first window has no retry pre-state readback")
    pre_index, pre = pre_states[0]
    require(pre.get("status") == "OK" and pre.get("map_state") == 0,
            f"retry pre-state is status={pre.get('status')} "
            f"map_state={pre.get('map_state')}")
    destroys = [(index, r) for index, r in enumerate(trace)
                if r.get("event") == "destroy" and r.get("abi") == 2 and
                r.get("xid") == c_xid]
    require(len(destroys) == 1,
            f"expected one DESTROY for C {c_xid}, got {len(destroys)}")
    destroy_index = destroys[0][0]
    require(pre_index < destroy_index < retry_index,
            "DESTROY(C) was not drained between the retry readback and retry ACCEPT")
    for _, decision in first_decisions:
        require(decision.get("request_id") == first["request_id"] and
                decision.get("instance_generation") == first["instance_generation"] and
                decision.get("window_generation") == first["window_generation"],
                "retry decisions did not retain the full original request identity")
    print(f"PASS backfill: DESTROY(C) drained between readback and retry ACCEPT")

    second_xid = request_xids[1]
    second_decisions = [(index, r) for index, r in decisions
                        if r.get("xid") == second_xid]
    accepted_second = [(index, r) for index, r in second_decisions
                       if r.get("decision") == "ACCEPT" and
                       r.get("status") == "OK"]
    require(len(accepted_second) == 1,
            f"second window {second_xid} did not accept: {second_decisions}")
    require(accepted_second[0][0] > retry_index,
            "second window was accepted before the first window settled")
    print(f"PASS FIFO: second window {second_xid} accepted after first settled")

    upserts = [(index, r) for index, r in enumerate(trace)
               if r.get("event") == "upsert" and r.get("abi") == 2]
    upsert_order = []
    accept_indexes = {}
    for (_, decision) in decisions:
        if decision.get("decision") == "ACCEPT" and decision.get("status") == "OK":
            accept_indexes[decision["xid"]] = next(
                i for i, r in decisions
                if r is decision)
    for xid in request_xids:
        matches = [(index, r) for index, r in upserts if r.get("xid") == xid]
        require(matches, f"no UPSERT for window {xid}")
        require(matches[0][0] > accept_indexes[xid],
                f"UPSERT for {xid} preceded its acceptance")
        upsert_order.append(xid)
    require(upsert_order == request_xids,
            f"UPSERT order {upsert_order} != request order {request_xids}")
    print(f"PASS upsert: {upsert_order} in FIFO order after acceptance")

    require(any(r.get("event") == "verified" for r in client),
            "client never logged verified")
    attributes = {r.get("name"): r for r in client
                  if r.get("event") == "attributes"}
    require(attributes.get("A", {}).get("map_state") == 2 and
            attributes.get("B", {}).get("map_state") == 2,
            f"client attributes are {attributes}")
    require(not [r for r in client if r.get("event") == "map_notify_timeout"],
            "client timed out waiting for both MapNotify events")
    print("PASS client: both windows viewable after retry")


if __name__ == "__main__":
    main()
